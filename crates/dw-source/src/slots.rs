use dw_model::{Diagnostic, SourceSpan, SpecialSlotKind};

/// A segmented slice of a Markdown file with its 1-based starting line number in the original file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceSegment {
    Markdown {
        start_line: usize,
        content: String,
    },
    Slot {
        start_line: usize,
        content_start_line: usize,
        kind: SpecialSlotKind,
        lang: Option<String>,
        blind_hide: bool,
        content: String,
    },
}

/// Splits source text into plain Markdown segments and fenced semantic slots (`::: abstract {lang=zh}`).
/// Validates fence closure, supported slot names, and slot attributes strictly (ADR-004).
pub fn segment_semantic_slots(
    file: &str,
    input: &str,
) -> Result<Vec<SourceSegment>, Vec<Diagnostic>> {
    let lines: Vec<&str> = input.split('\n').collect();
    let mut segments = Vec::new();
    let mut diagnostics = Vec::new();

    let mut plain_buf = String::new();
    let mut plain_start_line: usize = 1;

    let mut active_slot: Option<ActiveSlot> = None;
    let mut in_code_fence: Option<char> = None;

    for (idx, raw_line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();

        // Track fenced code blocks so literal `:::` inside code examples is not treated as a slot.
        if let Some(fence_ch) = in_code_fence {
            if is_closing_code_fence(trimmed, fence_ch) {
                in_code_fence = None;
            }
            push_line(
                &mut active_slot,
                &mut plain_buf,
                &mut plain_start_line,
                line_no,
                line,
            );
            continue;
        }
        if let Some(fence_ch) = opening_code_fence(trimmed) {
            in_code_fence = Some(fence_ch);
            push_line(
                &mut active_slot,
                &mut plain_buf,
                &mut plain_start_line,
                line_no,
                line,
            );
            continue;
        }

        if let Some(stripped) = trimmed.strip_prefix(":::") {
            let rest = stripped.trim();
            if rest.is_empty() {
                if let Some(slot) = active_slot.take() {
                    segments.push(SourceSegment::Slot {
                        start_line: slot.start_line,
                        content_start_line: slot.content_start_line,
                        kind: slot.kind,
                        lang: slot.lang,
                        blind_hide: slot.blind_hide,
                        content: slot.content,
                    });
                    plain_start_line = line_no + 1;
                } else {
                    diagnostics.push(Diagnostic::error(
                        "E1005",
                        &SourceSpan::new(file, line_no, 1),
                        trimmed,
                        "多余的语义槽位结束标记 `:::`",
                        "请删除多余的 `:::`，或在前方补齐对应的开始标记（如 `::: abstract`）。",
                    ));
                }
                continue;
            }

            if active_slot.is_some() {
                diagnostics.push(Diagnostic::error(
                    "E1005",
                    &SourceSpan::new(file, line_no, 1),
                    trimmed,
                    "不支持在语义槽位内部嵌套新的 `:::` 槽位",
                    "请先用独立一行的 `:::` 闭合当前槽位，再开始新槽位。",
                ));
                continue;
            }

            flush_plain(&mut segments, &mut plain_buf, plain_start_line);

            match parse_slot_header(file, line_no, trimmed, rest) {
                Ok(parsed) => {
                    active_slot = Some(ActiveSlot {
                        start_line: line_no,
                        content_start_line: line_no + 1,
                        kind: parsed.kind,
                        lang: parsed.lang,
                        blind_hide: parsed.blind_hide,
                        content: String::new(),
                    });
                }
                Err(diag) => {
                    diagnostics.push(*diag);
                    // Skip until matching closing `:::` so the user gets clean diagnostics.
                    active_slot = Some(ActiveSlot {
                        start_line: line_no,
                        content_start_line: line_no + 1,
                        kind: SpecialSlotKind::Custom("invalid".to_string()),
                        lang: None,
                        blind_hide: false,
                        content: String::new(),
                    });
                }
            }
            continue;
        }

        push_line(
            &mut active_slot,
            &mut plain_buf,
            &mut plain_start_line,
            line_no,
            line,
        );
    }

    if let Some(slot) = active_slot {
        diagnostics.push(Diagnostic::error(
            "E1005",
            &SourceSpan::new(file, slot.start_line, 1),
            format!("::: {}", slot.kind.as_str()),
            format!("语义槽位 `:::{}` 未闭合", slot.kind.as_str()),
            "请在槽位内容末尾添加独立一行的 `:::` 以闭合该语义块。",
        ));
    } else {
        flush_plain(&mut segments, &mut plain_buf, plain_start_line);
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    Ok(segments)
}

struct ActiveSlot {
    start_line: usize,
    content_start_line: usize,
    kind: SpecialSlotKind,
    lang: Option<String>,
    blind_hide: bool,
    content: String,
}

struct ParsedSlotHeader {
    kind: SpecialSlotKind,
    lang: Option<String>,
    blind_hide: bool,
}

fn parse_slot_header(
    file: &str,
    line_no: usize,
    snippet: &str,
    rest: &str,
) -> Result<ParsedSlotHeader, Box<Diagnostic>> {
    let span = SourceSpan::new(file, line_no, 1);
    let (name, attrs_raw) = match rest.find('{') {
        Some(pos) => (rest[..pos].trim(), Some(rest[pos..].trim())),
        None => (rest.trim(), None),
    };

    let kind = match name {
        "abstract" => SpecialSlotKind::Abstract,
        "highlights" => SpecialSlotKind::Highlights,
        "credit" => SpecialSlotKind::Credit,
        "acknowledgments" | "acknowledgements" => SpecialSlotKind::Acknowledgments,
        "biographies" => SpecialSlotKind::Biographies,
        "table" => {
            return Err(Box::new(Diagnostic::error(
                "E1001",
                &span,
                snippet,
                "Phase 1 暂不支持 `::: table` 扩展合并表格语法",
                "跨行/跨列合并表格将在 Phase 2 支持。",
            )));
        }
        other => {
            return Err(Box::new(Diagnostic::error(
                "E1005",
                &span,
                snippet,
                format!("未知的语义槽位类型 `{other}`"),
                "支持的槽位包括：abstract、highlights、credit、acknowledgments、biographies。",
            )));
        }
    };

    let mut lang = None;
    let mut blind_hide = false;

    if let Some(raw) = attrs_raw {
        if !raw.starts_with('{') || !raw.ends_with('}') {
            return Err(Box::new(Diagnostic::error(
                "E1005",
                &span,
                snippet,
                format!("语义槽位属性语法错误 `{raw}`"),
                "属性须使用 `{key=value}` 格式，例如 `::: abstract {lang=zh}` 或 `::: acknowledgments {blind-hide=true}`。",
            )));
        }
        let inner = raw[1..raw.len() - 1].trim();
        for token in inner.split_whitespace() {
            let Some((k, v)) = token.split_once('=') else {
                return Err(Box::new(Diagnostic::error(
                    "E1005",
                    &span,
                    snippet,
                    format!("语义槽位属性 `{token}` 缺少 `=` 值赋值"),
                    "请写成 `key=value` 形式，例如 `lang=zh` 或 `blind-hide=true`。",
                )));
            };
            let v_clean = v.trim_matches('"').trim_matches('\'');
            match k {
                "lang" => {
                    if v_clean.is_empty()
                        || !v_clean
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    {
                        return Err(Box::new(Diagnostic::error(
                            "E1005",
                            &span,
                            snippet,
                            format!("非法的槽位语言标签 `lang={v}`"),
                            "请使用标准语言标签，例如 `lang=zh`、`lang=en`、`lang=zh-CN` 或 `lang=en-US`。",
                        )));
                    }
                    lang = Some(v_clean.to_string());
                }
                "blind-hide" => match v_clean {
                    "true" => blind_hide = true,
                    "false" => blind_hide = false,
                    _ => {
                        return Err(Box::new(Diagnostic::error(
                            "E1005",
                            &span,
                            snippet,
                            format!("非法的布尔属性 `blind-hide={v}`"),
                            "请仅使用 `blind-hide=true` 或 `blind-hide=false`。",
                        )));
                    }
                },
                other => {
                    return Err(Box::new(Diagnostic::error(
                        "E1005",
                        &span,
                        snippet,
                        format!("未知的语义槽位属性 `{other}`"),
                        "当前槽位支持的属性为 `lang` 与 `blind-hide`。",
                    )));
                }
            }
        }
    }

    Ok(ParsedSlotHeader {
        kind,
        lang,
        blind_hide,
    })
}

fn push_line(
    active_slot: &mut Option<ActiveSlot>,
    plain_buf: &mut String,
    plain_start_line: &mut usize,
    line_no: usize,
    line: &str,
) {
    if let Some(slot) = active_slot.as_mut() {
        if slot.content.is_empty() {
            slot.content_start_line = line_no;
        }
        slot.content.push_str(line);
        slot.content.push('\n');
    } else {
        if plain_buf.is_empty() {
            *plain_start_line = line_no;
        }
        plain_buf.push_str(line);
        plain_buf.push('\n');
    }
}

fn flush_plain(segments: &mut Vec<SourceSegment>, buf: &mut String, start_line: usize) {
    if !buf.trim().is_empty() {
        segments.push(SourceSegment::Markdown {
            start_line,
            content: std::mem::take(buf),
        });
    } else {
        buf.clear();
    }
}

fn opening_code_fence(trimmed: &str) -> Option<char> {
    if trimmed.starts_with("```") {
        Some('`')
    } else if trimmed.starts_with("~~~") {
        Some('~')
    } else {
        None
    }
}

fn is_closing_code_fence(trimmed: &str, fence_ch: char) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
    count >= 3 && trimmed[count..].trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_valid_semantic_slots_with_line_numbers() {
        let src = "# 引言\n\n::: abstract {lang=zh}\n本文研究……\n:::\n\n::: acknowledgments {blind-hide=true}\n感谢基金支持。\n:::\n";
        let segs = segment_semantic_slots("01.md", src).expect("should segment");
        assert_eq!(segs.len(), 3);
        match &segs[1] {
            SourceSegment::Slot {
                start_line,
                content_start_line,
                kind,
                lang,
                blind_hide,
                content,
            } => {
                assert_eq!(*start_line, 3);
                assert_eq!(*content_start_line, 4);
                assert_eq!(*kind, SpecialSlotKind::Abstract);
                assert_eq!(lang.as_deref(), Some("zh"));
                assert!(!blind_hide);
                assert_eq!(content.trim(), "本文研究……");
            }
            _ => panic!("expected abstract slot"),
        }
        match &segs[2] {
            SourceSegment::Slot {
                kind, blind_hide, ..
            } => {
                assert_eq!(*kind, SpecialSlotKind::Acknowledgments);
                assert!(*blind_hide);
            }
            _ => panic!("expected acknowledgments slot"),
        }
    }

    #[test]
    fn rejects_unclosed_and_unknown_slots() {
        let unclosed = "::: abstract {lang=en}\nUnclosed body\n";
        let diags = segment_semantic_slots("01.md", unclosed).expect_err("must reject");
        assert_eq!(diags[0].code, "E1005");
        assert_eq!(diags[0].line, 1);

        let unknown = "::: magic\nfoo\n:::\n";
        let diags = segment_semantic_slots("01.md", unknown).expect_err("must reject");
        assert_eq!(diags[0].code, "E1005");

        let tbl = "::: table {#tbl:x}\n:::\n";
        let diags = segment_semantic_slots("01.md", tbl).expect_err("Phase 2 only");
        assert_eq!(diags[0].code, "E1001");
    }

    #[test]
    fn rejects_nested_slots_and_bad_attrs() {
        let nested = "::: abstract\n::: highlights\n:::\n:::\n";
        let diags = segment_semantic_slots("01.md", nested).expect_err("must reject");
        assert_eq!(diags[0].code, "E1005");

        let bad_attr = "::: acknowledgments {blind-hide=yes}\n:::\n";
        let diags = segment_semantic_slots("01.md", bad_attr).expect_err("must reject");
        assert_eq!(diags[0].code, "E1005");
    }
}
