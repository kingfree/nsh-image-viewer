// SPDX-License-Identifier: GPL-3.0-only
//! Back / forward navigation history of the directory browser.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! the history stack in `src/store/actionsHistory.ts`.

use crate::path::same_path_key;

/// Maximum number of entries kept in the back/forward stack.
pub const HISTORY_CAP: usize = 128;

/// A browser-style back/forward history stack: pushing a new location truncates the
/// forward entries; `back` / `forward` move the cursor without pushing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavHistory {
    entries: Vec<String>,
    index: usize,
}

impl Default for NavHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl NavHistory {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: 0,
        }
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Index of the current entry (`0` when empty).
    pub fn index(&self) -> usize {
        self.index
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The current location, if any.
    pub fn current(&self) -> Option<&str> {
        self.entries.get(self.index).map(String::as_str)
    }

    /// Whether the current location equals `path` (path spelling normalized).
    pub fn is_current(&self, path: &str) -> bool {
        self.current().is_some_and(|current| key(current) == key(path))
    }

    /// Records a newly visited location. Visiting the current location is a no-op;
    /// visiting from a back/forward position drops the forward entries.
    pub fn push(&mut self, path: &str) {
        if path.trim().is_empty() || self.is_current(path) {
            return;
        }
        if self.entries.is_empty() {
            self.entries.push(path.to_string());
            self.index = 0;
            return;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(path.to_string());
        if self.entries.len() > HISTORY_CAP {
            let overflow = self.entries.len() - HISTORY_CAP;
            self.entries.drain(..overflow);
        }
        self.index = self.entries.len() - 1;
    }

    pub fn can_back(&self) -> bool {
        self.index > 0 && self.index < self.entries.len()
    }

    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    /// Moves back one step and returns the location to open.
    pub fn back(&mut self) -> Option<String> {
        if !self.can_back() {
            return None;
        }
        self.index -= 1;
        self.current().map(str::to_string)
    }

    /// Moves forward one step and returns the location to open.
    pub fn forward(&mut self) -> Option<String> {
        if !self.can_forward() {
            return None;
        }
        self.index += 1;
        self.current().map(str::to_string)
    }

    /// Drops the entry at `index` (e.g. a folder that no longer exists) and keeps the
    /// cursor on the nearest remaining entry, returning the new current location.
    pub fn remove_at(&mut self, index: usize) -> Option<String> {
        if index >= self.entries.len() {
            return self.current().map(str::to_string);
        }
        self.entries.remove(index);
        if self.entries.is_empty() {
            self.index = 0;
            return None;
        }
        if index < self.index {
            self.index -= 1;
        }
        if self.index >= self.entries.len() {
            self.index = self.entries.len() - 1;
        }
        self.current().map(str::to_string)
    }

    /// Moves the cursor to the entry matching `path` without pushing (used when a
    /// navigation request for a history entry completes). Returns whether it matched.
    pub fn seek_existing(&mut self, path: &str) -> bool {
        let target = key(path);
        if let Some(position) = self.entries.iter().position(|entry| key(entry) == target) {
            self.index = position;
            true
        } else {
            false
        }
    }
}

fn key(path: &str) -> String {
    same_path_key(std::path::Path::new(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_back_forward_and_truncate() {
        let mut history = NavHistory::new();
        assert_eq!(history.current(), None);
        assert!(!history.can_back() && !history.can_forward());

        history.push(r"C:\A");
        history.push(r"C:\B");
        history.push(r"C:\C");
        assert_eq!(history.current(), Some(r"C:\C"));
        assert!(history.can_back());
        assert!(!history.can_forward());

        // Duplicate of the current location (case / slash insensitive) is ignored.
        history.push(r"c:/c/");
        assert_eq!(history.entries().len(), 3);

        assert_eq!(history.back().as_deref(), Some(r"C:\B"));
        assert!(history.can_back() && history.can_forward());
        assert_eq!(history.back().as_deref(), Some(r"C:\A"));
        assert!(!history.can_back());
        assert_eq!(history.back(), None);

        assert_eq!(history.forward().as_deref(), Some(r"C:\B"));
        // A new push from the middle drops the forward entries.
        history.push(r"C:\D");
        assert_eq!(history.entries(), &[r"C:\A", r"C:\B", r"C:\D"]);
        assert_eq!(history.current(), Some(r"C:\D"));
        assert!(!history.can_forward());
    }

    #[test]
    fn first_push_after_empty_and_empty_paths() {
        let mut history = NavHistory::new();
        history.push("   ");
        assert!(history.is_empty());
        history.push(r"C:\A");
        assert_eq!(history.index(), 0);
        assert!(!history.can_back());
        assert!(history.is_current(r"c:/a"));
    }

    #[test]
    fn capacity_drops_oldest_entries() {
        let mut history = NavHistory::new();
        for i in 0..(HISTORY_CAP + 5) {
            history.push(&format!(r"C:\Folder{i}"));
        }
        assert_eq!(history.entries().len(), HISTORY_CAP);
        assert_eq!(history.current(), Some(format!(r"C:\Folder{}", HISTORY_CAP + 4).as_str()));
        assert_eq!(history.back().as_deref(), Some(format!(r"C:\Folder{}", HISTORY_CAP + 3).as_str()));
    }

    #[test]
    fn seek_existing_moves_cursor_without_pushing() {
        let mut history = NavHistory::new();
        history.push(r"C:\A");
        history.push(r"C:\B");
        history.push(r"C:\C");
        assert!(history.seek_existing(r"c:/a"));
        assert_eq!(history.index(), 0);
        assert!(history.can_forward());
        assert!(!history.seek_existing(r"D:\Missing"));
        assert_eq!(history.current(), Some(r"C:\A"));
    }

    #[test]
    fn remove_at_keeps_cursor_valid() {
        let mut history = NavHistory::new();
        history.push(r"C:\A");
        history.push(r"C:\B");
        history.push(r"C:\C");
        history.back(); // at B
        assert_eq!(history.remove_at(1).as_deref(), Some(r"C:\C"));
        assert_eq!(history.entries(), &[r"C:\A", r"C:\C"]);
        assert_eq!(history.current(), Some(r"C:\C"));
        assert_eq!(history.remove_at(0).as_deref(), Some(r"C:\C"));
        assert_eq!(history.remove_at(0), None);
        assert!(history.is_empty());
    }
}
