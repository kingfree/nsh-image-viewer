// SPDX-License-Identifier: GPL-3.0-only
//! Explorer-style natural name ordering (shared by the browser list, the
//! folder tree, the scanner and the viewer's wheel navigation).
//!
//! Numbers compare numerically (`img2` < `img10`), ASCII letters ignore case,
//! and case / zero-padding ties fall back to a deterministic byte order.
//! Ported from VeloFiles (MIT) `compareNatural` via `siv-browser`.

use std::cmp::Ordering;
use std::path::Path;

/// Natural comparison of two display names.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut left = a.chars().peekable();
    let mut right = b.chars().peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) => {
                if l.is_ascii_digit() && r.is_ascii_digit() {
                    let mut lnum = String::new();
                    while let Some(c) = left.peek().copied().filter(char::is_ascii_digit) {
                        lnum.push(c);
                        left.next();
                    }
                    let mut rnum = String::new();
                    while let Some(c) = right.peek().copied().filter(char::is_ascii_digit) {
                        rnum.push(c);
                        right.next();
                    }
                    let ltrim = lnum.trim_start_matches('0');
                    let rtrim = rnum.trim_start_matches('0');
                    let ord = ltrim.len().cmp(&rtrim.len()).then_with(|| ltrim.cmp(rtrim));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    left.next();
                    right.next();
                    let ord = lower_char(l).cmp(&lower_char(r));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
            }
        }
    }
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

fn lower_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    lower.next().unwrap_or(c)
}

/// Compare two file paths the way the file browser lists them: by natural
/// file-name order, then by full path for deterministic ties.
pub fn compare_paths_by_name(a: &Path, b: &Path) -> Ordering {
    let an = a.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let bn = b.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    natural_cmp(&an, &bn).then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn natural_cmp_orders_numbers_numerically_and_ignores_case() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("file10", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("Alpha", "alpha"), Ordering::Less);
        assert_eq!(natural_cmp("img001", "img2"), Ordering::Less);
        assert_eq!(natural_cmp("img02", "img2"), Ordering::Less);
        assert_eq!(natural_cmp("a", "b"), Ordering::Less);
        assert_eq!(natural_cmp("b", "a10"), Ordering::Greater);
    }

    #[test]
    fn compare_paths_prefers_natural_file_name_over_raw_path() {
        let a = PathBuf::from(r"C:\pics\img2.jpg");
        let b = PathBuf::from(r"C:\pics\img10.jpg");
        assert_eq!(compare_paths_by_name(&a, &b), Ordering::Less);
        let c = PathBuf::from(r"C:\pics\IMG2.JPG");
        // Case-insensitive natural tie falls back to raw name, then path.
        assert!(compare_paths_by_name(&a, &c) != Ordering::Equal);
    }
}
