use crate::attrs::{parse_attr_block, parse_bool_attr};
use crate::inline::{is_closing_code_fence, opening_code_fence};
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
    Table {
        start_line: usize,
        content_start_line: usize,
        attrs_raw: Option<String>,
        content: String,
    },
    Toc {
        start_line: usize,
        title: Option<String>,
        max_level: u8,
    },
    References {
        start_line: usize,
        title: Option<String>,
    },
}

/// Splits source text into plain Markdown segments, fenced semantic slots (`::: abstract {lang=zh}`),
/// extended table blocks (`::: table {...}`), and standalone placeholders (`::: toc`, `::: references`).
/// Validates fence closure, supported directive names, and header attributes strictly (ADR-004).
pub fn segment_semantic_slots(
    file: &str,
    input: &str,
) -> Result<Vec<SourceSegment>, Vec<Diagnostic>> {
    let lines: Vec<&str> = input.split('\n').collect();
    let mut segments = Vec::new();
    let mut diagnostics = Vec::new();

    let mut plain_buf = String::new();
    let mut plain_start_line: usize = 1;

    let mut active_block: Option<ActiveFence> = None;
    let mut in_code_fence: Option<(char, usize)> = None;

    let mut idx = 0usize;
    while idx < lines.len() {
        let line_no = idx + 1;
        let line = lines[idx].strip_suffix('\r').unwrap_or(lines[idx]);
        let trimmed = line.trim();

        // Track fenced code blocks so literal `:::` inside code examples is not treated as a slot.
        if let Some((fence_ch, min_len)) = in_code_fence {
            if is_closing_code_fence(trimmed, fence_ch, min_len) {
                in_code_fence = None;
            }
            push_line(
                &mut active_block,
                &mut plain_buf,
                &mut plain_start_line,
                line_no,
                line,
            );
            idx += 1;
            continue;
        }
        if let Some(fence) = opening_code_fence(trimmed) {
            in_code_fence = Some(fence);
            push_line(
                &mut active_block,
                &mut plain_buf,
                &mut plain_start_line,
                line_no,
                line,
            );
            idx += 1;
            continue;
        }

        if let Some(stripped) = trimmed.strip_prefix(":::") {
            let rest = stripped.trim();
            if rest.is_empty() {
                if let Some(fence) = active_block.take() {
                    match fence.kind {
                        ActiveFenceKind::Slot {
                            kind,
                            lang,
                            blind_hide,
                        } => {
                            segments.push(SourceSegment::Slot {
                                start_line: fence.start_line,
                                content_start_line: fence.content_start_line,
                                kind,
                                lang,
                                blind_hide,
                                content: fence.content,
                            });
                        }
                        ActiveFenceKind::Table { attrs_raw } => {
                            segments.push(SourceSegment::Table {
                                start_line: fence.start_line,
                                content_start_line: fence.content_start_line,
                                attrs_raw,
                                content: fence.content,
                            });
                        }
                        ActiveFenceKind::Invalid { .. } => {}
                    }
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
                idx += 1;
                continue;
            }

            if active_block.is_some() {
                diagnostics.push(Diagnostic::error(
                    "E1005",
                    &SourceSpan::new(file, line_no, 1),
                    trimmed,
                    "不支持在语义槽位或扩展块内部嵌套新的 `:::` 块",
                    "请先用独立一行的 `:::` 闭合当前块，再开始新块。",
                ));
                idx += 1;
                continue;
            }

            flush_plain(&mut segments, &mut plain_buf, plain_start_line);

            let (name, attrs_raw) = split_directive_header(rest);
            match name {
                "table" => {
                    active_block = Some(ActiveFence {
                        start_line: line_no,
                        content_start_line: line_no + 1,
                        kind: ActiveFenceKind::Table {
                            attrs_raw: attrs_raw.map(str::to_string),
                        },
                        content: String::new(),
                    });
                    idx += 1;
                    continue;
                }
                "toc" => {
                    let span = SourceSpan::new(file, line_no, 1);
                    match parse_toc_attrs(attrs_raw, &span, trimmed) {
                        Ok((title, max_level)) => {
                            segments.push(SourceSegment::Toc {
                                start_line: line_no,
                                title,
                                max_level,
                            });
                        }
                        Err(diag) => diagnostics.push(*diag),
                    }
                    // Allow both self-closing `::: toc {...}` and empty fenced `::: toc {...}\n:::`.
                    idx = skip_optional_empty_closing_fence(&lines, idx);
                    plain_start_line = idx + 2;
                    idx += 1;
                    continue;
                }
                "references" | "bibliography" => {
                    let span = SourceSpan::new(file, line_no, 1);
                    match parse_references_attrs(attrs_raw, &span, trimmed) {
                        Ok(title) => {
                            segments.push(SourceSegment::References {
                                start_line: line_no,
                                title,
                            });
                        }
                        Err(diag) => diagnostics.push(*diag),
                    }
                    idx = skip_optional_empty_closing_fence(&lines, idx);
                    plain_start_line = idx + 2;
                    idx += 1;
                    continue;
                }
                _ => match parse_slot_header(file, line_no, trimmed, name, attrs_raw) {
                    Ok(parsed) => {
                        active_block = Some(ActiveFence {
                            start_line: line_no,
                            content_start_line: line_no + 1,
                            kind: ActiveFenceKind::Slot {
                                kind: parsed.kind,
                                lang: parsed.lang,
                                blind_hide: parsed.blind_hide,
                            },
                            content: String::new(),
                        });
                    }
                    Err(diag) => {
                        diagnostics.push(*diag);
                        // Skip until matching closing `:::` so the user gets clean diagnostics.
                        active_block = Some(ActiveFence {
                            start_line: line_no,
                            content_start_line: line_no + 1,
                            kind: ActiveFenceKind::Invalid {
                                name: name.to_string(),
                            },
                            content: String::new(),
                        });
                    }
                },
            }
            idx += 1;
            continue;
        }

        push_line(
            &mut active_block,
            &mut plain_buf,
            &mut plain_start_line,
            line_no,
            line,
        );
        idx += 1;
    }

    if let Some(fence) = active_block {
        let name = fence.kind.display_name();
        diagnostics.push(Diagnostic::error(
            "E1005",
            &SourceSpan::new(file, fence.start_line, 1),
            format!("::: {name}"),
            format!("语义块 `:::{name}` 未闭合"),
            "请在内容末尾添加独立一行的 `:::` 以闭合该语义块。",
        ));
    } else {
        flush_plain(&mut segments, &mut plain_buf, plain_start_line);
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    Ok(segments)
}

enum ActiveFenceKind {
    Slot {
        kind: SpecialSlotKind,
        lang: Option<String>,
        blind_hide: bool,
    },
    Table {
        attrs_raw: Option<String>,
    },
    Invalid {
        name: String,
    },
}

impl ActiveFenceKind {
    fn display_name(&self) -> &str {
        match self {
            Self::Slot { kind, .. } => kind.as_str(),
            Self::Table { .. } => "table",
            Self::Invalid { name } => name.as_str(),
        }
    }
}

struct ActiveFence {
    start_line: usize,
    content_start_line: usize,
    kind: ActiveFenceKind,
    content: String,
}

struct ParsedSlotHeader {
    kind: SpecialSlotKind,
    lang: Option<String>,
    blind_hide: bool,
}

fn split_directive_header(rest: &str) -> (&str, Option<&str>) {
    match rest.find('{') {
        Some(pos) => (rest[..pos].trim(), Some(rest[pos..].trim())),
        None => (rest.trim(), None),
    }
}

fn skip_optional_empty_closing_fence(lines: &[&str], current_idx: usize) -> usize {
    let mut look = current_idx + 1;
    while look < lines.len() {
        let trimmed = lines[look].strip_suffix('\r').unwrap_or(lines[look]).trim();
        if trimmed.is_empty() {
            look += 1;
            continue;
        }
        if trimmed == ":::" {
            return look;
        }
        break;
    }
    current_idx
}

fn parse_toc_attrs(
    attrs_raw: Option<&str>,
    span: &SourceSpan,
    snippet: &str,
) -> Result<(Option<String>, u8), Box<Diagnostic>> {
    let mut title = None;
    let mut max_level: u8 = 3;

    if let Some(raw) = attrs_raw {
        let parsed = parse_attr_block(raw, span, snippet, "E3005", "E3004")?;
        if let Some(lbl) = parsed.label {
            return Err(Box::new(Diagnostic::error(
                "E3005",
                span,
                snippet,
                format!("`::: toc` 不支持标签 `#{lbl}`"),
                "目录占位符仅支持 `max-level=1..6` 与 `title=\"...\"`。",
            )));
        }
        for (k, v) in parsed.entries {
            match k.as_str() {
                "max-level" => {
                    let lvl: u8 = v.parse().map_err(|_| {
                        Box::new(Diagnostic::error(
                            "E3005",
                            span,
                            snippet,
                            format!("非法的目录层级 `max-level={v}`"),
                            "`max-level` 必须是 1 到 6 之间的整数，例如 `::: toc {max-level=3}`。",
                        ))
                    })?;
                    if !(1..=6).contains(&lvl) {
                        return Err(Box::new(Diagnostic::error(
                            "E3005",
                            span,
                            snippet,
                            format!("目录层级 `max-level={lvl}` 超出范围（允许 1..=6）"),
                            "请将 `max-level` 设置为 1 到 6 之间的整数。",
                        )));
                    }
                    max_level = lvl;
                }
                "title" => title = Some(v),
                other => {
                    return Err(Box::new(Diagnostic::error(
                        "E3005",
                        span,
                        snippet,
                        format!("未知的 `::: toc` 属性 `{other}`"),
                        "目录占位符支持的属性为 `max-level` 与 `title`。",
                    )));
                }
            }
        }
    }

    Ok((title, max_level))
}

fn parse_references_attrs(
    attrs_raw: Option<&str>,
    span: &SourceSpan,
    snippet: &str,
) -> Result<Option<String>, Box<Diagnostic>> {
    let mut title = None;

    if let Some(raw) = attrs_raw {
        let parsed = parse_attr_block(raw, span, snippet, "E3005", "E3004")?;
        if let Some(lbl) = parsed.label {
            return Err(Box::new(Diagnostic::error(
                "E3005",
                span,
                snippet,
                format!("`::: references` 不支持标签 `#{lbl}`"),
                "参考文献占位符仅支持可选属性 `title=\"...\"`。",
            )));
        }
        for (k, v) in parsed.entries {
            match k.as_str() {
                "title" => title = Some(v),
                other => {
                    return Err(Box::new(Diagnostic::error(
                        "E3005",
                        span,
                        snippet,
                        format!("未知的 `::: references` 属性 `{other}`"),
                        "参考文献占位符仅支持可选属性 `title`。",
                    )));
                }
            }
        }
    }

    Ok(title)
}

fn parse_slot_header(
    file: &str,
    line_no: usize,
    snippet: &str,
    name: &str,
    attrs_raw: Option<&str>,
) -> Result<ParsedSlotHeader, Box<Diagnostic>> {
    let span = SourceSpan::new(file, line_no, 1);

    let kind = match name {
        "abstract" => SpecialSlotKind::Abstract,
        "highlights" => SpecialSlotKind::Highlights,
        "credit" => SpecialSlotKind::Credit,
        "acknowledgments" | "acknowledgements" => SpecialSlotKind::Acknowledgments,
        "biographies" => SpecialSlotKind::Biographies,
        other => {
            return Err(Box::new(Diagnostic::error(
                "E1005",
                &span,
                snippet,
                format!("未知的语义槽位类型 `{other}`"),
                "支持的指令与槽位包括：abstract、highlights、credit、acknowledgments、biographies、table、toc、references。",
            )));
        }
    };

    let mut lang = None;
    let mut blind_hide = false;

    if let Some(raw) = attrs_raw {
        let parsed = parse_attr_block(raw, &span, snippet, "E1005", "E1004")?;
        if let Some(lbl) = parsed.label {
            return Err(Box::new(Diagnostic::error(
                "E1005",
                &span,
                snippet,
                format!("语义槽位不支持标签 `#{lbl}`"),
                "当前槽位支持的属性为 `lang` 与 `blind-hide`。",
            )));
        }
        for (k, v) in parsed.entries {
            match k.as_str() {
                "lang" => {
                    if v.is_empty()
                        || !v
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
                    lang = Some(v);
                }
                "blind-hide" => {
                    blind_hide = parse_bool_attr(&k, &v, &span, snippet, "E1005")?;
                }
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
    active_block: &mut Option<ActiveFence>,
    plain_buf: &mut String,
    plain_start_line: &mut usize,
    line_no: usize,
    line: &str,
) {
    if let Some(fence) = active_block.as_mut() {
        if fence.content.is_empty() {
            fence.content_start_line = line_no;
        }
        fence.content.push_str(line);
        fence.content.push('\n');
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
    fn segments_table_toc_and_references_directives() {
        let src = "::: toc {max-level=2 title=\"目录\"}\n\n::: table {#tbl:complex caption=\"多级表头\" style=three-line}\nheader:\n  - [方法]\n:::\n\n::: references\n:::\n";
        let segs = segment_semantic_slots("01.md", src).expect("should segment");
        assert_eq!(segs.len(), 3);
        assert!(matches!(
            &segs[0],
            SourceSegment::Toc {
                start_line: 1,
                title: Some(t),
                max_level: 2
            } if t == "目录"
        ));
        assert!(matches!(
            &segs[1],
            SourceSegment::Table { start_line: 3, .. }
        ));
        assert!(matches!(
            &segs[2],
            SourceSegment::References {
                start_line: 8,
                title: None
            }
        ));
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

        let bad_toc = "::: toc {max-level=7}\n";
        let diags = segment_semantic_slots("01.md", bad_toc).expect_err("must reject");
        assert_eq!(diags[0].code, "E3005");

        let bad_toc_body = "::: toc {max-level=3}\n不应有正文\n:::\n";
        let diags = segment_semantic_slots("01.md", bad_toc_body).expect_err("must reject");
        assert_eq!(diags[0].code, "E1005");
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
