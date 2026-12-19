use crate::{
    build_app_props_xml, build_content_types, build_core_props_xml, build_document_rels,
    build_root_rels, build_styles_xml, write_empty_val, write_part, write_sect_pr, ActiveSection,
    OoxmlError,
};
use dw_model::{Block, BlockKind, Document, InlineNode, ResolvedStyles, TableBlock, TableRow};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::writer::Writer;
use similar::{ChangeTag, TextDiff};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Options controlling on-demand OOXML Track Changes (`<w:ins>` / `<w:del>`) generation.
#[derive(Debug, Clone)]
pub struct TrackChangesOptions {
    pub author: String,
    pub date: String,
    pub embed_anchors: bool,
}

impl Default for TrackChangesOptions {
    fn default() -> Self {
        Self {
            author: "DocxWright".to_string(),
            date: "2026-12-19T00:00:00Z".to_string(),
            embed_anchors: true,
        }
    }
}

/// Summary and compiled `.docx` bytes for a Track Changes diff artifact.
#[derive(Debug, Clone)]
pub struct TrackChangesReport {
    pub bytes: Vec<u8>,
    pub inserted_blocks: usize,
    pub deleted_blocks: usize,
    pub modified_blocks: usize,
    pub total_revisions: usize,
}

#[derive(Debug, Clone)]
enum FlatPayload {
    Text(String),
    Table(Box<TableBlock>),
}

#[derive(Debug, Clone)]
struct FlatBlock {
    key: String,
    has_label: bool,
    para_id: String,
    style_id: String,
    payload: FlatPayload,
}

/// Generates a native Word `.docx` containing `<w:ins>` / `<w:del>` tracked changes
/// comparing `base_doc` against `current_doc`.
pub fn compile_track_changes_diff(
    base_doc: &Document,
    current_doc: &Document,
    styles: &ResolvedStyles,
    opts: &TrackChangesOptions,
) -> Result<TrackChangesReport, OoxmlError> {
    let base_blocks = flatten_blocks(base_doc);
    let curr_blocks = flatten_blocks(current_doc);

    let mut base_by_key: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, b) in base_blocks.iter().enumerate() {
        base_by_key.insert(b.key.clone(), idx);
    }
    let mut used_base = vec![false; base_blocks.len()];

    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("w:document");
    root.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    root.push_attribute((
        "xmlns:w14",
        "http://schemas.microsoft.com/office/word/2010/wordml",
    ));
    root.push_attribute((
        "xmlns:mc",
        "http://schemas.openxmlformats.org/markup-compatibility/2006",
    ));
    root.push_attribute(("mc:Ignorable", "w14"));
    writer.write_event(Event::Start(root))?;
    writer.write_event(Event::Start(BytesStart::new("w:body")))?;

    let mut rev_id: usize = 1;
    let mut inserted_blocks = 0usize;
    let mut deleted_blocks = 0usize;
    let mut modified_blocks = 0usize;

    // Pass 1: exact key (label / paraId) matches first so positional fallback never steals them.
    let mut matched: Vec<Option<usize>> = vec![None; curr_blocks.len()];
    for (curr_idx, curr) in curr_blocks.iter().enumerate() {
        if let Some(&bi) = base_by_key.get(&curr.key) {
            if !used_base[bi] {
                used_base[bi] = true;
                matched[curr_idx] = Some(bi);
            }
        }
    }
    // Pass 2: positional fallback only for unlabelled blocks sharing the same style.
    for (curr_idx, curr) in curr_blocks.iter().enumerate() {
        if matched[curr_idx].is_none()
            && !curr.has_label
            && curr_idx < base_blocks.len()
            && !used_base[curr_idx]
            && !base_blocks[curr_idx].has_label
            && base_blocks[curr_idx].style_id == curr.style_id
        {
            used_base[curr_idx] = true;
            matched[curr_idx] = Some(curr_idx);
        }
    }

    // Emit current blocks with exact/fallback alignment.
    for (curr_idx, curr) in curr_blocks.iter().enumerate() {
        match matched[curr_idx] {
            Some(bi) => {
                used_base[bi] = true;
                let base = &base_blocks[bi];
                match (&base.payload, &curr.payload) {
                    (FlatPayload::Text(base_text), FlatPayload::Text(curr_text)) => {
                        if base_text == curr_text {
                            write_diff_para_start(
                                &mut writer,
                                &curr.para_id,
                                &curr.style_id,
                                opts.embed_anchors,
                            )?;
                            write_plain_run(&mut writer, curr_text)?;
                            writer.write_event(Event::End(BytesEnd::new("w:p")))?;
                        } else {
                            modified_blocks += 1;
                            write_diff_para_start(
                                &mut writer,
                                &curr.para_id,
                                &curr.style_id,
                                opts.embed_anchors,
                            )?;
                            write_token_diff_runs(
                                &mut writer,
                                base_text,
                                curr_text,
                                opts,
                                &mut rev_id,
                            )?;
                            writer.write_event(Event::End(BytesEnd::new("w:p")))?;
                        }
                    }
                    (FlatPayload::Table(base_tbl), FlatPayload::Table(curr_tbl)) => {
                        let rev_before = rev_id;
                        write_table_diff(
                            &mut writer,
                            base_tbl,
                            curr_tbl,
                            &curr.para_id,
                            styles,
                            opts,
                            &mut rev_id,
                        )?;
                        if rev_id > rev_before {
                            modified_blocks += 1;
                        }
                    }
                    (base_p, curr_p) => {
                        // Type changed (e.g. paragraph <-> table): emit deletion then insertion.
                        modified_blocks += 1;
                        emit_unmatched_block(
                            &mut writer,
                            &base.para_id,
                            &base.style_id,
                            base_p,
                            styles,
                            opts,
                            &mut rev_id,
                            true,
                        )?;
                        emit_unmatched_block(
                            &mut writer,
                            &curr.para_id,
                            &curr.style_id,
                            curr_p,
                            styles,
                            opts,
                            &mut rev_id,
                            false,
                        )?;
                    }
                }
            }
            None => {
                inserted_blocks += 1;
                emit_unmatched_block(
                    &mut writer,
                    &curr.para_id,
                    &curr.style_id,
                    &curr.payload,
                    styles,
                    opts,
                    &mut rev_id,
                    false,
                )?;
            }
        }
    }

    // Emit deleted base blocks cleanly at their original logical flow tail so reviewers see them.
    for (bi, base) in base_blocks.iter().enumerate() {
        if !used_base[bi] {
            deleted_blocks += 1;
            emit_unmatched_block(
                &mut writer,
                &base.para_id,
                &base.style_id,
                &base.payload,
                styles,
                opts,
                &mut rev_id,
                true,
            )?;
        }
    }

    let section = ActiveSection {
        page: styles.page.clone(),
        break_kind: None,
        pg_num_fmt: None,
        pg_num_start: None,
    };
    write_sect_pr(&mut writer, &section, &dw_model::FootnoteRules::default())?;

    writer.write_event(Event::End(BytesEnd::new("w:body")))?;
    writer.write_event(Event::End(BytesEnd::new("w:document")))?;
    let doc_xml = writer.into_inner().into_inner();

    let mut buffer = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buffer);
        let zip_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let empty_exts = BTreeSet::new();
        write_part(
            &mut zip,
            "[Content_Types].xml",
            zip_opts,
            &build_content_types(&empty_exts, false),
        )?;
        write_part(&mut zip, "_rels/.rels", zip_opts, &build_root_rels())?;
        write_part(
            &mut zip,
            "word/_rels/document.xml.rels",
            zip_opts,
            &build_document_rels(&[], None),
        )?;
        write_part(
            &mut zip,
            "word/styles.xml",
            zip_opts,
            &build_styles_xml(styles, &current_doc.language)?,
        )?;
        write_part(
            &mut zip,
            "word/settings.xml",
            zip_opts,
            build_track_changes_settings_xml().as_bytes(),
        )?;
        write_part(&mut zip, "word/document.xml", zip_opts, &doc_xml)?;
        write_part(
            &mut zip,
            "docProps/core.xml",
            zip_opts,
            &build_core_props_xml(&current_doc.title, &current_doc.language, false)?,
        )?;
        write_part(
            &mut zip,
            "docProps/app.xml",
            zip_opts,
            &build_app_props_xml(),
        )?;
        zip.finish()?;
    }

    Ok(TrackChangesReport {
        bytes: buffer.into_inner(),
        inserted_blocks,
        deleted_blocks,
        modified_blocks,
        total_revisions: rev_id - 1,
    })
}

fn build_track_changes_settings_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:trackRevisions/>
  <w:compat>
    <w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/>
  </w:compat>
</w:settings>"#
}

fn flatten_blocks(doc: &Document) -> Vec<FlatBlock> {
    let mut out = Vec::new();
    flatten_slice(&doc.blocks, &mut out);
    out
}

fn flatten_slice(blocks: &[Block], out: &mut Vec<FlatBlock>) {
    for block in blocks {
        if let BlockKind::Slot { children, .. } = &block.kind {
            flatten_slice(children, out);
            continue;
        }
        let payload = match &block.kind {
            BlockKind::DisplayMath(m) => FlatPayload::Text(m.latex.clone()),
            BlockKind::Figure(f) => FlatPayload::Text(format!("[Figure: {}] {}", f.path, f.alt)),
            BlockKind::Table(t) => FlatPayload::Table(Box::new((**t).clone())),
            BlockKind::FootnoteDefinitions(_)
            | BlockKind::SectionBreak(_)
            | BlockKind::TocPlaceholder { .. }
            | BlockKind::BibliographyPlaceholder { .. } => continue,
            _ => FlatPayload::Text(block.plain_text()),
        };
        let has_label = block.label.is_some();
        let key = block.label.clone().unwrap_or_else(|| block.para_id.clone());
        out.push(FlatBlock {
            key,
            has_label,
            para_id: block.para_id.clone(),
            style_id: block.role.style_id().to_string(),
            payload,
        });
    }
}

fn inlines_plain_text(inlines: &[InlineNode]) -> String {
    let mut out = String::new();
    for node in inlines {
        match node {
            InlineNode::Text(r) => out.push_str(&r.text),
            InlineNode::InlineMath(m) => {
                out.push('$');
                out.push_str(&m.latex);
                out.push('$');
            }
            InlineNode::CrossRef(r) => {
                out.push('@');
                out.push_str(&r.target_label);
            }
            InlineNode::Citation(g) => {
                out.push('[');
                for (i, item) in g.items.iter().enumerate() {
                    if i > 0 {
                        out.push_str("; ");
                    }
                    out.push('@');
                    out.push_str(&item.key);
                }
                out.push(']');
            }
            InlineNode::LineBreak => out.push('\n'),
            InlineNode::FootnoteRef(f) => {
                out.push_str("[^");
                out.push_str(&f.id);
                out.push(']');
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn emit_unmatched_block(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    para_id: &str,
    style_id: &str,
    payload: &FlatPayload,
    styles: &ResolvedStyles,
    opts: &TrackChangesOptions,
    rev_id: &mut usize,
    is_delete: bool,
) -> Result<(), OoxmlError> {
    match payload {
        FlatPayload::Text(text) => {
            write_diff_para_start(writer, para_id, style_id, opts.embed_anchors)?;
            if is_delete {
                write_del_run(writer, text, opts, rev_id)?;
            } else {
                write_ins_run(writer, text, opts, rev_id)?;
            }
            writer.write_event(Event::End(BytesEnd::new("w:p")))?;
        }
        FlatPayload::Table(tbl) => {
            let empty = TableBlock::default();
            if is_delete {
                write_table_diff(writer, tbl, &empty, para_id, styles, opts, rev_id)?;
            } else {
                write_table_diff(writer, &empty, tbl, para_id, styles, opts, rev_id)?;
            }
        }
    }
    Ok(())
}

fn table_all_rows(tbl: &TableBlock) -> Vec<(&TableRow, bool)> {
    let mut rows = Vec::with_capacity(tbl.header_rows.len() + tbl.body_rows.len());
    for r in &tbl.header_rows {
        rows.push((r, true));
    }
    for r in &tbl.body_rows {
        rows.push((r, false));
    }
    rows
}

fn table_col_count(base: &TableBlock, curr: &TableBlock) -> usize {
    let max_in = |t: &TableBlock| {
        t.header_rows
            .iter()
            .chain(t.body_rows.iter())
            .map(|r| r.cells.len())
            .max()
            .unwrap_or(0)
            .max(t.columns.len())
    };
    max_in(base).max(max_in(curr)).max(1)
}

fn write_zero_indent_diff(writer: &mut Writer<Cursor<Vec<u8>>>) -> Result<(), OoxmlError> {
    let mut ind = BytesStart::new("w:ind");
    ind.push_attribute(("w:left", "0"));
    ind.push_attribute(("w:right", "0"));
    ind.push_attribute(("w:firstLine", "0"));
    ind.push_attribute(("w:firstLineChars", "0"));
    writer.write_event(Event::Empty(ind))?;
    Ok(())
}

fn write_diff_table_border(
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
fn write_table_diff(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    base: &TableBlock,
    curr: &TableBlock,
    para_id: &str,
    styles: &ResolvedStyles,
    opts: &TrackChangesOptions,
    rev_id: &mut usize,
) -> Result<(), OoxmlError> {
    // Emit caption diff if either table carries a caption.
    let base_cap = base
        .caption
        .as_deref()
        .map(inlines_plain_text)
        .unwrap_or_default();
    let curr_cap = curr
        .caption
        .as_deref()
        .map(inlines_plain_text)
        .unwrap_or_default();
    if !base_cap.is_empty() || !curr_cap.is_empty() {
        write_diff_para_start(writer, para_id, "CaptionTable", opts.embed_anchors)?;
        if base_cap == curr_cap {
            write_plain_run(writer, &curr_cap)?;
        } else {
            write_token_diff_runs(writer, &base_cap, &curr_cap, opts, rev_id)?;
        }
        writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    }

    let base_rows = table_all_rows(base);
    let curr_rows = table_all_rows(curr);
    let row_count = base_rows.len().max(curr_rows.len());
    if row_count == 0 {
        return Ok(());
    }
    let col_count = table_col_count(base, curr);
    let (pw, _ph) = styles.page.paper_size.dimensions_twips();
    let printable = pw
        .saturating_sub(styles.page.margins.left.twips.max(0) as u32)
        .saturating_sub(styles.page.margins.right.twips.max(0) as u32)
        .max(2400);
    let col_w = (printable / col_count as u32).max(400);
    let total_w = col_w * col_count as u32;

    writer.write_event(Event::Start(BytesStart::new("w:tbl")))?;
    writer.write_event(Event::Start(BytesStart::new("w:tblPr")))?;
    let mut tbl_w = BytesStart::new("w:tblW");
    tbl_w.push_attribute(("w:w", total_w.to_string().as_str()));
    tbl_w.push_attribute(("w:type", "dxa"));
    writer.write_event(Event::Empty(tbl_w))?;
    write_empty_val(writer, "w:jc", "center")?;
    writer.write_event(Event::Start(BytesStart::new("w:tblBorders")))?;
    write_diff_table_border(writer, "w:top", "single", Some("12"))?;
    write_diff_table_border(writer, "w:left", "none", None)?;
    write_diff_table_border(writer, "w:bottom", "single", Some("12"))?;
    write_diff_table_border(writer, "w:right", "none", None)?;
    write_diff_table_border(writer, "w:insideH", "single", Some("4"))?;
    write_diff_table_border(writer, "w:insideV", "none", None)?;
    writer.write_event(Event::End(BytesEnd::new("w:tblBorders")))?;
    let mut layout = BytesStart::new("w:tblLayout");
    layout.push_attribute(("w:type", "fixed"));
    writer.write_event(Event::Empty(layout))?;
    writer.write_event(Event::End(BytesEnd::new("w:tblPr")))?;

    writer.write_event(Event::Start(BytesStart::new("w:tblGrid")))?;
    for _ in 0..col_count {
        let mut gc = BytesStart::new("w:gridCol");
        gc.push_attribute(("w:w", col_w.to_string().as_str()));
        writer.write_event(Event::Empty(gc))?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:tblGrid")))?;

    for r_idx in 0..row_count {
        let b_row = base_rows.get(r_idx).copied();
        let c_row = curr_rows.get(r_idx).copied();
        let is_header = c_row
            .map(|(_, h)| h)
            .or_else(|| b_row.map(|(_, h)| h))
            .unwrap_or(false);

        writer.write_event(Event::Start(BytesStart::new("w:tr")))?;
        writer.write_event(Event::Start(BytesStart::new("w:trPr")))?;
        writer.write_event(Event::Empty(BytesStart::new("w:cantSplit")))?;
        if is_header {
            writer.write_event(Event::Empty(BytesStart::new("w:tblHeader")))?;
        }
        writer.write_event(Event::End(BytesEnd::new("w:trPr")))?;

        for c_idx in 0..col_count {
            let b_text = b_row
                .and_then(|(row, _)| row.cells.get(c_idx))
                .map(|c| inlines_plain_text(&c.inlines));
            let c_text = c_row
                .and_then(|(row, _)| row.cells.get(c_idx))
                .map(|c| inlines_plain_text(&c.inlines));

            writer.write_event(Event::Start(BytesStart::new("w:tc")))?;
            writer.write_event(Event::Start(BytesStart::new("w:tcPr")))?;
            let mut tc_w = BytesStart::new("w:tcW");
            tc_w.push_attribute(("w:w", col_w.to_string().as_str()));
            tc_w.push_attribute(("w:type", "dxa"));
            writer.write_event(Event::Empty(tc_w))?;
            if is_header {
                writer.write_event(Event::Start(BytesStart::new("w:tcBorders")))?;
                write_diff_table_border(writer, "w:bottom", "single", Some("6"))?;
                writer.write_event(Event::End(BytesEnd::new("w:tcBorders")))?;
            }
            writer.write_event(Event::End(BytesEnd::new("w:tcPr")))?;

            writer.write_event(Event::Start(BytesStart::new("w:p")))?;
            writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
            write_zero_indent_diff(writer)?;
            writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

            match (b_text.as_deref(), c_text.as_deref()) {
                (Some(old), Some(new)) if old == new => {
                    write_plain_run(writer, new)?;
                }
                (Some(old), Some(new)) => {
                    write_token_diff_runs(writer, old, new, opts, rev_id)?;
                }
                (None, Some(new)) if !new.is_empty() => {
                    write_ins_run(writer, new, opts, rev_id)?;
                }
                (Some(old), None) if !old.is_empty() => {
                    write_del_run(writer, old, opts, rev_id)?;
                }
                _ => {}
            }

            writer.write_event(Event::End(BytesEnd::new("w:p")))?;
            writer.write_event(Event::End(BytesEnd::new("w:tc")))?;
        }
        writer.write_event(Event::End(BytesEnd::new("w:tr")))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:tbl")))?;
    Ok(())
}

fn write_diff_para_start(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    para_id: &str,
    style_id: &str,
    embed_anchors: bool,
) -> Result<(), OoxmlError> {
    let mut p = BytesStart::new("w:p");
    if embed_anchors {
        p.push_attribute(("w14:paraId", para_id));
        p.push_attribute(("w14:textId", "77777777"));
    }
    writer.write_event(Event::Start(p))?;
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    write_empty_val(writer, "w:pStyle", style_id)?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
    Ok(())
}

/// Tokenizes mixed CJK/ASCII text so ASCII words stay intact while CJK characters diff individually.
fn mixed_tokens(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut ascii_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            if ascii_start.is_none() {
                ascii_start = Some(idx);
            }
        } else {
            if let Some(start) = ascii_start.take() {
                tokens.push(&text[start..idx]);
            }
            tokens.push(&text[idx..idx + ch.len_utf8()]);
        }
    }
    if let Some(start) = ascii_start {
        tokens.push(&text[start..]);
    }
    tokens
}

fn write_token_diff_runs(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    old_text: &str,
    new_text: &str,
    opts: &TrackChangesOptions,
    rev_id: &mut usize,
) -> Result<(), OoxmlError> {
    let old_toks = mixed_tokens(old_text);
    let new_toks = mixed_tokens(new_text);
    let diff = TextDiff::from_slices(&old_toks, &new_toks);

    let mut cur_tag: Option<ChangeTag> = None;
    let mut buf = String::new();
    for change in diff.iter_all_changes() {
        if cur_tag != Some(change.tag()) {
            if let Some(tag) = cur_tag.take() {
                flush_diff_buf(writer, tag, &buf, opts, rev_id)?;
                buf.clear();
            }
            cur_tag = Some(change.tag());
        }
        buf.push_str(change.value());
    }
    if let Some(tag) = cur_tag {
        flush_diff_buf(writer, tag, &buf, opts, rev_id)?;
    }
    Ok(())
}

fn flush_diff_buf(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag: ChangeTag,
    text: &str,
    opts: &TrackChangesOptions,
    rev_id: &mut usize,
) -> Result<(), OoxmlError> {
    if text.is_empty() {
        return Ok(());
    }
    match tag {
        ChangeTag::Equal => write_plain_run(writer, text),
        ChangeTag::Insert => write_ins_run(writer, text, opts, rev_id),
        ChangeTag::Delete => write_del_run(writer, text, opts, rev_id),
    }
}

fn write_plain_run(writer: &mut Writer<Cursor<Vec<u8>>>, text: &str) -> Result<(), OoxmlError> {
    if text.is_empty() {
        return Ok(());
    }
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut t = BytesStart::new("w:t");
    t.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(t))?;
    writer.write_event(Event::Text(BytesText::new(text)))?;
    writer.write_event(Event::End(BytesEnd::new("w:t")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    Ok(())
}

fn write_ins_run(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    text: &str,
    opts: &TrackChangesOptions,
    rev_id: &mut usize,
) -> Result<(), OoxmlError> {
    let id_str = rev_id.to_string();
    *rev_id += 1;
    let mut ins = BytesStart::new("w:ins");
    ins.push_attribute(("w:id", id_str.as_str()));
    ins.push_attribute(("w:author", opts.author.as_str()));
    ins.push_attribute(("w:date", opts.date.as_str()));
    writer.write_event(Event::Start(ins))?;
    write_plain_run(writer, text)?;
    writer.write_event(Event::End(BytesEnd::new("w:ins")))?;
    Ok(())
}

fn write_del_run(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    text: &str,
    opts: &TrackChangesOptions,
    rev_id: &mut usize,
) -> Result<(), OoxmlError> {
    let id_str = rev_id.to_string();
    *rev_id += 1;
    let mut del = BytesStart::new("w:del");
    del.push_attribute(("w:id", id_str.as_str()));
    del.push_attribute(("w:author", opts.author.as_str()));
    del.push_attribute(("w:date", opts.date.as_str()));
    writer.write_event(Event::Start(del))?;
    writer.write_event(Event::Start(BytesStart::new("w:r")))?;
    let mut dt = BytesStart::new("w:delText");
    dt.push_attribute(("xml:space", "preserve"));
    writer.write_event(Event::Start(dt))?;
    writer.write_event(Event::Text(BytesText::new(text)))?;
    writer.write_event(Event::End(BytesEnd::new("w:delText")))?;
    writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    writer.write_event(Event::End(BytesEnd::new("w:del")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate_docx_bytes;
    use dw_model::{deterministic_para_id, FontConfig, InlineNode, SemanticRole, SourceSpan};
    use std::io::Read;
    use zip::ZipArchive;

    fn make_block(label: &str, role: SemanticRole, text: &str, idx: usize) -> Block {
        Block {
            id: label.to_string(),
            para_id: deterministic_para_id(label, idx),
            role,
            kind: match role.heading_level() {
                Some(level) => BlockKind::Heading { level },
                None => BlockKind::Paragraph,
            },
            label: Some(label.to_string()),
            inlines: vec![InlineNode::plain(text)],
            span: SourceSpan::new("01.md", idx + 1, 1),
        }
    }

    #[test]
    fn generates_valid_track_changes_docx_for_mixed_cjk_and_ascii() {
        let base = Document {
            title: "Paper".to_string(),
            language: "zh-CN".to_string(),
            blocks: vec![
                make_block("sec:intro", SemanticRole::Heading1, "引言", 0),
                make_block("p1", SemanticRole::Body, "本文准确率达到 76.2%。", 1),
                make_block("p_del", SemanticRole::Body, "将要删除的旧段落。", 2),
            ],
            ..Document::default()
        };
        let curr = Document {
            title: "Paper".to_string(),
            language: "zh-CN".to_string(),
            blocks: vec![
                make_block("sec:intro", SemanticRole::Heading1, "引言", 0),
                make_block("p1", SemanticRole::Body, "本文准确率达到 79.4%。", 1),
                make_block("p_add", SemanticRole::Body, "新增加的结论段落。", 2),
            ],
            ..Document::default()
        };

        let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        let report =
            compile_track_changes_diff(&base, &curr, &styles, &TrackChangesOptions::default())
                .expect("diff ok");
        assert!(validate_docx_bytes(&report.bytes).is_ok());
        assert_eq!(report.modified_blocks, 1);
        assert_eq!(report.inserted_blocks, 1);
        assert_eq!(report.deleted_blocks, 1);
        assert!(report.total_revisions >= 4);

        let mut zip = ZipArchive::new(Cursor::new(&report.bytes)).unwrap();
        let mut doc_xml = String::new();
        zip.by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut doc_xml)
            .unwrap();
        assert!(doc_xml.contains("<w:del "));
        assert!(doc_xml.contains("<w:delText"));
        assert!(doc_xml.contains("76.2"));
        assert!(doc_xml.contains("<w:ins "));
        assert!(doc_xml.contains("79.4"));
        assert!(doc_xml.contains("新增加的结论段落。"));
        assert!(doc_xml.contains("将要删除的旧段落。"));

        let mut settings_xml = String::new();
        zip.by_name("word/settings.xml")
            .unwrap()
            .read_to_string(&mut settings_xml)
            .unwrap();
        assert!(settings_xml.contains("<w:trackRevisions/>"));
    }

    #[test]
    fn table_cell_numeric_edit_produces_cell_level_track_changes() {
        use dw_model::{TableCell, TableColumnSpec, TableStyleKind, TableVerticalAlign};

        let make_table_doc = |score: &str, include_extra_row: bool| {
            let mut body_rows = vec![TableRow {
                is_header: false,
                cant_split: true,
                cells: vec![
                    TableCell {
                        col_span: 1,
                        row_span: 1,
                        align: None,
                        valign: TableVerticalAlign::Center,
                        bold: false,
                        underline: false,
                        shading: None,
                        inlines: vec![InlineNode::plain("Ours")],
                        span: SourceSpan::new("01.md", 5, 1),
                    },
                    TableCell {
                        col_span: 1,
                        row_span: 1,
                        align: None,
                        valign: TableVerticalAlign::Center,
                        bold: false,
                        underline: false,
                        shading: None,
                        inlines: vec![InlineNode::plain(score)],
                        span: SourceSpan::new("01.md", 5, 10),
                    },
                ],
            }];
            if include_extra_row {
                body_rows.push(TableRow {
                    is_header: false,
                    cant_split: true,
                    cells: vec![
                        TableCell {
                            col_span: 1,
                            row_span: 1,
                            align: None,
                            valign: TableVerticalAlign::Center,
                            bold: false,
                            underline: false,
                            shading: None,
                            inlines: vec![InlineNode::plain("Ablation")],
                            span: SourceSpan::new("01.md", 6, 1),
                        },
                        TableCell {
                            col_span: 1,
                            row_span: 1,
                            align: None,
                            valign: TableVerticalAlign::Center,
                            bold: false,
                            underline: false,
                            shading: None,
                            inlines: vec![InlineNode::plain("77.0")],
                            span: SourceSpan::new("01.md", 6, 10),
                        },
                    ],
                });
            }
            Document {
                title: "Table Diff".to_string(),
                language: "zh-CN".to_string(),
                blocks: vec![Block {
                    id: "tbl:main".to_string(),
                    para_id: deterministic_para_id("tbl:main", 0),
                    role: SemanticRole::Body,
                    kind: BlockKind::Table(Box::new(TableBlock {
                        label: Some("tbl:main".to_string()),
                        caption: Some(vec![InlineNode::plain("消融实验")]),
                        style: TableStyleKind::ThreeLine,
                        columns: vec![TableColumnSpec::default(), TableColumnSpec::default()],
                        header_rows: vec![TableRow {
                            is_header: true,
                            cant_split: true,
                            cells: vec![
                                TableCell {
                                    col_span: 1,
                                    row_span: 1,
                                    align: None,
                                    valign: TableVerticalAlign::Center,
                                    bold: true,
                                    underline: false,
                                    shading: None,
                                    inlines: vec![InlineNode::plain("方法")],
                                    span: SourceSpan::new("01.md", 3, 1),
                                },
                                TableCell {
                                    col_span: 1,
                                    row_span: 1,
                                    align: None,
                                    valign: TableVerticalAlign::Center,
                                    bold: true,
                                    underline: false,
                                    shading: None,
                                    inlines: vec![InlineNode::plain("Top-1")],
                                    span: SourceSpan::new("01.md", 3, 8),
                                },
                            ],
                        }],
                        body_rows,
                        ..TableBlock::default()
                    })),
                    label: Some("tbl:main".to_string()),
                    inlines: Vec::new(),
                    span: SourceSpan::new("01.md", 1, 1),
                }],
                ..Document::default()
            }
        };

        let base = make_table_doc("79.4", false);
        let curr = make_table_doc("81.2", true);
        let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        let report =
            compile_track_changes_diff(&base, &curr, &styles, &TrackChangesOptions::default())
                .expect("table diff ok");
        assert!(validate_docx_bytes(&report.bytes).is_ok());
        assert_eq!(report.modified_blocks, 1);
        assert!(report.total_revisions >= 4);

        let mut zip = ZipArchive::new(Cursor::new(&report.bytes)).unwrap();
        let mut doc_xml = String::new();
        zip.by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut doc_xml)
            .unwrap();
        assert!(doc_xml.contains("<w:tbl>"));
        assert!(doc_xml.contains("<w:delText xml:space=\"preserve\">79.4</w:delText>"));
        assert!(doc_xml.contains("<w:t xml:space=\"preserve\">81.2</w:t>"));
        assert!(doc_xml.contains("Ablation"));
        assert!(doc_xml.contains("77.0"));
        assert!(doc_xml.contains(r#"w:firstLineChars="0""#));
    }
}
