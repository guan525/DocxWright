use crate::{
    build_app_props_xml, build_content_types, build_core_props_xml, build_document_rels,
    build_root_rels, build_styles_xml, write_empty_val, write_part, write_sect_pr, ActiveSection,
    OoxmlError,
};
use dw_model::{Block, BlockKind, Document, ResolvedStyles};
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
struct FlatBlock {
    key: String,
    has_label: bool,
    para_id: String,
    style_id: String,
    text: String,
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
                if base.text == curr.text {
                    write_diff_para_start(
                        &mut writer,
                        &curr.para_id,
                        &curr.style_id,
                        opts.embed_anchors,
                    )?;
                    write_plain_run(&mut writer, &curr.text)?;
                    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
                } else {
                    modified_blocks += 1;
                    write_diff_para_start(
                        &mut writer,
                        &curr.para_id,
                        &curr.style_id,
                        opts.embed_anchors,
                    )?;
                    write_token_diff_runs(&mut writer, &base.text, &curr.text, opts, &mut rev_id)?;
                    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
                }
            }
            None => {
                inserted_blocks += 1;
                write_diff_para_start(
                    &mut writer,
                    &curr.para_id,
                    &curr.style_id,
                    opts.embed_anchors,
                )?;
                write_ins_run(&mut writer, &curr.text, opts, &mut rev_id)?;
                writer.write_event(Event::End(BytesEnd::new("w:p")))?;
            }
        }
    }

    // Emit deleted base blocks cleanly at their original logical flow tail so reviewers see them.
    for (bi, base) in base_blocks.iter().enumerate() {
        if !used_base[bi] {
            deleted_blocks += 1;
            write_diff_para_start(
                &mut writer,
                &base.para_id,
                &base.style_id,
                opts.embed_anchors,
            )?;
            write_del_run(&mut writer, &base.text, opts, &mut rev_id)?;
            writer.write_event(Event::End(BytesEnd::new("w:p")))?;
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
        let text = match &block.kind {
            BlockKind::DisplayMath(m) => m.latex.clone(),
            BlockKind::Figure(f) => format!("[Figure: {}] {}", f.path, f.alt),
            BlockKind::Table(t) => {
                format!("[Table: {} rows]", t.header_rows.len() + t.body_rows.len())
            }
            BlockKind::FootnoteDefinitions(_)
            | BlockKind::SectionBreak(_)
            | BlockKind::TocPlaceholder { .. }
            | BlockKind::BibliographyPlaceholder { .. } => continue,
            _ => block.plain_text(),
        };
        let has_label = block.label.is_some();
        let key = block.label.clone().unwrap_or_else(|| block.para_id.clone());
        out.push(FlatBlock {
            key,
            has_label,
            para_id: block.para_id.clone(),
            style_id: block.role.style_id().to_string(),
            text,
        });
    }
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
}
