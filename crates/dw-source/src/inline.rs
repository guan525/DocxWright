use crate::attrs::{parse_attr_block, parse_bool_attr};
use crate::byte_offset_to_line_col;
use dw_model::{
    CitationGroup, CitationItem, CrossRef, CrossRefTargetKind, Diagnostic, DisplayMathBlock,
    InlineMath, InlineNode, MathFallbackPolicy, RunStyle, SourceSpan, TextRun,
};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// A top-level slice after extracting standalone `$$...$$` display math blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MathSegment {
    Markdown {
        start_line: usize,
        content: String,
    },
    DisplayMath {
        span: SourceSpan,
        block: DisplayMathBlock,
    },
}

/// Table storing masked academic inline nodes replaced with collision-free PUA sentinels
/// prior to `pulldown-cmark` parsing so underscores/carets/pipes inside math, citations,
/// and cross-references are never mangled.
#[derive(Debug, Clone)]
pub(crate) struct MaskedInlines {
    pub text: String,
    open: char,
    close: char,
    nodes: Vec<InlineNode>,
}

impl MaskedInlines {
    pub(crate) fn restore_runs_to_inlines(&self, runs: Vec<TextRun>) -> Vec<InlineNode> {
        let mut out = Vec::new();
        for run in runs {
            if run.style.code {
                push_inline_text(&mut out, run.text, &run.style);
                continue;
            }
            let mut rest = run.text.as_str();
            while let Some(open_pos) = rest.find(self.open) {
                let before = &rest[..open_pos];
                if !before.is_empty() {
                    let expanded = expand_intraword_scripts_single(before, &run.style);
                    for sub in expanded {
                        push_inline_text(&mut out, sub.text, &sub.style);
                    }
                }
                let after_open = &rest[open_pos + self.open.len_utf8()..];
                if let Some(close_pos) = after_open.find(self.close) {
                    let idx_str = &after_open[..close_pos];
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if let Some(node) = self.nodes.get(idx) {
                            out.push(node.clone());
                            rest = &after_open[close_pos + self.close.len_utf8()..];
                            continue;
                        }
                    }
                }
                // Defensive fallback if sentinel text was unexpected.
                push_inline_text(&mut out, self.open.to_string(), &run.style);
                rest = after_open;
            }
            if !rest.is_empty() {
                let expanded = expand_intraword_scripts_single(rest, &run.style);
                for sub in expanded {
                    push_inline_text(&mut out, sub.text, &sub.style);
                }
            }
        }
        out
    }

    pub(crate) fn plain_text_of_inlines(inlines: &[InlineNode]) -> String {
        let mut out = String::new();
        for node in inlines {
            match node {
                InlineNode::Text(run) => out.push_str(&run.text),
                InlineNode::InlineMath(math) => {
                    out.push('$');
                    out.push_str(&math.latex);
                    out.push('$');
                }
                InlineNode::Citation(group) => {
                    out.push('[');
                    let parts: Vec<String> = group
                        .items
                        .iter()
                        .map(|i| {
                            if group.suppress_author {
                                format!("-@{}", i.key)
                            } else {
                                format!("@{}", i.key)
                            }
                        })
                        .collect();
                    out.push_str(&parts.join("; "));
                    out.push(']');
                }
                InlineNode::CrossRef(r) => {
                    out.push('@');
                    out.push_str(&r.target_label);
                }
                InlineNode::FootnoteRef(f) => {
                    out.push_str("[^");
                    out.push_str(&f.id);
                    out.push(']');
                }
                InlineNode::LineBreak => out.push('\n'),
            }
        }
        out
    }

    pub(crate) fn sentinel_ends_with_cjk_safe(&self, text: &str) -> bool {
        if let Some(open_pos) = text.rfind(self.open) {
            if let Some(close_rel) = text[open_pos..].find(self.close) {
                if open_pos + close_rel + self.close.len_utf8() == text.len() {
                    return false;
                }
            }
        }
        text.chars().last().is_some_and(is_cjk_char)
    }

    pub(crate) fn restore_raw_text(&self, raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(open_pos) = rest.find(self.open) {
            out.push_str(&rest[..open_pos]);
            let after_open = &rest[open_pos + self.open.len_utf8()..];
            if let Some(close_pos) = after_open.find(self.close) {
                let idx_str = &after_open[..close_pos];
                if let Ok(idx) = idx_str.parse::<usize>() {
                    if let Some(node) = self.nodes.get(idx) {
                        out.push_str(&Self::raw_syntax_of_node(node));
                        rest = &after_open[close_pos + self.close.len_utf8()..];
                        continue;
                    }
                }
            }
            out.push(self.open);
            rest = after_open;
        }
        out.push_str(rest);
        out
    }

    fn raw_syntax_of_node(node: &InlineNode) -> String {
        match node {
            InlineNode::InlineMath(m) => format!("${}$", m.latex),
            InlineNode::Citation(g) => {
                let items: Vec<String> = g
                    .items
                    .iter()
                    .map(|item| {
                        let mut s = String::new();
                        if let Some(ref p) = item.prefix {
                            s.push_str(p);
                            s.push(' ');
                        }
                        if g.suppress_author {
                            s.push('-');
                        }
                        s.push('@');
                        s.push_str(&item.key);
                        if let Some(ref loc) = item.locator {
                            s.push_str(", ");
                            s.push_str(loc);
                        } else if let Some(ref suf) = item.suffix {
                            s.push(' ');
                            s.push_str(suf);
                        }
                        s
                    })
                    .collect();
                format!("[{}]", items.join("; "))
            }
            InlineNode::CrossRef(r) => format!("@{}", r.target_label),
            InlineNode::FootnoteRef(f) => format!("[^{}]", f.id),
            InlineNode::Text(r) => r.text.clone(),
            InlineNode::LineBreak => "\n".to_string(),
        }
    }
}

/// Extracts standalone `$$...$$` display math blocks while preserving exact source line numbers
/// and ignoring `$$` inside fenced code blocks.
pub(crate) fn segment_display_math(
    file: &str,
    input: &str,
    line_offset: usize,
) -> Result<Vec<MathSegment>, Vec<Diagnostic>> {
    let lines: Vec<&str> = input.split('\n').collect();
    let mut segments = Vec::new();
    let mut diagnostics = Vec::new();

    let mut md_buf = String::new();
    let mut md_start_line = line_offset;
    let mut in_code_fence: Option<(char, usize)> = None;

    let mut i = 0usize;
    while i < lines.len() {
        let line_no = line_offset + i;
        let line = lines[i].strip_suffix('\r').unwrap_or(lines[i]);
        let trimmed = line.trim();

        if let Some((fence_ch, min_len)) = in_code_fence {
            if is_closing_code_fence(trimmed, fence_ch, min_len) {
                in_code_fence = None;
            }
            push_md_line(&mut md_buf, &mut md_start_line, line_no, line);
            i += 1;
            continue;
        }
        if let Some(fence) = opening_code_fence(trimmed) {
            in_code_fence = Some(fence);
            push_md_line(&mut md_buf, &mut md_start_line, line_no, line);
            i += 1;
            continue;
        }

        if let Some(after_open) = trimmed.strip_prefix("$$") {
            let span = SourceSpan::new(file, line_no, 1);

            // Single-line display math: `$$ ... $$ {#eq:loss}`
            if let Some(close_rel) = find_unescaped_double_dollar(after_open) {
                flush_md_segment(&mut segments, &mut md_buf, md_start_line);
                let latex = after_open[..close_rel].trim().to_string();
                let trailing = after_open[close_rel + 2..].trim();
                if latex.is_empty() {
                    diagnostics.push(Diagnostic::error(
                        "E3033",
                        &span,
                        trimmed,
                        "块级公式内容为空",
                        "请在 `$$ ... $$` 之间填写合法的 LaTeX 公式。",
                    ));
                } else {
                    match parse_display_math_attrs(trailing, &span, trimmed) {
                        Ok((label, numbered, fallback_policy)) => {
                            segments.push(MathSegment::DisplayMath {
                                span,
                                block: DisplayMathBlock {
                                    label,
                                    latex,
                                    numbered,
                                    custom_number: None,
                                    fallback_policy,
                                },
                            });
                        }
                        Err(diag) => diagnostics.push(*diag),
                    }
                }
                i += 1;
                md_start_line = line_offset + i;
                continue;
            }

            // Multi-line display math.
            flush_md_segment(&mut segments, &mut md_buf, md_start_line);
            let mut body_lines = Vec::new();
            if !after_open.trim().is_empty() {
                body_lines.push(after_open.to_string());
            }
            let mut j = i + 1;
            let mut closed = None;
            while j < lines.len() {
                let next_line = lines[j].strip_suffix('\r').unwrap_or(lines[j]);
                let next_trimmed = next_line.trim();
                if let Some(close_pos) = find_unescaped_double_dollar(next_trimmed) {
                    let before = next_trimmed[..close_pos].trim();
                    if !before.is_empty() {
                        body_lines.push(before.to_string());
                    }
                    let trailing = next_trimmed[close_pos + 2..].trim();
                    closed = Some((j, trailing.to_string(), next_trimmed.to_string()));
                    break;
                }
                body_lines.push(next_line.to_string());
                j += 1;
            }

            match closed {
                Some((close_idx, trailing, close_snippet)) => {
                    let close_span = SourceSpan::new(file, line_offset + close_idx, 1);
                    let latex = body_lines.join("\n").trim().to_string();
                    if latex.is_empty() {
                        diagnostics.push(Diagnostic::error(
                            "E3033",
                            &span,
                            "$$ ... $$",
                            "块级公式内容为空",
                            "请在 `$$` 与闭合 `$$` 之间填写合法的 LaTeX 公式。",
                        ));
                    } else {
                        match parse_display_math_attrs(&trailing, &close_span, &close_snippet) {
                            Ok((label, numbered, fallback_policy)) => {
                                segments.push(MathSegment::DisplayMath {
                                    span,
                                    block: DisplayMathBlock {
                                        label,
                                        latex,
                                        numbered,
                                        custom_number: None,
                                        fallback_policy,
                                    },
                                });
                            }
                            Err(diag) => diagnostics.push(*diag),
                        }
                    }
                    i = close_idx + 1;
                    md_start_line = line_offset + i;
                    continue;
                }
                None => {
                    diagnostics.push(Diagnostic::error(
                        "E3031",
                        &span,
                        trimmed,
                        "块级公式 `$$` 未闭合",
                        "请在公式末尾添加独立一行的 `$$`（可选附加 `{#eq:label}`）。",
                    ));
                    break;
                }
            }
        }

        push_md_line(&mut md_buf, &mut md_start_line, line_no, line);
        i += 1;
    }

    flush_md_segment(&mut segments, &mut md_buf, md_start_line);

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    Ok(segments)
}

fn find_unescaped_double_dollar(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'$' && bytes[i + 1] == b'$' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_display_math_attrs(
    trailing: &str,
    span: &SourceSpan,
    snippet: &str,
) -> Result<(Option<String>, bool, MathFallbackPolicy), Box<Diagnostic>> {
    if trailing.is_empty() {
        return Ok((None, true, MathFallbackPolicy::StrictError));
    }
    if !trailing.starts_with('{') || !trailing.ends_with('}') {
        return Err(Box::new(Diagnostic::error(
            "E3034",
            span,
            snippet,
            format!("块级公式闭合标记后存在非法内容 `{trailing}`"),
            "闭合 `$$` 后仅允许可选的属性块，例如 `$$ {#eq:loss}` 或 `$$ {numbered=false}`。",
        )));
    }
    let attrs = parse_attr_block(trailing, span, snippet, "E3034", "E3004")?;
    let mut numbered = true;
    let mut fallback = MathFallbackPolicy::StrictError;

    for (k, v) in attrs.entries {
        match k.as_str() {
            "numbered" => {
                numbered = parse_bool_attr(&k, &v, span, snippet, "E3034")?;
            }
            "fallback" => match v.as_str() {
                "strict-error" => fallback = MathFallbackPolicy::StrictError,
                "allow-fallback-note" => fallback = MathFallbackPolicy::AllowFallbackNote,
                other => {
                    return Err(Box::new(Diagnostic::error(
                        "E3034",
                        span,
                        snippet,
                        format!("非法的公式回退策略 `fallback={other}`"),
                        "仅支持 `fallback=strict-error`（默认）或 `fallback=allow-fallback-note`。",
                    )));
                }
            },
            other => {
                return Err(Box::new(Diagnostic::error(
                    "E3034",
                    span,
                    snippet,
                    format!("未知的块级公式属性 `{other}`"),
                    "块级公式支持 `{#eq:label}`、`numbered=true|false`、`fallback=strict-error|allow-fallback-note`。",
                )));
            }
        }
    }

    Ok((attrs.label, numbered, fallback))
}

/// Scans `input` outside code fences and inline code spans, replacing inline LaTeX `$...$`,
/// citations `[@...]`, and cross-references `@prefix:id` with collision-free sentinels.
pub(crate) fn mask_academic_inlines(
    file: &str,
    input: &str,
    line_offset: usize,
    start_col: usize,
) -> Result<MaskedInlines, Vec<Diagnostic>> {
    let (open, close) = choose_sentinels(input);
    let mut out = String::with_capacity(input.len());
    let mut nodes = Vec::new();
    let mut diagnostics = Vec::new();

    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut line = line_offset;
    let mut col = start_col;
    let mut at_line_start = true;
    let mut in_code_fence: Option<(char, usize)> = None;
    let mut in_code_span: Option<usize> = None;

    while i < bytes.len() {
        // Track fenced code blocks at the beginning of each line.
        if at_line_start && in_code_span.is_none() {
            let line_end = input[i..].find('\n').map_or(input.len(), |p| i + p);
            let raw_line = &input[i..line_end];
            let trimmed = raw_line.strip_suffix('\r').unwrap_or(raw_line).trim();
            if let Some((fence_ch, min_len)) = in_code_fence {
                if is_closing_code_fence(trimmed, fence_ch, min_len) {
                    in_code_fence = None;
                }
                out.push_str(raw_line);
                if line_end < input.len() {
                    out.push('\n');
                    i = line_end + 1;
                    line += 1;
                    col = 1;
                    at_line_start = true;
                } else {
                    i = line_end;
                    at_line_start = false;
                }
                continue;
            }
            if let Some(fence) = opening_code_fence(trimmed) {
                in_code_fence = Some(fence);
                out.push_str(raw_line);
                if line_end < input.len() {
                    out.push('\n');
                    i = line_end + 1;
                    line += 1;
                    col = 1;
                    at_line_start = true;
                } else {
                    i = line_end;
                    at_line_start = false;
                }
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        // Inline backtick code span tracking.
        if ch == '`' {
            let tick_count = count_repeated_byte(bytes, i, b'`');
            out.push_str(&input[i..i + tick_count]);
            match in_code_span {
                None => in_code_span = Some(tick_count),
                Some(open_len) if open_len == tick_count => in_code_span = None,
                Some(_) => {}
            }
            i += tick_count;
            col += tick_count;
            at_line_start = false;
            continue;
        }
        if in_code_span.is_some() {
            out.push(ch);
            if ch == '\n' {
                line += 1;
                col = 1;
                at_line_start = true;
            } else {
                col += 1;
                at_line_start = false;
            }
            i += ch_len;
            continue;
        }

        // Backslash escape for ASCII punctuation (`\$`, `\@`, `\[`, etc.).
        if ch == '\\' && i + 1 < bytes.len() {
            let next_ch = input[i + 1..].chars().next().unwrap();
            if next_ch.is_ascii_punctuation() {
                out.push('\\');
                out.push(next_ch);
                i += 1 + next_ch.len_utf8();
                col += 2;
                at_line_start = false;
                continue;
            }
        }

        // Skip inline double dollar `$$` rather than treating it as empty inline math.
        if ch == '$' && bytes.get(i + 1) == Some(&b'$') {
            out.push_str("$$");
            i += 2;
            col += 2;
            at_line_start = false;
            continue;
        }

        // 1. Inline LaTeX math `$...$`.
        if ch == '$' {
            if let Some((end_idx, latex)) = try_scan_inline_math(input, i) {
                let idx = nodes.len();
                nodes.push(InlineNode::InlineMath(InlineMath {
                    latex,
                    span: SourceSpan::new(file, line, col),
                }));
                out.push(open);
                out.push_str(&idx.to_string());
                out.push(close);

                let consumed = &input[i..end_idx];
                let (nl, end_col) = advance_line_col(line, col, consumed);
                line = nl;
                col = end_col;
                i = end_idx;
                at_line_start = false;
                continue;
            } else if looks_like_unclosed_latex_math(&input[i + 1..]) {
                let snippet = line_excerpt_from(input, i);
                diagnostics.push(Diagnostic::error(
                    "E3032",
                    &SourceSpan::new(file, line, col),
                    snippet,
                    "行内 LaTeX 公式 `$` 疑似未闭合",
                    "请在公式末尾补齐闭合 `$`；若想输出普通美元符号，请转义写作 `\\$`。",
                ));
            }
            out.push('$');
            i += 1;
            col += 1;
            at_line_start = false;
            continue;
        }

        // 2. Footnote references `[^id]` (skip footnote definitions `[^id]:` at line start).
        if ch == '[' && bytes.get(i + 1) == Some(&b'^') && !out.ends_with('!') {
            if let Some((end_idx, fn_id)) =
                try_scan_footnote_ref(input, i, at_line_start_ws(input, i))
            {
                let idx = nodes.len();
                nodes.push(InlineNode::FootnoteRef(dw_model::FootnoteRef {
                    id: fn_id,
                    span: SourceSpan::new(file, line, col),
                }));
                out.push(open);
                out.push_str(&idx.to_string());
                out.push(close);
                col += input[i..end_idx].chars().count();
                i = end_idx;
                at_line_start = false;
                continue;
            }
        }

        // 3. Citations `[@he2016deep; @vaswani2017]`, `[@key, p. 12]`, `[-@key]`.
        if ch == '[' && bytes.get(i + 1) != Some(&b'^') && !out.ends_with('!') {
            if let Some((end_idx, inner)) = scan_balanced_brackets(input, i) {
                let after = input[end_idx..].chars().next();
                let is_md_link = matches!(after, Some('(' | '[' | ':'));
                if !is_md_link && looks_like_citation_group(inner) {
                    let span = SourceSpan::new(file, line, col);
                    match parse_citation_group(inner, &span, &input[i..end_idx]) {
                        Ok(group) => {
                            let idx = nodes.len();
                            nodes.push(InlineNode::Citation(group));
                            out.push(open);
                            out.push_str(&idx.to_string());
                            out.push(close);

                            let consumed = &input[i..end_idx];
                            let (nl, end_col) = advance_line_col(line, col, consumed);
                            line = nl;
                            col = end_col;
                            i = end_idx;
                            at_line_start = false;
                            continue;
                        }
                        Err(diag) => {
                            diagnostics.push(*diag);
                            let consumed = &input[i..end_idx];
                            out.push_str(consumed);
                            let (nl, end_col) = advance_line_col(line, col, consumed);
                            line = nl;
                            col = end_col;
                            i = end_idx;
                            at_line_start = false;
                            continue;
                        }
                    }
                }
            }
        }

        // 3. Cross-references `@fig:acc`, `@tbl:main`, `@eq:loss`, `@sec:intro`.
        if ch == '@' {
            let prev_ch = input[..i].chars().next_back();
            if is_valid_cross_ref_boundary(prev_ch) {
                if let Some((end_idx, label, kind)) = try_scan_cross_ref(input, i) {
                    let idx = nodes.len();
                    nodes.push(InlineNode::CrossRef(CrossRef {
                        target_label: label,
                        kind,
                        span: SourceSpan::new(file, line, col),
                    }));
                    out.push(open);
                    out.push_str(&idx.to_string());
                    out.push(close);
                    col += end_idx - i;
                    i = end_idx;
                    at_line_start = false;
                    continue;
                }
            }
        }

        out.push(ch);
        if ch == '\n' {
            line += 1;
            col = 1;
            at_line_start = true;
        } else {
            col += 1;
            at_line_start = false;
        }
        i += ch_len;
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    Ok(MaskedInlines {
        text: out,
        open,
        close,
        nodes,
    })
}

/// Parses an inline-only Markdown fragment (such as a `Table:` caption or `::: table` cell)
/// into strongly typed `Vec<InlineNode>` supporting bold/italic/code/sub/sup/math/cite/ref/footnote.
pub(crate) fn parse_inline_fragment(
    file: &str,
    line: usize,
    col: usize,
    text: &str,
) -> Result<Vec<InlineNode>, Vec<Diagnostic>> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let masked = mask_academic_inlines(file, text, line, col)?;
    let mut options = Options::empty();
    options.insert(Options::ENABLE_SUPERSCRIPT);
    options.insert(Options::ENABLE_SUBSCRIPT);
    options.insert(Options::ENABLE_FOOTNOTES);

    let parser = Parser::new_ext(&masked.text, options).into_offset_iter();
    let mut inlines = Vec::new();
    let mut pending_runs: Vec<TextRun> = Vec::new();
    let mut style = RunStyle::default();
    let mut diagnostics = Vec::new();

    let flush_runs = |pending: &mut Vec<TextRun>, target: &mut Vec<InlineNode>| {
        if !pending.is_empty() {
            let drained = std::mem::take(pending);
            target.extend(masked.restore_runs_to_inlines(drained));
        }
    };

    for (event, range) in parser {
        let (rel_line, rel_col) = byte_offset_to_line_col(&masked.text, range.start);
        let span = SourceSpan::new(
            file,
            line.saturating_sub(1) + rel_line,
            if rel_line == 1 {
                col.saturating_sub(1) + rel_col
            } else {
                rel_col
            },
        );
        match event {
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph) => {}
            Event::Start(Tag::Strong) => style.bold = true,
            Event::End(TagEnd::Strong) => style.bold = false,
            Event::Start(Tag::Emphasis) => style.italic = true,
            Event::End(TagEnd::Emphasis) => style.italic = false,
            Event::Start(Tag::Superscript) => style.superscript = true,
            Event::End(TagEnd::Superscript) => style.superscript = false,
            Event::Start(Tag::Subscript) => style.subscript = true,
            Event::End(TagEnd::Subscript) => style.subscript = false,
            Event::Code(t) => {
                let mut code_style = style.clone();
                code_style.code = true;
                push_run(&mut pending_runs, &t, &code_style);
            }
            Event::Text(t) => {
                push_run(&mut pending_runs, &t, &style);
            }
            Event::FootnoteReference(id) => {
                flush_runs(&mut pending_runs, &mut inlines);
                inlines.push(InlineNode::FootnoteRef(dw_model::FootnoteRef {
                    id: id.to_string(),
                    span,
                }));
            }
            Event::SoftBreak => {
                let prev_cjk = pending_runs
                    .last()
                    .is_some_and(|r| masked.sentinel_ends_with_cjk_safe(&r.text));
                if !prev_cjk {
                    push_run(&mut pending_runs, " ", &RunStyle::default());
                }
            }
            Event::HardBreak => {
                flush_runs(&mut pending_runs, &mut inlines);
                inlines.push(InlineNode::LineBreak);
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                diagnostics.push(Diagnostic::error(
                    "E1002",
                    &span,
                    text.trim(),
                    "底稿中不允许嵌入原始 HTML 标签",
                    "请改用增强版 Markdown 语义语法。",
                ));
            }
            _ => {}
        }
    }
    flush_runs(&mut pending_runs, &mut inlines);

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    Ok(inlines)
}

fn try_scan_inline_math(input: &str, open_idx: usize) -> Option<(usize, String)> {
    let bytes = input.as_bytes();
    let mut i = open_idx + 1;
    let mut saw_newline = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'\n' {
            if saw_newline {
                // Blank line ends paragraph; do not cross paragraphs.
                return None;
            }
            saw_newline = true;
            i += 1;
            continue;
        }
        if !b.is_ascii_whitespace() {
            saw_newline = false;
        }
        if b == b'$' {
            // Double dollar does not close single-dollar inline math.
            if bytes.get(i + 1) == Some(&b'$') {
                return None;
            }
            let raw_content = &input[open_idx + 1..i];
            let trimmed = raw_content.trim();
            if trimmed.is_empty() {
                return None;
            }
            let after_close = input[i + 1..].chars().next();
            if is_currency_pair(raw_content, after_close) {
                return None;
            }
            return Some((i + 1, trimmed.to_string()));
        }
        i += 1;
    }
    None
}

fn is_currency_pair(raw_content: &str, after_close: Option<char>) -> bool {
    // e.g. `$10 and $20` — second `$` is immediately followed by a digit.
    if after_close.is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    // e.g. `$100 USD`, `$5.99 到 $9.99`, `$10,000` — starts immediately with a digit,
    // contains no math operators, and contains prose indicators (whitespace, CJK, multi-letter words).
    let Some(first) = raw_content.chars().next() else {
        return true;
    };
    if !first.is_ascii_digit() {
        return false;
    }
    let has_math_op = contains_non_currency_math_op(raw_content);
    if has_math_op {
        return false;
    }
    let has_whitespace = raw_content.chars().any(char::is_whitespace);
    let has_cjk = raw_content.chars().any(is_cjk_char);
    let has_comma_space = raw_content.contains(", ") || raw_content.ends_with(',');
    let has_multi_letter_word = raw_content
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|w| w.len() >= 2);
    has_whitespace || has_cjk || has_comma_space || has_multi_letter_word
}

fn contains_non_currency_math_op(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            // Escaped currency `\$` is not a LaTeX math command/operator.
            if chars.get(i + 1) == Some(&'$') {
                i += 2;
                continue;
            }
            return true;
        }
        if matches!(
            c,
            '=' | '+'
                | '-'
                | '*'
                | '/'
                | '^'
                | '_'
                | '<'
                | '>'
                | '{'
                | '}'
                | '('
                | ')'
                | '['
                | ']'
                | '|'
                | '~'
                | '!'
        ) {
            return true;
        }
        i += 1;
    }
    false
}

fn at_line_start_ws(input: &str, idx: usize) -> bool {
    let line_start = input[..idx].rfind('\n').map_or(0, |p| p + 1);
    input[line_start..idx]
        .chars()
        .all(|c| c == ' ' || c == '\t')
}

fn try_scan_footnote_ref(
    input: &str,
    open_idx: usize,
    is_line_start: bool,
) -> Option<(usize, String)> {
    let after = &input[open_idx + 2..];
    let close_rel = after.find(']')?;
    let id = &after[..close_rel];
    if id.is_empty()
        || id
            .chars()
            .any(|c| c.is_whitespace() || c == '[' || c == ']')
    {
        return None;
    }
    let end_idx = open_idx + 2 + close_rel + 1;
    // Leave `[^id]:` at line start for `pulldown-cmark` to parse as a `FootnoteDefinition`.
    if is_line_start && input.as_bytes().get(end_idx) == Some(&b':') {
        return None;
    }
    // Leave `[^id](url)` or `[^id][ref]` as normal Markdown links.
    if matches!(input.as_bytes().get(end_idx), Some(b'(' | b'[')) {
        return None;
    }
    Some((end_idx, id.to_string()))
}

fn looks_like_unclosed_latex_math(after_dollar: &str) -> bool {
    // Only trigger high-confidence unclosed inline math errors when starting with `\cmd`
    // (avoids false positives on `$100`, `$HOME`, `$PATH`).
    if let Some(rest) = after_dollar.strip_prefix('\\') {
        return rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    }
    false
}

fn scan_balanced_brackets(input: &str, open_idx: usize) -> Option<(usize, &str)> {
    let bytes = input.as_bytes();
    let mut i = open_idx + 1;
    let mut depth = 1usize;
    let mut saw_newline = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'\n' {
            if saw_newline {
                return None;
            }
            saw_newline = true;
            i += 1;
            continue;
        }
        if !b.is_ascii_whitespace() {
            saw_newline = false;
        }
        if b == b'[' {
            depth += 1;
        } else if b == b']' {
            depth -= 1;
            if depth == 0 {
                return Some((i + 1, &input[open_idx + 1..i]));
            }
        }
        i += 1;
    }
    None
}

fn looks_like_citation_group(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    // High-confidence triggers: starts with `@` or `-@`, or contains a `;`-separated
    // item with a standalone `@key` / `-@key` marker.
    trimmed.split(';').any(|part| {
        let p = part.trim();
        if p.starts_with('@') || p.starts_with("-@") {
            return true;
        }
        let chars: Vec<char> = p.chars().collect();
        for idx in 1..chars.len() {
            if chars[idx] == '@' && chars[idx - 1].is_whitespace() {
                return true;
            }
            if chars[idx] == '@'
                && chars[idx - 1] == '-'
                && (idx == 1 || chars[idx - 2].is_whitespace())
            {
                return true;
            }
        }
        false
    })
}

fn parse_citation_group(
    inner: &str,
    span: &SourceSpan,
    snippet: &str,
) -> Result<CitationGroup, Box<Diagnostic>> {
    let mut items = Vec::new();
    let mut suppress_flags = Vec::new();

    for raw_part in inner.split(';') {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(Box::new(Diagnostic::error(
                "E3051",
                span,
                snippet,
                "文献引用中存在空的引用项",
                "请移除多余的分号 `;`，例如 `[@he2016deep; @vaswani2017]`。",
            )));
        }

        let (prefix_raw, marker_start, is_suppress) =
            find_citation_marker(part).ok_or_else(|| {
                Box::new(Diagnostic::error(
                    "E3051",
                    span,
                    snippet,
                    format!("文献引用项 `{part}` 缺少 `@key` 引用键"),
                    "每个分号分隔的引用项须包含文献键，例如 `[@he2016deep; @vaswani2017]` 或 `[@key, p. 12]`。",
                ))
            })?;

        let after_at = &part[marker_start..];
        let key_len = after_at
            .find(|c: char| !is_cite_key_char(c))
            .unwrap_or(after_at.len());
        let raw_key = &after_at[..key_len];
        let key = raw_key.trim_end_matches(['.', ':', ';']);

        if key.is_empty()
            || !key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(Box::new(Diagnostic::error(
                "E3051",
                span,
                snippet,
                format!("非法的文献引用键 `@{raw_key}`"),
                "文献键须以字母、数字或下划线开头，例如 `[@he2016deep]` 或 `[@key, p. 12]`。",
            )));
        }

        let consumed_key_len = key.len();
        let rest = after_at[consumed_key_len..].trim();
        let (locator, suffix) = parse_citation_locator_and_suffix(rest);
        let prefix = if prefix_raw.is_empty() {
            None
        } else {
            Some(prefix_raw.to_string())
        };

        suppress_flags.push(is_suppress);
        items.push(CitationItem {
            key: key.to_string(),
            prefix,
            locator,
            suffix,
        });
    }

    if items.is_empty() {
        return Err(Box::new(Diagnostic::error(
            "E3051",
            span,
            snippet,
            "文献引用不能为空",
            "请指定至少一个文献键，例如 `[@he2016deep]`。",
        )));
    }

    let suppress_author = suppress_flags.iter().all(|&f| f);
    Ok(CitationGroup {
        items,
        suppress_author,
        span: span.clone(),
    })
}

fn find_citation_marker(part: &str) -> Option<(&str, usize, bool)> {
    let bytes = part.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len()
            && bytes[i] == b'-'
            && bytes[i + 1] == b'@'
            && (i == 0
                || part[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace))
        {
            return Some((part[..i].trim(), i + 2, true));
        }
        if bytes[i] == b'@'
            && (i == 0
                || part[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace))
        {
            return Some((part[..i].trim(), i + 1, false));
        }
        i += 1;
    }
    None
}

fn parse_citation_locator_and_suffix(rest: &str) -> (Option<String>, Option<String>) {
    if rest.is_empty() {
        return (None, None);
    }
    if let Some(after_comma) = rest.strip_prefix(',') {
        let tail = after_comma.trim();
        if tail.is_empty() {
            return (None, None);
        }
        if looks_like_locator(tail) {
            return (Some(tail.to_string()), None);
        }
        return (None, Some(tail.to_string()));
    }
    (None, Some(rest.to_string()))
}

fn looks_like_locator(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    const LOCATOR_PREFIXES: &[&str] = &[
        "p.", "pp.", "ch.", "chap.", "sec.", "fig.", "tbl.", "eq.", "vol.", "no.", "art.", "para.",
        "l.", "ll.", "page ", "pages ", "第",
    ];
    s.chars().next().is_some_and(|c| c.is_ascii_digit())
        || LOCATOR_PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn is_cite_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.' | '+' | '-' | '/')
}

fn is_valid_cross_ref_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => {
            // Reject emails like `foo@bar.com` or `user.name@dept:1`, while allowing
            // Chinese characters (`见图@fig:acc`), whitespace, and opening punctuation.
            !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-' | '%' | '\\'))
        }
    }
}

fn try_scan_cross_ref(input: &str, at_idx: usize) -> Option<(usize, String, CrossRefTargetKind)> {
    let after_at = &input[at_idx + 1..];
    let mut len = 0usize;
    for ch in after_at.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, ':' | '-' | '_') {
            len += ch.len_utf8();
        } else {
            break;
        }
    }
    if len == 0 {
        return None;
    }
    let raw = &after_at[..len];
    let label = raw.trim_end_matches([':', '-']);
    let (prefix, suffix) = label.split_once(':')?;
    if prefix.is_empty()
        || suffix.is_empty()
        || !prefix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    let kind = match prefix.to_ascii_lowercase().as_str() {
        "fig" | "figure" => CrossRefTargetKind::Figure,
        "tbl" | "table" | "tab" => CrossRefTargetKind::Table,
        "eq" | "eqn" | "equation" => CrossRefTargetKind::Equation,
        "sec" | "section" | "app" | "appendix" | "ch" | "chap" => CrossRefTargetKind::Section,
        "fn" | "footnote" => CrossRefTargetKind::Footnote,
        _ => CrossRefTargetKind::Other,
    };
    Some((at_idx + 1 + label.len(), label.to_string(), kind))
}

fn choose_sentinels(input: &str) -> (char, char) {
    const CANDIDATES: &[(char, char)] = &[
        ('\u{E000}', '\u{E001}'),
        ('\u{E002}', '\u{E003}'),
        ('\u{E004}', '\u{E005}'),
        ('\u{F0000}', '\u{F0001}'),
    ];
    for &(o, c) in CANDIDATES {
        if !input.contains(o) && !input.contains(c) {
            return (o, c);
        }
    }
    ('\u{10FF00}', '\u{10FF01}')
}

fn count_repeated_byte(bytes: &[u8], start: usize, target: u8) -> usize {
    let mut n = 0;
    while start + n < bytes.len() && bytes[start + n] == target {
        n += 1;
    }
    n
}

fn advance_line_col(mut line: usize, mut col: usize, s: &str) -> (usize, usize) {
    for ch in s.chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn line_excerpt_from(input: &str, start_idx: usize) -> String {
    let end = input[start_idx..]
        .find('\n')
        .map_or(input.len(), |p| start_idx + p);
    input[start_idx..end].trim().to_string()
}

/// `pulldown-cmark` 0.13 disables intraword `~` and `^` (e.g. `H~2~O`, `x^2^`).
/// This pass converts paired non-empty, whitespace-free `~...~` / `^...^` inside non-code text.
fn expand_intraword_scripts_single(text: &str, style: &RunStyle) -> Vec<TextRun> {
    if style.code || style.subscript || style.superscript {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![TextRun {
                text: text.to_string(),
                style: style.clone(),
            }]
        };
    }

    let mut out: Vec<TextRun> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut plain = String::new();
    while i < chars.len() {
        let ch = chars[i];
        if (ch == '~' || ch == '^')
            && (i == 0 || chars[i - 1] != ch)
            && chars.get(i + 1) != Some(&ch)
        {
            if let Some(close_rel) = chars[i + 1..]
                .iter()
                .position(|&c| c == ch || c.is_whitespace())
            {
                let close = i + 1 + close_rel;
                if chars[close] == ch && close > i + 1 {
                    if !plain.is_empty() {
                        push_run(&mut out, &std::mem::take(&mut plain), style);
                    }
                    let inner: String = chars[i + 1..close].iter().collect();
                    let mut script_style = style.clone();
                    if ch == '~' {
                        script_style.subscript = true;
                    } else {
                        script_style.superscript = true;
                    }
                    push_run(&mut out, &inner, &script_style);
                    i = close + 1;
                    continue;
                }
            }
        }
        plain.push(ch);
        i += 1;
    }
    if !plain.is_empty() {
        push_run(&mut out, &plain, style);
    }
    out
}

pub(crate) fn push_run(out: &mut Vec<TextRun>, text: &str, style: &RunStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if &last.style == style {
            last.text.push_str(text);
            return;
        }
    }
    out.push(TextRun {
        text: text.to_string(),
        style: style.clone(),
    });
}

fn push_inline_text(out: &mut Vec<InlineNode>, text: String, style: &RunStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(InlineNode::Text(last)) = out.last_mut() {
        if &last.style == style {
            last.text.push_str(&text);
            return;
        }
    }
    out.push(InlineNode::Text(TextRun {
        text,
        style: style.clone(),
    }));
}

fn push_md_line(buf: &mut String, start_line: &mut usize, line_no: usize, line: &str) {
    if buf.is_empty() {
        *start_line = line_no;
    }
    buf.push_str(line);
    buf.push('\n');
}

fn flush_md_segment(segments: &mut Vec<MathSegment>, buf: &mut String, start_line: usize) {
    if !buf.trim().is_empty() {
        segments.push(MathSegment::Markdown {
            start_line,
            content: std::mem::take(buf),
        });
    } else {
        buf.clear();
    }
}

pub(crate) fn opening_code_fence(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

pub(crate) fn is_closing_code_fence(trimmed: &str, fence_ch: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

pub(crate) fn is_cjk_char(ch: char) -> bool {
    matches!(ch, '\u{4E00}'..='\u{9FFF}' | '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}')
}
