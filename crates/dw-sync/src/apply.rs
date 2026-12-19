//! Safe atomic write-back for conflict-free Word edits (`sync --apply`)
//! and page/line number backfill for Response Letters (Phase 5).

use crate::merge::SafeWordEditPatch;
use crate::SyncError;
use dw_model::{ResponseLetterEntry, SyncResult, SyncTodoItem};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// Summary returned by [`apply_safe_patches_to_project`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ApplyPatchesOutcome {
    /// All safe patches were atomically written back to source Markdown files.
    Applied {
        applied_count: usize,
        modified_files: Vec<String>,
        skipped_patches: Vec<String>,
    },
    /// At least one three-way merge conflict exists; NO source files were modified.
    BlockedByConflicts {
        conflict_count: usize,
        message: String,
    },
    /// Nothing needed updating.
    NoChanges,
}

/// Atomically applies ONLY conflict-free Word-only edits back into source `.md` files.
///
/// Safety guarantees:
/// - If `sync_result.conflicts` is non-empty, immediately returns `BlockedByConflicts` without touching disk.
/// - Validates every target path stays inside `project_dir` (no absolute path, `..`, or symlink escape).
/// - Uses exact single-line / block text matching near `patch.span.line`, skipping any ambiguous patch cleanly.
/// - Writes modified files via temp-file + `flush` + `sync_all` + `rename`.
pub fn apply_safe_patches_to_project(
    project_dir: &Path,
    sync_result: &SyncResult,
    patches: &[SafeWordEditPatch],
) -> Result<ApplyPatchesOutcome, SyncError> {
    if !sync_result.conflicts.is_empty() {
        return Ok(ApplyPatchesOutcome::BlockedByConflicts {
            conflict_count: sync_result.conflicts.len(),
            message: format!(
                "检测到 {} 处三方合并冲突，已拦截自动写回（未修改任何源底稿文件）。请先人工裁决冲突。",
                sync_result.conflicts.len()
            ),
        });
    }
    if patches.is_empty() {
        return Ok(ApplyPatchesOutcome::NoChanges);
    }

    let root_canon = fs::canonicalize(project_dir)?;
    let mut by_file: BTreeMap<String, Vec<&SafeWordEditPatch>> = BTreeMap::new();
    for patch in patches {
        by_file
            .entry(patch.span.file.clone())
            .or_default()
            .push(patch);
    }

    let mut applied_count = 0usize;
    let mut modified_files = Vec::new();
    let mut skipped_patches = Vec::new();

    for (rel_file, mut file_patches) in by_file {
        let target_path = resolve_safe_project_file(project_dir, &root_canon, &rel_file)?;
        let raw = fs::read_to_string(&target_path)?;
        let has_bom = raw.starts_with('\u{FEFF}');
        let line_ending = if raw.contains("\r\n") { "\r\n" } else { "\n" };
        let body = dw_model::strip_utf8_bom(&raw);
        let mut content = body.replace("\r\n", "\n");
        let mut file_changed = false;

        // Sort descending by line so earlier edits do not shift later line hints.
        file_patches.sort_by_key(|a| std::cmp::Reverse(a.span.line));

        for patch in file_patches {
            let old_text = patch.source_text.replace("\r\n", "\n");
            let new_text = patch.word_text.replace("\r\n", "\n");
            if old_text.is_empty() || old_text == new_text {
                skipped_patches.push(patch.block_id.clone());
                continue;
            }
            if let Some(updated) =
                replace_block_near_line(&content, &old_text, &new_text, patch.span.line)
            {
                content = updated;
                file_changed = true;
                applied_count += 1;
            } else {
                skipped_patches.push(patch.block_id.clone());
            }
        }

        if file_changed {
            let mut final_bytes = String::new();
            if has_bom {
                final_bytes.push('\u{FEFF}');
            }
            if line_ending == "\r\n" {
                final_bytes.push_str(&content.replace('\n', "\r\n"));
            } else {
                final_bytes.push_str(&content);
            }
            write_atomic(&target_path, final_bytes.as_bytes())?;
            modified_files.push(rel_file);
        }
    }

    if applied_count == 0 {
        return Ok(ApplyPatchesOutcome::NoChanges);
    }
    Ok(ApplyPatchesOutcome::Applied {
        applied_count,
        modified_files,
        skipped_patches,
    })
}

fn replace_block_near_line(
    content: &str,
    old_text: &str,
    new_text: &str,
    hint_line: usize,
) -> Option<String> {
    let matches: Vec<usize> = content
        .match_indices(old_text)
        .map(|(idx, _)| idx)
        .collect();
    let chosen_byte = if matches.len() == 1 {
        matches[0]
    } else if matches.len() > 1 {
        // Pick the occurrence closest to hint_line.
        matches.into_iter().min_by_key(|&idx| {
            let line = content[..idx].bytes().filter(|&b| b == b'\n').count() + 1;
            line.abs_diff(hint_line)
        })?
    } else {
        // Fallback: replace the exact trimmed line if hint_line matches source_text.
        let mut lines: Vec<&str> = content.split('\n').collect();
        let line_idx = hint_line.checked_sub(1)?;
        let line = *lines.get(line_idx)?;
        if line.trim() == old_text.trim() {
            lines[line_idx] = new_text;
            return Some(lines.join("\n"));
        }
        return None;
    };

    let mut out = String::with_capacity(content.len() - old_text.len() + new_text.len());
    out.push_str(&content[..chosen_byte]);
    out.push_str(new_text);
    out.push_str(&content[chosen_byte + old_text.len()..]);
    Some(out)
}

fn resolve_safe_project_file(
    project_dir: &Path,
    root_canon: &Path,
    rel_file: &str,
) -> Result<PathBuf, SyncError> {
    let rel_path = Path::new(rel_file);
    if rel_path.is_absolute()
        || rel_file.starts_with('/')
        || rel_file.starts_with('\\')
        || rel_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(SyncError::UnsafeEntryPath(rel_file.to_string()));
    }
    let full = project_dir.join(rel_path);
    let canon = fs::canonicalize(&full)?;
    if !canon.starts_with(root_canon) {
        return Err(SyncError::UnsafeEntryPath(rel_file.to_string()));
    }
    Ok(canon)
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), SyncError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("source.md");
    let tmp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, target)?;
        Ok(())
    })();
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp);
        return Err(SyncError::Io(err));
    }
    Ok(())
}

/// Best-effort backfill of `page_number` and `line_number` onto sync TODOs and Response Letter entries
/// using per-page text snapshots captured by `docxwright inspect` (Word COM).
pub fn backfill_page_and_line_hints(
    todos: &mut [SyncTodoItem],
    response_letter: &mut [ResponseLetterEntry],
    page_texts: &[(u32, String)],
) {
    if page_texts.is_empty() {
        return;
    }

    let locate = |needle: &str| -> Option<(u32, u32)> {
        let clean = needle.trim();
        if clean.chars().count() < 2 {
            return None;
        }
        for (page_no, text) in page_texts {
            for (line_idx, line) in text.split('\n').enumerate() {
                if line.contains(clean) {
                    return Some((*page_no, (line_idx + 1) as u32));
                }
            }
            // Fallback: substring across normalized page text (line wraps inside Word).
            let compact_page: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            let compact_needle: String = clean.chars().filter(|c| !c.is_whitespace()).collect();
            if !compact_needle.is_empty() && compact_page.contains(&compact_needle) {
                return Some((*page_no, 1));
            }
        }
        None
    };

    for todo in todos.iter_mut() {
        if todo.page_number.is_some() {
            continue;
        }
        if let Some((page, line)) = locate(&todo.excerpt) {
            todo.page_number = Some(page);
            todo.line_number = todo.line_number.or(Some(line));
        }
    }

    for entry in response_letter.iter_mut() {
        if entry.page_number.is_some() {
            continue;
        }
        if let Some(todo) = todos.iter().find(|t| t.id == entry.item_id) {
            entry.page_number = todo.page_number;
            entry.line_number = entry.line_number.or(todo.line_number);
        }
    }
}
