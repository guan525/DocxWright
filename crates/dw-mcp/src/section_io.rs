//! Section/node-scoped partial read and atomic edit helpers keeping long manuscripts out of AI context.

use dw_model::{Block, Document};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// Sliced view of a single heading section or targeted block returned by `dw_read_section`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SectionSlice {
    pub target: String,
    pub block_id: String,
    pub label: Option<String>,
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub content: String,
}

/// Result returned by `dw_edit_section`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SectionEditResult {
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub block_id: String,
}

/// Locates a target section or block by `#label`, `label`, or `block_id`.
/// For headings, the slice spans until the next heading of equal or higher level in the same file
/// (or end of file). For non-heading blocks, the slice spans until the next block start line.
pub fn locate_section(
    project_dir: &Path,
    doc: &Document,
    raw_target: &str,
) -> Result<SectionSlice, String> {
    let target = raw_target.trim().trim_start_matches('#');
    if target.is_empty() {
        return Err("target 不能为空（示例：`#sec:intro`、`sec:intro` 或 `blk-0001`）".to_string());
    }
    let all = doc.iter_all_blocks();
    let idx = all
        .iter()
        .position(|b| b.label.as_deref() == Some(target) || b.id == target)
        .ok_or_else(|| format!("未找到目标章节或块 `{raw_target}`"))?;
    let anchor = all[idx];
    let file_rel = anchor.span.file.clone();
    let full_path = resolve_safe_source_path(project_dir, &file_rel)?;
    let raw =
        fs::read_to_string(&full_path).map_err(|e| format!("无法读取源文件 `{file_rel}`: {e}"))?;
    let normalized = dw_model::strip_utf8_bom(&raw).replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let total_lines = lines.len().max(1);

    let start_line = anchor.span.line.clamp(1, total_lines);
    let end_line = compute_end_line(&all, idx, &file_rel, total_lines);
    let slice_text = lines[start_line - 1..end_line].join("\n");

    Ok(SectionSlice {
        target: raw_target.to_string(),
        block_id: anchor.id.clone(),
        label: anchor.label.clone(),
        file: file_rel,
        start_line,
        end_line,
        content: slice_text,
    })
}

/// Replaces the located section/block atomically inside its source Markdown file,
/// preserving BOM and CRLF/LF line endings.
pub fn replace_section(
    project_dir: &Path,
    doc: &Document,
    raw_target: &str,
    new_content: &str,
) -> Result<SectionEditResult, String> {
    let slice = locate_section(project_dir, doc, raw_target)?;
    let full_path = resolve_safe_source_path(project_dir, &slice.file)?;
    let raw = fs::read_to_string(&full_path)
        .map_err(|e| format!("无法读取源文件 `{}`: {e}", slice.file))?;
    let has_bom = raw.starts_with('\u{FEFF}');
    let use_crlf = raw.contains("\r\n");
    let normalized = dw_model::strip_utf8_bom(&raw).replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut rebuilt = Vec::new();
    for line in &lines[..slice.start_line - 1] {
        rebuilt.push(*line);
    }
    let clean_new = new_content.replace("\r\n", "\n");
    let new_trimmed = clean_new.strip_suffix('\n').unwrap_or(&clean_new);
    for line in new_trimmed.split('\n') {
        rebuilt.push(line);
    }
    for line in &lines[slice.end_line..] {
        rebuilt.push(*line);
    }

    let mut output = String::new();
    if has_bom {
        output.push('\u{FEFF}');
    }
    let joined = rebuilt.join("\n");
    if use_crlf {
        output.push_str(&joined.replace('\n', "\r\n"));
    } else {
        output.push_str(&joined);
    }

    let parent = full_path.parent().unwrap_or_else(|| Path::new("."));
    let fname = full_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("section.md");
    let tmp = parent.join(format!(".{fname}.{}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(output.as_bytes())?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &full_path)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("原子写回 `{}` 失败: {err}", slice.file));
    }

    Ok(SectionEditResult {
        file: slice.file,
        start_line: slice.start_line,
        end_line: slice.end_line,
        block_id: slice.block_id,
    })
}

fn compute_end_line(all: &[&Block], idx: usize, file_rel: &str, total_lines: usize) -> usize {
    let anchor = all[idx];
    let anchor_heading = anchor.role.heading_level();
    for next in all.iter().skip(idx + 1) {
        if next.span.file != file_rel || next.span.line <= anchor.span.line {
            continue;
        }
        match anchor_heading {
            Some(level) => {
                if let Some(next_lvl) = next.role.heading_level() {
                    if next_lvl <= level {
                        return (next.span.line - 1).clamp(anchor.span.line, total_lines);
                    }
                }
            }
            None => {
                return (next.span.line - 1).clamp(anchor.span.line, total_lines);
            }
        }
    }
    total_lines
}

fn resolve_safe_source_path(project_dir: &Path, rel_file: &str) -> Result<PathBuf, String> {
    let rel = Path::new(rel_file);
    if rel.is_absolute()
        || rel_file.starts_with('/')
        || rel_file.starts_with('\\')
        || rel.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(format!("不安全的源文件路径 `{rel_file}`"));
    }
    let root_canon =
        fs::canonicalize(project_dir).map_err(|e| format!("无法规范化项目目录: {e}"))?;
    let full_canon = fs::canonicalize(project_dir.join(rel))
        .map_err(|e| format!("无法解析源文件路径 `{rel_file}`: {e}"))?;
    if !full_canon.starts_with(&root_canon) {
        return Err(format!("源文件路径越出项目目录 `{rel_file}`"));
    }
    Ok(full_canon)
}
