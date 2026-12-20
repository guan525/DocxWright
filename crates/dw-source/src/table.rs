use crate::attrs::{parse_attr_block, parse_bool_attr, split_trailing_attr_block};
use crate::inline::parse_inline_fragment;
use dw_model::{
    deterministic_para_id, strip_utf8_bom, Block, BlockKind, CaptionPosition, Diagnostic,
    InlineNode, RgbColor, SemanticRole, SourceSpan, TableBlock, TableCell, TableColumnSpec,
    TableDataSource, TableRow, TableStyleKind, TableVerticalAlign, TextAlignment,
};
use std::fs;
use std::path::Path;

/// Parsed attributes from a `Table: <caption> {#tbl:main style=three-line repeat-header=true}` header
/// or a `::: table { ... }` directive header.
#[derive(Debug, Default)]
pub(crate) struct ParsedTableMeta {
    pub label: Option<String>,
    pub caption: Option<Vec<InlineNode>>,
    pub caption_position: Option<CaptionPosition>,
    pub style: TableStyleKind,
    pub repeat_header: bool,
    pub csv: Option<String>,
    pub has_header: bool,
    pub note: Option<Vec<InlineNode>>,
    pub col_aligns: Option<Vec<TextAlignment>>,
}

impl ParsedTableMeta {
    fn new() -> Self {
        Self {
            repeat_header: true,
            has_header: true,
            ..Self::default()
        }
    }
}

/// Strictly validates a `TableBlock`'s merged-cell grid expansion.
/// Rejects empty tables, `col_span == 0` / `row_span == 0`, overlapping merges,
/// `row_span` spilling past header/body section boundaries, and inconsistent row column counts.
/// Returns the verified total column count.
pub fn validate_table_grid(
    table: &TableBlock,
    fallback_span: &SourceSpan,
) -> Result<usize, Vec<Diagnostic>> {
    if table.header_rows.is_empty() && table.body_rows.is_empty() {
        return Err(vec![Diagnostic::error(
            "E3011",
            fallback_span,
            table.label.as_deref().unwrap_or("table"),
            "表格为空，缺少表头与数据行",
            "请至少提供 `header:` 或 `rows:` 中的一行单元格数据。",
        )]);
    }

    let mut diagnostics = Vec::new();
    let header_cols = if !table.header_rows.is_empty() {
        validate_section_grid(
            "表头 (header)",
            &table.header_rows,
            fallback_span,
            &mut diagnostics,
        )
    } else {
        None
    };
    let body_cols = if !table.body_rows.is_empty() {
        validate_section_grid(
            "表体 (rows)",
            &table.body_rows,
            fallback_span,
            &mut diagnostics,
        )
    } else {
        None
    };

    let expected_cols = match (header_cols, body_cols) {
        (Some(h), Some(b)) if h != b => {
            let span = table
                .body_rows
                .first()
                .and_then(|r| r.cells.first())
                .map(|c| &c.span)
                .unwrap_or(fallback_span);
            diagnostics.push(Diagnostic::error(
                "E3014",
                span,
                format!("header={h} 列, rows={b} 列"),
                format!("表格表头与表体展开后的总列数不一致：表头为 {h} 列，表体为 {b} 列"),
                "请检查 `row=` / `col=` 合并跨度或补齐缺失单元格，确保所有行展开后列数完全一致。",
            ));
            h.max(b)
        }
        (Some(h), _) => h,
        (None, Some(b)) => b,
        (None, None) => 0,
    };

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    Ok(expected_cols)
}

fn validate_section_grid(
    section_name: &str,
    rows: &[TableRow],
    fallback_span: &SourceSpan,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<usize> {
    let num_rows = rows.len();
    let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); num_rows];
    let mut row_widths: Vec<usize> = Vec::with_capacity(num_rows);
    let mut expected_cols: Option<usize> = None;

    for (r_idx, row) in rows.iter().enumerate() {
        if row.cells.is_empty() {
            diagnostics.push(Diagnostic::error(
                "E3011",
                fallback_span,
                format!("{section_name} 第 {} 行", r_idx + 1),
                format!("{section_name} 第 {} 行为空，不包含任何单元格", r_idx + 1),
                "请在方括号 `[...]` 中填入至少一个单元格，或删除该空行。",
            ));
            row_widths.push(occupied[r_idx].len());
            continue;
        }

        let mut col = 0usize;
        for cell in &row.cells {
            if cell.col_span == 0 || cell.row_span == 0 {
                diagnostics.push(Diagnostic::error(
                    "E3012",
                    &cell.span,
                    format!("row={}, col={}", cell.row_span, cell.col_span),
                    format!(
                        "单元格跨度非法：`row={}`、`col={}`，必须均为大于等于 1 的整数",
                        cell.row_span, cell.col_span
                    ),
                    "请将 `row` 和 `col` 调整为 >= 1 的正整数（默认值为 1）。",
                ));
                continue;
            }

            let c_span = usize::from(cell.col_span);
            let r_span = usize::from(cell.row_span);

            // Advance past cells already occupied by earlier row_span merges.
            while occupied[r_idx].get(col).copied().unwrap_or(false) {
                col += 1;
            }

            if r_idx + r_span > num_rows {
                diagnostics.push(Diagnostic::error(
                    "E3015",
                    &cell.span,
                    format!("row={r_span}"),
                    format!(
                        "{section_name} 第 {} 行第 {} 列的 `row={r_span}` 越界（该区共 {num_rows} 行）",
                        r_idx + 1,
                        col + 1
                    ),
                    format!(
                        "请将 `row` 减小为不超过 {}，或在该区域补充更多行。",
                        num_rows - r_idx
                    ),
                ));
            }

            let max_r = (r_idx + r_span).min(num_rows);
            for occ_row in &mut occupied[r_idx..max_r] {
                if occ_row.len() < col + c_span {
                    occ_row.resize(col + c_span, false);
                }
                for (c, occupied_slot) in occ_row.iter_mut().enumerate().skip(col).take(c_span) {
                    if *occupied_slot {
                        diagnostics.push(Diagnostic::error(
                            "E3013",
                            &cell.span,
                            format!("row={r_span}, col={c_span}"),
                            format!(
                                "{section_name} 第 {} 行第 {} 列发生非法合并重叠",
                                r_idx + 1,
                                c + 1
                            ),
                            "请检查上方或左侧单元格的 `row=` / `col=` 跨度，避免合并区域互相重叠。",
                        ));
                    } else {
                        *occupied_slot = true;
                    }
                }
            }

            col += c_span;
        }

        let width = col.max(occupied[r_idx].len());
        row_widths.push(width);
        match expected_cols {
            None => expected_cols = Some(width),
            Some(exp) if exp != width => {
                let err_span = row.cells.last().map(|c| &c.span).unwrap_or(fallback_span);
                diagnostics.push(Diagnostic::error(
                    "E3014",
                    err_span,
                    format!("{section_name} 第 {} 行展开为 {width} 列", r_idx + 1),
                    format!(
                        "{section_name} 第 {} 行展开后列数不一致：期望 {exp} 列，实际 {width} 列",
                        r_idx + 1
                    ),
                    "请检查当前行单元格数量及上方跨行合并（`row=N`），确保每行展开后的总列数相同。",
                ));
            }
            Some(_) => {}
        }
    }

    expected_cols
}

/// Checks if a standalone caption paragraph starts with `Table:` and parses its caption and attributes.
pub(crate) fn parse_table_caption_header(
    raw_text: &str,
    span: &SourceSpan,
) -> Result<Option<ParsedTableMeta>, Vec<Diagnostic>> {
    let trimmed = raw_text.trim();
    let Some(after_prefix) = trimmed.strip_prefix("Table:") else {
        return Ok(None);
    };
    let rest = after_prefix.trim();
    let (caption_text, attrs_raw) = match split_trailing_attr_block(rest) {
        Some((cap, attrs)) => (cap.trim(), Some(attrs)),
        None => (rest, None),
    };

    let mut meta = ParsedTableMeta::new();
    if let Some(raw) = attrs_raw {
        apply_table_header_attrs(raw, span, trimmed, &mut meta)?;
    }
    if meta.caption.is_none() && !caption_text.is_empty() {
        let cap_col = span.column + "Table:".len();
        let inlines = parse_inline_fragment(&span.file, span.line, cap_col, caption_text)?;
        meta.caption = Some(inlines);
    }
    Ok(Some(meta))
}

/// Parses an extended `::: table { ... }` directive block into `BlockKind::Table`.
/// When `csv="..."` is supplied, loads and validates the external CSV file relative to `project_dir`
/// with strict path-traversal and symlink-escape protection.
pub(crate) fn parse_extended_table(
    file: &str,
    start_line: usize,
    content_start_line: usize,
    attrs_raw: Option<&str>,
    content: &str,
    block_index: usize,
    project_dir: Option<&Path>,
) -> Result<Block, Vec<Diagnostic>> {
    let header_span = SourceSpan::new(file, start_line, 1);
    let header_snippet = attrs_raw
        .map(|a| format!("::: table {a}"))
        .unwrap_or_else(|| "::: table".to_string());

    let mut meta = ParsedTableMeta::new();
    if let Some(raw) = attrs_raw {
        apply_table_header_attrs(raw, &header_span, &header_snippet, &mut meta)?;
    }

    if let Some(csv_rel) = meta.csv.clone() {
        if !content.trim().is_empty() {
            return Err(vec![Diagnostic::error(
                "E3016",
                &header_span,
                &header_snippet,
                "`::: table` 同时指定了 `csv=` 属性与内联表格内容",
                "请二选一：保留 `csv=\"...\"` 并清空块体，或移除 `csv=` 改用 `header:`/`rows:`。",
            )]);
        }
        let (header_rows, body_rows) = load_csv_table_rows(
            &csv_rel,
            meta.has_header,
            project_dir,
            &header_span,
            &header_snippet,
        )?;
        let mut table = TableBlock {
            label: meta.label.clone(),
            caption: meta.caption,
            caption_position: meta.caption_position,
            style: meta.style,
            repeat_header: meta.repeat_header,
            columns: Vec::new(),
            header_rows,
            body_rows,
            note: meta.note,
            data_source: Some(TableDataSource::Csv {
                path: csv_rel,
                has_header: meta.has_header,
                bold_max: false,
                underline_second: false,
            }),
        };
        let col_count = validate_table_grid(&table, &header_span)?;
        table.columns = derive_table_columns(&table, col_count);
        apply_column_align_override(
            meta.col_aligns.as_deref(),
            &mut table,
            col_count,
            &header_span,
            &header_snippet,
        )?;

        let id = meta
            .label
            .clone()
            .unwrap_or_else(|| format!("tbl-{:04}", block_index + 1));
        let seed = meta.label.as_deref().unwrap_or(file);
        let para_id = deterministic_para_id(seed, block_index);

        return Ok(Block {
            id,
            para_id,
            role: SemanticRole::Body,
            kind: BlockKind::Table(Box::new(table)),
            label: meta.label,
            inlines: Vec::new(),
            span: header_span,
        });
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Header,
        Rows,
    }

    let mut current_section: Option<Section> = None;
    let mut saw_header = false;
    let mut saw_rows = false;
    let mut header_rows = Vec::new();
    let mut body_rows = Vec::new();
    let mut diagnostics = Vec::new();

    for (idx, raw_line) in content.split('\n').enumerate() {
        let line_no = content_start_line + idx;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let span = SourceSpan::new(file, line_no, line.len() - line.trim_start().len() + 1);

        if trimmed == "header:" {
            if saw_header {
                diagnostics.push(Diagnostic::error(
                    "E3018",
                    &span,
                    trimmed,
                    "`::: table` 中存在重复的 `header:` 段",
                    "请合并所有表头行到一个 `header:` 段下。",
                ));
                continue;
            }
            saw_header = true;
            current_section = Some(Section::Header);
            continue;
        }
        if trimmed == "rows:" {
            if saw_rows {
                diagnostics.push(Diagnostic::error(
                    "E3018",
                    &span,
                    trimmed,
                    "`::: table` 中存在重复的 `rows:` 段",
                    "请合并所有数据行到一个 `rows:` 段下。",
                ));
                continue;
            }
            saw_rows = true;
            current_section = Some(Section::Rows);
            continue;
        }

        let Some(section) = current_section else {
            diagnostics.push(Diagnostic::error(
                "E3018",
                &span,
                trimmed,
                format!("`::: table` 中出现段外内容或未知段名 `{trimmed}`"),
                "请将表格内容组织在 `header:` 与 `rows:` 段下，每行使用 `- [单元格1, 单元格2]` 语法。",
            ));
            continue;
        };

        let Some(after_dash) = trimmed.strip_prefix('-') else {
            diagnostics.push(Diagnostic::error(
                "E3018",
                &span,
                trimmed,
                "表格行必须以 `- [` 开头",
                "示例：`- [方法 {row=2 align=left}, 指标 {col=2 align=center}]`。",
            ));
            continue;
        };
        let row_body = after_dash.trim();
        if !row_body.starts_with('[') || !row_body.ends_with(']') {
            diagnostics.push(Diagnostic::error(
                "E3019",
                &span,
                trimmed,
                "表格行缺少成对的方括号 `[...]`",
                "请写成 `- [单元格1, 单元格2]` 的完整形式。",
            ));
            continue;
        }
        let inner = &row_body[1..row_body.len() - 1];
        let base_col = line
            .find('[')
            .map(|p| line[..p].chars().count() + 2)
            .unwrap_or(span.column + 3);

        match parse_extended_row_cells(file, line_no, base_col, trimmed, inner) {
            Ok(cells) => {
                let row = TableRow {
                    is_header: section == Section::Header,
                    cant_split: true,
                    cells,
                };
                match section {
                    Section::Header => header_rows.push(row),
                    Section::Rows => body_rows.push(row),
                }
            }
            Err(diags) => diagnostics.extend(diags),
        }
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let mut table = TableBlock {
        label: meta.label.clone(),
        caption: meta.caption,
        caption_position: meta.caption_position,
        style: meta.style,
        repeat_header: meta.repeat_header,
        columns: Vec::new(),
        header_rows,
        body_rows,
        note: meta.note,
        data_source: None,
    };

    let col_count = validate_table_grid(&table, &header_span)?;
    table.columns = derive_table_columns(&table, col_count);
    apply_column_align_override(
        meta.col_aligns.as_deref(),
        &mut table,
        col_count,
        &header_span,
        &header_snippet,
    )?;

    let id = meta
        .label
        .clone()
        .unwrap_or_else(|| format!("tbl-{:04}", block_index + 1));
    let seed = meta.label.as_deref().unwrap_or(file);
    let para_id = deterministic_para_id(seed, block_index);

    Ok(Block {
        id,
        para_id,
        role: SemanticRole::Body,
        kind: BlockKind::Table(Box::new(table)),
        label: meta.label,
        inlines: Vec::new(),
        span: header_span,
    })
}

fn apply_table_header_attrs(
    raw: &str,
    span: &SourceSpan,
    snippet: &str,
    meta: &mut ParsedTableMeta,
) -> Result<(), Vec<Diagnostic>> {
    let attrs = parse_attr_block(raw, span, snippet, "E3016", "E3004").map_err(|d| vec![*d])?;
    if attrs.label.is_some() {
        meta.label = attrs.label;
    }
    for (k, v) in attrs.entries {
        match k.as_str() {
            "caption" => {
                let cap_inlines = parse_inline_fragment(&span.file, span.line, span.column, &v)?;
                meta.caption = Some(cap_inlines);
            }
            "style" => {
                meta.style = match v.as_str() {
                    "three-line" => TableStyleKind::ThreeLine,
                    "grid" => TableStyleKind::Grid,
                    "plain" => TableStyleKind::Plain,
                    "borderless" => TableStyleKind::Borderless,
                    other => {
                        return Err(vec![Diagnostic::error(
                            "E3016",
                            span,
                            snippet,
                            format!("非法的表格样式 `style={other}`"),
                            "支持的表格样式为：`three-line`、`grid`、`plain`、`borderless`。",
                        )]);
                    }
                };
            }
            "repeat-header" => {
                meta.repeat_header =
                    parse_bool_attr(&k, &v, span, snippet, "E3016").map_err(|d| vec![*d])?;
            }
            "caption-position" => {
                meta.caption_position = match v.as_str() {
                    "above" => Some(CaptionPosition::Above),
                    "below" => Some(CaptionPosition::Below),
                    other => {
                        return Err(vec![Diagnostic::error(
                            "E3016",
                            span,
                            snippet,
                            format!("非法的表题注位置 `caption-position={other}`"),
                            "仅支持 `caption-position=above` 或 `caption-position=below`。",
                        )]);
                    }
                };
            }
            "csv" => {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    return Err(vec![Diagnostic::error(
                        "E3020",
                        span,
                        snippet,
                        "`csv=` 路径不能为空",
                        "请指定项目目录内的相对 CSV 文件路径，例如 `csv=\"data/ablation.csv\"`。",
                    )]);
                }
                meta.csv = Some(trimmed.to_string());
            }
            "has-header" => {
                meta.has_header =
                    parse_bool_attr(&k, &v, span, snippet, "E3016").map_err(|d| vec![*d])?;
            }
            "note" => {
                let note_inlines = parse_inline_fragment(&span.file, span.line, span.column, &v)?;
                meta.note = Some(note_inlines);
            }
            "align" => {
                let parsed = parse_table_column_aligns(&v, span, snippet)?;
                meta.col_aligns = Some(parsed);
            }
            other => {
                return Err(vec![Diagnostic::error(
                    "E3016",
                    span,
                    snippet,
                    format!("未知的表格属性 `{other}`"),
                    "支持的属性包括：`{#tbl:...}`、`caption`、`style`、`repeat-header`、`caption-position`、`csv`、`has-header`、`align`、`note`。",
                )]);
            }
        }
    }
    Ok(())
}

fn parse_table_column_aligns(
    raw: &str,
    span: &SourceSpan,
    snippet: &str,
) -> Result<Vec<TextAlignment>, Vec<Diagnostic>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(vec![Diagnostic::error(
            "E3016",
            span,
            snippet,
            "`align=` 列对齐列表不能为空",
            "请使用逗号分隔的对齐方式，例如 `align=l,c,c,r` 或 `align=left,center,center,right`。",
        )]);
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim().to_ascii_lowercase();
        let align = match token.as_str() {
            "left" | "l" => TextAlignment::Left,
            "center" | "centre" | "c" => TextAlignment::Center,
            "right" | "r" => TextAlignment::Right,
            other => {
                return Err(vec![Diagnostic::error(
                    "E3016",
                    span,
                    snippet,
                    format!("非法的列对齐值 `{other}`"),
                    "仅支持 `left`/`l`、`center`/`c`、`right`/`r`（示例：`align=l,c,c,r`）。",
                )]);
            }
        };
        out.push(align);
    }
    Ok(out)
}

fn apply_column_align_override(
    col_aligns: Option<&[TextAlignment]>,
    table: &mut TableBlock,
    col_count: usize,
    span: &SourceSpan,
    snippet: &str,
) -> Result<(), Vec<Diagnostic>> {
    let Some(aligns) = col_aligns else {
        return Ok(());
    };
    if aligns.len() != col_count {
        return Err(vec![Diagnostic::error(
            "E3014",
            span,
            snippet,
            format!(
                "`align=` 指定的列数（{}）与表格实际列数（{col_count}）不一致",
                aligns.len()
            ),
            format!(
                "请为全部 {col_count} 列提供对齐方式（例如 `{}`）。",
                (0..col_count)
                    .map(|i| if i == 0 { "l" } else { "c" })
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        )]);
    }
    for (col_spec, &align) in table.columns.iter_mut().zip(aligns.iter()) {
        col_spec.align = align;
    }
    Ok(())
}

fn load_csv_table_rows(
    csv_rel: &str,
    has_header: bool,
    project_dir: Option<&Path>,
    header_span: &SourceSpan,
    header_snippet: &str,
) -> Result<(Vec<TableRow>, Vec<TableRow>), Vec<Diagnostic>> {
    let rel_path = Path::new(csv_rel);
    if rel_path.is_absolute()
        || csv_rel.starts_with('/')
        || csv_rel.starts_with('\\')
        || rel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(vec![Diagnostic::error(
            "E3020",
            header_span,
            header_snippet,
            format!("CSV 路径存在不安全越界 `{csv_rel}`"),
            "请使用项目根目录内的相对路径（例如 `csv=\"data/ablation.csv\"`），禁止绝对路径或 `..`。",
        )]);
    }
    let Some(root) = project_dir else {
        return Err(vec![Diagnostic::error(
            "E3020",
            header_span,
            header_snippet,
            format!("解析 CSV 表格 `{csv_rel}` 需要提供项目根目录上下文"),
            "请通过 `load_project_document` 或 CLI `docxwright check/build` 加载包含 `csv=` 的项目。",
        )]);
    };
    let root_canon = fs::canonicalize(root).map_err(|err| {
        vec![Diagnostic::error(
            "E3020",
            header_span,
            header_snippet,
            format!("无法规范化项目根目录: {err}"),
            "请检查项目目录是否存在且具有读取权限。",
        )]
    })?;
    let candidate = root.join(rel_path);
    let full_canon = fs::canonicalize(&candidate).map_err(|err| {
        vec![Diagnostic::error(
            "E3020",
            header_span,
            header_snippet,
            format!("无法读取 CSV 表格文件 `{csv_rel}`: {err}"),
            "请确认 CSV 文件存在、路径拼写正确且为 UTF-8 编码。",
        )]
    })?;
    if !full_canon.starts_with(&root_canon) {
        return Err(vec![Diagnostic::error(
            "E3020",
            header_span,
            header_snippet,
            format!("CSV 路径经符号链接解析后越出项目目录 `{csv_rel}`"),
            "请将 CSV 数据文件保存在项目根目录以内，避免通过符号链接逃逸。",
        )]);
    }
    let raw = fs::read_to_string(&full_canon).map_err(|err| {
        vec![Diagnostic::error(
            "E3020",
            header_span,
            header_snippet,
            format!("读取 CSV 表格文件 `{csv_rel}` 失败: {err}"),
            "请确保 CSV 文件为 UTF-8 编码且可读。",
        )]
    })?;
    let records = parse_csv_records(strip_utf8_bom(&raw), csv_rel, header_span)?;
    if records.is_empty() {
        return Err(vec![Diagnostic::error(
            "E3021",
            header_span,
            header_snippet,
            format!("CSV 文件 `{csv_rel}` 为空，没有任何数据行"),
            "请至少提供一行表头或数据记录。",
        )]);
    }

    let expected_cols = records[0].1.len();
    if expected_cols == 0 {
        return Err(vec![Diagnostic::error(
            "E3021",
            &SourceSpan::new(csv_rel, records[0].0, 1),
            "",
            format!("CSV 文件 `{csv_rel}` 首行不包含任何列"),
            "请在 CSV 中提供至少一列数据。",
        )]);
    }

    let mut header_rows = Vec::new();
    let mut body_rows = Vec::new();
    for (idx, (line_no, fields)) in records.into_iter().enumerate() {
        if fields.len() != expected_cols {
            return Err(vec![Diagnostic::error(
                "E3014",
                &SourceSpan::new(csv_rel, line_no, 1),
                fields.join(","),
                format!(
                    "CSV 表格列数不齐：第 {line_no} 行有 {} 列，但首行有 {expected_cols} 列",
                    fields.len()
                ),
                "请补齐缺失列或用双引号包裹含逗号的单元格字段。",
            )]);
        }
        let is_header = has_header && idx == 0;
        let mut cells = Vec::with_capacity(fields.len());
        for (c_idx, field) in fields.into_iter().enumerate() {
            let cell_span = SourceSpan::new(csv_rel, line_no, c_idx + 1);
            let inlines = if field.trim().is_empty() {
                Vec::new()
            } else {
                parse_inline_fragment(csv_rel, line_no, c_idx + 1, field.trim())?
            };
            cells.push(TableCell {
                col_span: 1,
                row_span: 1,
                align: None,
                valign: TableVerticalAlign::Center,
                bold: is_header,
                underline: false,
                shading: None,
                inlines,
                span: cell_span,
            });
        }
        let row = TableRow {
            is_header,
            cant_split: true,
            cells,
        };
        if is_header {
            header_rows.push(row);
        } else {
            body_rows.push(row);
        }
    }
    Ok((header_rows, body_rows))
}

/// Pure-Rust RFC 4180 CSV parser returning `(1-based_line_no, fields)` while skipping empty trailing lines.
fn parse_csv_records(
    input: &str,
    file: &str,
    header_span: &SourceSpan,
) -> Result<Vec<(usize, Vec<String>)>, Vec<Diagnostic>> {
    let mut records = Vec::new();
    let mut chars = input.chars().peekable();
    let mut line_no = 1usize;

    loop {
        if chars.peek().is_none() {
            break;
        }
        let row_line = line_no;
        let mut fields = Vec::new();
        let mut current = String::new();
        let mut in_quotes = false;
        let mut quoted_field = false;
        let mut saw_any_char = false;

        while let Some(ch) = chars.next() {
            saw_any_char = true;
            if in_quotes {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        current.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    if ch == '\n' {
                        line_no += 1;
                    }
                    current.push(ch);
                }
                continue;
            }

            match ch {
                '"' if current.trim().is_empty() && !quoted_field => {
                    current.clear();
                    in_quotes = true;
                    quoted_field = true;
                }
                ',' => {
                    fields.push(std::mem::take(&mut current));
                    quoted_field = false;
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    line_no += 1;
                    break;
                }
                '\n' => {
                    line_no += 1;
                    break;
                }
                other => {
                    current.push(other);
                }
            }
        }

        if in_quotes {
            return Err(vec![Diagnostic::error(
                "E3021",
                &SourceSpan::new(file, row_line, 1),
                current,
                format!("CSV 文件 `{file}` 第 {row_line} 行存在未闭合的双引号字段"),
                "请补全成对的双引号；字段内部的双引号请转义为 `\"\"`。",
            )]);
        }

        if !saw_any_char {
            break;
        }
        // Skip blank lines (only whitespace and zero commas).
        if fields.is_empty() && !quoted_field && current.trim().is_empty() {
            continue;
        }
        fields.push(current);
        records.push((row_line, fields));
    }

    if records.is_empty() {
        return Err(vec![Diagnostic::error(
            "E3021",
            header_span,
            file,
            format!("CSV 文件 `{file}` 不包含任何有效数据行"),
            "请至少提供一行表头或数据记录。",
        )]);
    }

    Ok(records)
}

fn parse_extended_row_cells(
    file: &str,
    line_no: usize,
    base_col: usize,
    row_snippet: &str,
    inner: &str,
) -> Result<Vec<TableCell>, Vec<Diagnostic>> {
    let raw_cells = split_table_row_cells(inner, file, line_no, base_col, row_snippet)?;
    let mut cells = Vec::with_capacity(raw_cells.len());
    let mut diagnostics = Vec::new();

    for (cell_col, raw_cell) in raw_cells {
        let cell_span = SourceSpan::new(file, line_no, cell_col);
        let trimmed = raw_cell.trim();

        let (content_str, attrs_opt) = match split_trailing_attr_block(trimmed) {
            Some((content, attrs)) => (content.trim(), Some(attrs)),
            None => (trimmed, None),
        };

        let mut col_span: u16 = 1;
        let mut row_span: u16 = 1;
        let mut align: Option<TextAlignment> = None;
        let mut valign = TableVerticalAlign::Center;
        let mut bold = false;
        let mut underline = false;
        let mut shading: Option<RgbColor> = None;

        if let Some(attrs_raw) = attrs_opt {
            match parse_attr_block(attrs_raw, &cell_span, row_snippet, "E3017", "E3004") {
                Ok(parsed) => {
                    if let Some(lbl) = parsed.label {
                        diagnostics.push(Diagnostic::error(
                            "E3017",
                            &cell_span,
                            row_snippet,
                            format!("单元格不支持标签 `#{lbl}`"),
                            "请将 `{#tbl:...}` 写在 `::: table` 头部，而不是单个单元格上。",
                        ));
                    }
                    for (k, v) in parsed.entries {
                        match k.as_str() {
                            "row" => match parse_positive_span("row", &v, &cell_span, row_snippet) {
                                Ok(n) => row_span = n,
                                Err(d) => diagnostics.push(*d),
                            },
                            "col" => match parse_positive_span("col", &v, &cell_span, row_snippet) {
                                Ok(n) => col_span = n,
                                Err(d) => diagnostics.push(*d),
                            },
                            "align" => match TextAlignment::parse(&v) {
                                Ok(a) => align = Some(a),
                                Err(msg) => diagnostics.push(Diagnostic::error(
                                    "E3017",
                                    &cell_span,
                                    row_snippet,
                                    msg,
                                    "支持 `align=left`、`align=center`、`align=right`、`align=both`。",
                                )),
                            },
                            "valign" => match v.as_str() {
                                "top" => valign = TableVerticalAlign::Top,
                                "center" => valign = TableVerticalAlign::Center,
                                "bottom" => valign = TableVerticalAlign::Bottom,
                                other => diagnostics.push(Diagnostic::error(
                                    "E3017",
                                    &cell_span,
                                    row_snippet,
                                    format!("非法的垂直对齐 `valign={other}`"),
                                    "支持 `valign=top`、`valign=center`、`valign=bottom`。",
                                )),
                            },
                            "bold" => match parse_bool_attr(&k, &v, &cell_span, row_snippet, "E3017") {
                                Ok(b) => bold = b,
                                Err(d) => diagnostics.push(*d),
                            },
                            "underline" => {
                                match parse_bool_attr(&k, &v, &cell_span, row_snippet, "E3017") {
                                    Ok(b) => underline = b,
                                    Err(d) => diagnostics.push(*d),
                                }
                            }
                            "shading" => match RgbColor::parse(&v) {
                                Ok(c) => shading = Some(c),
                                Err(msg) => diagnostics.push(Diagnostic::error(
                                    "E3017",
                                    &cell_span,
                                    row_snippet,
                                    msg,
                                    "示例：`shading=#F2F2F2`。",
                                )),
                            },
                            other => diagnostics.push(Diagnostic::error(
                                "E3017",
                                &cell_span,
                                row_snippet,
                                format!("未知的单元格属性 `{other}`"),
                                "单元格支持属性：`row`、`col`、`align`、`valign`、`bold`、`underline`、`shading`。",
                            )),
                        }
                    }
                }
                Err(d) => diagnostics.push(*d),
            }
        }

        let inlines = match parse_inline_fragment(file, line_no, cell_col, content_str) {
            Ok(nodes) => nodes,
            Err(diags) => {
                diagnostics.extend(diags);
                Vec::new()
            }
        };

        cells.push(TableCell {
            col_span,
            row_span,
            align,
            valign,
            bold,
            underline,
            shading,
            inlines,
            span: cell_span,
        });
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    Ok(cells)
}

fn parse_positive_span(
    key: &str,
    val: &str,
    span: &SourceSpan,
    snippet: &str,
) -> Result<u16, Box<Diagnostic>> {
    let parsed: u16 = val.parse().map_err(|_| {
        Box::new(Diagnostic::error(
            "E3012",
            span,
            snippet,
            format!("非法的单元格跨度 `{key}={val}`"),
            format!("`{key}` 必须是大于等于 1 的正整数，例如 `{key}=2`。"),
        ))
    })?;
    if parsed == 0 {
        return Err(Box::new(Diagnostic::error(
            "E3012",
            span,
            snippet,
            format!("单元格跨度 `{key}=0` 非法，必须大于等于 1"),
            format!("请将 `{key}=0` 修改为 `{key}=1` 或更大的正整数。"),
        )));
    }
    Ok(parsed)
}

fn split_table_row_cells(
    inner: &str,
    file: &str,
    line_no: usize,
    base_col: usize,
    row_snippet: &str,
) -> Result<Vec<(usize, String)>, Vec<Diagnostic>> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut cell_start_col = base_col;
    let mut col = base_col;

    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut in_code: usize = 0;
    let mut in_math = false;

    let chars: Vec<(usize, char)> = inner.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i].1;

        if in_code > 0 {
            if ch == '`' {
                let mut count = 0;
                while i + count < chars.len() && chars[i + count].1 == '`' {
                    current.push('`');
                    count += 1;
                }
                if count == in_code {
                    in_code = 0;
                }
                col += count;
                i += count;
                continue;
            }
            current.push(ch);
            col += 1;
            i += 1;
            continue;
        }

        if let Some(q) = in_quote {
            if ch == '\\' && i + 1 < chars.len() {
                current.push(ch);
                current.push(chars[i + 1].1);
                col += 2;
                i += 2;
                continue;
            }
            if ch == q {
                in_quote = None;
            }
            current.push(ch);
            col += 1;
            i += 1;
            continue;
        }

        if ch == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1].1;
            if next == ',' || next == ']' || next == '[' {
                current.push(next);
            } else {
                current.push(ch);
                current.push(next);
            }
            col += 2;
            i += 2;
            continue;
        }

        if ch == '`' {
            let mut count = 0;
            while i + count < chars.len() && chars[i + count].1 == '`' {
                current.push('`');
                count += 1;
            }
            in_code = count;
            col += count;
            i += count;
            continue;
        }

        if ch == '$' {
            in_math = !in_math;
            current.push(ch);
            col += 1;
            i += 1;
            continue;
        }

        if !in_math {
            if brace_depth > 0 && (ch == '"' || ch == '\'') {
                in_quote = Some(ch);
                current.push(ch);
                col += 1;
                i += 1;
                continue;
            }
            match ch {
                '{' => brace_depth += 1,
                '}' => {
                    if brace_depth == 0 {
                        return Err(vec![Diagnostic::error(
                            "E3019",
                            &SourceSpan::new(file, line_no, col),
                            row_snippet,
                            "表格行中存在多余的闭合花括号 `}`",
                            "请检查单元格属性块的 `{...}` 配对。",
                        )]);
                    }
                    brace_depth -= 1;
                }
                '[' => bracket_depth += 1,
                ']' => {
                    if bracket_depth == 0 {
                        return Err(vec![Diagnostic::error(
                            "E3019",
                            &SourceSpan::new(file, line_no, col),
                            row_snippet,
                            "表格行中存在多余的闭合方括号 `]`",
                            "若单元格内含字面量 `]`，请使用 `\\]` 转义。",
                        )]);
                    }
                    bracket_depth -= 1;
                }
                '(' => paren_depth += 1,
                ')' => paren_depth = paren_depth.saturating_sub(1),
                ',' if brace_depth == 0 && bracket_depth == 0 && paren_depth == 0 => {
                    cells.push((cell_start_col, std::mem::take(&mut current)));
                    col += 1;
                    cell_start_col = col;
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }

        current.push(ch);
        col += 1;
        i += 1;
    }

    if brace_depth != 0 || bracket_depth != 0 || in_quote.is_some() || in_math || in_code != 0 {
        return Err(vec![Diagnostic::error(
            "E3019",
            &SourceSpan::new(file, line_no, base_col),
            row_snippet,
            "表格行内存在未闭合的括号、引号、公式 `$` 或代码反引号",
            "请检查本行单元格的 `{}`、`[]`、引号、`$...$` 与 `` `...` `` 是否成对闭合。",
        )]);
    }

    cells.push((cell_start_col, current));
    Ok(cells)
}

/// Validates pipe table column counts directly from the masked source slice so missing or
/// extra cells fail fast instead of being silently padded or truncated by `pulldown-cmark`.
pub(crate) fn check_pipe_table_column_counts(
    file: &str,
    masked_slice: &str,
    start_line: usize,
    expected_cols: usize,
) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    for (idx, raw_line) in masked_slice.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.contains('|') {
            continue;
        }
        let count = count_pipe_cells(trimmed);
        if count != expected_cols {
            diagnostics.push(Diagnostic::error(
                "E3014",
                &SourceSpan::new(file, start_line + idx, 1),
                trimmed,
                format!(
                    "管道表第 {} 行（源文件第 {} 行）列数不一致：期望 {expected_cols} 列，实际 {count} 列",
                    idx + 1,
                    start_line + idx
                ),
                "请检查分隔符 `|` 的数量，确保表头、分隔行与每个数据行列数完全一致。",
            ));
        }
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    Ok(())
}

fn count_pipe_cells(trimmed_line: &str) -> usize {
    let inner = trimmed_line.strip_prefix('|').unwrap_or(trimmed_line);
    let inner = strip_unescaped_trailing_pipe(inner);

    let mut pipes = 0usize;
    let mut in_code: usize = 0;
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if in_code > 0 {
            if bytes[i] == b'`' {
                let mut count = 0;
                while i + count < bytes.len() && bytes[i + count] == b'`' {
                    count += 1;
                }
                if count == in_code {
                    in_code = 0;
                }
                i += count;
                continue;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let mut count = 0;
            while i + count < bytes.len() && bytes[i + count] == b'`' {
                count += 1;
            }
            in_code = count;
            i += count;
            continue;
        }
        if bytes[i] == b'|' {
            pipes += 1;
        }
        i += 1;
    }
    pipes + 1
}

fn strip_unescaped_trailing_pipe(s: &str) -> &str {
    if !s.ends_with('|') {
        return s;
    }
    let prefix = &s[..s.len() - 1];
    let backslashes = prefix.bytes().rev().take_while(|&b| b == b'\\').count();
    if backslashes % 2 == 0 {
        prefix
    } else {
        s
    }
}

pub(crate) fn derive_table_columns(table: &TableBlock, col_count: usize) -> Vec<TableColumnSpec> {
    let mut cols = vec![
        TableColumnSpec {
            width: None,
            width_bp: None,
            align: TextAlignment::Left,
        };
        col_count
    ];

    for row in table.header_rows.iter().chain(table.body_rows.iter()) {
        let mut occupied = vec![false; col_count];
        let mut c = 0usize;
        for cell in &row.cells {
            while c < col_count && occupied[c] {
                c += 1;
            }
            if cell.col_span == 1 && c < col_count {
                if let Some(a) = cell.align {
                    if cols[c].align == TextAlignment::Left && a != TextAlignment::Left {
                        cols[c].align = a;
                    }
                }
            }
            let span = usize::from(cell.col_span);
            for slot in occupied.iter_mut().skip(c).take(span) {
                *slot = true;
            }
            c += span;
        }
    }

    cols
}

#[cfg(test)]
mod csv_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!(
            "dw_csv_test_{prefix}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(d.join("data")).unwrap();
        d
    }

    #[test]
    fn csv_table_parses_bom_quotes_crlf_and_inline_styles() {
        let dir = temp_dir("ok");
        fs::write(
            dir.join("data/ablation.csv"),
            "\u{FEFF}方法,\"指标, 说明\",Top-1\r\nBaseline,\"含 \"\"引号\"\"\",76.2\r\n**Ours**,完整模型,**79.4**\r\n\r\n",
        )
        .unwrap();

        let blk = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{#tbl:abl caption="消融实验" style=three-line csv="data/ablation.csv" note="注：均值为三次运行。"}"#),
            "",
            0,
            Some(&dir),
        )
        .expect("csv table should parse");

        let BlockKind::Table(tbl) = blk.kind else {
            panic!("expected table");
        };
        assert_eq!(tbl.header_rows.len(), 1);
        assert_eq!(tbl.body_rows.len(), 2);
        assert!(tbl.note.is_some());
        assert!(matches!(
            tbl.data_source,
            Some(TableDataSource::Csv {
                has_header: true,
                ..
            })
        ));
        assert_eq!(tbl.header_rows[0].cells.len(), 3);

        // Missing file => E3020
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/missing.csv"}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3020");

        // Traversal => E3020
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="../escape.csv"}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3020");

        // Inline body + csv => E3016
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/ablation.csv"}"#),
            "header:\n  - [a]\n",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3016");

        // Ragged columns => E3014
        fs::write(dir.join("data/ragged.csv"), "a,b\n1\n").unwrap();
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/ragged.csv"}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3014");

        // Unclosed quote => E3021
        fs::write(dir.join("data/badq.csv"), "a,b\n\"oops,1\n").unwrap();
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/badq.csv"}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3021");

        // has-header=false puts all rows in body_rows
        let nh = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/ablation.csv" has-header=false}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap();
        if let BlockKind::Table(t2) = nh.kind {
            assert_eq!(t2.header_rows.len(), 0);
            assert_eq!(t2.body_rows.len(), 3);
        } else {
            panic!("expected table");
        }

        // CSV with column alignment shorthand `l,c,r`
        let aligned = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{#tbl:aln csv="data/ablation.csv" align=l,c,r}"#),
            "",
            0,
            Some(&dir),
        )
        .expect("aligned csv table");
        if let BlockKind::Table(ta) = aligned.kind {
            assert_eq!(
                ta.columns.iter().map(|c| c.align).collect::<Vec<_>>(),
                vec![
                    TextAlignment::Left,
                    TextAlignment::Center,
                    TextAlignment::Right
                ]
            );
        } else {
            panic!("expected table");
        }

        // CSV with full alignment names
        let aligned_full = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/ablation.csv" align=left,center,right}"#),
            "",
            0,
            Some(&dir),
        )
        .expect("full alignment names");
        if let BlockKind::Table(taf) = aligned_full.kind {
            assert_eq!(taf.columns[1].align, TextAlignment::Center);
            assert_eq!(taf.columns[2].align, TextAlignment::Right);
        } else {
            panic!("expected table");
        }

        // Invalid alignment value => E3016
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/ablation.csv" align=l,justify,r}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3016");

        // Column count mismatch => E3014
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/ablation.csv" align=l,c}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3014");

        // Empty alignment => E3016
        let err = parse_extended_table(
            "01.md",
            1,
            2,
            Some(r#"{csv="data/ablation.csv" align=""}"#),
            "",
            0,
            Some(&dir),
        )
        .unwrap_err();
        assert_eq!(err[0].code, "E3016");

        let _ = fs::remove_dir_all(&dir);
    }
}
