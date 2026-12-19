use crate::fields::{
    sanitize_bookmark_name, write_bookmark_end, write_bookmark_start, write_seq_field,
};
use crate::OoxmlError;
use dw_model::{
    CaptionPosition, CaptionRules, InlineNode, SemanticRole, TableBlock, TableCell, TableRow,
    TableRules, TableStyleKind, TableVerticalAlign, TextAlignment,
};
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::writer::Writer;
use std::io::Cursor;

#[derive(Debug, Clone)]
pub enum GridSlot<'a> {
    Origin {
        cell: &'a TableCell,
        col_start: usize,
        col_span: usize,
        row_span: usize,
        is_vmerge_restart: bool,
        touches_section_bottom: bool,
    },
    VMergeContinue {
        col_start: usize,
        col_span: usize,
        valign: TableVerticalAlign,
        align: Option<TextAlignment>,
        shading: Option<&'a str>,
        touches_section_bottom: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ExpandedRow<'a> {
    pub is_header: bool,
    pub cant_split: bool,
    pub slots: Vec<GridSlot<'a>>,
}

#[derive(Debug, Clone)]
pub struct ExpandedTable<'a> {
    pub col_count: usize,
    pub col_widths_twips: Vec<u32>,
    pub total_width_twips: u32,
    pub rows: Vec<ExpandedRow<'a>>,
}

/// Validates and expands all `col_span` and `row_span` cells inside a table section
/// (`header_rows` or `body_rows`). Fails fast on zero spans, overlapping merges,
/// row spans escaping section boundaries, or ragged column counts.
pub fn expand_and_validate_table<'a>(
    table: &'a TableBlock,
    printable_width_twips: u32,
) -> Result<ExpandedTable<'a>, OoxmlError> {
    if table.header_rows.is_empty() && table.body_rows.is_empty() {
        return Err(OoxmlError::InvalidTable(
            "table has neither header rows nor body rows".to_string(),
        ));
    }

    let (header_expanded, header_cols) = expand_section(&table.header_rows, "header", true)?;
    let (body_expanded, body_cols) = expand_section(&table.body_rows, "body", false)?;

    let col_count = match (header_cols, body_cols) {
        (Some(hc), Some(bc)) if hc != bc => {
            return Err(OoxmlError::InvalidTable(format!(
                "column count mismatch between header ({hc}) and body ({bc})"
            )));
        }
        (Some(hc), _) => hc,
        (None, Some(bc)) => bc,
        (None, None) => {
            return Err(OoxmlError::InvalidTable(
                "table has zero columns".to_string(),
            ));
        }
    };

    if !table.columns.is_empty() && table.columns.len() != col_count {
        return Err(OoxmlError::InvalidTable(format!(
            "table declares {} column specs but expanded rows have {} columns",
            table.columns.len(),
            col_count
        )));
    }

    let col_widths_twips = compute_column_widths(table, col_count, printable_width_twips);
    let total_width_twips: u32 = col_widths_twips.iter().sum();

    let mut rows = header_expanded;
    rows.extend(body_expanded);

    Ok(ExpandedTable {
        col_count,
        col_widths_twips,
        total_width_twips,
        rows,
    })
}

#[derive(Debug, Clone)]
struct SpanCarry<'a> {
    col_span: usize,
    valign: TableVerticalAlign,
    align: Option<TextAlignment>,
    shading: Option<&'a str>,
}

fn expand_section<'a>(
    rows: &'a [TableRow],
    section_name: &str,
    default_is_header: bool,
) -> Result<(Vec<ExpandedRow<'a>>, Option<usize>), OoxmlError> {
    if rows.is_empty() {
        return Ok((Vec::new(), None));
    }

    let row_count = rows.len();
    // Map: (row_idx, col_idx) -> true if occupied by a merge.
    let mut occupied: Vec<Vec<Option<SpanCarry<'a>>>> = vec![Vec::new(); row_count];
    let mut expanded_rows = Vec::with_capacity(row_count);
    let mut expected_cols: Option<usize> = None;

    for (r_idx, row) in rows.iter().enumerate() {
        let mut slots = Vec::new();
        let mut c_idx = 0usize;
        let mut cell_iter = row.cells.iter();

        // Advance across pre-occupied cells and newly placed cells deterministically.
        loop {
            // Check if current column is occupied by a rowspan originating above.
            let is_occ = occupied[r_idx].get(c_idx).and_then(|x| x.as_ref()).cloned();
            if let Some(carry) = is_occ {
                let touches_bottom = r_idx == row_count - 1;
                slots.push(GridSlot::VMergeContinue {
                    col_start: c_idx,
                    col_span: carry.col_span,
                    valign: carry.valign,
                    align: carry.align,
                    shading: carry.shading,
                    touches_section_bottom: touches_bottom,
                });
                c_idx += carry.col_span;
                continue;
            }

            let Some(cell) = cell_iter.next() else {
                // No more explicit cells; drain any remaining carried vertical merges to the right.
                let tail_len = occupied[r_idx].len();
                while c_idx < tail_len {
                    if let Some(carry) = occupied[r_idx][c_idx].clone() {
                        let touches_bottom = r_idx == row_count - 1;
                        slots.push(GridSlot::VMergeContinue {
                            col_start: c_idx,
                            col_span: carry.col_span,
                            valign: carry.valign,
                            align: carry.align,
                            shading: carry.shading,
                            touches_section_bottom: touches_bottom,
                        });
                        c_idx += carry.col_span;
                    } else {
                        c_idx += 1;
                    }
                }
                break;
            };

            let col_span = usize::from(cell.col_span);
            let row_span = usize::from(cell.row_span);
            if col_span == 0 || row_span == 0 {
                return Err(OoxmlError::InvalidTable(format!(
                    "{section_name} row {} col {} has invalid zero span (col_span={col_span}, row_span={row_span}) at {}:{}",
                    r_idx + 1,
                    c_idx + 1,
                    cell.span.file,
                    cell.span.line
                )));
            }
            if r_idx + row_span > row_count {
                return Err(OoxmlError::InvalidTable(format!(
                    "{section_name} row {} col {} row_span={row_span} exceeds {section_name} row count ({row_count}) at {}:{}",
                    r_idx + 1,
                    c_idx + 1,
                    cell.span.file,
                    cell.span.line
                )));
            }

            // Ensure no overlap across the entire (row_span x col_span) rectangle.
            for (dr, occ_row) in occupied.iter().enumerate().skip(r_idx).take(row_span) {
                for dc in 0..col_span {
                    if occ_row.get(c_idx + dc).and_then(|x| x.as_ref()).is_some() {
                        return Err(OoxmlError::InvalidTable(format!(
                            "overlapping merged cell in {section_name} at row {} col {} (cell spans {row_span}x{col_span}, collision at row {} col {}) at {}:{}",
                            r_idx + 1,
                            c_idx + 1,
                            r_idx + dr + 1,
                            c_idx + dc + 1,
                            cell.span.file,
                            cell.span.line
                        )));
                    }
                }
            }

            // Reserve covered slots in subsequent rows.
            let shading = cell.shading.as_ref().map(|c| c.as_str());
            for dr in 1..row_span {
                let target_row = &mut occupied[r_idx + dr];
                let needed = c_idx + col_span;
                if target_row.len() < needed {
                    target_row.resize(needed, None);
                }
                for dc in 0..col_span {
                    target_row[c_idx + dc] = Some(SpanCarry {
                        col_span,
                        valign: cell.valign,
                        align: cell.align,
                        shading,
                    });
                }
            }
            // Mark origin row's occupied length for width accounting.
            let origin_row = &mut occupied[r_idx];
            if origin_row.len() < c_idx + col_span {
                origin_row.resize(c_idx + col_span, None);
            }

            let touches_bottom = r_idx + row_span == row_count;
            slots.push(GridSlot::Origin {
                cell,
                col_start: c_idx,
                col_span,
                row_span,
                is_vmerge_restart: row_span > 1,
                touches_section_bottom: touches_bottom,
            });
            c_idx += col_span;
        }

        // Guard against subtle internal hole caused by carried merges past an empty slot.
        if let Some(exp) = expected_cols {
            if c_idx != exp {
                return Err(OoxmlError::InvalidTable(format!(
                    "ragged column count in {section_name} row {}: expected {exp} columns, got {c_idx}",
                    r_idx + 1
                )));
            }
        } else {
            if c_idx == 0 {
                return Err(OoxmlError::InvalidTable(format!(
                    "{section_name} row {} has zero columns",
                    r_idx + 1
                )));
            }
            expected_cols = Some(c_idx);
        }

        expanded_rows.push(ExpandedRow {
            is_header: default_is_header || row.is_header,
            cant_split: row.cant_split,
            slots,
        });
    }

    // Re-check row 0..row_count for any row shorter than expected_cols.
    let col_count = expected_cols.unwrap_or(0);
    for (r_idx, exp_row) in expanded_rows.iter().enumerate() {
        let sum: usize = exp_row
            .slots
            .iter()
            .map(|s| match s {
                GridSlot::Origin { col_span, .. } | GridSlot::VMergeContinue { col_span, .. } => {
                    *col_span
                }
            })
            .sum();
        if sum != col_count {
            return Err(OoxmlError::InvalidTable(format!(
                "internal column width mismatch in {section_name} row {}: expected {col_count}, got {sum}",
                r_idx + 1
            )));
        }
    }

    Ok((expanded_rows, Some(col_count)))
}

fn compute_column_widths(
    table: &TableBlock,
    col_count: usize,
    printable_width_twips: u32,
) -> Vec<u32> {
    let total = printable_width_twips.max(col_count as u32 * 400);
    let mut fixed: Vec<Option<u32>> = vec![None; col_count];
    let mut used = 0u32;
    let mut auto_count = 0usize;

    for (idx, fixed_slot) in fixed.iter_mut().enumerate().take(col_count) {
        if let Some(spec) = table.columns.get(idx) {
            if let Some(len) = spec.width {
                let w = len.twips.max(200) as u32;
                *fixed_slot = Some(w);
                used = used.saturating_add(w);
            } else if let Some(bp) = spec.width_bp {
                let w = ((u64::from(total) * u64::from(bp)) / 10_000).max(200) as u32;
                *fixed_slot = Some(w);
                used = used.saturating_add(w);
            } else {
                auto_count += 1;
            }
        } else {
            auto_count += 1;
        }
    }

    if auto_count > 0 {
        let remaining = total.saturating_sub(used);
        let base = (remaining / auto_count as u32).max(200);
        let mut leftover = remaining.saturating_sub(base * auto_count as u32);
        fixed
            .into_iter()
            .map(|slot| match slot {
                Some(w) => w,
                None => {
                    let extra = u32::from(leftover > 0);
                    leftover = leftover.saturating_sub(1);
                    base + extra
                }
            })
            .collect()
    } else if used > 0 && used != total {
        // Scale fixed widths proportionally only if they exceed printable width.
        if used > total {
            let mut widths: Vec<u32> = fixed
                .into_iter()
                .map(|w| {
                    ((u64::from(w.unwrap_or(200)) * u64::from(total)) / u64::from(used)).max(200)
                        as u32
                })
                .collect();
            let sum: u32 = widths.iter().sum();
            if let Some(last) = widths.last_mut() {
                if sum < total {
                    *last += total - sum;
                }
            }
            widths
        } else {
            fixed.into_iter().map(|w| w.unwrap_or(200)).collect()
        }
    } else {
        fixed.into_iter().map(|w| w.unwrap_or(200)).collect()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn write_table_block<F>(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    table: &TableBlock,
    block_label: Option<&str>,
    para_id: &str,
    embed_anchors: bool,
    table_seq_num: usize,
    printable_width_twips: u32,
    caption_rules: &CaptionRules,
    table_rules: &TableRules,
    next_bookmark_id: &mut usize,
    mut render_inlines: F,
) -> Result<(), OoxmlError>
where
    F: FnMut(
        &mut Writer<Cursor<Vec<u8>>>,
        &[InlineNode],
        Option<TextAlignment>,
        bool,
        bool,
    ) -> Result<(), OoxmlError>,
{
    let expanded = expand_and_validate_table(table, printable_width_twips)?;
    let caption_pos = table
        .caption_position
        .unwrap_or(caption_rules.table_position);
    let label = table.label.as_deref().or(block_label);

    let mut bookmark_placed = false;
    if caption_pos == CaptionPosition::Above && table.caption.is_some() {
        write_table_caption(
            writer,
            table.caption.as_deref().unwrap_or(&[]),
            label,
            para_id,
            embed_anchors,
            table_seq_num,
            caption_pos,
            caption_rules,
            next_bookmark_id,
            &mut render_inlines,
        )?;
        bookmark_placed = label.is_some();
    }

    let style_kind = table.style;
    let outer_sz = table_rules.border_outer_eighth_pt.max(2);
    let inner_sz = table_rules.border_inner_eighth_pt.max(2);
    let pad = table_rules.cell_padding_twips;

    writer.write_event(Event::Start(BytesStart::new("w:tbl")))?;

    // w:tblPr (strict CT_TblPrBase order: tblW, jc, tblBorders, tblLayout, tblCellMar)
    writer.write_event(Event::Start(BytesStart::new("w:tblPr")))?;
    let mut tbl_w = BytesStart::new("w:tblW");
    tbl_w.push_attribute(("w:w", expanded.total_width_twips.to_string().as_str()));
    tbl_w.push_attribute(("w:type", "dxa"));
    writer.write_event(Event::Empty(tbl_w))?;

    let mut jc = BytesStart::new("w:jc");
    jc.push_attribute(("w:val", "center"));
    writer.write_event(Event::Empty(jc))?;

    write_table_borders(writer, style_kind, outer_sz)?;

    let mut layout = BytesStart::new("w:tblLayout");
    layout.push_attribute(("w:type", "fixed"));
    writer.write_event(Event::Empty(layout))?;

    writer.write_event(Event::Start(BytesStart::new("w:tblCellMar")))?;
    let pad_s = pad.to_string();
    let pad_lr = (pad.saturating_mul(3) / 2).to_string();
    for (side, val) in [
        ("w:top", pad_s.as_str()),
        ("w:left", pad_lr.as_str()),
        ("w:bottom", pad_s.as_str()),
        ("w:right", pad_lr.as_str()),
    ] {
        let mut el = BytesStart::new(side);
        el.push_attribute(("w:w", val));
        el.push_attribute(("w:type", "dxa"));
        writer.write_event(Event::Empty(el))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:tblCellMar")))?;
    writer.write_event(Event::End(BytesEnd::new("w:tblPr")))?;

    // w:tblGrid
    writer.write_event(Event::Start(BytesStart::new("w:tblGrid")))?;
    for w in &expanded.col_widths_twips {
        let mut gc = BytesStart::new("w:gridCol");
        gc.push_attribute(("w:w", w.to_string().as_str()));
        writer.write_event(Event::Empty(gc))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:tblGrid")))?;

    // Rows
    let repeat_header = table.repeat_header && table_rules.repeat_header;
    for row in &expanded.rows {
        writer.write_event(Event::Start(BytesStart::new("w:tr")))?;
        if row.cant_split || (row.is_header && repeat_header) {
            writer.write_event(Event::Start(BytesStart::new("w:trPr")))?;
            if row.cant_split {
                writer.write_event(Event::Empty(BytesStart::new("w:cantSplit")))?;
            }
            if row.is_header && repeat_header {
                writer.write_event(Event::Empty(BytesStart::new("w:tblHeader")))?;
            }
            writer.write_event(Event::End(BytesEnd::new("w:trPr")))?;
        }

        for slot in &row.slots {
            match slot {
                GridSlot::Origin {
                    cell,
                    col_start,
                    col_span,
                    row_span: _,
                    is_vmerge_restart,
                    touches_section_bottom,
                } => {
                    let cell_w: u32 = expanded.col_widths_twips
                        [*col_start..(*col_start + *col_span)]
                        .iter()
                        .sum();
                    let col_default_align = table
                        .columns
                        .get(*col_start)
                        .map(|c| c.align)
                        .unwrap_or(TextAlignment::Left);
                    let cell_align = cell.align.unwrap_or(col_default_align);
                    let draw_header_bottom = style_kind == TableStyleKind::ThreeLine
                        && row.is_header
                        && *touches_section_bottom;

                    writer.write_event(Event::Start(BytesStart::new("w:tc")))?;
                    write_tc_pr(
                        writer,
                        cell_w,
                        *col_span,
                        if *is_vmerge_restart {
                            Some("restart")
                        } else {
                            None
                        },
                        if draw_header_bottom {
                            Some(inner_sz)
                        } else {
                            None
                        },
                        cell.shading.as_ref().map(|c| c.as_str()),
                        pad,
                        cell.valign,
                    )?;

                    writer.write_event(Event::Start(BytesStart::new("w:p")))?;
                    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
                    let mut sp = BytesStart::new("w:spacing");
                    sp.push_attribute(("w:before", "20"));
                    sp.push_attribute(("w:after", "20"));
                    sp.push_attribute(("w:line", "240"));
                    sp.push_attribute(("w:lineRule", "auto"));
                    writer.write_event(Event::Empty(sp))?;
                    write_zero_indent(writer)?;
                    let mut jc = BytesStart::new("w:jc");
                    jc.push_attribute(("w:val", cell_align.as_ooxml()));
                    writer.write_event(Event::Empty(jc))?;
                    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

                    let bm_id = if !bookmark_placed && embed_anchors {
                        if let Some(lbl) = label {
                            bookmark_placed = true;
                            let id = *next_bookmark_id;
                            *next_bookmark_id += 1;
                            let name = sanitize_bookmark_name(lbl);
                            write_bookmark_start(writer, id, &name)?;
                            Some(id)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let force_bold = cell.bold || row.is_header;
                    render_inlines(
                        writer,
                        &cell.inlines,
                        Some(cell_align),
                        force_bold,
                        cell.underline,
                    )?;

                    if let Some(id) = bm_id {
                        write_bookmark_end(writer, id)?;
                    }
                    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
                    writer.write_event(Event::End(BytesEnd::new("w:tc")))?;
                }
                GridSlot::VMergeContinue {
                    col_start,
                    col_span,
                    valign,
                    align,
                    shading,
                    touches_section_bottom,
                } => {
                    let cell_w: u32 = expanded.col_widths_twips
                        [*col_start..(*col_start + *col_span)]
                        .iter()
                        .sum();
                    let draw_header_bottom = style_kind == TableStyleKind::ThreeLine
                        && row.is_header
                        && *touches_section_bottom;
                    let col_default_align = table
                        .columns
                        .get(*col_start)
                        .map(|c| c.align)
                        .unwrap_or(TextAlignment::Left);
                    let cell_align = align.unwrap_or(col_default_align);

                    writer.write_event(Event::Start(BytesStart::new("w:tc")))?;
                    write_tc_pr(
                        writer,
                        cell_w,
                        *col_span,
                        Some("continue"),
                        if draw_header_bottom {
                            Some(inner_sz)
                        } else {
                            None
                        },
                        *shading,
                        pad,
                        *valign,
                    )?;
                    // Merged continuation cells MUST contain at least one empty paragraph.
                    writer.write_event(Event::Start(BytesStart::new("w:p")))?;
                    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
                    write_zero_indent(writer)?;
                    let mut jc = BytesStart::new("w:jc");
                    jc.push_attribute(("w:val", cell_align.as_ooxml()));
                    writer.write_event(Event::Empty(jc))?;
                    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
                    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
                    writer.write_event(Event::End(BytesEnd::new("w:tc")))?;
                }
            }
        }
        writer.write_event(Event::End(BytesEnd::new("w:tr")))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:tbl")))?;

    if caption_pos == CaptionPosition::Below && table.caption.is_some() {
        write_table_caption(
            writer,
            table.caption.as_deref().unwrap_or(&[]),
            if bookmark_placed { None } else { label },
            para_id,
            embed_anchors,
            table_seq_num,
            caption_pos,
            caption_rules,
            next_bookmark_id,
            &mut render_inlines,
        )?;
    }

    if let Some(ref note_inlines) = table.note {
        writer.write_event(Event::Start(BytesStart::new("w:p")))?;
        writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
        let mut pstyle = BytesStart::new("w:pStyle");
        pstyle.push_attribute(("w:val", SemanticRole::Footnote.style_id()));
        writer.write_event(Event::Empty(pstyle))?;
        write_zero_indent(writer)?;
        writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
        render_inlines(writer, note_inlines, None, false, false)?;
        writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_table_caption<F>(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    caption_inlines: &[InlineNode],
    label: Option<&str>,
    para_id: &str,
    embed_anchors: bool,
    seq_num: usize,
    caption_pos: CaptionPosition,
    caption_rules: &CaptionRules,
    next_bookmark_id: &mut usize,
    render_inlines: &mut F,
) -> Result<(), OoxmlError>
where
    F: FnMut(
        &mut Writer<Cursor<Vec<u8>>>,
        &[InlineNode],
        Option<TextAlignment>,
        bool,
        bool,
    ) -> Result<(), OoxmlError>,
{
    let mut p = BytesStart::new("w:p");
    if embed_anchors && !para_id.is_empty() {
        p.push_attribute(("w14:paraId", para_id));
        p.push_attribute(("w14:textId", "77777777"));
    }
    writer.write_event(Event::Start(p))?;

    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    let mut pstyle = BytesStart::new("w:pStyle");
    pstyle.push_attribute(("w:val", SemanticRole::CaptionTable.style_id()));
    writer.write_event(Event::Empty(pstyle))?;
    if caption_pos == CaptionPosition::Above {
        writer.write_event(Event::Empty(BytesStart::new("w:keepNext")))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

    let bm_id = if embed_anchors {
        label.map(|lbl| {
            let id = *next_bookmark_id;
            *next_bookmark_id += 1;
            (id, sanitize_bookmark_name(lbl))
        })
    } else {
        None
    };
    if let Some((id, ref name)) = bm_id {
        write_bookmark_start(writer, id, name)?;
    }

    // Prefix + SEQ Table \* ARABIC + space
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut t = BytesStart::new("w:t");
    t.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(t))?;
    writer.write_event(Event::Text(BytesText::new(&format!(
        "{} ",
        caption_rules.table_prefix
    ))))?;
    writer.write_event(Event::End(BytesEnd::new("w:t")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;

    write_seq_field(writer, "Table", &seq_num.to_string())?;

    // Close bookmark immediately after prefix + number so REF fields insert only e.g. `表 1`
    // rather than pulling the entire caption text into body prose.
    if let Some((id, _)) = bm_id {
        write_bookmark_end(writer, id)?;
    }

    if !caption_inlines.is_empty() {
        writer.write_event(Event::Start(BytesStart::new("w:r")))?;
        let mut t = BytesStart::new("w:t");
        t.push_attribute(("xml:space", "preserve"));
        writer.write_event(Event::Start(t))?;
        writer.write_event(Event::Text(BytesText::new("  ")))?;
        writer.write_event(Event::End(BytesEnd::new("w:t")))?;
        writer.write_event(Event::End(BytesEnd::new("w:r")))?;
        render_inlines(writer, caption_inlines, None, false, false)?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    Ok(())
}

fn write_zero_indent(writer: &mut Writer<Cursor<Vec<u8>>>) -> Result<(), OoxmlError> {
    let mut ind = BytesStart::new("w:ind");
    ind.push_attribute(("w:left", "0"));
    ind.push_attribute(("w:right", "0"));
    ind.push_attribute(("w:firstLine", "0"));
    ind.push_attribute(("w:firstLineChars", "0"));
    writer.write_event(Event::Empty(ind))?;
    Ok(())
}

fn write_table_borders(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    style: TableStyleKind,
    outer_sz: u16,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:tblBorders")))?;
    let outer_s = outer_sz.to_string();
    match style {
        TableStyleKind::ThreeLine => {
            write_border(writer, "w:top", "single", Some(&outer_s))?;
            write_border(writer, "w:left", "none", None)?;
            write_border(writer, "w:bottom", "single", Some(&outer_s))?;
            write_border(writer, "w:right", "none", None)?;
            write_border(writer, "w:insideH", "none", None)?;
            write_border(writer, "w:insideV", "none", None)?;
        }
        TableStyleKind::Grid => {
            for edge in [
                "w:top",
                "w:left",
                "w:bottom",
                "w:right",
                "w:insideH",
                "w:insideV",
            ] {
                write_border(writer, edge, "single", Some("4"))?;
            }
        }
        TableStyleKind::Plain => {
            write_border(writer, "w:top", "single", Some("4"))?;
            write_border(writer, "w:left", "none", None)?;
            write_border(writer, "w:bottom", "single", Some("4"))?;
            write_border(writer, "w:right", "none", None)?;
            write_border(writer, "w:insideH", "single", Some("4"))?;
            write_border(writer, "w:insideV", "none", None)?;
        }
        TableStyleKind::Borderless => {
            for edge in [
                "w:top",
                "w:left",
                "w:bottom",
                "w:right",
                "w:insideH",
                "w:insideV",
            ] {
                write_border(writer, edge, "none", None)?;
            }
        }
    }
    writer.write_event(Event::End(BytesEnd::new("w:tblBorders")))?;
    Ok(())
}

fn write_border(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag: &str,
    val: &str,
    sz: Option<&str>,
) -> Result<(), OoxmlError> {
    let mut el = BytesStart::new(tag);
    el.push_attribute(("w:val", val));
    if let Some(s) = sz {
        el.push_attribute(("w:sz", s));
        el.push_attribute(("w:space", "0"));
        el.push_attribute(("w:color", "000000"));
    }
    writer.write_event(Event::Empty(el))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_tc_pr(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    width_twips: u32,
    col_span: usize,
    v_merge: Option<&str>,
    bottom_border_sz: Option<u16>,
    shading: Option<&str>,
    cell_padding_twips: u16,
    valign: TableVerticalAlign,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:tcPr")))?;

    let mut tc_w = BytesStart::new("w:tcW");
    tc_w.push_attribute(("w:w", width_twips.to_string().as_str()));
    tc_w.push_attribute(("w:type", "dxa"));
    writer.write_event(Event::Empty(tc_w))?;

    if col_span > 1 {
        let mut gs = BytesStart::new("w:gridSpan");
        gs.push_attribute(("w:val", col_span.to_string().as_str()));
        writer.write_event(Event::Empty(gs))?;
    }

    if let Some(vm) = v_merge {
        let mut el = BytesStart::new("w:vMerge");
        if vm == "restart" {
            el.push_attribute(("w:val", "restart"));
        }
        writer.write_event(Event::Empty(el))?;
    }

    if let Some(sz) = bottom_border_sz {
        writer.write_event(Event::Start(BytesStart::new("w:tcBorders")))?;
        let sz_s = sz.to_string();
        write_border(writer, "w:bottom", "single", Some(&sz_s))?;
        writer.write_event(Event::End(BytesEnd::new("w:tcBorders")))?;
    }

    if let Some(fill) = shading {
        let mut shd = BytesStart::new("w:shd");
        shd.push_attribute(("w:val", "clear"));
        shd.push_attribute(("w:color", "auto"));
        shd.push_attribute(("w:fill", fill));
        writer.write_event(Event::Empty(shd))?;
    }

    writer.write_event(Event::Start(BytesStart::new("w:tcMar")))?;
    let pad_s = cell_padding_twips.to_string();
    let pad_lr = (cell_padding_twips.saturating_mul(3) / 2).to_string();
    for (side, val) in [
        ("w:top", pad_s.as_str()),
        ("w:left", pad_lr.as_str()),
        ("w:bottom", pad_s.as_str()),
        ("w:right", pad_lr.as_str()),
    ] {
        let mut el = BytesStart::new(side);
        el.push_attribute(("w:w", val));
        el.push_attribute(("w:type", "dxa"));
        writer.write_event(Event::Empty(el))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:tcMar")))?;

    let mut va = BytesStart::new("w:vAlign");
    va.push_attribute((
        "w:val",
        match valign {
            TableVerticalAlign::Top => "top",
            TableVerticalAlign::Center => "center",
            TableVerticalAlign::Bottom => "bottom",
        },
    ));
    writer.write_event(Event::Empty(va))?;

    writer.write_event(Event::End(BytesEnd::new("w:tcPr")))?;
    Ok(())
}
