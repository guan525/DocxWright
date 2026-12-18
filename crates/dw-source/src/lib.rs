pub mod lint;
pub mod slots;
pub mod style;

pub use lint::check_document_lints;
pub use style::{
    parse_cli_override, plan_style_change, resolve_style_target, resolve_styles,
    save_project_config, validate_and_canonicalize_plan, PAGE_PROPERTIES, ROLE_PROPERTIES,
};

use dw_model::{
    deterministic_para_id, ensure_unique_para_ids, Block, BlockKind, Diagnostic, Document,
    InlineNode, ProjectConfig, RunStyle, SemanticRole, SourceSpan, TextRun, SCHEMA_VERSION,
};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use slots::{segment_semantic_slots, SourceSegment};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Loads and validates `docxwright.toml` from a project directory.
pub fn load_project_config(project_dir: &Path) -> Result<ProjectConfig, Vec<Diagnostic>> {
    let config_path = project_dir.join("docxwright.toml");
    let display_path = config_path.display().to_string();
    let content = fs::read_to_string(&config_path).map_err(|err| {
        vec![Diagnostic::error(
            "E0001",
            &SourceSpan::new(&display_path, 1, 1),
            "",
            format!("无法读取项目配置文件: {err}"),
            "请确认项目根目录存在 docxwright.toml，或先运行 `docxwright init`。",
        )]
    })?;

    toml::from_str::<ProjectConfig>(&content).map_err(|err| {
        let (line, col) = err
            .span()
            .map(|r| byte_offset_to_line_col(&content, r.start))
            .unwrap_or((1, 1));
        vec![Diagnostic::error(
            "E0002",
            &SourceSpan::new(&display_path, line, col),
            line_snippet(&content, line),
            format!("docxwright.toml 解析失败: {}", err.message()),
            "请检查 TOML 键名、引号和缩进格式。",
        )]
    })
}

/// Discovers and parses all Markdown files inside the configured `manuscript_dir` in lexical order.
pub fn load_project_document(
    project_dir: &Path,
    config: &ProjectConfig,
) -> Result<Document, Vec<Diagnostic>> {
    let manuscript_dir = project_dir.join(&config.project.manuscript_dir);
    let display_dir = manuscript_dir.display().to_string();
    let mut files = collect_markdown_files(&manuscript_dir).map_err(|err| {
        vec![Diagnostic::error(
            "E0003",
            &SourceSpan::new(&display_dir, 1, 1),
            "",
            format!("无法读取底稿目录: {err}"),
            "请确认 docxwright.toml 中的 `project.manuscript_dir` 目录存在且可读。",
        )]
    })?;
    files.sort();

    if files.is_empty() {
        return Err(vec![Diagnostic::error(
            "E0004",
            &SourceSpan::new(&display_dir, 1, 1),
            "",
            "底稿目录中没有找到任何 .md 文件",
            "请在 manuscript/ 目录下添加至少一个 Markdown 文件（如 01-main.md）。",
        )]);
    }

    let mut all_blocks = Vec::new();
    let mut all_diagnostics = Vec::new();
    let mut seen_labels = BTreeSet::new();
    let mut next_index = 0usize;

    for path in files {
        let rel = path
            .strip_prefix(project_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let content = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                all_diagnostics.push(Diagnostic::error(
                    "E0005",
                    &SourceSpan::new(&rel, 1, 1),
                    "",
                    format!("无法读取底稿文件: {err}"),
                    "请检查文件编码（应为 UTF-8）及读取权限。",
                ));
                continue;
            }
        };

        match parse_markdown(&rel, &content, next_index) {
            Ok(blocks) => {
                for block in blocks {
                    let mut dup_found = false;
                    if let Some(ref label) = block.label {
                        if !seen_labels.insert(label.clone()) {
                            all_diagnostics.push(Diagnostic::error(
                                "E1003",
                                &block.span,
                                block.plain_text(),
                                format!("重复的标签 `#{label}`"),
                                "请确保全文每个 `{#...}` 标签唯一。",
                            ));
                            dup_found = true;
                        }
                    }
                    if let BlockKind::Slot { ref children, .. } = block.kind {
                        for child in children {
                            if let Some(ref label) = child.label {
                                if !seen_labels.insert(label.clone()) {
                                    all_diagnostics.push(Diagnostic::error(
                                        "E1003",
                                        &child.span,
                                        child.plain_text(),
                                        format!("重复的标签 `#{label}`"),
                                        "请确保全文每个 `{#...}` 标签唯一。",
                                    ));
                                    dup_found = true;
                                }
                            }
                        }
                    }
                    if !dup_found {
                        next_index += 1;
                        if let BlockKind::Slot { ref children, .. } = block.kind {
                            next_index += children.len();
                        }
                        all_blocks.push(block);
                    }
                }
            }
            Err(diags) => all_diagnostics.extend(diags),
        }
    }

    if !all_diagnostics.is_empty() {
        return Err(all_diagnostics);
    }

    ensure_unique_para_ids(&mut all_blocks);

    Ok(Document {
        schema_version: SCHEMA_VERSION.to_string(),
        title: config.project.title.clone(),
        language: config.project.language.clone(),
        blocks: all_blocks,
        footnotes: Vec::new(),
    })
}

fn collect_markdown_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            files.push(path);
        }
    }
    Ok(files)
}

/// Parses a single enhanced Markdown document into strongly typed semantic blocks.
/// Phase 1 supports headings (1..=6 with optional `{#label}`), paragraphs, block quotes,
/// simple lists, semantic slots (`::: abstract`, `::: highlights`, `::: credit`,
/// `::: acknowledgments`, `::: biographies`), and inline bold/italic/code/superscript/subscript.
/// Unsupported constructs fail fast with exact file/line/column diagnostics.
pub fn parse_markdown(
    file: &str,
    input: &str,
    start_index: usize,
) -> Result<Vec<Block>, Vec<Diagnostic>> {
    let segments = segment_semantic_slots(file, input)?;
    let mut blocks = Vec::new();
    let mut diagnostics = Vec::new();
    let mut block_index = start_index;

    for segment in segments {
        match segment {
            SourceSegment::Markdown {
                start_line,
                content,
            } => match parse_markdown_segment(file, &content, start_line, block_index, None) {
                Ok(parsed) => {
                    block_index += parsed.len();
                    blocks.extend(parsed);
                }
                Err(diags) => diagnostics.extend(diags),
            },
            SourceSegment::Slot {
                start_line,
                content_start_line,
                kind,
                lang,
                blind_hide,
                content,
            } => {
                let slot_role = kind.default_role();
                let slot_id = format!("slot-{}-{:04}", kind.as_str(), block_index + 1);
                let slot_para_id = deterministic_para_id(&slot_id, block_index);
                block_index += 1;

                let children = match parse_markdown_segment(
                    file,
                    &content,
                    content_start_line,
                    block_index,
                    Some(slot_role),
                ) {
                    Ok(mut child_blocks) => {
                        for child in &mut child_blocks {
                            // Keep headings distinguishable if placed inside a slot, otherwise adopt slot role.
                            if !matches!(child.kind, BlockKind::Heading { .. }) {
                                child.role = slot_role;
                            }
                        }
                        block_index += child_blocks.len();
                        child_blocks
                    }
                    Err(diags) => {
                        diagnostics.extend(diags);
                        Vec::new()
                    }
                };

                blocks.push(Block {
                    id: slot_id,
                    para_id: slot_para_id,
                    role: slot_role,
                    kind: BlockKind::Slot {
                        slot_kind: kind,
                        lang,
                        blind_hide,
                        children,
                    },
                    label: None,
                    inlines: Vec::new(),
                    span: SourceSpan::new(file, start_line, 1),
                });
            }
        }
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    ensure_unique_para_ids(&mut blocks);
    Ok(blocks)
}

fn parse_markdown_segment(
    file: &str,
    input: &str,
    line_offset: usize,
    start_index: usize,
    default_body_role: Option<SemanticRole>,
) -> Result<Vec<Block>, Vec<Diagnostic>> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_SUPERSCRIPT);
    options.insert(Options::ENABLE_SUBSCRIPT);

    let parser = Parser::new_ext(input, options).into_offset_iter();
    let mut blocks = Vec::new();
    let mut diagnostics = Vec::new();

    let mut active_block: Option<ActiveBlock> = None;
    let mut style_stack = RunStyle::default();
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut blockquote_depth: usize = 0;
    let mut block_index = start_index;

    let body_role = default_body_role.unwrap_or(SemanticRole::Body);

    for (event, range) in parser {
        let (rel_line, col) = byte_offset_to_line_col(input, range.start);
        let line = line_offset.saturating_sub(1) + rel_line;
        let span = SourceSpan::new(file, line, col);

        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                let lvl = heading_level_to_u8(level);
                active_block = Some(ActiveBlock::new(
                    SemanticRole::from_heading_level(lvl).unwrap_or(SemanticRole::Heading1),
                    BlockKind::Heading { level: lvl },
                    span,
                ));
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(mut ab) = active_block.take() {
                    if let Err(diag) = extract_trailing_heading_label(&mut ab) {
                        diagnostics.push(*diag);
                    }
                    blocks.push(ab.finish(file, block_index));
                    block_index += 1;
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                blockquote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                blockquote_depth = blockquote_depth.saturating_sub(1);
            }
            Event::Start(Tag::Paragraph) => {
                // Inside a list item, paragraphs continue the active list item block.
                if active_block.is_none() {
                    let (role, kind) = if blockquote_depth > 0 {
                        (SemanticRole::BlockQuote, BlockKind::BlockQuote)
                    } else {
                        (body_role, BlockKind::Paragraph)
                    };
                    active_block = Some(ActiveBlock::new(role, kind, span));
                } else if let Some(ref mut ab) = active_block {
                    if !ab.runs.is_empty() {
                        ab.push_text(" ", &RunStyle::default());
                    }
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if list_stack.is_empty() {
                    if let Some(ab) = active_block.take() {
                        if !ab.runs.is_empty() {
                            blocks.push(ab.finish(file, block_index));
                            block_index += 1;
                        }
                    }
                }
            }
            Event::Start(Tag::List(start_num)) => {
                list_stack.push(start_num);
            }
            Event::End(TagEnd::List(_)) => {
                list_stack.pop();
            }
            Event::Start(Tag::Item) => {
                let level = list_stack.len().saturating_sub(1) as u8;
                let (ordered, index, prefix) = match list_stack.last_mut() {
                    Some(Some(num)) => {
                        let current = *num;
                        *num += 1;
                        (true, Some(current), format!("{current}. "))
                    }
                    _ => (false, None, "• ".to_string()),
                };
                let role = default_body_role.unwrap_or(SemanticRole::ListItem);
                let mut ab = ActiveBlock::new(
                    role,
                    BlockKind::ListItem {
                        ordered,
                        index,
                        level,
                    },
                    span,
                );
                ab.push_text(&prefix, &RunStyle::default());
                active_block = Some(ab);
            }
            Event::End(TagEnd::Item) => {
                if let Some(ab) = active_block.take() {
                    blocks.push(ab.finish(file, block_index));
                    block_index += 1;
                }
            }
            Event::Start(Tag::Strong) => style_stack.bold = true,
            Event::End(TagEnd::Strong) => style_stack.bold = false,
            Event::Start(Tag::Emphasis) => style_stack.italic = true,
            Event::End(TagEnd::Emphasis) => style_stack.italic = false,
            Event::Start(Tag::Superscript) => style_stack.superscript = true,
            Event::End(TagEnd::Superscript) => style_stack.superscript = false,
            Event::Start(Tag::Subscript) => style_stack.subscript = true,
            Event::End(TagEnd::Subscript) => style_stack.subscript = false,
            Event::Code(text) => {
                let mut code_style = style_stack.clone();
                code_style.code = true;
                if let Some(ref mut ab) = active_block {
                    ab.push_text(&text, &code_style);
                }
            }
            Event::Text(text) => {
                if let Some(ref mut ab) = active_block {
                    ab.push_text(&text, &style_stack);
                }
            }
            Event::SoftBreak => {
                if let Some(ref mut ab) = active_block {
                    let prev_is_cjk = ab
                        .runs
                        .last()
                        .and_then(|r| r.text.chars().last())
                        .is_some_and(is_cjk_char);
                    if !prev_is_cjk {
                        ab.push_text(" ", &RunStyle::default());
                    }
                }
            }
            Event::HardBreak => {
                if let Some(ref mut ab) = active_block {
                    ab.push_text("\n", &RunStyle::default());
                }
            }
            Event::Start(unsupported) => {
                diagnostics.push(Diagnostic::error(
                    "E1001",
                    &span,
                    line_snippet(input, rel_line),
                    format!("当前阶段暂不支持该 Markdown 块/行内语法: {:?}", unsupported),
                    "表格、图片、公式、脚注与引用将在 Phase 2 支持；请先使用标题、段落、引文块、语义槽位、列表与基础行内格式。",
                ));
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                diagnostics.push(Diagnostic::error(
                    "E1002",
                    &span,
                    line_snippet(input, rel_line),
                    "底稿中不允许嵌入原始 HTML 标签",
                    "请改用增强版 Markdown 语义语法或模板规则控制排版。",
                ));
            }
            _ => {}
        }
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    Ok(blocks)
}

struct ActiveBlock {
    role: SemanticRole,
    kind: BlockKind,
    label: Option<String>,
    runs: Vec<TextRun>,
    span: SourceSpan,
}

impl ActiveBlock {
    fn new(role: SemanticRole, kind: BlockKind, span: SourceSpan) -> Self {
        Self {
            role,
            kind,
            label: None,
            runs: Vec::new(),
            span,
        }
    }

    fn push_text(&mut self, text: &str, style: &RunStyle) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.runs.last_mut() {
            if &last.style == style {
                last.text.push_str(text);
                return;
            }
        }
        self.runs.push(TextRun {
            text: text.to_string(),
            style: style.clone(),
        });
    }

    fn finish(mut self, file: &str, index: usize) -> Block {
        self.runs = expand_intraword_scripts(self.runs);
        let seed_source = self.label.as_deref().unwrap_or(file);
        let id = self
            .label
            .clone()
            .unwrap_or_else(|| format!("blk-{:04}", index + 1));
        let para_id = deterministic_para_id(seed_source, index);
        Block {
            id,
            para_id,
            role: self.role,
            kind: self.kind,
            label: self.label,
            inlines: self.runs.into_iter().map(InlineNode::Text).collect(),
            span: self.span,
        }
    }
}

/// `pulldown-cmark` 0.13 disables intraword `~` and `^` (e.g. `H~2~O`, `x^2^`).
/// This pass converts paired non-empty, whitespace-free `~...~` / `^...^` inside non-code runs.
fn expand_intraword_scripts(runs: Vec<TextRun>) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = Vec::with_capacity(runs.len());
    for run in runs {
        if run.style.code || run.style.subscript || run.style.superscript {
            push_merged_run(&mut out, run.text, &run.style);
            continue;
        }
        let chars: Vec<char> = run.text.chars().collect();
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
                            push_merged_run(&mut out, std::mem::take(&mut plain), &run.style);
                        }
                        let inner: String = chars[i + 1..close].iter().collect();
                        let mut script_style = run.style.clone();
                        if ch == '~' {
                            script_style.subscript = true;
                        } else {
                            script_style.superscript = true;
                        }
                        push_merged_run(&mut out, inner, &script_style);
                        i = close + 1;
                        continue;
                    }
                }
            }
            plain.push(ch);
            i += 1;
        }
        if !plain.is_empty() {
            push_merged_run(&mut out, plain, &run.style);
        }
    }
    out
}

fn push_merged_run(out: &mut Vec<TextRun>, text: String, style: &RunStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if &last.style == style {
            last.text.push_str(&text);
            return;
        }
    }
    out.push(TextRun {
        text,
        style: style.clone(),
    });
}

fn extract_trailing_heading_label(ab: &mut ActiveBlock) -> Result<(), Box<Diagnostic>> {
    let Some(last) = ab.runs.last_mut() else {
        return Ok(());
    };
    let trimmed = last.text.trim_end();
    if !trimmed.ends_with('}') {
        return Ok(());
    }
    let Some(open_idx) = trimmed.rfind("{#") else {
        return Ok(());
    };
    let label_body = &trimmed[open_idx + 2..trimmed.len() - 1];
    if label_body.is_empty()
        || !label_body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
    {
        return Err(Box::new(Diagnostic::error(
            "E1004",
            &ab.span,
            last.text.clone(),
            format!("非法的标题标签语法 `{{#{label_body}}}`"),
            "标签仅允许 ASCII 字母、数字、冒号 `:`、短横线 `-` 与下划线 `_`，例如 `{#sec:intro}`。",
        )));
    }
    ab.label = Some(label_body.to_string());
    let kept = trimmed[..open_idx].trim_end().to_string();
    if kept.is_empty() {
        ab.runs.pop();
    } else {
        last.text = kept;
    }
    Ok(())
}

fn heading_level_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn is_cjk_char(ch: char) -> bool {
    matches!(ch, '\u{4E00}'..='\u{9FFF}' | '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}')
}

pub(crate) fn byte_offset_to_line_col(input: &str, byte_offset: usize) -> (usize, usize) {
    let clamped = byte_offset.min(input.len());
    let prefix = &input[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rsplit('\n')
        .next()
        .map(|s| s.chars().count() + 1)
        .unwrap_or(1);
    (line, col)
}

pub(crate) fn line_snippet(input: &str, line: usize) -> String {
    input
        .lines()
        .nth(line.saturating_sub(1))
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_labels_and_inline_styles() {
        let src = "# 引言 {#sec:intro}\n\n这里有**加粗**、*斜体*、`cargo test`、H~2~O 与 x^2^。\n\n## 背景\n\n1. 第一点\n2. 第二点\n";
        let blocks = parse_markdown("01.md", src, 0).expect("should parse cleanly");
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].role, SemanticRole::Heading1);
        assert_eq!(blocks[0].label.as_deref(), Some("sec:intro"));
        assert_eq!(blocks[0].plain_text(), "引言");
        assert!(blocks[1]
            .text_runs()
            .iter()
            .any(|r| r.style.bold && r.text == "加粗"));
        assert!(blocks[1]
            .text_runs()
            .iter()
            .any(|r| r.style.italic && r.text == "斜体"));
        assert!(blocks[1]
            .text_runs()
            .iter()
            .any(|r| r.style.code && r.text == "cargo test"));
        assert!(blocks[1]
            .text_runs()
            .iter()
            .any(|r| r.style.subscript && r.text == "2"));
        assert!(blocks[1]
            .text_runs()
            .iter()
            .any(|r| r.style.superscript && r.text == "2"));
        assert_eq!(blocks[3].role, SemanticRole::ListItem);
        assert_eq!(blocks[3].plain_text(), "1. 第一点");
        assert_eq!(blocks[4].plain_text(), "2. 第二点");
    }

    #[test]
    fn parses_semantic_slots_and_block_quotes_with_exact_lines() {
        let src = "# 引言\n\n::: abstract {lang=zh}\n这是中文摘要。\n:::\n\n> 一段法学经典引文。\n";
        let blocks = parse_markdown("01.md", src, 0).expect("should parse");
        assert_eq!(blocks.len(), 3);
        match &blocks[1].kind {
            BlockKind::Slot {
                lang,
                blind_hide,
                children,
                ..
            } => {
                assert_eq!(lang.as_deref(), Some("zh"));
                assert!(!blind_hide);
                assert_eq!(children.len(), 1);
                assert_eq!(children[0].role, SemanticRole::Abstract);
                assert_eq!(children[0].span.line, 4);
                assert_eq!(children[0].plain_text(), "这是中文摘要。");
            }
            _ => panic!("expected slot block"),
        }
        assert_eq!(blocks[2].role, SemanticRole::BlockQuote);
        assert_eq!(blocks[2].kind, BlockKind::BlockQuote);
        assert_eq!(blocks[2].span.line, 7);
    }

    #[test]
    fn minimal_paper_fixture_passes_lint_cleanly() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/minimal_paper.md");
        let src = fs::read_to_string(path).expect("read fixture");
        let blocks = parse_markdown("minimal_paper.md", &src, 0).expect("parse ok");
        let doc = Document {
            schema_version: SCHEMA_VERSION.to_string(),
            title: "minimal".to_string(),
            language: "zh-CN".to_string(),
            blocks,
            footnotes: Vec::new(),
        };
        let diags = check_document_lints(&doc);
        assert!(diags.is_empty(), "unexpected lint diagnostics: {diags:?}");
    }

    #[test]
    fn rejects_invalid_heading_label_strictly() {
        let src = "# 标题 {#bad label!}\n";
        let diags = parse_markdown("01.md", src, 0).expect_err("should fail fast");
        assert_eq!(diags[0].code, "E1004");
        assert_eq!(diags[0].line, 1);
    }

    #[test]
    fn rejects_raw_html_strictly() {
        let src = "正文 <span>bad</span>\n";
        let diags = parse_markdown("01.md", src, 0).expect_err("should reject html");
        assert_eq!(diags[0].code, "E1002");
    }
}
