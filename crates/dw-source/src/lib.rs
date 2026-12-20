mod attrs;
mod figure;
mod inline;
pub mod lint;
pub mod slots;
pub mod style;
pub mod table;

pub use lint::{
    check_document_lints, check_document_lints_with_project_dir, collect_citation_keys,
};
pub use style::{
    parse_cli_override, plan_style_change, resolve_style_target, resolve_styles,
    save_project_config, validate_and_canonicalize_plan, PAGE_PROPERTIES, ROLE_PROPERTIES,
};
pub use table::validate_table_grid;

use attrs::validate_label;
use dw_model::{
    deterministic_para_id, ensure_unique_para_ids, Block, BlockKind, Diagnostic, Document,
    FootnoteDef, FootnoteRef, InlineNode, ProjectConfig, RunStyle, SemanticRole, SourceSpan,
    TableBlock, TableCell, TableColumnSpec, TableRow, TableStyleKind, TableVerticalAlign,
    TextAlignment, TextRun, SCHEMA_VERSION,
};
use figure::build_figure_block;
use inline::{mask_academic_inlines, push_run, segment_display_math, MaskedInlines, MathSegment};
use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use slots::{segment_semantic_slots, SourceSegment};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use table::{check_pipe_table_column_counts, parse_extended_table, parse_table_caption_header};

/// Parsed result of a single enhanced Markdown file (blocks + extracted footnote definitions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMarkdown {
    pub blocks: Vec<Block>,
    pub footnotes: Vec<FootnoteDef>,
}

/// Loads and validates `docxwright.toml` from a project directory.
pub fn load_project_config(project_dir: &Path) -> Result<ProjectConfig, Vec<Diagnostic>> {
    let config_path = project_dir.join("docxwright.toml");
    let display_path = config_path.display().to_string();
    let raw_content = fs::read_to_string(&config_path).map_err(|err| {
        vec![Diagnostic::error(
            "E0001",
            &SourceSpan::new(&display_path, 1, 1),
            "",
            format!("无法读取项目配置文件: {err}"),
            "请确认项目根目录存在 docxwright.toml，或先运行 `docxwright init`。",
        )]
    })?;
    let content = dw_model::strip_utf8_bom(&raw_content);

    toml::from_str::<ProjectConfig>(content).map_err(|err| {
        let (line, col) = err
            .span()
            .map(|r| byte_offset_to_line_col(content, r.start))
            .unwrap_or((1, 1));
        vec![Diagnostic::error(
            "E0002",
            &SourceSpan::new(&display_path, line, col),
            line_snippet(content, line),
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
    let mut all_footnotes = Vec::new();
    let mut all_diagnostics = Vec::new();
    let mut seen_labels = BTreeSet::new();
    let mut seen_footnotes: BTreeMap<String, SourceSpan> = BTreeMap::new();
    let mut next_index = 0usize;

    for path in files {
        let rel = path
            .strip_prefix(project_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let raw_content = match fs::read_to_string(&path) {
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
        let content = dw_model::strip_utf8_bom(&raw_content);

        match parse_markdown_document_with_project_dir(&rel, content, next_index, Some(project_dir))
        {
            Ok(parsed) => {
                for block in parsed.blocks {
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

                for def in parsed.footnotes {
                    if let Some(existing) = seen_footnotes.get(&def.id) {
                        all_diagnostics.push(Diagnostic::error(
                            "E3041",
                            &def.span,
                            format!("[^{}]:", def.id),
                            format!(
                                "重复的脚注定义 `[^{}]`（已在 {}:{}:{} 定义）",
                                def.id, existing.file, existing.line, existing.column
                            ),
                            "请合并或重命名重复的脚注 ID，确保全文每个脚注定义唯一。",
                        ));
                    } else {
                        seen_footnotes.insert(def.id.clone(), def.span.clone());
                        all_footnotes.push(def);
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
        footnotes: all_footnotes,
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

/// Parses a single enhanced Markdown document into semantic blocks (backward-compatible API).
/// Use [`parse_markdown_document`] to also retrieve extracted [`FootnoteDef`] entries.
pub fn parse_markdown(
    file: &str,
    input: &str,
    start_index: usize,
) -> Result<Vec<Block>, Vec<Diagnostic>> {
    parse_markdown_document(file, input, start_index).map(|p| p.blocks)
}

/// Parses a single enhanced Markdown document into strongly typed semantic blocks and footnote definitions.
/// Supports Phase 1 headings/lists/quotes/slots plus Phase 2 tables (`Table:` + pipe table and `::: table`),
/// figures, inline/display LaTeX math, native footnotes, cross-references, citations, `::: toc`, and `::: references`.
/// Unsupported or invalid constructs fail fast with exact file/line/column diagnostics.
pub fn parse_markdown_document(
    file: &str,
    input: &str,
    start_index: usize,
) -> Result<ParsedMarkdown, Vec<Diagnostic>> {
    parse_markdown_document_with_project_dir(file, input, start_index, None)
}

/// Same as [`parse_markdown_document`], resolving external CSV-linked tables (`csv="..."`)
/// securely relative to `project_dir`.
pub fn parse_markdown_document_with_project_dir(
    file: &str,
    input: &str,
    start_index: usize,
    project_dir: Option<&Path>,
) -> Result<ParsedMarkdown, Vec<Diagnostic>> {
    let input = dw_model::strip_utf8_bom(input);
    let segments = segment_semantic_slots(file, input)?;
    let mut blocks = Vec::new();
    let mut footnotes: Vec<FootnoteDef> = Vec::new();
    let mut diagnostics = Vec::new();
    let mut block_index = start_index;

    for segment in segments {
        match segment {
            SourceSegment::Markdown {
                start_line,
                content,
            } => match parse_markdown_segment(file, &content, start_line, block_index, None) {
                Ok(parsed) => {
                    block_index += parsed.blocks.len();
                    blocks.extend(parsed.blocks);
                    footnotes.extend(parsed.footnotes);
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
                    Ok(mut parsed_children) => {
                        for child in &mut parsed_children.blocks {
                            if !matches!(
                                child.kind,
                                BlockKind::Heading { .. }
                                    | BlockKind::Table(_)
                                    | BlockKind::Figure(_)
                                    | BlockKind::DisplayMath(_)
                                    | BlockKind::TocPlaceholder { .. }
                                    | BlockKind::BibliographyPlaceholder { .. }
                            ) {
                                child.role = slot_role;
                            }
                        }
                        block_index += parsed_children.blocks.len();
                        footnotes.extend(parsed_children.footnotes);
                        parsed_children.blocks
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
            SourceSegment::Table {
                start_line,
                content_start_line,
                attrs_raw,
                content,
            } => {
                match parse_extended_table(
                    file,
                    start_line,
                    content_start_line,
                    attrs_raw.as_deref(),
                    &content,
                    block_index,
                    project_dir,
                ) {
                    Ok(tbl_block) => {
                        block_index += 1;
                        blocks.push(tbl_block);
                    }
                    Err(diags) => diagnostics.extend(diags),
                }
            }
            SourceSegment::Toc {
                start_line,
                title,
                max_level,
            } => {
                let id = format!("toc-{:04}", block_index + 1);
                let para_id = deterministic_para_id(&id, block_index);
                block_index += 1;
                blocks.push(Block {
                    id,
                    para_id,
                    role: SemanticRole::Body,
                    kind: BlockKind::TocPlaceholder { title, max_level },
                    label: None,
                    inlines: Vec::new(),
                    span: SourceSpan::new(file, start_line, 1),
                });
            }
            SourceSegment::References { start_line, title } => {
                let id = format!("refs-{:04}", block_index + 1);
                let para_id = deterministic_para_id(&id, block_index);
                block_index += 1;
                blocks.push(Block {
                    id,
                    para_id,
                    role: SemanticRole::Bibliography,
                    kind: BlockKind::BibliographyPlaceholder { title },
                    label: None,
                    inlines: Vec::new(),
                    span: SourceSpan::new(file, start_line, 1),
                });
            }
        }
    }

    // Check duplicate footnote definitions within the single file (Fail-Fast E3041).
    let mut seen_footnotes: BTreeMap<String, SourceSpan> = BTreeMap::new();
    for def in &footnotes {
        if let Some(existing) = seen_footnotes.get(&def.id) {
            diagnostics.push(Diagnostic::error(
                "E3041",
                &def.span,
                format!("[^{}]:", def.id),
                format!(
                    "重复的脚注定义 `[^{}]`（已在 {}:{}:{} 定义）",
                    def.id, existing.file, existing.line, existing.column
                ),
                "请合并或重命名重复的脚注 ID，确保每个脚注定义唯一。",
            ));
        } else {
            seen_footnotes.insert(def.id.clone(), def.span.clone());
        }
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    ensure_unique_para_ids(&mut blocks);
    Ok(ParsedMarkdown { blocks, footnotes })
}

fn parse_markdown_segment(
    file: &str,
    input: &str,
    line_offset: usize,
    start_index: usize,
    default_body_role: Option<SemanticRole>,
) -> Result<ParsedMarkdown, Vec<Diagnostic>> {
    let math_segments = segment_display_math(file, input, line_offset)?;
    let mut blocks = Vec::new();
    let mut footnotes = Vec::new();
    let mut diagnostics = Vec::new();
    let mut block_index = start_index;

    for seg in math_segments {
        match seg {
            MathSegment::DisplayMath { span, block } => {
                let label = block.label.clone();
                let id = label
                    .clone()
                    .unwrap_or_else(|| format!("eq-{:04}", block_index + 1));
                let seed = label.as_deref().unwrap_or(file);
                let para_id = deterministic_para_id(seed, block_index);
                block_index += 1;
                blocks.push(Block {
                    id,
                    para_id,
                    role: SemanticRole::Body,
                    kind: BlockKind::DisplayMath(block),
                    label,
                    inlines: Vec::new(),
                    span,
                });
            }
            MathSegment::Markdown {
                start_line,
                content,
            } => {
                match parse_markdown_subsegment(
                    file,
                    &content,
                    start_line,
                    block_index,
                    default_body_role,
                ) {
                    Ok(parsed) => {
                        block_index += parsed.blocks.len();
                        blocks.extend(parsed.blocks);
                        footnotes.extend(parsed.footnotes);
                    }
                    Err(diags) => diagnostics.extend(diags),
                }
            }
        }
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    Ok(ParsedMarkdown { blocks, footnotes })
}

fn parse_markdown_subsegment(
    file: &str,
    input: &str,
    line_offset: usize,
    start_index: usize,
    default_body_role: Option<SemanticRole>,
) -> Result<ParsedMarkdown, Vec<Diagnostic>> {
    let masked = mask_academic_inlines(file, input, line_offset, 1)?;

    let mut options = Options::empty();
    options.insert(Options::ENABLE_SUPERSCRIPT);
    options.insert(Options::ENABLE_SUBSCRIPT);
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);

    let parser = Parser::new_ext(&masked.text, options).into_offset_iter();
    let mut blocks: Vec<Block> = Vec::new();
    let mut footnotes: Vec<FootnoteDef> = Vec::new();
    let mut diagnostics: Vec<Diagnostic> = Vec::new();

    let mut active_block: Option<ActiveBlock> = None;
    let mut active_table: Option<ActiveTable> = None;
    let mut active_image: Option<ActiveImage> = None;
    let mut active_footnote: Option<ActiveFootnote> = None;
    let mut active_para_range_start: Option<usize> = None;
    let mut active_para_has_image = false;
    let mut active_para_pre_image_nonempty = false;
    let mut active_para_image_end: Option<usize> = None;
    let mut active_para_completed_image: Option<CompletedImage> = None;
    let mut last_table_caption: Option<(usize, String, SourceSpan)> = None;

    let mut style_stack = RunStyle::default();
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut blockquote_depth: usize = 0;
    let mut block_index = start_index;

    let body_role = default_body_role.unwrap_or(SemanticRole::Body);

    for (event, range) in parser {
        let (rel_line, col) = byte_offset_to_line_col(&masked.text, range.start);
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
                    blocks.push(ab.finish(file, block_index, &masked));
                    block_index += 1;
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                blockquote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                blockquote_depth = blockquote_depth.saturating_sub(1);
            }
            Event::Start(Tag::FootnoteDefinition(id)) => {
                active_footnote = Some(ActiveFootnote {
                    id: id.to_string(),
                    span,
                    inlines: Vec::new(),
                    pending_runs: Vec::new(),
                    saw_paragraph: false,
                });
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                if let Some(mut af) = active_footnote.take() {
                    af.flush_runs(&masked);
                    footnotes.push(FootnoteDef {
                        id: af.id,
                        inlines: af.inlines,
                        span: af.span,
                    });
                }
            }
            Event::Start(Tag::Table(alignments)) => {
                let expected_cols = alignments.len();
                let raw_slice = &masked.text[range.clone()];
                if let Err(diags) =
                    check_pipe_table_column_counts(file, raw_slice, line, expected_cols)
                {
                    diagnostics.extend(diags);
                }
                let mut table = TableBlock {
                    style: TableStyleKind::ThreeLine,
                    repeat_header: true,
                    columns: alignments
                        .into_iter()
                        .map(|a| TableColumnSpec {
                            width: None,
                            width_bp: None,
                            align: map_cmark_alignment(a),
                        })
                        .collect(),
                    ..TableBlock::default()
                };

                // Attach immediately preceding `Table: ...` caption paragraph if present.
                if let Some((cap_idx, cap_raw, cap_span)) = last_table_caption.take() {
                    if cap_idx + 1 == blocks.len() {
                        match parse_table_caption_header(&cap_raw, &cap_span) {
                            Ok(Some(meta)) => {
                                blocks.pop();
                                table.label = meta.label;
                                table.caption = meta.caption;
                                table.caption_position = meta.caption_position;
                                table.style = meta.style;
                                table.repeat_header = meta.repeat_header;
                            }
                            Ok(None) => {}
                            Err(diags) => {
                                blocks.pop();
                                diagnostics.extend(diags);
                            }
                        }
                    }
                }

                active_table = Some(ActiveTable {
                    span,
                    table,
                    in_head: false,
                    current_row: Vec::new(),
                    current_cell: None,
                    current_cell_col_idx: 0,
                });
            }
            Event::End(TagEnd::Table) => {
                if let Some(at) = active_table.take() {
                    let label = at.table.label.clone();
                    let id = label
                        .clone()
                        .unwrap_or_else(|| format!("tbl-{:04}", block_index + 1));
                    let seed = label.as_deref().unwrap_or(file);
                    let para_id = deterministic_para_id(seed, block_index);
                    block_index += 1;
                    blocks.push(Block {
                        id,
                        para_id,
                        role: SemanticRole::Body,
                        kind: BlockKind::Table(Box::new(at.table)),
                        label,
                        inlines: Vec::new(),
                        span: at.span,
                    });
                }
            }
            Event::Start(Tag::TableHead) => {
                if let Some(ref mut at) = active_table {
                    at.in_head = true;
                    at.current_row.clear();
                    at.current_cell_col_idx = 0;
                }
            }
            Event::End(TagEnd::TableHead) => {
                if let Some(ref mut at) = active_table {
                    let cells = std::mem::take(&mut at.current_row);
                    at.table.header_rows.push(TableRow {
                        is_header: true,
                        cant_split: true,
                        cells,
                    });
                    at.in_head = false;
                }
            }
            Event::Start(Tag::TableRow) => {
                if let Some(ref mut at) = active_table {
                    at.current_row.clear();
                    at.current_cell_col_idx = 0;
                }
            }
            Event::End(TagEnd::TableRow) => {
                if let Some(ref mut at) = active_table {
                    let cells = std::mem::take(&mut at.current_row);
                    at.table.body_rows.push(TableRow {
                        is_header: false,
                        cant_split: true,
                        cells,
                    });
                }
            }
            Event::Start(Tag::TableCell) => {
                if let Some(ref mut at) = active_table {
                    let align = at
                        .table
                        .columns
                        .get(at.current_cell_col_idx)
                        .map(|c| c.align);
                    at.current_cell = Some(ActiveTableCell {
                        span,
                        align,
                        inlines: Vec::new(),
                        pending_runs: Vec::new(),
                    });
                }
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(ref mut at) = active_table {
                    if let Some(mut cell) = at.current_cell.take() {
                        cell.flush_runs(&masked);
                        at.current_row.push(TableCell {
                            col_span: 1,
                            row_span: 1,
                            align: cell.align,
                            valign: TableVerticalAlign::Center,
                            bold: false,
                            underline: false,
                            shading: None,
                            inlines: cell.inlines,
                            span: cell.span,
                        });
                        at.current_cell_col_idx += 1;
                    }
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                let inside_disallowed_container = active_table.is_some()
                    || active_footnote.is_some()
                    || matches!(
                        active_block.as_ref().map(|b| &b.kind),
                        Some(BlockKind::Heading { .. } | BlockKind::ListItem { .. })
                    );
                if inside_disallowed_container || active_para_has_image {
                    diagnostics.push(Diagnostic::error(
                        "E3022",
                        &span,
                        format!("![]({dest_url})"),
                        "当前仅支持独立成段的图片块，不支持在标题、表格、脚注或段落中间嵌入行内图片",
                        "请将 `![图题注](assets/foo.png){#fig:id width=0.92}` 单独放在一个段落中。",
                    ));
                    active_image = Some(ActiveImage {
                        dest_url: dest_url.to_string(),
                        span,
                        inlines: Vec::new(),
                        pending_runs: Vec::new(),
                        invalid: true,
                    });
                } else {
                    active_para_has_image = true;
                    if let Some(ref ab) = active_block {
                        active_para_pre_image_nonempty = ab.has_non_whitespace(&masked);
                    }
                    active_image = Some(ActiveImage {
                        dest_url: dest_url.to_string(),
                        span,
                        inlines: Vec::new(),
                        pending_runs: Vec::new(),
                        invalid: false,
                    });
                }
            }
            Event::End(TagEnd::Image) => {
                if let Some(mut img) = active_image.take() {
                    img.flush_runs(&masked);
                    if !img.invalid {
                        active_para_image_end = Some(range.end);
                        active_para_completed_image = Some(CompletedImage {
                            dest_url: img.dest_url,
                            span: img.span,
                            inlines: img.inlines,
                        });
                    }
                }
            }
            Event::Start(Tag::Paragraph) => {
                if let Some(ref mut af) = active_footnote {
                    if af.saw_paragraph {
                        af.flush_runs(&masked);
                        af.inlines.push(InlineNode::LineBreak);
                    }
                    af.saw_paragraph = true;
                    continue;
                }
                if active_block.is_none() {
                    let (role, kind) = if blockquote_depth > 0 {
                        (SemanticRole::BlockQuote, BlockKind::BlockQuote)
                    } else {
                        (body_role, BlockKind::Paragraph)
                    };
                    active_block = Some(ActiveBlock::new(role, kind, span));
                    active_para_range_start = Some(range.start);
                    active_para_has_image = false;
                    active_para_pre_image_nonempty = false;
                    active_para_image_end = None;
                    active_para_completed_image = None;
                } else if let Some(ref mut ab) = active_block {
                    if ab.has_any_content() {
                        ab.push_text(" ", &RunStyle::default());
                    }
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if active_footnote.is_some() {
                    continue;
                }
                if list_stack.is_empty() {
                    let raw_para_range = active_para_range_start
                        .take()
                        .map(|s| s..range.end.min(masked.text.len()));
                    let completed_img = active_para_completed_image.take();
                    let img_end = active_para_image_end.take();
                    let pre_nonempty = active_para_pre_image_nonempty;
                    let had_img = active_para_has_image;
                    active_para_has_image = false;
                    active_para_pre_image_nonempty = false;

                    if let Some(ab) = active_block.take() {
                        if let Some(img) = completed_img {
                            let post_raw = img_end
                                .map(|s| masked.text[s..range.end.min(masked.text.len())].trim())
                                .unwrap_or("");
                            let post_restored = masked.restore_raw_text(post_raw);
                            let post_ok = post_restored.is_empty()
                                || (post_restored.starts_with('{') && post_restored.ends_with('}'));

                            if pre_nonempty || !post_ok {
                                diagnostics.push(Diagnostic::error(
                                    "E3022",
                                    &img.span,
                                    format!("![]({}) {}", img.dest_url, post_restored),
                                    "当前仅支持独立成段的图片块，图片前后不能混排其他正文文字",
                                    "请将图片与可选 `{#fig:... width=...}` 属性单独成段。",
                                ));
                            } else {
                                let alt_plain = MaskedInlines::plain_text_of_inlines(&img.inlines);
                                let attrs_opt = if post_restored.is_empty() {
                                    None
                                } else {
                                    Some(post_restored.as_str())
                                };
                                match build_figure_block(
                                    file,
                                    img.span,
                                    &img.dest_url,
                                    alt_plain,
                                    img.inlines,
                                    attrs_opt,
                                    block_index,
                                ) {
                                    Ok(fig_block) => {
                                        blocks.push(fig_block);
                                        block_index += 1;
                                    }
                                    Err(diags) => diagnostics.extend(diags),
                                }
                            }
                            continue;
                        }
                        if had_img {
                            continue;
                        }

                        if ab.has_any_content() {
                            let is_plain_para = ab.kind == BlockKind::Paragraph;
                            let finished = ab.finish(file, block_index, &masked);
                            if is_plain_para {
                                if let Some(rr) = raw_para_range {
                                    let raw_text = masked.restore_raw_text(&masked.text[rr]);
                                    if raw_text.trim_start().starts_with("Table:") {
                                        last_table_caption =
                                            Some((blocks.len(), raw_text, finished.span.clone()));
                                    }
                                }
                            }
                            blocks.push(finished);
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
                let (ordered, index) = match list_stack.last_mut() {
                    Some(Some(num)) => {
                        let current = *num;
                        *num += 1;
                        (true, Some(current))
                    }
                    _ => (false, None),
                };
                let role = default_body_role.unwrap_or(SemanticRole::ListItem);
                let ab = ActiveBlock::new(
                    role,
                    BlockKind::ListItem {
                        ordered,
                        index,
                        level,
                    },
                    span,
                );
                active_block = Some(ab);
            }
            Event::End(TagEnd::Item) => {
                if let Some(ab) = active_block.take() {
                    blocks.push(ab.finish(file, block_index, &masked));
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
                push_event_text(
                    &mut active_image,
                    &mut active_table,
                    &mut active_footnote,
                    &mut active_block,
                    &text,
                    &code_style,
                );
            }
            Event::Text(text) => {
                push_event_text(
                    &mut active_image,
                    &mut active_table,
                    &mut active_footnote,
                    &mut active_block,
                    &text,
                    &style_stack,
                );
            }
            Event::FootnoteReference(id) => {
                let fref = InlineNode::FootnoteRef(FootnoteRef {
                    id: id.to_string(),
                    span,
                });
                if let Some(ref mut img) = active_image {
                    img.flush_runs(&masked);
                    img.inlines.push(fref);
                } else if let Some(ref mut at) = active_table {
                    if let Some(ref mut cell) = at.current_cell {
                        cell.flush_runs(&masked);
                        cell.inlines.push(fref);
                    }
                } else if let Some(ref mut af) = active_footnote {
                    af.flush_runs(&masked);
                    af.inlines.push(fref);
                } else if let Some(ref mut ab) = active_block {
                    ab.push_inline(fref, &masked);
                }
            }
            Event::SoftBreak => {
                if let Some(ref mut img) = active_image {
                    if !img
                        .pending_runs
                        .last()
                        .is_some_and(|r| masked.sentinel_ends_with_cjk_safe(&r.text))
                    {
                        push_run(&mut img.pending_runs, " ", &RunStyle::default());
                    }
                } else if let Some(ref mut at) = active_table {
                    if let Some(ref mut cell) = at.current_cell {
                        if !cell
                            .pending_runs
                            .last()
                            .is_some_and(|r| masked.sentinel_ends_with_cjk_safe(&r.text))
                        {
                            push_run(&mut cell.pending_runs, " ", &RunStyle::default());
                        }
                    }
                } else if let Some(ref mut af) = active_footnote {
                    if !af
                        .pending_runs
                        .last()
                        .is_some_and(|r| masked.sentinel_ends_with_cjk_safe(&r.text))
                    {
                        push_run(&mut af.pending_runs, " ", &RunStyle::default());
                    }
                } else if let Some(ref mut ab) = active_block {
                    let prev_is_cjk = ab
                        .pending_runs
                        .last()
                        .is_some_and(|r| masked.sentinel_ends_with_cjk_safe(&r.text));
                    if !prev_is_cjk {
                        ab.push_text(" ", &RunStyle::default());
                    }
                }
            }
            Event::HardBreak => {
                let lb = InlineNode::LineBreak;
                if let Some(ref mut img) = active_image {
                    img.flush_runs(&masked);
                    img.inlines.push(lb);
                } else if let Some(ref mut at) = active_table {
                    if let Some(ref mut cell) = at.current_cell {
                        cell.flush_runs(&masked);
                        cell.inlines.push(lb);
                    }
                } else if let Some(ref mut af) = active_footnote {
                    af.flush_runs(&masked);
                    af.inlines.push(lb);
                } else if let Some(ref mut ab) = active_block {
                    ab.push_text("\n", &RunStyle::default());
                }
            }
            Event::Start(unsupported) => {
                diagnostics.push(Diagnostic::error(
                    "E1001",
                    &span,
                    line_snippet(&masked.text, rel_line),
                    format!("当前阶段暂不支持该 Markdown 块/行内语法: {:?}", unsupported),
                    "请使用标题、段落、引文块、语义槽位、列表、表格、图片、公式、脚注与引用语法。",
                ));
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                diagnostics.push(Diagnostic::error(
                    "E1002",
                    &span,
                    line_snippet(&masked.text, rel_line),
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

    Ok(ParsedMarkdown { blocks, footnotes })
}

fn push_event_text(
    active_image: &mut Option<ActiveImage>,
    active_table: &mut Option<ActiveTable>,
    active_footnote: &mut Option<ActiveFootnote>,
    active_block: &mut Option<ActiveBlock>,
    text: &str,
    style: &RunStyle,
) {
    if let Some(ref mut img) = active_image {
        push_run(&mut img.pending_runs, text, style);
    } else if let Some(ref mut at) = active_table {
        if let Some(ref mut cell) = at.current_cell {
            push_run(&mut cell.pending_runs, text, style);
        }
    } else if let Some(ref mut af) = active_footnote {
        push_run(&mut af.pending_runs, text, style);
    } else if let Some(ref mut ab) = active_block {
        ab.push_text(text, style);
    }
}

fn map_cmark_alignment(a: Alignment) -> TextAlignment {
    match a {
        Alignment::None | Alignment::Left => TextAlignment::Left,
        Alignment::Center => TextAlignment::Center,
        Alignment::Right => TextAlignment::Right,
    }
}

struct ActiveTable {
    span: SourceSpan,
    table: TableBlock,
    in_head: bool,
    current_row: Vec<TableCell>,
    current_cell: Option<ActiveTableCell>,
    current_cell_col_idx: usize,
}

struct ActiveTableCell {
    span: SourceSpan,
    align: Option<TextAlignment>,
    inlines: Vec<InlineNode>,
    pending_runs: Vec<TextRun>,
}

impl ActiveTableCell {
    fn flush_runs(&mut self, masked: &MaskedInlines) {
        if !self.pending_runs.is_empty() {
            let drained = std::mem::take(&mut self.pending_runs);
            self.inlines.extend(masked.restore_runs_to_inlines(drained));
        }
    }
}

struct ActiveImage {
    dest_url: String,
    span: SourceSpan,
    inlines: Vec<InlineNode>,
    pending_runs: Vec<TextRun>,
    invalid: bool,
}

impl ActiveImage {
    fn flush_runs(&mut self, masked: &MaskedInlines) {
        if !self.pending_runs.is_empty() {
            let drained = std::mem::take(&mut self.pending_runs);
            self.inlines.extend(masked.restore_runs_to_inlines(drained));
        }
    }
}

struct CompletedImage {
    dest_url: String,
    span: SourceSpan,
    inlines: Vec<InlineNode>,
}

struct ActiveFootnote {
    id: String,
    span: SourceSpan,
    inlines: Vec<InlineNode>,
    pending_runs: Vec<TextRun>,
    saw_paragraph: bool,
}

impl ActiveFootnote {
    fn flush_runs(&mut self, masked: &MaskedInlines) {
        if !self.pending_runs.is_empty() {
            let drained = std::mem::take(&mut self.pending_runs);
            self.inlines.extend(masked.restore_runs_to_inlines(drained));
        }
    }
}

struct ActiveBlock {
    role: SemanticRole,
    kind: BlockKind,
    label: Option<String>,
    inlines: Vec<InlineNode>,
    pending_runs: Vec<TextRun>,
    span: SourceSpan,
}

impl ActiveBlock {
    fn new(role: SemanticRole, kind: BlockKind, span: SourceSpan) -> Self {
        Self {
            role,
            kind,
            label: None,
            inlines: Vec::new(),
            pending_runs: Vec::new(),
            span,
        }
    }

    fn has_any_content(&self) -> bool {
        !self.inlines.is_empty() || !self.pending_runs.is_empty()
    }

    fn has_non_whitespace(&self, _masked: &MaskedInlines) -> bool {
        !self.inlines.is_empty() || self.pending_runs.iter().any(|r| !r.text.trim().is_empty())
    }

    fn push_text(&mut self, text: &str, style: &RunStyle) {
        push_run(&mut self.pending_runs, text, style);
    }

    fn push_inline(&mut self, node: InlineNode, masked: &MaskedInlines) {
        self.flush_runs(masked);
        self.inlines.push(node);
    }

    fn flush_runs(&mut self, masked: &MaskedInlines) {
        if !self.pending_runs.is_empty() {
            let drained = std::mem::take(&mut self.pending_runs);
            self.inlines.extend(masked.restore_runs_to_inlines(drained));
        }
    }

    fn finish(mut self, file: &str, index: usize, masked: &MaskedInlines) -> Block {
        self.flush_runs(masked);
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
            inlines: self.inlines,
            span: self.span,
        }
    }
}

fn extract_trailing_heading_label(ab: &mut ActiveBlock) -> Result<(), Box<Diagnostic>> {
    let Some(last) = ab.pending_runs.last_mut() else {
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
    validate_label(label_body, &ab.span, &last.text, "E1004")?;
    ab.label = Some(label_body.to_string());
    let kept = trimmed[..open_idx].trim_end().to_string();
    if kept.is_empty() {
        ab.pending_runs.pop();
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
    use dw_model::{CrossRefTargetKind, LengthValue, MathFallbackPolicy};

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
        assert!(matches!(
            blocks[3].kind,
            BlockKind::ListItem {
                ordered: true,
                index: Some(1),
                ..
            }
        ));
        assert_eq!(blocks[3].plain_text(), "第一点");
        assert_eq!(blocks[4].plain_text(), "第二点");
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

    #[test]
    fn parses_three_line_pipe_table_with_caption_and_inlines() {
        let src = r#"Table: 各模块消融实验结果（%） {#tbl:main style=three-line repeat-header=true}

| 模型 | Top-1 | Top-5 | 参数量 (M) |
| :--- | :---: | :---: | ---: |
| Baseline | 76.2 | 92.8 | 25.6 |
| **Ours** | **79.4** | $94.5$ | **21.3** |
"#;
        let blocks = parse_markdown("01.md", src, 0).expect("should parse pipe table");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].label.as_deref(), Some("tbl:main"));
        let BlockKind::Table(table) = &blocks[0].kind else {
            panic!("expected table block");
        };
        assert_eq!(table.label.as_deref(), Some("tbl:main"));
        assert_eq!(table.style, TableStyleKind::ThreeLine);
        assert!(table.repeat_header);
        assert_eq!(table.columns.len(), 4);
        assert_eq!(table.columns[0].align, TextAlignment::Left);
        assert_eq!(table.columns[1].align, TextAlignment::Center);
        assert_eq!(table.columns[3].align, TextAlignment::Right);
        assert_eq!(table.header_rows.len(), 1);
        assert_eq!(table.body_rows.len(), 2);
        assert!(table.caption.is_some());
        assert!(table.body_rows[1].cells[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::Text(r) if r.style.bold && r.text == "Ours")));
        assert!(table.body_rows[1].cells[2]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::InlineMath(m) if m.latex == "94.5")));
    }

    #[test]
    fn rejects_pipe_table_with_mismatched_column_count() {
        let src = "| A | B | C |\n| --- | --- | --- |\n| 1 | 2 |\n";
        let diags = parse_markdown("01.md", src, 0).expect_err("must fail fast");
        assert_eq!(diags[0].code, "E3014");
        assert_eq!(diags[0].line, 3);
    }

    #[test]
    fn parses_extended_merged_cell_table_and_rejects_invalid_grids() {
        let ok_src = r#"::: table {#tbl:complex caption="多级表头对比" style=three-line repeat-header=true}
header:
  - [方法 {row=2 align=left}, 指标 {col=2 align=center}]
  - [Top-1 {align=center}, Top-5 {align=center}]
rows:
  - [Baseline, 76.2, 92.8]
  - [**Ours**, **79.4**, **94.5**]
:::
"#;
        let blocks = parse_markdown("01.md", ok_src, 0).expect("valid merged table");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].label.as_deref(), Some("tbl:complex"));
        let BlockKind::Table(table) = &blocks[0].kind else {
            panic!("expected table");
        };
        assert_eq!(table.header_rows.len(), 2);
        assert_eq!(table.header_rows[0].cells[0].row_span, 2);
        assert_eq!(table.header_rows[0].cells[1].col_span, 2);
        assert_eq!(table.header_rows[1].cells.len(), 2);
        assert_eq!(table.columns.len(), 3);
        assert_eq!(table.body_rows.len(), 2);

        // Zero span must fail fast.
        let zero_span = "::: table {#tbl:z}\nheader:\n  - [A {row=0}, B]\n:::\n";
        let diags = parse_markdown("01.md", zero_span, 0).expect_err("row=0 must fail");
        assert_eq!(diags[0].code, "E3012");

        let zero_col = "::: table {#tbl:zc}\nheader:\n  - [A {col=0}, B]\n:::\n";
        let diags = parse_markdown("01.md", zero_col, 0).expect_err("col=0 must fail");
        assert_eq!(diags[0].code, "E3012");

        // Overlapping merge must fail fast.
        let overlap = r#"::: table {#tbl:ov}
header:
  - [A {row=2}, B, C]
  - [D {col=2}, E]
:::
"#;
        let diags = parse_markdown("01.md", overlap, 0).expect_err("overlap/width must fail");
        assert!(
            diags.iter().any(|d| d.code == "E3013" || d.code == "E3014"),
            "diags={diags:?}"
        );

        let exact_overlap = r#"::: table {#tbl:ov2}
header:
  - [A, B {row=2}, C]
  - [D {col=2}]
:::
"#;
        let diags = parse_markdown("01.md", exact_overlap, 0).expect_err("exact overlap must fail");
        assert!(diags.iter().any(|d| d.code == "E3013"), "diags={diags:?}");

        // Uneven column counts must fail fast.
        let uneven = "::: table {#tbl:u}\nheader:\n  - [A, B, C]\nrows:\n  - [1, 2]\n:::\n";
        let diags = parse_markdown("01.md", uneven, 0).expect_err("uneven must fail");
        assert_eq!(diags[0].code, "E3014");

        // Unknown header & cell attributes must fail fast.
        let bad_hdr = "::: table {#tbl:bh bogus=1}\nheader:\n  - [A]\n:::\n";
        let diags = parse_markdown("01.md", bad_hdr, 0).expect_err("unknown attr must fail");
        assert_eq!(diags[0].code, "E3016");

        let bad_cell = "::: table {#tbl:bc}\nheader:\n  - [A {rowspan=2}]\n:::\n";
        let diags = parse_markdown("01.md", bad_cell, 0).expect_err("unknown cell attr must fail");
        assert_eq!(diags[0].code, "E3017");
    }

    #[test]
    fn parses_figures_with_ratio_and_length_units() {
        let src = r#"![不同模型准确率对比](assets/acc_curve.png){#fig:acc width=0.92 min-dpi=300}

![系统架构图](assets/arch.png){#fig:arch width=12cm}
"#;
        let blocks = parse_markdown("01.md", src, 0).expect("should parse figures");
        assert_eq!(blocks.len(), 2);

        let BlockKind::Figure(f1) = &blocks[0].kind else {
            panic!("expected figure");
        };
        assert_eq!(f1.label.as_deref(), Some("fig:acc"));
        assert_eq!(f1.path, "assets/acc_curve.png");
        assert_eq!(f1.alt, "不同模型准确率对比");
        assert!(f1.caption.is_some());
        assert_eq!(f1.width_bp, Some(9200));
        assert_eq!(f1.width, None);
        assert_eq!(f1.min_dpi, Some(300));

        let BlockKind::Figure(f2) = &blocks[1].kind else {
            panic!("expected figure");
        };
        assert_eq!(f2.width_bp, None);
        assert_eq!(f2.width, Some(LengthValue::from_cm(12.0)));

        let bad_w = "![图](assets/a.png){#fig:x width=1.5}\n";
        let diags = parse_markdown("01.md", bad_w, 0).expect_err("ratio > 1 must fail");
        assert_eq!(diags[0].code, "E3021");

        let inline_img = "前文 ![图](assets/a.png) 后文。\n";
        let diags = parse_markdown("01.md", inline_img, 0).expect_err("inline image must fail");
        assert_eq!(diags[0].code, "E3022");
    }

    #[test]
    fn parses_inline_and_display_math_without_breaking_prices_or_escapes() {
        let src = r#"设 $ \alpha + \beta = 1 $，损失为 $f_\theta(x_i) - y_i$。价格是 $10 和 $20，预算为 \$100，已知 $x > 0$。

$$
\mathcal{L}(\theta) = \frac{1}{N}\sum_{i=1}^{N} \| f_\theta(x_i) - y_i \|_2^2
$$ {#eq:loss}
"#;
        let blocks = parse_markdown("01.md", src, 0).expect("should parse math");
        assert_eq!(blocks.len(), 2);

        let math_nodes: Vec<&str> = blocks[0]
            .inlines
            .iter()
            .filter_map(|n| match n {
                InlineNode::InlineMath(m) => Some(m.latex.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            math_nodes,
            vec![r"\alpha + \beta = 1", r"f_\theta(x_i) - y_i", "x > 0"]
        );

        let plain = blocks[0].plain_text();
        assert!(plain.contains("$10 和 $20"), "plain={plain}");
        assert!(plain.contains("$100"), "plain={plain}");

        assert_eq!(blocks[1].label.as_deref(), Some("eq:loss"));
        let BlockKind::DisplayMath(dm) = &blocks[1].kind else {
            panic!("expected display math");
        };
        assert_eq!(dm.fallback_policy, MathFallbackPolicy::StrictError);
        assert!(dm.numbered);
        assert!(dm.latex.contains(r"\mathcal{L}(\theta)"));

        let unclosed = "$$\nx = 1\n";
        let diags = parse_markdown("01.md", unclosed, 0).expect_err("unclosed $$ must fail");
        assert_eq!(diags[0].code, "E3031");
    }

    #[test]
    fn parses_cross_refs_citations_and_footnotes_adjacent_to_cjk_punctuation() {
        let src = r#"见图@fig:acc。如文献[@he2016deep; @vaswani2017]，另有[@key_1, p. 12]与[-@smith:2020]；联系 author@example.com。脚注在此[^fn-1]。

[^fn-1]: 参见《司法解释》第十二条，详见[@he2016deep]。
"#;
        let parsed = parse_markdown_document("01.md", src, 0).expect("should parse cleanly");
        assert_eq!(parsed.blocks.len(), 1);
        assert_eq!(parsed.footnotes.len(), 1);
        assert_eq!(parsed.footnotes[0].id, "fn-1");

        let inlines = &parsed.blocks[0].inlines;

        // Verify cross-ref does NOT swallow `。` and email stays plain text.
        assert!(inlines.iter().any(|n| matches!(
            n,
            InlineNode::CrossRef(r) if r.target_label == "fig:acc" && r.kind == CrossRefTargetKind::Figure
        )));
        assert!(inlines.iter().any(|n| matches!(
            n,
            InlineNode::Text(t) if t.text.starts_with('。')
        )));
        assert!(parsed.blocks[0].plain_text().contains("author@example.com"));

        // Verify citations do NOT swallow `，` and parse locator & suppress_author accurately.
        let cite_groups: Vec<_> = inlines
            .iter()
            .filter_map(|n| match n {
                InlineNode::Citation(g) => Some(g),
                _ => None,
            })
            .collect();
        assert_eq!(cite_groups.len(), 3);
        assert_eq!(cite_groups[0].items.len(), 2);
        assert_eq!(cite_groups[0].items[0].key, "he2016deep");
        assert_eq!(cite_groups[0].items[1].key, "vaswani2017");
        assert!(!cite_groups[0].suppress_author);

        assert_eq!(cite_groups[1].items[0].key, "key_1");
        assert_eq!(cite_groups[1].items[0].locator.as_deref(), Some("p. 12"));

        assert!(cite_groups[2].suppress_author);
        assert_eq!(cite_groups[2].items[0].key, "smith:2020");

        assert!(inlines.iter().any(|n| matches!(
            n,
            InlineNode::Text(t) if t.text.starts_with('，')
        )));
        assert!(inlines.iter().any(|n| matches!(
            n,
            InlineNode::FootnoteRef(f) if f.id == "fn-1"
        )));

        // Duplicate footnote definition must fail fast.
        let dup_fn = "引用[^a]。\n\n[^a]: 第一个。\n[^a]: 第二个。\n";
        let diags = parse_markdown_document("01.md", dup_fn, 0).expect_err("dup fn must fail");
        assert_eq!(diags[0].code, "E3041");
    }

    #[test]
    fn parses_toc_references_and_rich_semantic_slots() {
        let src = r#"::: toc {max-level=3}

::: abstract {lang=zh}
本文提出损失函数 $L(\theta)$，见图@fig:acc 与文献[@he2016deep]。
- 要点一
:::

::: references
"#;
        let blocks = parse_markdown("01.md", src, 0).expect("should parse");
        assert_eq!(blocks.len(), 3);
        assert!(matches!(
            blocks[0].kind,
            BlockKind::TocPlaceholder {
                title: None,
                max_level: 3
            }
        ));
        let BlockKind::Slot { children, lang, .. } = &blocks[1].kind else {
            panic!("expected abstract slot");
        };
        assert_eq!(lang.as_deref(), Some("zh"));
        assert_eq!(children.len(), 2);
        assert!(children[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::InlineMath(_))));
        assert!(children[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::CrossRef(_))));
        assert!(children[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::Citation(_))));
        assert!(matches!(
            blocks[2].kind,
            BlockKind::BibliographyPlaceholder { title: None }
        ));
    }

    #[test]
    fn rejects_cross_file_duplicate_footnote_in_load_project_document() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dw_source_proj_{stamp}"));
        fs::create_dir_all(dir.join("manuscript")).unwrap();
        fs::write(
            dir.join("manuscript/01.md"),
            "# 引言 {#sec:intro}\n\n引用[^fn1]。\n\n[^fn1]: 定义一。\n",
        )
        .unwrap();
        fs::write(
            dir.join("manuscript/02.md"),
            "## 第二节 {#sec:two}\n\n[^fn1]: 定义二。\n",
        )
        .unwrap();
        let cfg = ProjectConfig::sample("Test");
        let diags = load_project_document(&dir, &cfg).expect_err("dup fn across files");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(diags[0].code, "E3041");
    }

    #[test]
    fn covers_phase2_edge_cases_strictly() {
        // 1. Two consecutive footnote definitions must parse as two distinct entries (GFM syntax).
        let two_fns = "正文引用[^fn-a]与[^fn-b]。\n\n[^fn-a]: 定义甲。\n[^fn-b]: 定义乙。\n";
        let parsed = parse_markdown_document("01.md", two_fns, 0).expect("two footnotes");
        assert_eq!(parsed.footnotes.len(), 2);
        assert_eq!(parsed.footnotes[0].id, "fn-a");
        assert_eq!(parsed.footnotes[1].id, "fn-b");

        // 2. Commas inside citations/math/quotes within `::: table` cells must not split cells.
        let complex_cell = r#"::: table {#tbl:cells caption="含公式 $a, b$ 与引用"}
header:
  - [方法, 指标, 来源]
rows:
  - [Ours, $f(x, y) = 1$, "见[@he2016deep, p. 12]"]
:::
"#;
        let blocks = parse_markdown("01.md", complex_cell, 0).expect("commas inside cell");
        let BlockKind::Table(t) = &blocks[0].kind else {
            panic!("expected table");
        };
        assert_eq!(t.body_rows[0].cells.len(), 3);
        assert!(t.body_rows[0].cells[1]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::InlineMath(m) if m.latex == "f(x, y) = 1")));
        assert!(t.body_rows[0].cells[2]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::Citation(c) if c.items[0].locator.as_deref() == Some("p. 12"))));

        // 3. row_span spilling past header boundary must fail fast with E3015.
        let row_overflow =
            "::: table {#tbl:over}\nheader:\n  - [A {row=2}, B]\nrows:\n  - [1, 2]\n:::\n";
        let diags = parse_markdown("01.md", row_overflow, 0).expect_err("row overflow");
        assert_eq!(diags[0].code, "E3015");

        // 4. Empty display math & unclosed inline LaTeX & malformed citation & percentage width.
        assert_eq!(
            parse_markdown("01.md", "$$\n\n$$\n", 0).unwrap_err()[0].code,
            "E3033"
        );
        assert_eq!(
            parse_markdown("01.md", "公式 $\\frac{1}{2} 没有闭合\n", 0).unwrap_err()[0].code,
            "E3032"
        );
        assert_eq!(
            parse_markdown("01.md", "引用[@he2016deep; ]。\n", 0).unwrap_err()[0].code,
            "E3051"
        );
        let pct_fig = parse_markdown("01.md", "![百分比](assets/p.png){#fig:p width=85%}\n", 0)
            .expect("percent width");
        let BlockKind::Figure(fp) = &pct_fig[0].kind else {
            panic!("expected figure");
        };
        assert_eq!(fp.width_bp, Some(8500));

        // 5. Escaped dollar alone with CJK prose and price pair without math stays literal.
        let price_only =
            parse_markdown("01.md", "售价 $10 与 $20，含税 \\$30。\n", 0).expect("price only");
        assert!(!price_only[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::InlineMath(_))));
        assert!(price_only[0].plain_text().contains("$10 与 $20"));
        assert!(price_only[0].plain_text().contains("$30"));

        // 6. Cross-references adjacent to multiple Chinese punctuations must preserve all punctuation.
        let cjk = parse_markdown(
            "01.md",
            "见图@fig:acc、表@tbl:main；式@eq:loss！如文献[@he2016deep]（参见@sec:intro）。\n",
            0,
        )
        .expect("cjk refs");
        let plain = cjk[0].plain_text();
        assert_eq!(
            plain,
            "见图@fig:acc、表@tbl:main；式@eq:loss！如文献[@he2016deep]（参见@sec:intro）。"
        );
        assert!(cjk[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::CrossRef(r) if r.target_label == "fig:acc")));
        assert!(cjk[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::CrossRef(r) if r.target_label == "tbl:main")));
        assert!(cjk[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::CrossRef(r) if r.target_label == "eq:loss")));
        assert!(cjk[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::CrossRef(r) if r.target_label == "sec:intro")));
        assert!(cjk[0]
            .inlines
            .iter()
            .any(|n| matches!(n, InlineNode::Text(t) if t.text == "、表")));
    }

    #[test]
    fn utf8_bom_on_line_one_abstract_and_config_parses_cleanly() {
        let bom_md = "\u{FEFF}::: abstract {lang=zh}\n这是带 UTF-8 BOM 首行的摘要。\n:::\n\n# 1 引言\n\n正文内容。\n";
        let blocks = parse_markdown("01.md", bom_md, 0).expect("BOM markdown must parse");
        assert!(matches!(
            &blocks[0].kind,
            BlockKind::Slot {
                slot_kind: dw_model::SpecialSlotKind::Abstract,
                ..
            }
        ));

        let tmp = std::env::temp_dir().join(format!(
            "dw_bom_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ms = tmp.join("manuscript");
        fs::create_dir_all(&ms).unwrap();
        fs::write(
            tmp.join("docxwright.toml"),
            "\u{FEFF}[project]\ntitle = \"BOM Test\"\nlanguage = \"zh-CN\"\nmanuscript_dir = \"manuscript\"\n",
        )
        .unwrap();
        fs::write(ms.join("01.md"), bom_md).unwrap();

        let cfg = load_project_config(&tmp).expect("BOM config must parse");
        let doc = load_project_document(&tmp, &cfg).expect("BOM manuscript must parse");
        assert_eq!(cfg.project.title, "BOM Test");
        assert!(doc.blocks.len() >= 2);
        let _ = fs::remove_dir_all(&tmp);
    }
}
