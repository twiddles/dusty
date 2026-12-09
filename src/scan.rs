use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use crate::filter::Excludes;
use crate::fs::{Dir, DirEntry, Metadata};
#[cfg(unix)]
use cap_fs_ext::DirExt;
use rayon::prelude::*;

use crate::tree::{Kind, Node};

pub struct Options {
    pub threads: usize,
    pub no_hidden: bool,
    pub excludes: Excludes,
}

pub fn threads(requested: i64) -> usize {
    if requested <= 0 {
        (std::thread::available_parallelism().map_or(1, usize::from) * 4).clamp(4, 128)
    } else {
        requested.min(128) as usize
    }
}

#[derive(Default)]
pub struct Progress {
    cancelled: AtomicBool,
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    pub current: Mutex<PathBuf>,
    pub top: Mutex<Vec<(OsString, Kind, u64)>>,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    fn check_cancelled(&self) -> io::Result<()> {
        if self.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }

    fn completed(&self, node: &Node) {
        let mut top = self.top.lock().unwrap();
        let pos = top.partition_point(|item| item.2 >= node.size);
        if pos < 5 {
            top.insert(pos, (node.name.clone(), node.kind, node.size));
            top.truncate(5);
        }
    }
}

// Each component comes from a single directory entry in the scanned tree.
// Reopen it without following links, even when rescanning a stale selection.
pub fn open_directory(root: &Dir, relative: &Path) -> io::Result<Dir> {
    let mut dir = root.try_clone()?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other("invalid path within scan root"));
        };
        dir = dir.open_dir_nofollow(name).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "cannot open {} ({e}) — press r to rescan",
                    name.to_string_lossy()
                ),
            )
        })?;
    }
    Ok(dir)
}

#[cfg(unix)]
pub fn disk_size(meta: &Metadata) -> u64 {
    use cap_std::fs::MetadataExt;
    meta.blocks() * 512
}

#[cfg(windows)]
pub fn disk_size(meta: &Metadata) -> u64 {
    meta.len()
}

fn entry_info(entry: &DirEntry) -> io::Result<(Kind, u64)> {
    #[cfg(unix)]
    if entry.file_type()?.is_dir() {
        return Ok((Kind::Directory, 0));
    }
    let meta = entry.metadata()?; // lstat semantics, cached by directory enumeration on Windows
    Ok((Kind::of(&meta), disk_size(&meta)))
}

pub fn scan(
    dir: io::Result<Dir>,
    path: &Path,
    options: &Options,
    progress: &Progress,
) -> io::Result<Node> {
    progress.check_cancelled()?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(options.threads)
        .build()
        .map_err(io::Error::other)?;
    let name = path.file_name().unwrap_or(path.as_os_str()).to_owned();
    let (mut root, dir) = read_entries(name, dir, path, options, progress, true);
    progress.check_cancelled()?;
    if let Some(dir) = dir {
        pool.install(|| {
            root.dir
                .as_mut()
                .unwrap()
                .children
                .par_iter_mut()
                .filter(|child| child.kind == Kind::Directory)
                .try_for_each(|child| {
                    progress.check_cancelled()?;
                    let path = path.join(&child.name);
                    let dir = dir.open_dir_nofollow(&child.name);
                    *child = scan_subtree(child.name.clone(), dir, &path, options, progress)?;
                    progress.completed(child);
                    Ok::<(), io::Error>(())
                })
        })?;
    }
    root.recalculate();
    progress.check_cancelled()?;
    Ok(root)
}

// Directory reads enqueue their children and return. A worker never waits
// recursively for a descendant, including when the pool has just one thread.
struct Listing {
    node: Node,
    parent_slot: Option<(usize, usize)>,
}

fn scan_subtree(
    name: OsString,
    dir: io::Result<Dir>,
    path: &Path,
    options: &Options,
    progress: &Progress,
) -> io::Result<Node> {
    let listings = Mutex::new(Vec::new());
    let walk = Walk {
        listings: &listings,
        options,
        progress,
    };
    rayon::scope(|scope| walk.read(scope, name, dir, path, None));

    // A parent is inserted before any of its children are scheduled. Fold
    // completed directories into their parent slots from the leaves upward.
    let mut listings = listings.into_inner().unwrap();
    loop {
        progress.check_cancelled()?;
        let Listing {
            mut node,
            parent_slot,
        } = listings.pop().unwrap();
        node.recalculate();
        let Some((parent, slot)) = parent_slot else {
            return Ok(node);
        };
        listings[parent].node.dir.as_mut().unwrap().children[slot] = node;
    }
}

struct Walk<'a> {
    listings: &'a Mutex<Vec<Listing>>,
    options: &'a Options,
    progress: &'a Progress,
}

impl Walk<'_> {
    fn read<'s>(
        &'s self,
        scope: &rayon::Scope<'s>,
        name: OsString,
        dir: io::Result<Dir>,
        path: &Path,
        parent_slot: Option<(usize, usize)>,
    ) {
        let (node, dir) = read_entries(name, dir, path, self.options, self.progress, false);
        if self.progress.is_cancelled() {
            return;
        }
        let subdirs: Vec<_> = node
            .children()
            .iter()
            .enumerate()
            .filter(|(_, child)| child.kind == Kind::Directory)
            .map(|(i, child)| (i, child.name.clone()))
            .collect();
        let index = {
            let mut listings = self.listings.lock().unwrap();
            let index = listings.len();
            listings.push(Listing { node, parent_slot });
            index
        };
        if let Some(dir) = dir.filter(|_| !subdirs.is_empty()) {
            let dir = Arc::new(dir);
            for (slot, name) in subdirs {
                if self.progress.is_cancelled() {
                    break;
                }
                let parent = Arc::clone(&dir);
                let child_path = path.join(&name);
                scope.spawn(move |scope| {
                    if self.progress.is_cancelled() {
                        return;
                    }
                    let dir = parent.open_dir_nofollow(&name);
                    self.read(scope, name, dir, &child_path, Some((index, slot)));
                });
            }
        }
    }
}

fn read_entries(
    name: OsString,
    dir: io::Result<Dir>,
    path: &Path,
    options: &Options,
    progress: &Progress,
    top_level: bool,
) -> (Node, Option<Dir>) {
    let mut node = Node::new(name, Kind::Directory);
    *progress.current.lock().unwrap() = path.to_owned();
    let listing = dir.and_then(|dir| Ok((dir.entries()?, dir)));
    let Ok((entries, dir)) = listing else {
        node.unreadable = true;
        node.errors = 1;
        progress.errors.fetch_add(1, Relaxed);
        return (node, None);
    };
    progress.dirs.fetch_add(1, Relaxed);
    let directory = node.dir.as_mut().unwrap();
    for entry in entries {
        if progress.is_cancelled() {
            break;
        }
        let Ok(entry) = entry else {
            if !node.unreadable {
                progress.errors.fetch_add(1, Relaxed);
                node.unreadable = true;
            }
            continue;
        };
        let name = entry.file_name();
        if (options.no_hidden && name.as_encoded_bytes().starts_with(b"."))
            || options.excludes.matches(&name)
        {
            directory.skipped_here += 1;
            continue;
        }
        let child = match entry_info(&entry) {
            Ok((kind, size)) => {
                let mut child = Node::new(name, kind);
                if kind != Kind::Directory {
                    child.size = size;
                    progress.files.fetch_add(1, Relaxed);
                    progress.bytes.fetch_add(size, Relaxed);
                }
                child
            }
            Err(_) => {
                progress.errors.fetch_add(1, Relaxed);
                let mut child = Node::new(name, Kind::File);
                child.unreadable = true;
                child.errors = 1;
                child
            }
        };
        if top_level && child.kind != Kind::Directory {
            progress.completed(&child);
        }
        directory.children.push(child);
    }

    (node, Some(dir))
}
