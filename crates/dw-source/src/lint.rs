use dw_model::{Block, BlockKind, Diagnostic, Document};

const TODO_ASCII_MARKERS: &[&str] = &["TODO", "FIXME", "XXX", "TBD"];
const TODO_ZH_MARKERS: &[&str] = &["待补充", "待完善", "待填写"];

/// Runs Phase 1 static document lint checks (empty headings, skipped levels,
/// leftover TODO markers, and low-false-positive CJK/ASCII punctuation mixing).
pub fn check_document_lints(doc: &Document) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut prev_heading_level: Option<u8> = None;

    for block in doc.iter_all_blocks() {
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

        // Skip container Slot nodes themselves; their child blocks are visited directly.
        if matches!(block.kind, BlockKind::Slot { .. }) {
            continue;
        }

        lint_todo_markers(block, &mut diagnostics);
        lint_cjk_punctuation(block, &mut diagnostics);
    }

    diagnostics
}

fn lint_todo_markers(block: &Block, diagnostics: &mut Vec<Diagnostic>) {
    let mut reported_in_block = Vec::new();
    for run in block.text_runs() {
        if run.style.code {
            continue;
        }
        let text = &run.text;
        for &marker in TODO_ZH_MARKERS {
            if text.contains(marker) && !reported_in_block.contains(&marker) {
                reported_in_block.push(marker);
                diagnostics.push(Diagnostic::warning(
                    "W1102",
                    &block.span,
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
                    &block.span,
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

fn lint_cjk_punctuation(block: &Block, diagnostics: &mut Vec<Diagnostic>) {
    for run in block.text_runs() {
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
                &block.span,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_markdown;
    use dw_model::SCHEMA_VERSION;

    fn doc_from_md(src: &str) -> Document {
        let blocks = parse_markdown("01.md", src, 0).expect("parse ok");
        Document {
            schema_version: SCHEMA_VERSION.to_string(),
            title: "test".to_string(),
            language: "zh-CN".to_string(),
            blocks,
            footnotes: Vec::new(),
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
}
