use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::fs::Metadata;

// Display and confirm the same spelling, including names a terminal cannot
// represent literally (control characters or non-Unicode filenames).
pub fn entry_name(name: &OsStr) -> Cow<'_, str> {
    match name.to_str() {
        Some(s) if !s.chars().any(char::is_control) => Cow::Borrowed(s),
        _ => Cow::Owned(format!("{name:?}")),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    File,
    Special,
    Directory,
    Link,
}

impl Kind {
    pub fn of(meta: &Metadata) -> Self {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                return Self::Link; // includes junctions and other reparse points
            }
        }
        if meta.is_symlink() {
            Self::Link
        } else if meta.is_dir() {
            Self::Directory
        } else if meta.is_file() {
            Self::File
        } else {
            Self::Special
        }
    }
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum Sort {
    #[default]
    Largest,
    Smallest,
    NameAsc,
    NameDesc,
}

#[derive(Debug, Default)]
pub struct Directory {
    pub children: Vec<Node>,
    pub items: u64,
    pub largest: u64,
    pub skipped_here: u64,
    skipped: u64,
    cursor: usize,
    sorted: Option<Sort>,
}

#[derive(Debug)]
pub struct Node {
    pub name: OsString,
    pub size: u64,
    pub kind: Kind,
    pub unreadable: bool,
    pub errors: u64,
    // Only directories pay for the child list and browsing state.
    pub dir: Option<Box<Directory>>,
}

impl Node {
    pub fn new(name: OsString, kind: Kind) -> Self {
        Self {
            name,
            kind,
            size: 0,
            unreadable: false,
            errors: 0,
            dir: (kind == Kind::Directory).then(Box::default),
        }
    }

    pub fn children(&self) -> &[Node] {
        self.dir.as_ref().map_or(&[], |d| d.children.as_slice())
    }

    pub fn items(&self) -> u64 {
        self.dir.as_ref().map_or(0, |d| d.items)
    }

    pub fn skipped(&self) -> u64 {
        self.dir.as_ref().map_or(0, |d| d.skipped)
    }

    pub fn incomplete(&self) -> bool {
        self.errors != 0 || self.skipped() != 0
    }

    pub fn recalculate(&mut self) {
        let Some(d) = self.dir.as_mut() else { return };
        self.size = 0;
        self.errors = u64::from(self.unreadable);
        d.items = 0;
        d.skipped = d.skipped_here;
        d.largest = 0;
        d.sorted = None;
        for child in &d.children {
            self.size += child.size;
            self.errors += child.errors;
            d.items += 1 + child.items();
            d.skipped += child.skipped();
            d.largest = d.largest.max(child.size);
        }
    }

    fn sort(&mut self, order: Sort) {
        let d = self.dir.as_mut().unwrap();
        if d.sorted == Some(order) {
            return;
        }
        match order {
            Sort::Largest | Sort::Smallest => d.children.sort_by(|a, b| {
                let size_cmp = if order == Sort::Largest {
                    b.size.cmp(&a.size)
                } else {
                    a.size.cmp(&b.size)
                };
                size_cmp.then_with(|| a.name.cmp(&b.name))
            }),
            Sort::NameAsc => d
                .children
                .sort_by_cached_key(|n| n.name.to_string_lossy().to_lowercase()),
            Sort::NameDesc => d
                .children
                .sort_by_cached_key(|n| std::cmp::Reverse(n.name.to_string_lossy().to_lowercase())),
        }
        d.sorted = Some(order);
    }
}

// Indices stay valid while browsing a subtree. Ancestors are re-sorted
// only after popping their child index from the trail.
pub struct Browser {
    pub root: Node,
    trail: Vec<usize>,
    pub cursor: usize,
    pub scroll: usize,
    pub order: Sort,
}

impl Browser {
    pub fn new(mut root: Node) -> Self {
        root.sort(Sort::Largest);
        Self {
            root,
            trail: Vec::new(),
            cursor: 0,
            scroll: 0,
            order: Sort::Largest,
        }
    }

    pub fn current(&self) -> &Node {
        self.trail
            .iter()
            .fold(&self.root, |node, &i| &node.children()[i])
    }

    fn current_mut(&mut self) -> &mut Node {
        self.trail.iter().fold(&mut self.root, |node, &i| {
            &mut node.dir.as_mut().unwrap().children[i]
        })
    }

    pub fn selected(&self) -> Option<&Node> {
        self.current().children().get(self.cursor)
    }

    pub fn relative_path(&self) -> PathBuf {
        let mut path = PathBuf::new();
        let mut node = &self.root;
        for &i in &self.trail {
            node = &node.children()[i];
            path.push(&node.name);
        }
        path
    }

    fn locate(&mut self, name: Option<&OsStr>) {
        self.cursor = self
            .current()
            .children()
            .iter()
            .position(|n| Some(&*n.name) == name)
            .unwrap_or(0);
    }

    pub fn sort(&mut self, order: Sort) {
        let selected = self.selected().map(|n| n.name.clone());
        self.order = order;
        self.current_mut().sort(order);
        self.locate(selected.as_deref());
    }

    fn remember_cursor(&mut self) {
        self.current_mut().dir.as_mut().unwrap().cursor = self.cursor;
    }

    pub fn enter(&mut self) {
        if self.selected().is_none_or(|n| n.kind != Kind::Directory) {
            return;
        }
        self.remember_cursor();
        self.trail.push(self.cursor);
        self.restore_cursor();
    }

    fn restore_cursor(&mut self) {
        let order = self.order;
        self.current_mut().sort(order);
        self.cursor = self.current().dir.as_ref().unwrap().cursor;
        self.scroll = 0;
    }

    pub fn parent(&mut self) {
        if self.trail.is_empty() {
            return;
        }
        self.remember_cursor();
        let index = self.trail.pop().unwrap();
        let name = self.current().children()[index].name.clone();
        self.restore_cursor();
        self.locate(Some(&name));
    }

    pub fn home(&mut self) {
        if !self.trail.is_empty() {
            self.remember_cursor();
            self.trail.clear();
            self.restore_cursor();
        }
    }

    fn refresh_totals(&mut self) {
        fn visit(node: &mut Node, trail: &[usize]) {
            if let Some((&i, rest)) = trail.split_first() {
                visit(&mut node.dir.as_mut().unwrap().children[i], rest);
            }
            node.recalculate();
        }
        visit(&mut self.root, &self.trail);
        let order = self.order;
        self.current_mut().sort(order);
    }

    pub fn replace_current(&mut self, fresh: Node) {
        let selected = self.selected().map(|n| n.name.clone());
        *self.current_mut() = fresh;
        self.refresh_totals();
        self.locate(selected.as_deref());
        self.scroll = 0;
    }

    pub fn remove_selected(&mut self) {
        let i = self.cursor;
        self.current_mut().dir.as_mut().unwrap().children.remove(i);
        self.refresh_totals();
        self.cursor = i.min(self.current().children().len().saturating_sub(1));
    }

    pub fn clamp(&mut self, rows: usize) {
        let rows = rows.max(1);
        let count = self.current().children().len();
        self.cursor = self.cursor.min(count.saturating_sub(1));
        let margin = if rows >= 8 { 3 } else { 0 };
        self.scroll = self
            .scroll
            .min(self.cursor.saturating_sub(margin))
            .max((self.cursor + margin + 1).saturating_sub(rows))
            .min(count.saturating_sub(rows));
    }

    // Finder paths consist of names from this subtree. Look each one up after
    // entering its parent, since entering can change that directory's sort order.
    pub fn reveal(&mut self, relative: &Path) {
        let mut names = relative.iter().peekable();
        while let Some(name) = names.next() {
            let Some(index) = self
                .current()
                .children()
                .iter()
                .position(|n| n.name == name)
            else {
                return;
            };
            self.cursor = index;
            if names.peek().is_some() {
                self.enter();
            }
        }
    }

    pub fn selected_path(&self, root: &Path) -> Option<PathBuf> {
        self.selected()
            .map(|n| root.join(self.relative_path()).join(&n.name))
    }
}
