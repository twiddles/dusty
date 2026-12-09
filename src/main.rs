mod app;
mod delete;
mod filter;
mod finder;
mod fs;
mod scan;
mod tree;
mod view;

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;

use clap::{Parser, error::ErrorKind};
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    },
    execute,
};

const VERSION: &str = match option_env!("DUSTY_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Parser)]
#[command(name = "dusty", version = VERSION, about = "Interactive disk usage analyzer", after_help = "Keys: ↑↓/jk move · →/Enter open · ←/Backspace up · d trash · D delete\n      / find files · s/n sort · r rescan · ~ root · ? help · q quit")]
struct Cli {
    /// Skip entries whose name matches this glob (repeatable)
    #[arg(long, value_name = "GLOB", allow_hyphen_values = true)]
    exclude: Vec<String>,

    /// Skip dot-prefixed files and directories
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = false)]
    no_hidden: bool,

    /// Maximum concurrent directory reads (0 = 4 × CPU, capped at 128)
    #[arg(
        long,
        default_value_t = 0,
        allow_negative_numbers = true,
        value_name = "N"
    )]
    threads: i64,

    /// Print the N largest files recursively and exit
    #[arg(long, value_name = "N")]
    top: Option<NonZeroUsize>,

    /// Browse with trash and permanent deletion disabled
    #[arg(long)]
    read_only: bool,

    /// Directory to scan
    #[arg(default_value = ".")]
    path: PathBuf,
}

// Earlier releases accepted Go's single-dash spelling of long flags.
fn arguments() -> Vec<OsString> {
    let mut args: Vec<_> = std::env::args_os().collect();
    let mut skip_value = false;
    for arg in args.iter_mut().skip(1) {
        if skip_value {
            skip_value = false;
            continue;
        }
        if arg == "--" {
            break;
        }
        let Some(value) = arg.to_str() else { continue };
        let name = value.split('=').next().unwrap();
        skip_value = matches!(value, "-threads" | "--threads" | "-exclude" | "--exclude");
        if matches!(
            name,
            "-threads" | "-no-hidden" | "-version" | "-exclude" | "-help"
        ) {
            *arg = format!("-{value}").into();
        }
    }
    args
}

impl Cli {
    fn options(&self) -> Result<scan::Options, clap::Error> {
        let excludes = filter::Excludes::new(&self.exclude)
            .map_err(|e| clap::Error::raw(ErrorKind::ValueValidation, format!("{e}\n")))?;
        Ok(scan::Options {
            threads: scan::threads(self.threads),
            no_hidden: self.no_hidden,
            excludes,
        })
    }
}

fn top_files(
    root: fs::Dir,
    path: &std::path::Path,
    options: &scan::Options,
    limit: NonZeroUsize,
) -> io::Result<()> {
    let tree = scan::scan(Ok(root), path, options, &scan::Progress::default())?;
    let mut finder = finder::Finder::new(limit.get());
    while finder.pending() {
        finder.advance(&tree);
    }
    let mut out = io::BufWriter::new(io::stdout().lock());
    for (bytes, relative) in finder.results() {
        writeln!(
            out,
            "{:>10}  {}",
            view::size(bytes),
            tree::entry_name(relative.as_os_str())
        )?;
    }
    out.flush()?;
    if tree.errors > 0 {
        return Err(io::Error::other(format!(
            "partial scan: {} unreadable entries",
            tree.errors
        )));
    }
    Ok(())
}

fn run(cli: Cli, options: scan::Options) -> io::Result<()> {
    let path = cli
        .path
        .canonicalize()
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", cli.path.display())))?;
    if !path.is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a directory",
            cli.path.display()
        )));
    }
    let root = fs::open_root(&path)?;
    if let Some(limit) = cli.top {
        return top_files(root, &path, &options, limit);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other(
            "Use --top N for a report, or run Dusty in an interactive terminal",
        ));
    }

    let theme = view::Theme::terminal();
    let mut terminal = ratatui::try_init().inspect_err(|_| ratatui::restore())?;
    let mut app = app::App::new(path, root, options, cli.read_only);
    let result = (|| -> io::Result<()> {
        execute!(io::stdout(), EnableMouseCapture)?;
        // Legacy Windows consoles deliver pasted characters as key events.
        match execute!(io::stdout(), EnableBracketedPaste) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            result => result?,
        }
        loop {
            app.poll();
            app.resize(terminal.size()?.height);
            terminal.draw(|f| view::render(f, &app, &theme))?;
            // Idle browsing sleeps until input. An active finder yields to
            // any queued input before starting its next in-memory batch.
            let timeout = if app.finder.as_ref().is_some_and(finder::Finder::pending) {
                Some(Duration::ZERO)
            } else if app.work.is_some() || app.status.is_some() {
                Some(Duration::from_millis(100))
            } else {
                None
            };
            if let Some(timeout) = timeout
                && !event::poll(timeout)?
            {
                continue;
            }
            if app.handle(event::read()?) {
                break;
            }
        }
        Ok(())
    })();
    let mouse = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
    let restore = ratatui::try_restore();
    // Let an already confirmed filesystem operation finish even if q was pressed.
    if let Some(app::Work::Delete { result, .. }) = app.work {
        let _ = result.recv();
    }
    result.and(mouse).and(restore)
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse_from(arguments());
    let options = cli.options().unwrap_or_else(|e| e.exit());
    match run(cli, options) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
