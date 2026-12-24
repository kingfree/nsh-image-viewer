// SPDX-License-Identifier: GPL-3.0-only
//! Path-keyed arena for directory tree nodes.
//!
//! Adapted from upstream `src/app/directory_tree/node_store.rs`: same arena layout (stable ids
//! until `retain`, path -> index map, node cap) with the model's `TreeNode` payload.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One directory-tree node. Keys in the arena are shell namespace paths; `fs_path` is the
/// on-disk / UNC browse path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeNode {
    pub(crate) display_name: String,
    pub(crate) fs_path: PathBuf,
    pub(crate) expanded: bool,
    pub(crate) loading: bool,
    pub(crate) children_loaded: bool,
    /// Child namespace keys, kept in the active sort order.
    pub(crate) children: Vec<PathBuf>,
    pub(crate) error: Option<String>,
    /// Last scheduled scan id; 0 when no scan is pending. Results must match to apply.
    pub(crate) request_id: u64,
    /// Whether the last completed scan found supported image files directly in this folder.
    pub(crate) contains_images: bool,
    pub(crate) modified_unix: Option<i64>,
    pub(crate) size_bytes: u64,
    pub(crate) hidden: bool,
}

impl TreeNode {
    /// A node with no scan state yet (expandable; children unknown).
    pub(crate) fn pending(display_name: impl Into<String>, fs_path: PathBuf) -> Self {
        Self {
            display_name: display_name.into(),
            fs_path,
            expanded: false,
            loading: false,
            children_loaded: false,
            children: Vec::new(),
            error: None,
            request_id: 0,
            contains_images: false,
            modified_unix: None,
            size_bytes: 0,
            hidden: false,
        }
    }

    /// A folder discovered by a worker scan (carries entry metadata).
    pub(crate) fn scanned(
        display_name: impl Into<String>,
        fs_path: PathBuf,
        modified_unix: Option<i64>,
        size_bytes: u64,
        hidden: bool,
    ) -> Self {
        let mut node = Self::pending(display_name, fs_path);
        node.modified_unix = modified_unix;
        node.size_bytes = size_bytes;
        node.hidden = hidden;
        node
    }

    /// A curated node (Places root/sentinel) whose children list is supplied by Places.
    pub(crate) fn curated(
        display_name: impl Into<String>,
        fs_path: PathBuf,
        children_loaded: bool,
        children: Vec<PathBuf>,
    ) -> Self {
        let mut node = Self::pending(display_name, fs_path);
        node.children_loaded = children_loaded;
        node.children = children;
        node
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsertNodeError {
    CapReached,
    IdOverflow,
}

pub(crate) struct DirectoryTreeNodeArena {
    entries: Vec<TreeNode>,
    path_index: HashMap<PathBuf, u32>,
}

impl Default for DirectoryTreeNodeArena {
    fn default() -> Self {
        Self::new()
    }
}

impl DirectoryTreeNodeArena {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            path_index: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn contains_key(&self, path: &Path) -> bool {
        self.path_index.contains_key(path)
    }

    pub(crate) fn get(&self, path: &Path) -> Option<&TreeNode> {
        self.path_index
            .get(path)
            .map(|&id| &self.entries[id as usize])
    }

    pub(crate) fn get_mut(&mut self, path: &Path) -> Option<&mut TreeNode> {
        self.path_index
            .get(path)
            .map(|&id| &mut self.entries[id as usize])
    }

    pub(crate) fn or_insert_with<F: FnOnce() -> TreeNode>(
        &mut self,
        path: PathBuf,
        max_nodes: usize,
        f: F,
    ) -> Result<&mut TreeNode, InsertNodeError> {
        if let Some(&id) = self.path_index.get(&path) {
            return Ok(&mut self.entries[id as usize]);
        }
        if self.entries.len() >= max_nodes {
            return Err(InsertNodeError::CapReached);
        }
        let id = u32::try_from(self.entries.len()).map_err(|_| InsertNodeError::IdOverflow)?;
        self.entries.push(f());
        self.path_index.insert(path, id);
        Ok(&mut self.entries[id as usize])
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&PathBuf, &TreeNode)> {
        self.path_index
            .iter()
            .map(|(path, &id)| (path, &self.entries[id as usize]))
    }

    /// Drop every node for which `keep` returns false (swap-remove; ids of surviving nodes may
    /// change, which is why nodes are only referenced by path).
    pub(crate) fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&PathBuf) -> bool,
    {
        let to_remove: Vec<PathBuf> = self
            .path_index
            .keys()
            .filter(|path| !keep(path))
            .cloned()
            .collect();
        for path in to_remove {
            self.remove_at_path(&path);
        }
    }

    fn remove_at_path(&mut self, path: &PathBuf) {
        let Some(id) = self.path_index.remove(path) else {
            return;
        };
        let Some(last_id) = self.entries.len().checked_sub(1).map(|n| n as u32) else {
            return;
        };
        if id != last_id {
            if let Some(moved_path) = self
                .path_index
                .iter()
                .find_map(|(p, &idx)| (idx == last_id).then(|| p.clone()))
            {
                self.path_index.insert(moved_path, id);
            }
            self.entries.swap(id as usize, last_id as usize);
        }
        self.entries.pop();
    }
}
