// SPDX-License-Identifier: GPL-3.0-only
//! Folder-tree keyboard navigation helpers.
//!
//! Adapted from upstream `src/app/directory_tree/keyboard_nav.rs`: the pure
//! `resolve_folder_tree_key` logic (egui key reading and command sending removed; the model
//! executes the returned outcome). Sibling lists follow the active sort order and skip
//! filtered-out (hidden / images-only) nodes.

use std::path::{Path, PathBuf};

use crate::TreeKey;
use crate::node_store::DirectoryTreeNodeArena;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NavOutcome {
    /// Select this namespace node (or toggle-expand if a Places sentinel).
    MoveTo(PathBuf),
    /// Ensure expanded + children scan; select first child now or after load.
    ExpandTowardFirstChild(PathBuf),
    /// Force-refresh children of this node; keep selection.
    RefreshChildren(PathBuf),
    Noop,
}

/// Immutable tree data needed to resolve a keyboard navigation request.
pub(crate) struct NavInput<'a> {
    pub(crate) nodes: &'a DirectoryTreeNodeArena,
    /// Top-level roots in display order.
    pub(crate) roots: &'a [PathBuf],
    /// Whether a node is currently displayed (filter applied).
    pub(crate) visible: &'a dyn Fn(&Path) -> bool,
}

pub(crate) fn resolve_tree_key(input: &NavInput<'_>, current: &Path, key: TreeKey) -> NavOutcome {
    if input.nodes.get(current).is_none() {
        return NavOutcome::Noop;
    }
    match key {
        TreeKey::Left => find_parent_namespace(input, current)
            .map(NavOutcome::MoveTo)
            .unwrap_or(NavOutcome::Noop),
        TreeKey::Right => {
            let Some(node) = input.nodes.get(current) else {
                return NavOutcome::Noop;
            };
            if node.expanded && node.children_loaded {
                match node
                    .children
                    .iter()
                    .find(|child| (input.visible)(child))
                {
                    Some(first) => NavOutcome::MoveTo(first.clone()),
                    None => NavOutcome::Noop,
                }
            } else {
                NavOutcome::ExpandTowardFirstChild(current.to_path_buf())
            }
        }
        TreeKey::Up => previous_sibling(input, current)
            .map(NavOutcome::MoveTo)
            .unwrap_or_else(|| {
                find_parent_namespace(input, current)
                    .map(NavOutcome::MoveTo)
                    .unwrap_or(NavOutcome::Noop)
            }),
        TreeKey::Down => {
            if let Some(next) = next_sibling(input, current) {
                NavOutcome::MoveTo(next)
            } else if let Some(parent) = find_parent_namespace(input, current) {
                next_sibling(input, &parent)
                    .map(NavOutcome::MoveTo)
                    .unwrap_or(NavOutcome::Noop)
            } else {
                NavOutcome::Noop
            }
        }
        TreeKey::Refresh => NavOutcome::RefreshChildren(current.to_path_buf()),
    }
}

fn find_parent_namespace(input: &NavInput<'_>, path: &Path) -> Option<PathBuf> {
    input.nodes.iter().find_map(|(parent, node)| {
        node.children
            .iter()
            .any(|child| child.as_os_str() == path.as_os_str())
            .then(|| parent.clone())
    })
}

fn sibling_list(input: &NavInput<'_>, path: &Path) -> Vec<PathBuf> {
    let visible = input.visible;
    if let Some(parent) = find_parent_namespace(input, path) {
        input
            .nodes
            .get(&parent)
            .map(|node| {
                node.children
                    .iter()
                    .filter(|child| visible(child))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    } else {
        input
            .roots
            .iter()
            .filter(|root| visible(root))
            .cloned()
            .collect()
    }
}

fn previous_sibling(input: &NavInput<'_>, path: &Path) -> Option<PathBuf> {
    let siblings = sibling_list(input, path);
    let idx = siblings
        .iter()
        .position(|sibling| sibling.as_os_str() == path.as_os_str())?;
    (idx > 0).then(|| siblings[idx - 1].clone())
}

fn next_sibling(input: &NavInput<'_>, path: &Path) -> Option<PathBuf> {
    let siblings = sibling_list(input, path);
    let idx = siblings
        .iter()
        .position(|sibling| sibling.as_os_str() == path.as_os_str())?;
    siblings.get(idx + 1).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_store::TreeNode;

    const MAX: usize = 64;

    fn insert(nodes: &mut DirectoryTreeNodeArena, path: &str, name: &str, fs: &str) {
        nodes
            .or_insert_with(PathBuf::from(path), MAX, || {
                TreeNode::pending(name, PathBuf::from(fs))
            })
            .expect("insert");
    }

    fn link(nodes: &mut DirectoryTreeNodeArena, parent: &str, child: &str) {
        let node = nodes.get_mut(Path::new(parent)).expect("parent");
        node.children.push(PathBuf::from(child));
        node.children_loaded = true;
        node.expanded = true;
    }

    fn resolve(
        nodes: &DirectoryTreeNodeArena,
        roots: &[PathBuf],
        current: &str,
        key: TreeKey,
    ) -> NavOutcome {
        let visible = |_: &Path| true;
        resolve_tree_key(
            &NavInput {
                nodes,
                roots,
                visible: &visible,
            },
            Path::new(current),
            key,
        )
    }

    #[test]
    fn left_moves_to_parent_or_noop_at_root() {
        let root = r"\\?\siv-tree/ThisPC";
        let child = r"\\?\siv-tree/Mount/C%3A%5C";
        let mut nodes = DirectoryTreeNodeArena::new();
        insert(&mut nodes, root, "This PC", "ThisPc");
        insert(&mut nodes, child, "C:", r"C:\");
        link(&mut nodes, root, child);
        let roots = vec![PathBuf::from(root)];

        assert_eq!(
            resolve(&nodes, &roots, child, TreeKey::Left),
            NavOutcome::MoveTo(PathBuf::from(root))
        );
        assert_eq!(resolve(&nodes, &roots, root, TreeKey::Left), NavOutcome::Noop);
    }

    #[test]
    fn right_selects_first_child_or_requests_expand() {
        let root = r"\\?\siv-tree/ThisPC";
        let drive = r"\\?\siv-tree/Mount/C%3A%5C";
        let folder = r"\\?\siv-tree/Mount/C%3A%5C/Photos";
        let mut nodes = DirectoryTreeNodeArena::new();
        insert(&mut nodes, root, "This PC", "ThisPc");
        insert(&mut nodes, drive, "C:", r"C:\");
        insert(&mut nodes, folder, "Photos", r"C:\Photos");
        link(&mut nodes, root, drive);
        let roots = vec![PathBuf::from(root)];

        // Collapsed drive: request expand toward first child.
        assert_eq!(
            resolve(&nodes, &roots, drive, TreeKey::Right),
            NavOutcome::ExpandTowardFirstChild(PathBuf::from(drive))
        );
        // Not loaded yet: still requests expand (model keeps pending selection).
        {
            let node = nodes.get_mut(Path::new(drive)).unwrap();
            node.expanded = true;
            node.children_loaded = false;
        }
        assert_eq!(
            resolve(&nodes, &roots, drive, TreeKey::Right),
            NavOutcome::ExpandTowardFirstChild(PathBuf::from(drive))
        );
        // Expanded + loaded: move to first child.
        link(&mut nodes, drive, folder);
        assert_eq!(
            resolve(&nodes, &roots, drive, TreeKey::Right),
            NavOutcome::MoveTo(PathBuf::from(folder))
        );
        // Loaded empty children: noop.
        {
            let node = nodes.get_mut(Path::new(drive)).unwrap();
            node.children.clear();
        }
        assert_eq!(resolve(&nodes, &roots, drive, TreeKey::Right), NavOutcome::Noop);
    }

    #[test]
    fn up_previous_sibling_else_parent() {
        let root = r"\\?\siv-tree/ThisPC";
        let a = r"\\?\siv-tree/Mount/C%3A%5C/a";
        let b = r"\\?\siv-tree/Mount/C%3A%5C/b";
        let mut nodes = DirectoryTreeNodeArena::new();
        insert(&mut nodes, root, "This PC", "ThisPc");
        insert(&mut nodes, a, "a", r"C:\a");
        insert(&mut nodes, b, "b", r"C:\b");
        link(&mut nodes, root, a);
        link(&mut nodes, root, b);
        let roots = vec![PathBuf::from(root)];

        assert_eq!(
            resolve(&nodes, &roots, b, TreeKey::Up),
            NavOutcome::MoveTo(PathBuf::from(a))
        );
        assert_eq!(
            resolve(&nodes, &roots, a, TreeKey::Up),
            NavOutcome::MoveTo(PathBuf::from(root))
        );
        assert_eq!(resolve(&nodes, &roots, root, TreeKey::Up), NavOutcome::Noop);
    }

    #[test]
    fn down_next_sibling_else_uncle() {
        let root = r"\\?\siv-tree/ThisPC";
        let parent = r"\\?\siv-tree/Mount/C%3A%5C";
        let uncle = r"\\?\siv-tree/Mount/D%3A%5C";
        let leaf = r"\\?\siv-tree/Mount/C%3A%5C/leaf";
        let mut nodes = DirectoryTreeNodeArena::new();
        insert(&mut nodes, root, "This PC", "ThisPc");
        insert(&mut nodes, parent, "C:", r"C:\");
        insert(&mut nodes, uncle, "D:", r"D:\");
        insert(&mut nodes, leaf, "leaf", r"C:\leaf");
        link(&mut nodes, root, parent);
        link(&mut nodes, root, uncle);
        link(&mut nodes, parent, leaf);
        let roots = vec![PathBuf::from(root)];

        assert_eq!(
            resolve(&nodes, &roots, leaf, TreeKey::Down),
            NavOutcome::MoveTo(PathBuf::from(uncle))
        );
        assert_eq!(
            resolve(&nodes, &roots, uncle, TreeKey::Down),
            NavOutcome::Noop
        );
    }

    #[test]
    fn f5_requests_refresh_children() {
        let current = r"\\?\siv-tree/Mount/C%3A%5C";
        let mut nodes = DirectoryTreeNodeArena::new();
        insert(&mut nodes, current, "C:", r"C:\");
        assert_eq!(
            resolve(&nodes, &[], current, TreeKey::Refresh),
            NavOutcome::RefreshChildren(PathBuf::from(current))
        );
    }

    #[test]
    fn top_level_up_down_moves_among_roots() {
        let this_pc = r"\\?\siv-tree/ThisPC";
        let network = r"\\?\siv-tree/Network";
        let mut nodes = DirectoryTreeNodeArena::new();
        insert(&mut nodes, this_pc, "This PC", "ThisPc");
        insert(&mut nodes, network, "Network", "Network");
        let roots = vec![PathBuf::from(this_pc), PathBuf::from(network)];

        assert_eq!(
            resolve(&nodes, &roots, this_pc, TreeKey::Down),
            NavOutcome::MoveTo(PathBuf::from(network))
        );
        assert_eq!(
            resolve(&nodes, &roots, network, TreeKey::Up),
            NavOutcome::MoveTo(PathBuf::from(this_pc))
        );
        assert_eq!(resolve(&nodes, &roots, this_pc, TreeKey::Up), NavOutcome::Noop);
        assert_eq!(resolve(&nodes, &roots, network, TreeKey::Down), NavOutcome::Noop);
    }

    #[test]
    fn unknown_path_resolves_to_noop() {
        let nodes = DirectoryTreeNodeArena::new();
        assert_eq!(
            resolve(&nodes, &[], r"\\?\siv-tree/missing", TreeKey::Left),
            NavOutcome::Noop
        );
        assert_eq!(
            resolve(&nodes, &[], r"\\?\siv-tree/missing", TreeKey::Refresh),
            NavOutcome::Noop
        );
    }

    #[test]
    fn filtered_siblings_are_skipped() {
        let root = r"\\?\siv-tree/ThisPC";
        let a = r"\\?\siv-tree/ThisPC/a";
        let hidden = r"\\?\siv-tree/ThisPC/hidden";
        let b = r"\\?\siv-tree/ThisPC/b";
        let mut nodes = DirectoryTreeNodeArena::new();
        insert(&mut nodes, root, "This PC", "ThisPc");
        insert(&mut nodes, a, "a", r"C:\a");
        insert(&mut nodes, hidden, "hidden", r"C:\hidden");
        insert(&mut nodes, b, "b", r"C:\b");
        link(&mut nodes, root, a);
        link(&mut nodes, root, hidden);
        link(&mut nodes, root, b);
        let visible = |p: &Path| p != Path::new(hidden);
        let outcome = resolve_tree_key(
            &NavInput {
                nodes: &nodes,
                roots: &[PathBuf::from(root)],
                visible: &visible,
            },
            Path::new(a),
            TreeKey::Down,
        );
        assert_eq!(outcome, NavOutcome::MoveTo(PathBuf::from(b)));
    }
}
