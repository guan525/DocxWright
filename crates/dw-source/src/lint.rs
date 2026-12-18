use crate::table::validate_table_grid;
use dw_model::{
    Block, BlockKind, CrossRef, CrossRefTargetKind, Diagnostic, Document, FigureBlock, FootnoteDef,
    FootnoteRef, InlineNode, SourceSpan,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

const TODO_ASCII_MARKERS: &[&str] = &["TODO", "FIXME", "XXX", "TBD"];
const TODO_ZH_MARKERS: &[&str] = &["待补充", "待完善", "待填写"];

/// Runs static document lint checks without a project directory (image file existence check skipped).
pub fn check_document_lints(doc: &Document) -> Vec<Diagnostic> {
    check_document_lints_with_project_dir(doc, None)
}

/// Runs full Phase 1 + Phase 2 static document lint checks:
/// - Empty headings (`E1006`), skipped heading levels (`W1101`), leftover TODOs (`W1102`), mixed CJK punctuation (`W1103`)
/// - Duplicate labels across headings/figures/tables/equations/slots (`E3001`)
/// - Label naming convention hints (`W3102`)
/// - Table merged-cell grid validation (`E3011..E3015`)
/// - Unresolved `@ref` targets (`E3002`) and prefix/kind mismatch warnings (`W3103`)
/// - Missing image alt/caption warnings (`W3104`), path traversal errors (`E3025`), and missing image files (`E3026`, when `project_dir` is provided)
/// - Duplicate footnote definitions (`E3041`), undefined footnote references (`E3042`), and orphan footnote definitions (`W3101`)
pub fn check_document_lints_with_project_dir(
    doc: &Document,
    project_dir: Option<&Path>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut prev_heading_level: Option<u8> = None;

    let all_blocks = doc.iter_all_blocks();
    let mut label_index: BTreeMap<String, &Block> = BTreeMap::new();
    let mut cross_refs: Vec<&CrossRef> = Vec::new();
    let mut footnote_refs: Vec<&FootnoteRef> = Vec::new();
    let mut footnote_defs: Vec<&FootnoteDef> = Vec::new();

    for def in &doc.footnotes {
        footnote_defs.push(def);
    }

    for block in &all_blocks {
        // 1. Heading checks.
        if let BlockKind::Heading { level } = block.kind {
            let text = block.plain_text();
            if text.trim().is_empty() {
                diagnostics.push(Diagnostic::error(
                    "E1006",
                    &block.span,
                    format!("{} ", "#".repeat(usize::from(level))),
                    format!("{level} 级标题内容为空"),
                    "请补充标题文字，或删除该空标题行。",
                ));
            } else if let Some(prev) = prev_heading_level {
                if level > prev + 1 {
                    diagnostics.push(Diagnostic::warning(
                        "W1101",
                        &block.span,
                        text.clone(),
                        format!("标题层级跳级：从 {prev} 级直接跳至 {level} 级"),
                        format!(
                            "建议将此标题调整为 {} 级（`{}`），或先补齐 {} 级标题。",
                            prev + 1,
                            "#".repeat(usize::from(prev + 1)),
                            prev + 1
                        ),
                    ));
                }
            }
            prev_heading_level = Some(level);
        }

        // 2. Collect and validate labels across all block types.
        if let Some(label) = effective_block_label(block) {
            if let Some(existing) = label_index.get(label) {
                diagnostics.push(Diagnostic::error(
                    "E3001",
                    &block.span,
                    format!("{{#{label}}}"),
                    format!(
                        "重复的标签 `#{label}`（已在 {}:{}:{} 定义）",
                        existing.span.file, existing.span.line, existing.span.column
                    ),
                    "请确保全文（含标题、图、表、公式及语义槽位内部）每个 `{#...}` 标签唯一。",
                ));
            } else {
                label_index.insert(label.to_string(), block);
            }
            lint_label_convention(block, label, &mut diagnostics);
        }

        // 3. Skip container Slot nodes themselves for text lints; their child blocks are visited directly.
        if matches!(block.kind, BlockKind::Slot { .. }) {
            continue;
        }

        // 4. Collect inlines and structured sub-inlines for cross-refs, footnotes, TODOs, and CJK lints.
        collect_inline_refs(&block.inlines, &mut cross_refs, &mut footnote_refs);
        lint_inlines_text(&block.inlines, &block.span, &mut diagnostics);

        match &block.kind {
            BlockKind::Table(table) => {
                if let Err(diags) = validate_table_grid(table, &block.span) {
                    diagnostics.extend(diags);
                }
                if let Some(ref cap) = table.caption {
                    collect_inline_refs(cap, &mut cross_refs, &mut footnote_refs);
                    lint_inlines_text(cap, &block.span, &mut diagnostics);
                }
                if let Some(ref note) = table.note {
                    collect_inline_refs(note, &mut cross_refs, &mut footnote_refs);
                    lint_inlines_text(note, &block.span, &mut diagnostics);
                }
                for row in table.header_rows.iter().chain(table.body_rows.iter()) {
                    for cell in &row.cells {
                        collect_inline_refs(&cell.inlines, &mut cross_refs, &mut footnote_refs);
                        lint_inlines_text(&cell.inlines, &cell.span, &mut diagnostics);
                    }
                }
            }
            BlockKind::Figure(fig) => {
                lint_figure(fig, &block.span, project_dir, &mut diagnostics);
                if let Some(ref cap) = fig.caption {
                    collect_inline_refs(cap, &mut cross_refs, &mut footnote_refs);
                    lint_inlines_text(cap, &block.span, &mut diagnostics);
                }
            }
            BlockKind::FootnoteDefinitions(defs) => {
                for def in defs {
                    footnote_defs.push(def);
                }
            }
            _ => {}
        }
    }

    // 5. Footnote definitions: text lints, inline refs, duplicates, undefined refs, orphans.
    let mut defined_footnotes: BTreeMap<&str, &FootnoteDef> = BTreeMap::new();
    for def in &footnote_defs {
        if let Some(existing) = defined_footnotes.get(def.id.as_str()) {
            diagnostics.push(Diagnostic::error(
                "E3041",
                &def.span,
                format!("[^{}]:", def.id),
                format!(
                    "重复的脚注定义 `[^{}]`（已在 {}:{}:{} 定义）",
                    def.id, existing.span.file, existing.span.line, existing.span.column
                ),
                "请合并或重命名重复的脚注 ID，确保全文每个脚注定义唯一。",
            ));
        } else {
            defined_footnotes.insert(def.id.as_str(), def);
        }
        collect_inline_refs(&def.inlines, &mut cross_refs, &mut footnote_refs);
        lint_inlines_text(&def.inlines, &def.span, &mut diagnostics);
    }

    let mut used_footnotes: BTreeSet<&str> = BTreeSet::new();
    for fref in &footnote_refs {
        if defined_footnotes.contains_key(fref.id.as_str()) {
            used_footnotes.insert(fref.id.as_str());
        } else {
            diagnostics.push(Diagnostic::error(
                "E3042",
                &fref.span,
                format!("[^{}]", fref.id),
                format!("引用了未定义的脚注 `[^{}]`", fref.id),
                format!("请在文末补充定义 `[^{}]: 脚注内容。`。", fref.id),
            ));
        }
    }

    for def in &footnote_defs {
        if defined_footnotes
            .get(def.id.as_str())
            .is_some_and(|first| std::ptr::eq(*first, *def))
            && !used_footnotes.contains(def.id.as_str())
        {
            diagnostics.push(Diagnostic::warning(
                "W3101",
                &def.span,
                format!("[^{}]:", def.id),
                format!("孤立的脚注定义 `[^{}]`：全文未引用该脚注", def.id),
                format!("请在正文中引用 `[^{}]`，或删除不再需要的脚注定义。", def.id),
            ));
        }
    }

    // 6. Cross-reference resolution and kind consistency check.
    for cref in &cross_refs {
        let target_label = cref.target_label.as_str();
        if let Some(target_block) = label_index.get(target_label) {
            lint_cross_ref_kind_mismatch(cref, target_block, &mut diagnostics);
            continue;
        }
        // Allow `@fn:<id>` referencing a FootnoteDef id.
        if let Some(fn_id) = target_label
            .strip_prefix("fn:")
            .or_else(|| target_label.strip_prefix("footnote:"))
        {
            if defined_footnotes.contains_key(fn_id) {
                continue;
            }
        }
        let suggestion = suggest_closest_label(target_label, &label_index);
        diagnostics.push(Diagnostic::error(
            "E3002",
            &cref.span,
            format!("@{target_label}"),
            format!("未解析的交叉引用目标 `@{target_label}`"),
            suggestion,
        ));
    }

    diagnostics
}

/// Collects every cited bibliography key across the entire document tree (including slots,
/// tables, figure captions, and footnotes) for orphan/missing citation checks with `hayagriva`.
pub fn collect_citation_keys(doc: &Document) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for block in doc.iter_all_blocks() {
        collect_citations_from_inlines(&block.inlines, &mut keys);
        match &block.kind {
            BlockKind::Table(table) => {
                if let Some(ref cap) = table.caption {
                    collect_citations_from_inlines(cap, &mut keys);
                }
                if let Some(ref note) = table.note {
                    collect_citations_from_inlines(note, &mut keys);
                }
                for row in table.header_rows.iter().chain(table.body_rows.iter()) {
                    for cell in &row.cells {
                        collect_citations_from_inlines(&cell.inlines, &mut keys);
                    }
                }
            }
            BlockKind::Figure(fig) => {
                if let Some(ref cap) = fig.caption {
                    collect_citations_from_inlines(cap, &mut keys);
                }
            }
            BlockKind::FootnoteDefinitions(defs) => {
                for def in defs {
                    collect_citations_from_inlines(&def.inlines, &mut keys);
                }
            }
            _ => {}
        }
    }
    for def in &doc.footnotes {
        collect_citations_from_inlines(&def.inlines, &mut keys);
    }
    keys
}

fn collect_citations_from_inlines(inlines: &[InlineNode], keys: &mut BTreeSet<String>) {
    for node in inlines {
        if let InlineNode::Citation(group) = node {
            for item in &group.items {
                keys.insert(item.key.clone());
            }
        }
    }
}

fn collect_inline_refs<'a>(
    inlines: &'a [InlineNode],
    cross_refs: &mut Vec<&'a CrossRef>,
    footnote_refs: &mut Vec<&'a FootnoteRef>,
) {
    for node in inlines {
        match node {
            InlineNode::CrossRef(r) => cross_refs.push(r),
            InlineNode::FootnoteRef(f) => footnote_refs.push(f),
            _ => {}
        }
    }
}

fn effective_block_label(block: &Block) -> Option<&str> {
    if let Some(ref lbl) = block.label {
        return Some(lbl.as_str());
    }
    match &block.kind {
        BlockKind::Table(t) => t.label.as_deref(),
        BlockKind::Figure(f) => f.label.as_deref(),
        BlockKind::DisplayMath(m) => m.label.as_deref(),
        _ => None,
    }
}

fn lint_label_convention(block: &Block, label: &str, diagnostics: &mut Vec<Diagnostic>) {
    let lower = label.to_ascii_lowercase();
    match &block.kind {
        BlockKind::Figure(_) if !lower.starts_with("fig:") => {
            diagnostics.push(Diagnostic::warning(
                "W3102",
                &block.span,
                format!("{{#{label}}}"),
                format!("图片标签 `#{label}` 未使用推荐前缀 `fig:`"),
                "建议将图片标签命名为 `fig:...`（例如 `{#fig:acc}`）。",
            ));
        }
        BlockKind::Table(_) if !lower.starts_with("tbl:") => {
            diagnostics.push(Diagnostic::warning(
                "W3102",
                &block.span,
                format!("{{#{label}}}"),
                format!("表格标签 `#{label}` 未使用推荐前缀 `tbl:`"),
                "建议将表格标签命名为 `tbl:...`（例如 `{#tbl:main}`）。",
            ));
        }
        BlockKind::DisplayMath(_) if !lower.starts_with("eq:") => {
            diagnostics.push(Diagnostic::warning(
                "W3102",
                &block.span,
                format!("{{#{label}}}"),
                format!("公式标签 `#{label}` 未使用推荐前缀 `eq:`"),
                "建议将公式标签命名为 `eq:...`（例如 `{#eq:loss}`）。",
            ));
        }
        BlockKind::Heading { .. } if !lower.starts_with("sec:") && !lower.starts_with("app:") => {
            diagnostics.push(Diagnostic::warning(
                "W3102",
                &block.span,
                format!("{{#{label}}}"),
                format!("章节标题标签 `#{label}` 未使用推荐前缀 `sec:` 或 `app:`"),
                "建议将章节标签命名为 `sec:...`（例如 `{#sec:intro}`）或附录标签 `app:...`。",
            ));
        }
        _ => {}
    }
}

fn lint_cross_ref_kind_mismatch(
    cref: &CrossRef,
    target_block: &Block,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let matches = match cref.kind {
        CrossRefTargetKind::Figure => matches!(target_block.kind, BlockKind::Figure(_)),
        CrossRefTargetKind::Table => matches!(target_block.kind, BlockKind::Table(_)),
        CrossRefTargetKind::Equation => matches!(target_block.kind, BlockKind::DisplayMath(_)),
        CrossRefTargetKind::Section => matches!(target_block.kind, BlockKind::Heading { .. }),
        CrossRefTargetKind::Footnote | CrossRefTargetKind::Other => true,
    };
    if !matches {
        diagnostics.push(Diagnostic::warning(
            "W3103",
            &cref.span,
            format!("@{}", cref.target_label),
            format!(
                "交叉引用 `@{}` 的前缀与目标块实际类型不一致",
                cref.target_label
            ),
            "请核对引用前缀（`fig:` / `tbl:` / `eq:` / `sec:`）是否与目标块匹配。",
        ));
    }
}

fn suggest_closest_label(target: &str, label_index: &BTreeMap<String, &Block>) -> String {
    if label_index.is_empty() {
        return "当前文档尚未定义任何 `{#label}` 锚点，请先在标题、图表或公式上添加标签。"
            .to_string();
    }
    let mut best: Vec<(usize, &String)> = label_index
        .keys()
        .map(|k| (levenshtein(target, k), k))
        .collect();
    best.sort_by_key(|&(d, k)| (d, k));
    let candidates: Vec<String> = best
        .into_iter()
        .take(3)
        .map(|(_, k)| format!("@{k}"))
        .collect();
    format!("请确认目标标签已定义；您是否指 {}？", candidates.join("、"))
}

fn lint_figure(
    fig: &FigureBlock,
    span: &SourceSpan,
    project_dir: Option<&Path>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if fig.alt.trim().is_empty() && fig.caption.as_ref().is_none_or(|c| c.is_empty()) {
        diagnostics.push(Diagnostic::warning(
            "W3104",
            span,
            fig.path.clone(),
            "图片缺少题注/替代文本 (alt/caption)",
            "建议在 `![描述文字](assets/...)` 中补充清晰的图题注。",
        ));
    }

    if fig.path.trim().is_empty() {
        diagnostics.push(Diagnostic::error(
            "E3023",
            span,
            "",
            "图片路径为空",
            "请填写相对项目根目录的图片文件路径，例如 `assets/acc.png`。",
        ));
        return;
    }

    if !is_safe_relative_asset_path(&fig.path) {
        diagnostics.push(Diagnostic::error(
            "E3025",
            span,
            fig.path.clone(),
            format!("图片路径 `{}` 存在安全越界风险（禁止绝对路径或 `..` 路径穿越）", fig.path),
            "请将图片单份存放在项目 `assets/` 目录下，并使用相对路径引用（例如 `assets/acc.png`）。",
        ));
        return;
    }

    if let Some(dir) = project_dir {
        let candidate: PathBuf = dir.join(&fig.path);
        match (dir.canonicalize(), candidate.canonicalize()) {
            (Ok(canon_dir), Ok(canon_img)) => {
                if !canon_img.starts_with(&canon_dir) {
                    diagnostics.push(Diagnostic::error(
                        "E3025",
                        span,
                        fig.path.clone(),
                        format!("图片路径 `{}` 解析后超出项目根目录边界", fig.path),
                        "请确保图片及符号链接均位于当前项目目录内。",
                    ));
                } else if !canon_img.is_file() {
                    diagnostics.push(Diagnostic::error(
                        "E3026",
                        span,
                        fig.path.clone(),
                        format!("图片路径 `{}` 不是有效文件", fig.path),
                        "请确认路径指向存在的 PNG/JPEG/TIFF 图片文件。",
                    ));
                }
            }
            _ => {
                if !candidate.exists() || !candidate.is_file() {
                    diagnostics.push(Diagnostic::error(
                        "E3026",
                        span,
                        fig.path.clone(),
                        format!("找不到引用的图片文件 `{}`", fig.path),
                        format!(
                            "请确认 `{}` 存在于项目根目录 `{}` 下，或修正图片路径。",
                            fig.path,
                            dir.display()
                        ),
                    ));
                }
            }
        }
    }
}

fn is_safe_relative_asset_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return false;
    }
    // Reject Windows drive prefixes like `C:...`.
    if trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return false;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return false;
    }
    !path.components().any(|c| {
        matches!(
            c,
            Component::Prefix(_) | Component::RootDir | Component::ParentDir
        )
    })
}

fn lint_inlines_text(inlines: &[InlineNode], span: &SourceSpan, diagnostics: &mut Vec<Diagnostic>) {
    lint_todo_markers(inlines, span, diagnostics);
    lint_cjk_punctuation(inlines, span, diagnostics);
}

fn lint_todo_markers(inlines: &[InlineNode], span: &SourceSpan, diagnostics: &mut Vec<Diagnostic>) {
    let mut reported_in_block = Vec::new();
    for node in inlines {
        let Some(run) = node.as_text_run() else {
            continue;
        };
        if run.style.code {
            continue;
        }
        let text = &run.text;
        for &marker in TODO_ZH_MARKERS {
            if text.contains(marker) && !reported_in_block.contains(&marker) {
                reported_in_block.push(marker);
                diagnostics.push(Diagnostic::warning(
                    "W1102",
                    span,
                    snippet_of(text, 60),
                    format!("检测到未清理的占位标记 `{marker}`"),
                    "投稿或定稿前请补全对应内容并移除占位标记。",
                ));
            }
        }
        for &marker in TODO_ASCII_MARKERS {
            if contains_ascii_token(text, marker) && !reported_in_block.contains(&marker) {
                reported_in_block.push(marker);
                diagnostics.push(Diagnostic::warning(
                    "W1102",
                    span,
                    snippet_of(text, 60),
                    format!("检测到未清理的占位标记 `{marker}`"),
                    "投稿或定稿前请补全对应内容并移除占位标记。",
                ));
            }
        }
    }
}

fn contains_ascii_token(text: &str, token: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = text[start..].find(token) {
        let pos = start + rel;
        let end = pos + token.len();
        let before_ok = text[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        let after_ok = text[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

fn lint_cjk_punctuation(
    inlines: &[InlineNode],
    span: &SourceSpan,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for node in inlines {
        let Some(run) = node.as_text_run() else {
            continue;
        };
        if run.style.code {
            continue;
        }
        let text = &run.text;
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        for i in 0..chars.len() {
            let (byte_idx, ch) = chars[i];
            let suggestion_zh = match ch {
                ',' => Some("，"),
                '.' => Some("。"),
                ';' => Some("；"),
                ':' => Some("："),
                '?' => Some("？"),
                '!' => Some("！"),
                _ => None,
            };
            let Some(zh_punct) = suggestion_zh else {
                continue;
            };

            let prev = i.checked_sub(1).map(|p| chars[p].1);
            let next = chars.get(i + 1).map(|&(_, c)| c);

            let prev_is_han = prev.is_some_and(is_han);
            if !prev_is_han {
                continue;
            }
            if is_inside_url_or_email(text, byte_idx) {
                continue;
            }
            // Conservative exemption for ASCII decimals/times/identifiers directly following `.` or `:`.
            if matches!(ch, '.' | ':') && next.is_some_and(|c| c.is_ascii_alphanumeric()) {
                continue;
            }
            diagnostics.push(Diagnostic::warning(
                "W1103",
                span,
                context_window(text, byte_idx, 12),
                format!("中文字符后疑似混用了英文半角标点 `{ch}`"),
                format!("若为中文正文句读，建议替换为全角标点 `{zh_punct}`。"),
            ));
            // Report at most one punctuation warning per run to avoid noisy cascades.
            break;
        }
    }
}

fn is_han(ch: char) -> bool {
    matches!(ch, '\u{4E00}'..='\u{9FFF}')
}

fn is_inside_url_or_email(text: &str, byte_idx: usize) -> bool {
    let left_bound = text[..byte_idx]
        .rfind(char::is_whitespace)
        .map(|p| p + text[p..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let right_bound = text[byte_idx..]
        .find(char::is_whitespace)
        .map(|p| byte_idx + p)
        .unwrap_or(text.len());
    let word = &text[left_bound..right_bound];
    word.contains("://") || word.contains("www.") || word.contains('@')
}

fn context_window(text: &str, byte_idx: usize, radius_chars: usize) -> String {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let target = chars.iter().position(|&(i, _)| i == byte_idx).unwrap_or(0);
    let start = target.saturating_sub(radius_chars);
    let end = (target + radius_chars + 1).min(chars.len());
    chars[start..end].iter().map(|&(_, c)| c).collect()
}

fn snippet_of(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_markdown_document;
    use dw_model::SCHEMA_VERSION;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn doc_from_md(src: &str) -> Document {
        let parsed = parse_markdown_document("01.md", src, 0).expect("parse ok");
        Document {
            schema_version: SCHEMA_VERSION.to_string(),
            title: "test".to_string(),
            language: "zh-CN".to_string(),
            blocks: parsed.blocks,
            footnotes: parsed.footnotes,
        }
    }

    #[test]
    fn detects_skipped_headings_empty_heading_and_todos() {
        let doc = doc_from_md("# 一级标题\n\n### 跳级标题\n\n#\n\n这里还有 TODO 和 待补充。\n");
        let diags = check_document_lints(&doc);
        assert!(diags.iter().any(|d| d.code == "W1101"));
        assert!(diags.iter().any(|d| d.code == "E1006"));
        assert_eq!(diags.iter().filter(|d| d.code == "W1102").count(), 2);
    }

    #[test]
    fn flags_mixed_cjk_punctuation_without_false_positives() {
        let bad = doc_from_md("这是中文正文,后面用了英文逗号。还有句号.\n");
        let diags = check_document_lints(&bad);
        assert!(diags.iter().any(|d| d.code == "W1103"));

        let clean = doc_from_md(
            "# 引言\n\n准确率提升了 3.2%，在 H~2~O 溶液中测得（*p* < 0.05），详见 `cargo test`，时间 12:30，见 Fig. 1 与 https://example.com/a,b。\n",
        );
        let clean_diags = check_document_lints(&clean);
        assert!(clean_diags.is_empty(), "unexpected: {clean_diags:?}");
    }

    #[test]
    fn todo_inside_inline_code_is_exempt() {
        let doc = doc_from_md("运行命令检测 `TODO` 标记。\n");
        let diags = check_document_lints(&doc);
        assert!(diags.is_empty(), "unexpected: {diags:?}");
    }

    #[test]
    fn detects_duplicate_labels_unresolved_refs_and_naming_hints() {
        let src = r#"# 标题 {#fig:wrong}

![图一](assets/a.png){#fig:acc}

Table: 表一 {#fig:acc}

| A | B |
| --- | --- |
| 1 | 2 |

见图@fig:missing，见表@fig:wrong。
"#;
        let doc = doc_from_md(src);
        let diags = check_document_lints(&doc);
        assert!(diags.iter().any(|d| d.code == "E3001"), "diags={diags:?}");
        assert!(diags.iter().any(|d| d.code == "E3002"), "diags={diags:?}");
        assert!(diags.iter().any(|d| d.code == "W3102"), "diags={diags:?}");
        assert!(diags.iter().any(|d| d.code == "W3103"), "diags={diags:?}");
    }

    #[test]
    fn detects_undefined_and_orphan_footnotes_and_collects_citations() {
        let src = r#"正文引用[^fn-ok]和未定义[^fn-miss]，见[@he2016deep; @vaswani2017]。

::: abstract {lang=zh}
摘要引用[-@he2016deep, p. 12]。
:::

[^fn-ok]: 正常脚注，内含[@lecun2015]。
[^fn-unused]: 孤立脚注。
"#;
        let doc = doc_from_md(src);
        let diags = check_document_lints(&doc);
        assert!(diags.iter().any(|d| d.code == "E3042"), "diags={diags:?}");
        assert!(diags.iter().any(|d| d.code == "W3101"), "diags={diags:?}");

        let keys = collect_citation_keys(&doc);
        let expected: BTreeSet<String> = ["he2016deep", "vaswani2017", "lecun2015"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(keys, expected);
    }

    #[test]
    fn checks_missing_images_and_path_traversal_relative_to_project_dir() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("dw_source_lint_img_{stamp}"));
        fs::create_dir_all(temp_dir.join("assets")).unwrap();
        fs::write(temp_dir.join("assets/ok.png"), b"").unwrap();

        let src = "![ok](assets/ok.png){#fig:ok}\n\n![miss](assets/missing.png){#fig:miss}\n\n![bad](../escape.png){#fig:bad}\n";
        let doc = doc_from_md(src);
        let diags = check_document_lints_with_project_dir(&doc, Some(&temp_dir));

        let _ = fs::remove_dir_all(&temp_dir);

        assert!(!diags.iter().any(|d| d.snippet == "assets/ok.png"));
        assert!(
            diags
                .iter()
                .any(|d| d.code == "E3026" && d.snippet == "assets/missing.png"),
            "diags={diags:?}"
        );
        assert!(
            diags
                .iter()
                .any(|d| d.code == "E3025" && d.snippet == "../escape.png"),
            "diags={diags:?}"
        );
    }
}
