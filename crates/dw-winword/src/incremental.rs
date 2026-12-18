//! Cross-platform ADR-009 incremental page diff calculator and fingerprint persistence.

use crate::error::WinWordError;
use dw_model::sync::{PageDiffResult, PageFingerprint, PageRange};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Computes a lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Returns the deterministic PNG output path for a 1-based page number (`page-0001.png`).
pub fn page_png_path(output_dir: &Path, page_number: u32) -> PathBuf {
    output_dir.join(format!("page-{page_number:04}.png"))
}

/// Returns `true` if `page_number` lies within any inclusive range in `ranges`.
pub fn is_page_in_ranges(page_number: u32, ranges: &[PageRange]) -> bool {
    ranges
        .iter()
        .any(|r| page_number >= r.start_page && page_number <= r.end_page)
}

/// Computes which pages must be re-rendered according to ADR-009.
///
/// Rules:
/// - `all_pages == true` forces a full render.
/// - Empty `previous_fingerprints` (first run) forces a full render.
/// - Total page count change or page-number set change forces a full render.
/// - Otherwise only pages whose `content_hash` differs are expanded by `neighbor_padding`
///   on both sides, clamped to the valid page span, and merged when overlapping or adjacent.
pub fn compute_page_diff(
    previous_fingerprints: &[PageFingerprint],
    current_fingerprints: &[PageFingerprint],
    all_pages: bool,
    neighbor_padding: u32,
) -> PageDiffResult {
    let prev_map: BTreeMap<u32, &str> = previous_fingerprints
        .iter()
        .map(|fp| (fp.page_number, fp.content_hash.as_str()))
        .collect();
    let curr_map: BTreeMap<u32, &str> = current_fingerprints
        .iter()
        .map(|fp| (fp.page_number, fp.content_hash.as_str()))
        .collect();

    let total_pages_before = (!prev_map.is_empty()).then_some(prev_map.len() as u32);
    let total_pages_after = curr_map.len() as u32;
    let all_current_ranges = contiguous_ranges(curr_map.keys().copied());

    if all_pages {
        return PageDiffResult {
            total_pages_before,
            total_pages_after,
            full_render_required: true,
            reason: "forced full render (--all-pages)".to_string(),
            ranges_to_render: all_current_ranges,
        };
    }

    if prev_map.is_empty() {
        return PageDiffResult {
            total_pages_before,
            total_pages_after,
            full_render_required: true,
            reason: "no previous page fingerprints baseline".to_string(),
            ranges_to_render: all_current_ranges,
        };
    }

    if prev_map.len() != curr_map.len() {
        return PageDiffResult {
            total_pages_before,
            total_pages_after,
            full_render_required: true,
            reason: format!(
                "total page count changed ({} -> {})",
                prev_map.len(),
                curr_map.len()
            ),
            ranges_to_render: all_current_ranges,
        };
    }

    if prev_map.keys().ne(curr_map.keys()) {
        return PageDiffResult {
            total_pages_before,
            total_pages_after,
            full_render_required: true,
            reason: "page numbering set changed".to_string(),
            ranges_to_render: all_current_ranges,
        };
    }

    let changed_pages: Vec<u32> = curr_map
        .iter()
        .filter_map(|(&page, &curr_hash)| {
            let prev_hash = prev_map.get(&page).copied().unwrap_or_default();
            (prev_hash != curr_hash).then_some(page)
        })
        .collect();

    if changed_pages.is_empty() {
        return PageDiffResult {
            total_pages_before,
            total_pages_after,
            full_render_required: false,
            reason: "no page content changes detected".to_string(),
            ranges_to_render: Vec::new(),
        };
    }

    let min_page = *curr_map.keys().next().unwrap_or(&1);
    let max_page = *curr_map.keys().next_back().unwrap_or(&total_pages_after);
    let ranges_to_render =
        expand_and_merge_ranges(&changed_pages, min_page, max_page, neighbor_padding);

    PageDiffResult {
        total_pages_before,
        total_pages_after,
        full_render_required: false,
        reason: format!(
            "{} changed page(s) expanded with neighbor_padding={neighbor_padding}",
            changed_pages.len()
        ),
        ranges_to_render,
    }
}

/// Expands each changed page by `neighbor_padding` within `[min_page, max_page]`
/// and merges overlapping or directly adjacent inclusive ranges.
pub fn expand_and_merge_ranges(
    changed_pages: &[u32],
    min_page: u32,
    max_page: u32,
    neighbor_padding: u32,
) -> Vec<PageRange> {
    if changed_pages.is_empty() || min_page > max_page {
        return Vec::new();
    }

    let mut raw: Vec<PageRange> = changed_pages
        .iter()
        .map(|&p| PageRange {
            start_page: p.saturating_sub(neighbor_padding).max(min_page),
            end_page: p.saturating_add(neighbor_padding).min(max_page),
        })
        .collect();
    raw.sort_by_key(|r| (r.start_page, r.end_page));

    let mut merged: Vec<PageRange> = Vec::with_capacity(raw.len());
    for range in raw {
        if let Some(last) = merged.last_mut() {
            if range.start_page <= last.end_page.saturating_add(1) {
                last.end_page = last.end_page.max(range.end_page);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

fn contiguous_ranges(sorted_pages: impl IntoIterator<Item = u32>) -> Vec<PageRange> {
    let mut ranges: Vec<PageRange> = Vec::new();
    for page in sorted_pages {
        if let Some(last) = ranges.last_mut() {
            if page <= last.end_page.saturating_add(1) {
                last.end_page = last.end_page.max(page);
                continue;
            }
        }
        ranges.push(PageRange {
            start_page: page,
            end_page: page,
        });
    }
    ranges
}

/// Loads persisted page fingerprints from JSON. Returns an empty `Vec` if the file does not exist.
pub fn load_page_fingerprints(path: &Path) -> Result<Vec<PageFingerprint>, WinWordError> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(WinWordError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    serde_json::from_slice(&bytes).map_err(|source| WinWordError::Json {
        path: path.to_path_buf(),
        source,
    })
}

/// Atomically writes page fingerprints to `path` as pretty-printed JSON.
pub fn save_page_fingerprints(
    path: &Path,
    fingerprints: &[PageFingerprint],
) -> Result<(), WinWordError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| WinWordError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
    }

    let json = serde_json::to_vec_pretty(fingerprints).map_err(|source| WinWordError::Json {
        path: path.to_path_buf(),
        source,
    })?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("page-fingerprints.json");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&json)?;
        file.write_all(b"\n")?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(WinWordError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fp(page_number: u32, text: &str) -> PageFingerprint {
        PageFingerprint {
            page_number,
            content_hash: sha256_hex(text.as_bytes()),
            block_ids: vec![format!("b{page_number}")],
        }
    }

    fn temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock ok")
            .as_nanos();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dw-winword-inc-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn first_run_requires_full_render() {
        let curr = vec![fp(1, "a"), fp(2, "b"), fp(3, "c")];
        let diff = compute_page_diff(&[], &curr, false, 1);

        assert!(diff.full_render_required);
        assert_eq!(diff.total_pages_before, None);
        assert_eq!(diff.total_pages_after, 3);
        assert_eq!(
            diff.ranges_to_render,
            vec![PageRange {
                start_page: 1,
                end_page: 3
            }]
        );
    }

    #[test]
    fn total_page_count_change_requires_full_render() {
        let prev = vec![fp(1, "a"), fp(2, "b")];
        let curr = vec![fp(1, "a"), fp(2, "b"), fp(3, "c")];
        let diff = compute_page_diff(&prev, &curr, false, 1);

        assert!(diff.full_render_required);
        assert_eq!(diff.total_pages_before, Some(2));
        assert_eq!(diff.total_pages_after, 3);
        assert!(diff.reason.contains("2 -> 3"));
        assert_eq!(
            diff.ranges_to_render,
            vec![PageRange {
                start_page: 1,
                end_page: 3
            }]
        );
    }

    #[test]
    fn all_pages_flag_forces_full_render_even_when_unchanged() {
        let prev = vec![fp(1, "a"), fp(2, "b"), fp(3, "c")];
        let diff = compute_page_diff(&prev, &prev, true, 1);

        assert!(diff.full_render_required);
        assert!(diff.reason.contains("--all-pages"));
        assert_eq!(
            diff.ranges_to_render,
            vec![PageRange {
                start_page: 1,
                end_page: 3
            }]
        );
    }

    #[test]
    fn single_and_nearby_changes_expand_and_merge_ranges() {
        let prev: Vec<PageFingerprint> = (1..=10).map(|p| fp(p, &format!("p{p}"))).collect();
        let mut curr = prev.clone();
        // Change page 2 and page 4 with padding 1 -> [1..=3] and [3..=5] merge into [1..=5].
        curr[1] = fp(2, "p2-mod");
        curr[3] = fp(4, "p4-mod");
        // Change page 9 with padding 1 -> [8..=10].
        curr[8] = fp(9, "p9-mod");

        let diff = compute_page_diff(&prev, &curr, false, 1);
        assert!(!diff.full_render_required);
        assert_eq!(diff.total_pages_before, Some(10));
        assert_eq!(diff.total_pages_after, 10);
        assert_eq!(
            diff.ranges_to_render,
            vec![
                PageRange {
                    start_page: 1,
                    end_page: 5
                },
                PageRange {
                    start_page: 8,
                    end_page: 10
                }
            ]
        );
    }

    #[test]
    fn adjacent_ranges_merge_cleanly() {
        let ranges = expand_and_merge_ranges(&[2, 5], 1, 8, 1);
        // [1..=3] and [4..=6] are directly adjacent -> [1..=6]
        assert_eq!(
            ranges,
            vec![PageRange {
                start_page: 1,
                end_page: 6
            }]
        );
    }

    #[test]
    fn unchanged_pages_produce_empty_render_ranges() {
        let prev = vec![fp(1, "a"), fp(2, "b"), fp(3, "c")];
        let diff = compute_page_diff(&prev, &prev, false, 1);

        assert!(!diff.full_render_required);
        assert!(diff.ranges_to_render.is_empty());
        assert_eq!(diff.total_pages_before, Some(3));
        assert_eq!(diff.total_pages_after, 3);
    }

    #[test]
    fn fingerprint_baseline_roundtrips_atomically() {
        let dir = temp_dir("persist");
        let path = dir.join("nested").join("page-fingerprints.json");

        // Missing baseline returns empty vec cleanly.
        assert!(load_page_fingerprints(&path)
            .expect("load missing")
            .is_empty());

        let first = vec![fp(1, "alpha"), fp(2, "beta")];
        save_page_fingerprints(&path, &first).expect("save first");
        assert_eq!(load_page_fingerprints(&path).expect("load first"), first);

        // Overwrite atomically with updated snapshot.
        let second = vec![fp(1, "alpha"), fp(2, "beta-v2"), fp(3, "gamma")];
        save_page_fingerprints(&path, &second).expect("save second");
        assert_eq!(load_page_fingerprints(&path).expect("load second"), second);

        // Corrupt JSON fails fast instead of silently returning empty.
        fs::write(&path, b"{not json").expect("corrupt baseline");
        assert!(matches!(
            load_page_fingerprints(&path),
            Err(WinWordError::Json { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
