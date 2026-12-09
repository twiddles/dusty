use std::io;
use std::path::PathBuf;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

use crate::fs::Dir;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};

use crate::{
    delete,
    finder::{Finder, SCREEN_LIMIT},
    scan::{self, Options, Progress},
    tree::{Browser, Node, Sort, entry_name},
    view::{count, rescan_summary, size},
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ScanMode {
    Initial,
    Rescan,
    AfterDelete,
}

pub enum Work {
    Scan {
        mode: ScanMode,
        path: PathBuf,
        progress: Arc<Progress>,
        started: Instant,
        result: Receiver<io::Result<Node>>,
    },
    Delete {
        name: String,
        permanent: bool,
        started: Instant,
        result: Receiver<io::Result<()>>,
    },
}

pub struct Confirm {
    pub permanent: bool,
    pub typed: Option<String>,
}

pub struct Status {
    pub message: String,
    pub failed: bool,
    until: Instant,
}

const STATUS_DURATION: Duration = Duration::from_secs(4);

pub struct App {
    pub root_path: PathBuf,
    root: Arc<Dir>,
    options: Arc<Options>,
    pub browser: Option<Browser>,
    pub work: Option<Work>,
    pub confirm: Option<Confirm>,
    pub finder: Option<Finder>,
    pub read_only: bool,
    pub help: bool,
    pub status: Option<Status>,
    pub rows: usize,
}

fn background<T: Send + 'static>(
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Receiver<io::Result<T>> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(job());
    });
    receive
}

fn finished<T>(result: &Receiver<io::Result<T>>) -> Option<io::Result<T>> {
    match result.try_recv() {
        Ok(value) => Some(value),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err(io::Error::other("background worker stopped"))),
    }
}

impl App {
    pub fn new(root_path: PathBuf, root: Dir, options: Options, read_only: bool) -> Self {
        let mut app = Self {
            root_path,
            root: Arc::new(root),
            options: Arc::new(options),
            browser: None,
            work: None,
            confirm: None,
            finder: None,
            read_only,
            help: false,
            status: None,
            rows: 17,
        };
        app.start_scan(ScanMode::Initial);
        app
    }

    fn start_scan(&mut self, mode: ScanMode) {
        let relative = self
            .browser
            .as_ref()
            .map(Browser::relative_path)
            .unwrap_or_default();
        let path = self.root_path.join(&relative);
        let root = Arc::clone(&self.root);
        let options = Arc::clone(&self.options);
        let progress = Arc::new(Progress::default());
        let report = Arc::clone(&progress);
        let scan_path = path.clone();
        let result = background(move || {
            let dir = scan::open_directory(&root, &relative);
            scan::scan(dir, &scan_path, &options, &report)
        });
        self.work = Some(Work::Scan {
            mode,
            path,
            progress,
            started: Instant::now(),
            result,
        });
    }

    fn status(&mut self, message: String, failed: bool) {
        self.status = Some(Status {
            message,
            failed,
            until: Instant::now() + STATUS_DURATION,
        });
    }

    // A job owns its result channel. Only the active job can update the tree.
    pub fn poll(&mut self) {
        if let (Some(finder), Some(browser)) = (&mut self.finder, &self.browser) {
            finder.advance(browser.current());
        }
        if self.browser.is_some()
            && self.work.is_none()
            && self
                .status
                .as_ref()
                .is_some_and(|s| Instant::now() >= s.until)
        {
            self.status = None;
        }
        match &self.work {
            Some(Work::Scan {
                mode,
                progress,
                result,
                ..
            }) => {
                let Some(done) = finished(result) else { return };
                let mode = *mode;
                let cancelled = progress.is_cancelled();
                self.work = None;
                // Esc can arrive after the worker sends a result but before we display it.
                if cancelled {
                    self.status("Rescan cancelled".into(), false);
                    return;
                }
                match done {
                    Ok(tree) => {
                        if let Some(b) = &mut self.browser {
                            let unreadable = tree.unreadable;
                            let summary = (mode == ScanMode::Rescan)
                                .then(|| rescan_summary(b.current(), &tree));
                            b.replace_current(tree);
                            if let Some(message) = summary {
                                self.status(message, unreadable);
                            } else if let Some(status) = &mut self.status {
                                // Show the delete error for a full interval after recovery.
                                status.until = Instant::now() + STATUS_DURATION;
                            }
                        } else {
                            self.browser = Some(Browser::new(tree));
                            self.status = None;
                        }
                    }
                    Err(e) => {
                        let message = match (mode, &self.status) {
                            (ScanMode::AfterDelete, Some(status)) => {
                                format!("{} · rescan failed: {e}", status.message)
                            }
                            _ => format!("Scan failed: {e}"),
                        };
                        self.status(message, true);
                    }
                }
            }
            Some(Work::Delete {
                result, permanent, ..
            }) => {
                let Some(done) = finished(result) else { return };
                let permanent = *permanent;
                self.work = None;
                match done {
                    Ok(()) => {
                        let b = self.browser.as_mut().unwrap();
                        let n = b.selected().unwrap();
                        let action = if permanent {
                            "Deleted".to_owned()
                        } else {
                            format!("Moved to {}", delete::TRASH)
                        };
                        let measured = if n.incomplete() { "scanned " } else { "" };
                        let msg = format!(
                            "✓ {action}: {} — {measured}{} ({} items)",
                            entry_name(&n.name),
                            size(n.size),
                            count(1 + n.items())
                        );
                        b.remove_selected();
                        self.status(msg, false);
                    }
                    Err(e) => {
                        self.status(format!("Delete failed: {e}"), true);
                        if permanent || cfg!(windows) {
                            self.start_scan(ScanMode::AfterDelete);
                        }
                    }
                }
            }
            None => {}
        }
        self.clamp();
    }

    fn clamp(&mut self) {
        if let Some(finder) = &mut self.finder {
            finder.clamp_scroll(self.rows);
        }
        if let Some(b) = &mut self.browser {
            b.clamp(self.rows);
        }
    }

    pub fn resize(&mut self, height: u16) {
        self.rows = usize::from(height.saturating_sub(7).max(1));
        self.clamp();
    }

    pub fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Resize(_, h) => self.resize(h),
            Event::Key(key) if key.kind != KeyEventKind::Release => return self.key(key),
            Event::Paste(text) => {
                if let Some(finder) = &mut self.finder {
                    let mut query = finder.query.clone();
                    query.push_str(text.trim_end_matches(['\r', '\n']));
                    finder.set_query(query);
                } else if let Some(input) = self.confirm.as_mut().and_then(|c| c.typed.as_mut()) {
                    input.push_str(&text);
                }
            }
            Event::Mouse(mouse) if self.work.is_none() && self.confirm.is_none() && !self.help => {
                let delta = match mouse.kind {
                    MouseEventKind::ScrollUp => -3,
                    MouseEventKind::ScrollDown => 3,
                    _ => return false,
                };
                if let Some(finder) = &mut self.finder {
                    finder.move_by(delta);
                } else if let Some(b) = &mut self.browser {
                    b.cursor = b.cursor.saturating_add_signed(delta);
                }
                self.clamp();
            }
            _ => {}
        }
        false
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        use KeyCode::*;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let interrupt = ctrl && key.code == Char('c');
        if self.help {
            self.help = false;
            return false;
        }
        if self.confirm.is_some() {
            self.confirm_key(key, interrupt);
            return false;
        }
        if self.finder.is_some() {
            if interrupt {
                return true;
            }
            self.find_key(key);
            return false;
        }
        if interrupt || key.code == Char('q') {
            return true;
        }
        if let Some(work) = &self.work {
            if key.code == Esc
                && let Work::Scan {
                    mode: ScanMode::Rescan,
                    progress,
                    ..
                } = work
            {
                progress.cancel();
            }
            return false;
        }
        if key.code == Char('?') {
            self.help = true;
            return false;
        }
        if key.code == Char('r') {
            self.start_scan(if self.browser.is_some() {
                ScanMode::Rescan
            } else {
                ScanMode::Initial
            });
            return false;
        }

        let Some(b) = &mut self.browser else {
            return false;
        };
        if ctrl {
            match key.code {
                Char('b') => b.cursor = b.cursor.saturating_sub(self.rows),
                Char('f') => b.cursor = b.cursor.saturating_add(self.rows),
                Char('~') => b.home(),
                _ => return false,
            }
        } else {
            match key.code {
                Up | Char('k') => b.cursor = b.cursor.saturating_sub(1),
                Down | Char('j') => b.cursor = b.cursor.saturating_add(1),
                PageUp => b.cursor = b.cursor.saturating_sub(self.rows),
                PageDown => b.cursor = b.cursor.saturating_add(self.rows),
                Home | Char('g') => b.cursor = 0,
                End | Char('G') => b.cursor = b.current().children().len().saturating_sub(1),
                Enter | Right | Char('l') => b.enter(),
                Backspace | Left | Char('h') => b.parent(),
                Char('~') => b.home(),
                Char('s') => b.sort(if b.order == Sort::Largest {
                    Sort::Smallest
                } else {
                    Sort::Largest
                }),
                Char('n') => b.sort(if b.order == Sort::NameAsc {
                    Sort::NameDesc
                } else {
                    Sort::NameAsc
                }),
                Char('/') => self.finder = Some(Finder::new(SCREEN_LIMIT)),
                Char('d' | 'D') if self.read_only => {
                    self.status("Read-only mode · deletion disabled".into(), false)
                }
                Char('d' | 'D') => {
                    if let Some(n) = b.selected() {
                        let permanent = key.code == Char('D');
                        let typed = (permanent
                            && (n.size > 1 << 30 || n.items() > 5000 || n.incomplete()))
                        .then(String::new);
                        self.confirm = Some(Confirm { permanent, typed });
                    }
                }
                _ => {}
            }
        }
        self.clamp();
        false
    }

    fn find_key(&mut self, key: KeyEvent) {
        use KeyCode::*;
        let finder = self.finder.as_mut().unwrap();
        match key.code {
            Esc => self.finder = None,
            Enter if !finder.pending() => {
                if let Some((_, path)) = finder.results().nth(finder.cursor) {
                    self.browser.as_mut().unwrap().reveal(path);
                } else {
                    return;
                }
                self.finder = None;
            }
            Up => finder.move_by(-1),
            Down => finder.move_by(1),
            PageUp => finder.move_by(-(self.rows as isize)),
            PageDown => finder.move_by(self.rows as isize),
            Home => finder.move_by(isize::MIN),
            End => finder.move_by(isize::MAX),
            Backspace => {
                let prefix = finder
                    .query
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i);
                finder.set_query(finder.query[..prefix].to_owned());
            }
            Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                finder.set_query(String::new())
            }
            Char(ch)
                if !ch.is_control()
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let mut query = finder.query.clone();
                query.push(ch);
                finder.set_query(query);
            }
            _ => {}
        }
        self.clamp();
    }

    fn confirm_key(&mut self, key: KeyEvent, interrupt: bool) {
        use KeyCode::*;
        if interrupt || key.code == Esc {
            self.confirm = None;
            return;
        }
        let c = self.confirm.as_mut().unwrap();
        let b = self.browser.as_ref().unwrap();
        let n = b.selected().unwrap();
        if let Some(input) = &mut c.typed {
            match key.code {
                Enter if input.as_str() == entry_name(&n.name) => {}
                Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    input.push(ch);
                    return;
                }
                Backspace => {
                    input.pop();
                    return;
                }
                _ => return,
            }
        } else {
            match key.code {
                Char('y' | 'Y') => {}
                Char('n' | 'N' | 'q') => {
                    self.confirm = None;
                    return;
                }
                _ => return,
            }
        }
        let permanent = c.permanent;
        let root = Arc::clone(&self.root);
        let root_path = self.root_path.clone();
        let relative = b.relative_path().join(&n.name);
        let kind = n.kind;
        let name = n.name.to_string_lossy().into_owned();
        self.confirm = None;
        self.work = Some(Work::Delete {
            name,
            permanent,
            started: Instant::now(),
            result: background(move || {
                delete::delete(&root, &root_path, &relative, kind, permanent)
            }),
        });
    }
}
