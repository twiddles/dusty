use std::{
    cmp::Reverse,
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use crate::tree::{Kind, Node, entry_name};

pub const SCREEN_LIMIT: usize = 100;

// Both the interactive finder and the text report use the scanned tree. Keep
// only the best N paths, even for an empty query on a multi-million-file scan.
pub struct Finder {
    pub query: String,
    needle: String,
    limit: usize,
    pub matches: usize,
    pub cursor: usize,
    pub scroll: usize,
    best: BTreeSet<(Reverse<u64>, PathBuf)>,
    // Next child at each level, relative to the directory where Find opened.
    next: Vec<usize>,
    directory: PathBuf,
}

impl Finder {
    pub fn new(limit: usize) -> Self {
        Self {
            query: String::new(),
            needle: String::new(),
            limit,
            matches: 0,
            cursor: 0,
            scroll: 0,
            best: BTreeSet::new(),
            next: vec![0],
            directory: PathBuf::new(),
        }
    }

    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            let needle = query.to_lowercase();
            #[cfg(windows)]
            let needle = needle.replace('/', "\\");
            *self = Self {
                needle,
                query,
                ..Self::new(self.limit)
            };
        }
    }

    pub fn pending(&self) -> bool {
        !self.next.is_empty()
    }

    pub fn results(&self) -> impl ExactSizeIterator<Item = (u64, &Path)> {
        self.best
            .iter()
            .map(|(size, path)| (size.0, path.as_path()))
    }

    pub fn move_by(&mut self, delta: isize) {
        if !self.pending() {
            self.cursor = self
                .cursor
                .saturating_add_signed(delta)
                .min(self.best.len().saturating_sub(1));
        }
    }

    pub fn clamp_scroll(&mut self, rows: usize) {
        self.scroll = self
            .scroll
            .clamp((self.cursor + 1).saturating_sub(rows.max(1)), self.cursor)
            .min(self.best.len().saturating_sub(rows));
    }

    // Yield between batches so input can refine or cancel a large search.
    pub fn advance(&mut self, root: &Node) {
        if !self.pending() {
            return;
        }
        let mut ancestors = vec![root];
        for &next_child in &self.next[..self.next.len() - 1] {
            let parent = ancestors.last().unwrap();
            ancestors.push(&parent.children()[next_child - 1]);
        }
        for _ in 0..8192 {
            let Some(index) = self.next.last_mut() else {
                break;
            };
            let Some(node) = ancestors.last().unwrap().children().get(*index) else {
                self.next.pop();
                ancestors.pop();
                self.directory.pop();
                continue;
            };
            *index += 1;
            if node.kind == Kind::Directory {
                self.directory.push(&node.name);
                self.next.push(0);
                ancestors.push(node);
            } else if node.kind == Kind::File && !node.unreadable {
                self.directory.push(&node.name);
                self.consider(node.size);
                self.directory.pop();
            }
        }
    }

    fn consider(&mut self, bytes: u64) {
        if !self.needle.is_empty()
            && !entry_name(self.directory.as_os_str())
                .to_lowercase()
                .contains(&self.needle)
        {
            return;
        }
        self.matches += 1;
        let size = Reverse(bytes);
        if self.best.len() == self.limit {
            let (last_size, last_path) = self.best.last().unwrap();
            if (size, &self.directory) >= (*last_size, last_path) {
                return;
            }
            self.best.pop_last();
        }
        self.best.insert((size, self.directory.clone()));
    }
}
