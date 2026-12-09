use std::ffi::OsStr;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::{
    app::{App, Confirm, ScanMode, Work},
    delete::TRASH,
    finder::Finder,
    tree::{Browser, Kind, Node, entry_name},
};

pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if value < 1023.95 || unit == "EiB" {
            return format!("{value:.1} {unit}");
        }
        value /= 1024.0;
    }
    unreachable!()
}

pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.char_indices() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn rescan_summary(previous: &Node, fresh: &Node) -> String {
    if fresh.unreadable && fresh.children().is_empty() {
        return "Rescan could not read this directory".into();
    }
    let label = if previous.incomplete() || fresh.incomplete() {
        "Scanned totals"
    } else {
        "Rescan"
    };
    if previous.size == fresh.size && previous.items() == fresh.items() {
        return format!("{label} · size and item count unchanged");
    }
    let signed = |before: u64, after: u64, format: fn(u64) -> String| {
        let sign = if after < before { "−" } else { "+" };
        format!("{sign}{}", format(after.abs_diff(before)))
    };
    let bytes = if previous.size == fresh.size {
        String::from("same size")
    } else {
        signed(previous.size, fresh.size, size)
    };
    let items = if previous.items() == fresh.items() {
        String::from("same item count")
    } else {
        let n = signed(previous.items(), fresh.items(), count);
        let unit = if previous.items().abs_diff(fresh.items()) == 1 {
            "item"
        } else {
            "items"
        };
        format!("{n} {unit}")
    };
    format!("{label} · {bytes} · {items}")
}

fn bar(size: u64, largest: u64, width: usize) -> String {
    let units = if size == 0 || largest == 0 {
        0
    } else {
        (u128::from(size) * (width * 8) as u128 / u128::from(largest)).clamp(1, (width * 8) as u128)
            as usize
    };
    let part = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"][units % 8];
    format!(
        "▕{}{}{}▏",
        "█".repeat(units / 8),
        part,
        " ".repeat(width - units.div_ceil(8))
    )
}

fn clip(s: &str, width: usize, tail: bool) -> String {
    if width == 0 {
        return String::new();
    }
    if s.width() <= width {
        return s.to_owned();
    }
    let mut remaining = width - 1;
    let mut fits = |g: &&str| {
        let cells = g.width();
        if cells > remaining {
            return false;
        }
        remaining -= cells;
        true
    };
    if tail {
        let rest: Vec<_> = s.graphemes(true).rev().take_while(&mut fits).collect();
        format!("…{}", rest.into_iter().rev().collect::<String>())
    } else {
        format!(
            "{}…",
            s.graphemes(true).take_while(&mut fits).collect::<String>()
        )
    }
}

fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}

fn display(name: &OsStr) -> String {
    printable(&name.to_string_lossy())
}

fn label(n: &Node) -> String {
    let mark = if n.errors > 0 { "! " } else { "" };
    format!("{mark}{}{}", entry_name(&n.name), suffix(n.kind))
}

fn suffix(kind: Kind) -> &'static str {
    match kind {
        Kind::Directory => "/",
        Kind::Link => "@",
        Kind::File | Kind::Special => "",
    }
}

fn spinner(start: Instant) -> char {
    const FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    FRAMES[(start.elapsed().as_millis() / 100 % 10) as usize]
}

#[derive(Default)]
pub struct Theme {
    title: Style,
    accent: Style,
    size: Style,
    dir: Style,
    link: Style,
    error: Style,
    dim: Style,
    selected: Style,
}

impl Theme {
    pub fn terminal() -> Self {
        if std::env::var_os("NO_COLOR").is_some_and(|s| !s.is_empty()) {
            return Self::default();
        }
        // Use the terminal's configured palette when it doesn't report background brightness.
        let light = std::env::var("COLORFGBG")
            .ok()
            .and_then(|s| s.split(';').next_back()?.parse::<u8>().ok())
            .is_some_and(|c| (7..=15).contains(&c) && c != 8);
        let color = |dark, bright| Style::new().fg(if light { bright } else { dark });
        Self {
            title: Style::new()
                .fg(Color::White)
                .bg(Color::Rgb(110, 72, 209))
                .add_modifier(Modifier::BOLD),
            accent: color(Color::LightMagenta, Color::Magenta),
            size: color(Color::Yellow, Color::Rgb(157, 76, 0)),
            dir: color(Color::Green, Color::Rgb(0, 116, 71)),
            link: color(Color::Cyan, Color::Blue),
            error: color(Color::LightRed, Color::Red),
            dim: color(Color::DarkGray, Color::Rgb(93, 93, 93)),
            selected: Style::new().bg(if light {
                Color::Rgb(229, 226, 243)
            } else {
                Color::Rgb(46, 45, 64)
            }),
        }
    }
}

pub fn render(f: &mut Frame, app: &App, theme: &Theme) {
    let area = f.area();
    if area.is_empty() {
        return;
    }
    if let Some(Work::Scan {
        mode,
        path,
        progress,
        started,
        ..
    }) = &app.work
    {
        let w = usize::from(area.width);
        let (verb, actions) = match mode {
            ScanMode::Initial => ("Scanning", "q quit"),
            ScanMode::Rescan if progress.is_cancelled() => ("Cancelling rescan", "q quit"),
            ScanMode::Rescan => ("Rescanning", "Esc cancel · q quit"),
            ScanMode::AfterDelete => ("Rechecking after delete error", "q quit"),
        };
        let mut lines = vec![
            title("Dusty", path, w, app.read_only, theme),
            Line::default(),
            format!(
                "  {} {verb}… {:.1}s",
                spinner(*started),
                started.elapsed().as_secs_f32()
            )
            .into(),
            format!(
                "  {} files · {} dirs · {}",
                count(progress.files.load(Relaxed)),
                count(progress.dirs.load(Relaxed)),
                size(progress.bytes.load(Relaxed))
            )
            .into(),
        ];
        let errors = progress.errors.load(Relaxed);
        if errors != 0 {
            lines.push(Line::styled(
                format!("  ⚠ {errors} unreadable"),
                theme.error,
            ));
        }
        let current = progress.current.lock().unwrap();
        lines.push(Line::styled(
            clip(&display(current.as_os_str()), w, true),
            theme.dim,
        ));
        drop(current);
        let top = progress.top.lock().unwrap();
        if !top.is_empty() {
            lines.push(Line::default());
            lines.push("  Largest so far".into());
            for (name, kind, bytes) in top.iter() {
                lines.push(
                    format!(
                        "    {:>10}  {}{}",
                        size(*bytes),
                        display(name),
                        suffix(*kind)
                    )
                    .into(),
                );
            }
        }
        f.render_widget(
            Paragraph::new(lines),
            Rect {
                height: area.height - 1,
                ..area
            },
        );
        let footer = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        f.render_widget(Line::styled(format!("  {actions}"), theme.dim), footer);
    } else if let Some(b) = &app.browser {
        if let Some(finder) = &app.finder {
            find_files(f, app, b, finder, theme);
        } else {
            browse(f, app, b, theme);
            if let Some(c) = &app.confirm {
                confirmation(f, app, b, c, theme);
            }
        }
    } else if let Some(s) = &app.status {
        f.render_widget(
            Paragraph::new(vec![
                Line::styled(printable(&s.message), theme.error),
                "r retry · q quit".into(),
            ]),
            area,
        );
    }
    if app.help {
        let mut lines = vec![
            Line::styled("Navigate", theme.accent),
            "↑/k  ↓/j     Move selection".into(),
            "↵/l  ←/h     Open / parent".into(),
            "PgUp/PgDn    Page (also Ctrl+B/F)".into(),
            "g/G          First / last".into(),
            "~            Scan root".into(),
            "Mouse wheel   Scroll".into(),
            Line::default(),
            Line::styled("Explore", theme.accent),
            "/            Find files by size and path".into(),
            "s/n          Sort by size / name, repeat to reverse".into(),
            "r            Rescan and compare totals (Esc cancels)".into(),
        ];
        if !app.read_only {
            lines.push(format!("d/D          {TRASH} / permanently delete").into());
        }
        lines.extend([
            "q/Ctrl+C     Quit".into(),
            Line::default(),
            Line::styled("Press any key to close", theme.dim),
        ]);
        modal(f, "Keyboard shortcuts", lines, theme);
    }
}

fn title(
    label: &str,
    path: &std::path::Path,
    width: usize,
    read_only: bool,
    theme: &Theme,
) -> Line<'static> {
    let badge = format!(" {label} ");
    let mode = if read_only { "  Read-only" } else { "" };
    let budget = width.saturating_sub(badge.width() + mode.width() + 2);
    Line::from(vec![
        Span::styled(badge, theme.title),
        Span::raw("  "),
        Span::raw(clip(&display(path.as_os_str()), budget, true)),
        Span::styled(mode, theme.accent),
    ])
}

struct Columns {
    // Name, items, size, share of parent, size relative to largest.
    widths: [usize; 5],
}

impl Columns {
    fn browse(w: usize) -> Self {
        let items = if w >= 74 { 8 } else { 0 };
        let size = if w >= 18 { 10 } else { 0 };
        let share = if w >= 44 { 7 } else { 0 };
        let bar = if w >= 64 {
            w.saturating_sub(66).clamp(8, 22) + 2
        } else {
            0
        };
        Self::new(w, items, size, share, bar)
    }

    fn new(w: usize, items: usize, size: usize, share: usize, bar: usize) -> Self {
        let fixed = [items, size, share, bar]
            .into_iter()
            .filter(|&c| c > 0)
            .map(|c| 2 + c)
            .sum::<usize>();
        Self {
            widths: [w.saturating_sub(2 + fixed), items, size, share, bar],
        }
    }

    fn row(
        &self,
        selected: bool,
        fields: [Span<'_>; 5],
        tail: bool,
        theme: &Theme,
    ) -> Line<'static> {
        let selection = if selected {
            theme.selected
        } else {
            Style::default()
        };
        let mut spans = vec![Span::styled(if selected { "▸ " } else { "  " }, selection)];
        for (i, (field, &width)) in fields.into_iter().zip(&self.widths).enumerate() {
            if width == 0 {
                continue;
            }
            if i != 0 {
                spans.push(Span::styled("  ", selection));
            }
            let text = clip(&field.content, width, i == 0 && tail);
            let padding = " ".repeat(width - text.width());
            let cell = if i == 0 {
                text + &padding
            } else {
                padding + &text
            };
            spans.push(Span::styled(cell, field.style.patch(selection)));
        }
        Line::from(spans)
    }

    fn headings(&self, names: [&str; 5], theme: &Theme) -> Line<'static> {
        self.row(
            false,
            names.map(|s| Span::styled(s, theme.dim)),
            false,
            theme,
        )
    }
}

fn action_bar(w: usize, read_only: bool) -> &'static str {
    match (w, read_only) {
        (81.., false) => {
            " ↑↓ move   ↵ open   / find   d trash   D delete   s/n sort   r rescan   ? help"
        }
        (67.., false) => " ↑↓ move   ↵ open   / find   d trash   r rescan   ? help   q quit",
        (68.., true) => " ↑↓ move   ↵ open   / find   s/n sort   r rescan   ? help   q quit",
        (35.., _) => " ↵ open   / find   ? help   q quit",
        _ => " / find   ? help",
    }
}

fn coverage(n: &Node) -> String {
    let mut notes = Vec::new();
    if n.skipped() > 0 {
        notes.push(format!("{} excluded", count(n.skipped())));
    }
    if n.errors > 0 {
        notes.push(format!("{} unreadable", count(n.errors)));
    }
    notes.join(" · ")
}

fn browse(f: &mut Frame, app: &App, b: &Browser, theme: &Theme) {
    let area = f.area();
    let w = usize::from(area.width);
    let node = b.current();
    let children = node.children();
    let path = app.root_path.join(b.relative_path());
    let cols = Columns::browse(w);
    let total = if node.incomplete() {
        "Scanned"
    } else {
        "Total"
    };
    let mut stats = vec![
        Span::raw(format!(" {total} ")),
        Span::styled(size(node.size), theme.size),
        Span::raw(format!(" · {} items", count(node.items()))),
    ];
    if node.incomplete() {
        stats.push(Span::styled(format!(" · {}", coverage(node)), theme.accent));
    }
    let (name_head, size_head) = match b.order {
        crate::tree::Sort::Largest => ("Name", "Size ↓"),
        crate::tree::Sort::Smallest => ("Name", "Size ↑"),
        crate::tree::Sort::NameAsc => ("Name ↑", "Size"),
        crate::tree::Sort::NameDesc => ("Name ↓", "Size"),
    };
    let mut lines = vec![
        title("Dusty", &path, w, app.read_only, theme),
        Line::from(stats),
        Line::default(),
        cols.headings(
            [name_head, "Items", size_head, "% dir", "vs largest"],
            theme,
        ),
    ];
    if children.is_empty() {
        lines.push(Line::styled(
            if node.unreadable {
                "  Unreadable directory"
            } else if node.skipped() > 0 {
                "  All entries excluded by scan filters"
            } else {
                "  Empty directory"
            },
            theme.dim,
        ));
    }
    let largest = node.dir.as_ref().unwrap().largest;
    for (i, child) in children.iter().enumerate().skip(b.scroll).take(app.rows) {
        let selected = b.cursor == i;
        let style = if child.unreadable {
            theme.error
        } else {
            match child.kind {
                Kind::Directory => theme.dir,
                Kind::Link => theme.link,
                _ => Style::default(),
            }
        };
        let items = if child.kind == Kind::Directory {
            count(child.items())
        } else {
            String::new()
        };
        let pct = if node.size == 0 {
            0.0
        } else {
            child.size as f64 * 100.0 / node.size as f64
        };
        let usage = if cols.widths[4] > 2 {
            bar(child.size, largest, cols.widths[4] - 2)
        } else {
            String::new()
        };
        lines.push(cols.row(
            selected,
            [
                Span::styled(label(child), style),
                Span::styled(items, theme.dim),
                Span::styled(size(child.size), theme.size),
                Span::raw(format!("{pct:.1}%")),
                Span::styled(usage, theme.accent),
            ],
            false,
            theme,
        ));
    }
    lines.resize(5 + app.rows, Line::default());
    let position = format!(
        "  {}/{}",
        (b.cursor + 1).min(children.len()),
        children.len()
    );
    let selected_path = b
        .selected_path(&app.root_path)
        .map_or_else(String::new, |p| display(p.as_os_str()));
    lines.push(Line::from(vec![
        Span::styled(
            clip(&selected_path, w.saturating_sub(position.width()), true),
            theme.dim,
        ),
        Span::styled(position, theme.dim),
    ]));
    let footer = if let Some(Work::Delete { name, started, .. }) = &app.work {
        Line::styled(
            format!(" {} Deleting {}…", spinner(*started), printable(name)),
            theme.size,
        )
    } else if let Some(s) = &app.status {
        Line::styled(
            printable(&s.message),
            if s.failed { theme.error } else { theme.dir },
        )
    } else {
        Line::styled(action_bar(w, app.read_only), theme.dim)
    };
    lines.push(footer);
    f.render_widget(Paragraph::new(lines), area);
}

fn find_files(f: &mut Frame, app: &App, b: &Browser, finder: &Finder, theme: &Theme) {
    let area = f.area();
    let w = usize::from(area.width);
    let path = app.root_path.join(b.relative_path());
    let query = clip(&printable(&finder.query), w.saturating_sub(4), true);
    let input = if query.is_empty() {
        Span::styled("Type part of a name or path", theme.dim)
    } else {
        Span::raw(query.clone())
    };
    let shown = finder.results().len();
    let summary = if finder.pending() {
        "Searching…".into()
    } else if finder.matches > shown {
        format!(
            "Largest {} of {} {}",
            count(shown as u64),
            count(finder.matches as u64),
            if finder.query.is_empty() {
                "files"
            } else {
                "matches"
            }
        )
    } else if finder.query.is_empty() {
        format!(
            "{} {} by size",
            count(shown as u64),
            if shown == 1 { "file" } else { "files" }
        )
    } else {
        format!(
            "{} matching {}",
            count(shown as u64),
            if shown == 1 { "file" } else { "files" }
        )
    };
    let cols = Columns::new(w, 0, if w >= 18 { 10 } else { 0 }, 0, 0);
    let mut lines = vec![
        title("Find files", &path, w, app.read_only, theme),
        Line::from(vec![Span::styled(" / ", theme.accent), input]),
        Line::styled(format!(" {summary}"), theme.dim),
        cols.headings(["Path", "", "Size ↓", "", ""], theme),
    ];
    let mut selected_path = None;
    if !finder.pending() {
        for (i, (bytes, path)) in finder
            .results()
            .enumerate()
            .skip(finder.scroll)
            .take(app.rows)
        {
            let selected = i == finder.cursor;
            if selected {
                selected_path = Some(path);
            }
            lines.push(cols.row(
                selected,
                [
                    Span::raw(entry_name(path.as_os_str())),
                    Span::raw(""),
                    Span::styled(size(bytes), theme.size),
                    Span::raw(""),
                    Span::raw(""),
                ],
                true,
                theme,
            ));
        }
        if shown == 0 {
            lines.push(Line::styled(
                if finder.query.is_empty() {
                    "  No scanned files in this directory"
                } else {
                    "  No files match this search"
                },
                theme.dim,
            ));
        }
    }
    lines.resize(5 + app.rows, Line::default());
    let selected = selected_path.map_or_else(String::new, |p| display(path.join(p).as_os_str()));
    lines.push(Line::styled(clip(&selected, w, true), theme.dim));
    lines.push(Line::styled(
        if w >= 61 {
            " ↑↓ select   ↵ reveal in directory   Ctrl+U clear   Esc back"
        } else {
            " ↵ reveal   Esc back"
        },
        theme.dim,
    ));
    f.render_widget(Paragraph::new(lines), area);
    if area.height > 1 && w > 3 {
        f.set_cursor_position((3 + query.width() as u16, 1));
    }
}

fn confirmation(f: &mut Frame, app: &App, b: &Browser, c: &Confirm, theme: &Theme) {
    let n = b.selected().unwrap();
    let name = entry_name(&n.name);
    let kind = match n.kind {
        Kind::Directory => "directory",
        Kind::File => "file",
        Kind::Special => "special file",
        Kind::Link => "symlink",
    };
    let width = usize::from(f.area().width.min(76).saturating_sub(2));
    let mut lines = vec![
        clip(&format!("{kind}  {name}"), width, false).into(),
        Line::styled(
            clip(
                &display(b.selected_path(&app.root_path).unwrap().as_os_str()),
                width,
                true,
            ),
            theme.dim,
        ),
        Line::styled(
            if n.kind == Kind::Directory {
                format!("{} · {} items", size(n.size), count(n.items()))
            } else {
                size(n.size)
            },
            theme.size,
        ),
        Line::default(),
    ];
    if n.kind == Kind::Directory && n.incomplete() {
        lines.push(Line::styled(
            format!("Partial scan · {}", coverage(n)),
            theme.error,
        ));
        lines.push("This action includes the whole directory.".into());
    }
    if c.permanent {
        lines.push(Line::styled("This cannot be undone.", theme.error));
    }
    if let Some(input) = &c.typed {
        lines.push(format!("Type {name} and press Enter, or Esc to cancel").into());
        lines.push(clip(&format!("> {}█", printable(input)), width, true).into());
    } else {
        lines.push("y confirm · n/Esc cancel".into());
    }
    modal(
        f,
        &if c.permanent {
            "Delete permanently?".into()
        } else {
            format!("Move to {TRASH}?")
        },
        lines,
        theme,
    );
}

fn modal(f: &mut Frame, title: &str, mut lines: Vec<Line<'_>>, theme: &Theme) {
    let area = f.area();
    let width = (lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .max(title.width())
        + 4)
    .min(usize::from(area.width))
    .min(76) as u16;
    let footer = lines.pop().unwrap_or_default();
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme.accent)
        .title(title);
    let height = (3 + paragraph.line_count(width.saturating_sub(2).max(1)))
        .min(usize::from(area.height)) as u16;
    let bounds = Rect::new(
        (area.width - width) / 2,
        (area.height - height) / 2,
        width,
        height,
    );
    let mut body = block.inner(bounds);
    f.render_widget(Clear, bounds);
    f.render_widget(block, bounds);
    if !body.is_empty() {
        body.height -= 1;
        f.render_widget(paragraph, body);
        f.render_widget(footer, Rect::new(body.x, body.bottom(), body.width, 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn iec_units_and_grouped_counts() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1048570, "1.0 MiB"),
            (1 << 30, "1.0 GiB"),
            (1 << 40, "1.0 TiB"),
        ] {
            assert_eq!(size(bytes), expected);
        }
        assert_eq!(count(1234567), "1,234,567");
        assert_eq!(count(1000), "1,000");
        assert_eq!(count(0), "0");
    }
    #[test]
    fn fractional_bars_and_unicode_clipping() {
        assert_eq!(bar(100, 100, 10), "▕██████████▏");
        assert_eq!(bar(0, 100, 4), "▕    ▏");
        assert_eq!(bar(1, 1 << 40, 4), "▕▏   ▏");
        assert_eq!(clip("hello world", 8, false), "hello w…");
        assert_eq!(clip("very/long/path", 9, true), "…ong/path");
        assert_eq!(clip("界界界", 4, false), "界…");
        assert_eq!(clip("abc界", 2, true), "…");
        assert_eq!(clip("x", 0, false), "");
    }
}
