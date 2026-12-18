//! Security-hardened `.docx` extraction for paragraphs, anchors, comments,
//! tracked revisions (`<w:ins>` / `<w:del>`), and third-party citation fields (ADR-008).

use crate::baseline::{hash_content, hash_normalized_text, normalize_text, plain_text_preview};
use crate::SyncError;
use dw_model::{
    Diagnostic, ExternalCitationField, ExternalCitationVendor, RevisionKind, SourceSpan,
    TrackedRevision, WordComment,
};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Cursor, Read};
use zip::ZipArchive;

/// Maximum allowed ZIP entries in an external `.docx` archive.
pub const MAX_ZIP_ENTRIES: usize = 512;
/// Maximum allowed uncompressed size per ZIP entry (32 MiB).
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum allowed total uncompressed size across the archive (128 MiB).
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

const EXTERNAL_CITATION_WARNING_CODE: &str = "W5001";

/// Extracted paragraph from `word/document.xml`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtractedParagraph {
    pub index: usize,
    pub para_id: Option<String>,
    pub bookmarks: Vec<String>,
    /// Visible accepted text (`<w:ins>` included, `<w:del>` excluded, field instructions excluded).
    pub text: String,
    pub normalized_text: String,
    pub normalized_hash: String,
    pub content_hash: String,
    pub in_table: bool,
}

/// Complete structured extraction produced from a `.docx` byte buffer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtractedDocx {
    pub paragraphs: Vec<ExtractedParagraph>,
    pub comments: Vec<WordComment>,
    pub revisions: Vec<TrackedRevision>,
    pub external_citations: Vec<ExternalCitationField>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Default)]
struct CommentAnchorAccumulator {
    para_id: Option<String>,
    last_para_idx: Option<usize>,
    text: String,
}

#[derive(Debug)]
struct PendingBookmark {
    id: String,
    name: String,
}

#[derive(Debug)]
struct ParagraphBuilder {
    index: usize,
    para_id: Option<String>,
    bookmarks: Vec<String>,
    text: String,
    in_table: bool,
}

#[derive(Debug)]
struct RevisionFrame {
    revision_id: String,
    kind: RevisionKind,
    author: String,
    date: Option<String>,
    para_id: Option<String>,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldPhase {
    Instr,
    Result,
}

#[derive(Debug)]
struct FieldFrame {
    instr_text: String,
    display_text: String,
    phase: FieldPhase,
    para_id: Option<String>,
    is_simple: bool,
}

#[derive(Debug, Default)]
struct RawComment {
    comment_id: String,
    author: String,
    initials: Option<String>,
    date: Option<String>,
    text: String,
    comment_para_ids: Vec<String>,
    resolved_attr: bool,
}

/// Validates ZIP entry paths against traversal, absolute paths, drive letters, and backslashes.
fn ensure_safe_zip_path(name: &str) -> Result<(), SyncError> {
    if name.is_empty()
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
    {
        return Err(SyncError::UnsafeEntryPath(name.to_string()));
    }
    for segment in name.split('/') {
        if segment == ".." {
            return Err(SyncError::UnsafeEntryPath(name.to_string()));
        }
    }
    Ok(())
}

fn should_buffer_part(name: &str) -> bool {
    matches!(
        name,
        "word/document.xml"
            | "word/comments.xml"
            | "word/commentsExtended.xml"
            | "word/footnotes.xml"
            | "word/endnotes.xml"
    ) || (name.starts_with("word/header") && name.ends_with(".xml"))
        || (name.starts_with("word/footer") && name.ends_with(".xml"))
}

fn is_secondary_scan_part(name: &str) -> bool {
    matches!(name, "word/footnotes.xml" | "word/endnotes.xml")
        || (name.starts_with("word/header") && name.ends_with(".xml"))
        || (name.starts_with("word/footer") && name.ends_with(".xml"))
}

fn local_name(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&b| b == b':') {
        Some(pos) => &name[pos + 1..],
        None => name,
    }
}

fn attr_value(
    reader: &Reader<&[u8]>,
    elem: &BytesStart<'_>,
    target_local: &[u8],
) -> Option<String> {
    for attr in elem.attributes().flatten() {
        if local_name(attr.key.as_ref()) == target_local {
            if let Ok(val) = attr.decode_and_unescape_value(reader.decoder()) {
                return Some(val.into_owned());
            }
        }
    }
    None
}

fn normalize_para_id(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
}

fn classify_external_citation(instr: &str) -> Option<ExternalCitationVendor> {
    let trimmed = instr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    if !upper.contains("ADDIN") {
        return None;
    }
    if upper.contains("ADDIN ZOTERO_") || upper.contains("ZOTERO_ITEM") {
        Some(ExternalCitationVendor::Zotero)
    } else if upper.contains("ADDIN EN.CITE") || upper.contains("ADDIN EN.REFLIST") {
        Some(ExternalCitationVendor::EndNote)
    } else if upper.contains("ADDIN NE.REF")
        || upper.contains("ADDIN NE.REFLIST")
        || upper.contains("NOTEEXPRESS")
    {
        Some(ExternalCitationVendor::NoteExpress)
    } else if upper.contains("ADDIN MENDELEY") {
        Some(ExternalCitationVendor::Mendeley)
    } else if upper.contains("CSL_CITATION") {
        Some(ExternalCitationVendor::Unknown)
    } else {
        None
    }
}

fn vendor_display_name(vendor: ExternalCitationVendor) -> &'static str {
    match vendor {
        ExternalCitationVendor::Zotero => "Zotero",
        ExternalCitationVendor::EndNote => "EndNote",
        ExternalCitationVendor::NoteExpress => "NoteExpress",
        ExternalCitationVendor::Mendeley => "Mendeley",
        ExternalCitationVendor::Unknown => "第三方文献管理工具",
    }
}

fn record_external_citation(
    part_name: &str,
    frame: FieldFrame,
    external_citations: &mut Vec<ExternalCitationField>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let instr = frame.instr_text.trim();
    let Some(vendor) = classify_external_citation(instr) else {
        return;
    };
    let preview = if frame.display_text.trim().is_empty() {
        plain_text_preview(instr, 80)
    } else {
        plain_text_preview(&frame.display_text, 80)
    };
    let vendor_name = vendor_display_name(vendor);
    let span = SourceSpan::new(part_name, 1, 1);
    diagnostics.push(Diagnostic::warning(
        EXTERNAL_CITATION_WARNING_CODE,
        &span,
        plain_text_preview(instr, 96),
        format!(
            "检测到 {vendor_name} 外部引用域（{}），同步流程不会静默抹除该域代码。",
            frame
                .para_id
                .as_deref()
                .map(|id| format!("paraId={id}"))
                .unwrap_or_else(|| "无 paraId".to_string())
        ),
        format!(
            "如需纳入 DocxWright 单真相源管理，请先从 {vendor_name} 导出 .bib 或 .csljson，并手动替换对应段落中的域引用。"
        ),
    ));
    external_citations.push(ExternalCitationField {
        vendor,
        instr_text: instr.to_string(),
        part_name: part_name.to_string(),
        para_id: frame.para_id,
        raw_preview: preview,
    });
}

fn push_unique_bookmark(target: &mut Vec<String>, name: String) {
    // Skip Word's internal bookmarks such as `_GoBack`, `_Toc...`, `_Ref...`.
    if name.is_empty() || name.starts_with('_') {
        return;
    }
    if !target.iter().any(|existing| existing == &name) {
        target.push(name);
    }
}

fn finalize_paragraph(builder: ParagraphBuilder) -> ExtractedParagraph {
    let normalized_text = normalize_text(&builder.text);
    let normalized_hash = hash_normalized_text(&builder.text);
    let content_hash = hash_content(&builder.text);
    ExtractedParagraph {
        index: builder.index,
        para_id: builder.para_id,
        bookmarks: builder.bookmarks,
        text: builder.text,
        normalized_text,
        normalized_hash,
        content_hash,
        in_table: builder.in_table,
    }
}

fn append_visible_text(
    chunk: &str,
    para_stack: &mut [ParagraphBuilder],
    active_comments: &[String],
    comment_anchors: &mut BTreeMap<String, CommentAnchorAccumulator>,
    revision_stack: &mut [RevisionFrame],
    field_stack: &mut [FieldFrame],
) {
    if chunk.is_empty() {
        return;
    }
    let current_para_idx = para_stack.last().map(|p| p.index);
    let current_para_id = para_stack.last().and_then(|p| p.para_id.clone());
    if let Some(para) = para_stack.last_mut() {
        para.text.push_str(chunk);
    }
    for cid in active_comments {
        let entry = comment_anchors.entry(cid.clone()).or_default();
        if entry.para_id.is_none() {
            entry.para_id = current_para_id.clone();
        }
        if entry.last_para_idx.is_some()
            && entry.last_para_idx != current_para_idx
            && !entry.text.is_empty()
            && !entry.text.ends_with('\n')
        {
            entry.text.push('\n');
        }
        entry.last_para_idx = current_para_idx;
        entry.text.push_str(chunk);
    }
    if let Some(rev) = revision_stack
        .iter_mut()
        .rev()
        .find(|frame| frame.kind == RevisionKind::Insert)
    {
        rev.text.push_str(chunk);
    }
    for field in field_stack.iter_mut() {
        if field.phase == FieldPhase::Result {
            field.display_text.push_str(chunk);
        }
    }
}

struct StoryParser<'a> {
    part_name: &'a str,
    collect_paragraphs: bool,
    paragraphs_out: &'a mut Vec<ExtractedParagraph>,
    comment_anchors: &'a mut BTreeMap<String, CommentAnchorAccumulator>,
    revisions_out: &'a mut Vec<TrackedRevision>,
    external_citations: &'a mut Vec<ExternalCitationField>,
    diagnostics: &'a mut Vec<Diagnostic>,
    para_stack: Vec<ParagraphBuilder>,
    pending_bookmarks: Vec<PendingBookmark>,
    active_comments: Vec<String>,
    revision_stack: Vec<RevisionFrame>,
    field_stack: Vec<FieldFrame>,
    table_depth: usize,
    del_depth: usize,
    in_text_depth: usize,
    in_del_text_depth: usize,
    in_instr_depth: usize,
    next_para_index: usize,
}

impl<'a> StoryParser<'a> {
    fn on_start_or_empty(
        &mut self,
        name: &[u8],
        elem: &BytesStart<'_>,
        is_empty: bool,
        reader: &Reader<&[u8]>,
    ) {
        match local_name(name) {
            b"tbl" if !is_empty => {
                self.table_depth += 1;
            }
            b"p" => {
                let para_id = normalize_para_id(attr_value(reader, elem, b"paraId"));
                let mut bookmarks = Vec::new();
                for bm in self.pending_bookmarks.drain(..) {
                    push_unique_bookmark(&mut bookmarks, bm.name);
                }
                let builder = ParagraphBuilder {
                    index: self.next_para_index,
                    para_id,
                    bookmarks,
                    text: String::new(),
                    in_table: self.table_depth > 0,
                };
                self.next_para_index += 1;
                if is_empty {
                    if self.collect_paragraphs {
                        self.paragraphs_out.push(finalize_paragraph(builder));
                    }
                } else {
                    self.para_stack.push(builder);
                }
            }
            b"bookmarkStart" => {
                if let Some(bm_name) = attr_value(reader, elem, b"name") {
                    if let Some(para) = self.para_stack.last_mut() {
                        push_unique_bookmark(&mut para.bookmarks, bm_name);
                    } else if !bm_name.is_empty() && !bm_name.starts_with('_') {
                        let bm_id = attr_value(reader, elem, b"id").unwrap_or_default();
                        self.pending_bookmarks.push(PendingBookmark {
                            id: bm_id,
                            name: bm_name,
                        });
                    }
                }
            }
            b"bookmarkEnd" => {
                if let Some(bm_id) = attr_value(reader, elem, b"id") {
                    self.pending_bookmarks.retain(|bm| bm.id != bm_id);
                }
            }
            b"commentRangeStart" => {
                if let Some(cid) = attr_value(reader, elem, b"id") {
                    if !self.active_comments.iter().any(|existing| existing == &cid) {
                        self.active_comments.push(cid.clone());
                    }
                    let entry = self.comment_anchors.entry(cid).or_default();
                    if entry.para_id.is_none() {
                        entry.para_id = self.para_stack.last().and_then(|p| p.para_id.clone());
                    }
                }
            }
            b"commentRangeEnd" => {
                if let Some(cid) = attr_value(reader, elem, b"id") {
                    self.active_comments.retain(|existing| existing != &cid);
                }
            }
            b"commentReference" => {
                if let Some(cid) = attr_value(reader, elem, b"id") {
                    let entry = self.comment_anchors.entry(cid).or_default();
                    if entry.para_id.is_none() {
                        entry.para_id = self.para_stack.last().and_then(|p| p.para_id.clone());
                    }
                }
            }
            b"ins" if !is_empty => {
                let revision_id = attr_value(reader, elem, b"id").unwrap_or_default();
                let author = attr_value(reader, elem, b"author").unwrap_or_default();
                let date = attr_value(reader, elem, b"date");
                let para_id = self.para_stack.last().and_then(|p| p.para_id.clone());
                self.revision_stack.push(RevisionFrame {
                    revision_id,
                    kind: RevisionKind::Insert,
                    author,
                    date,
                    para_id,
                    text: String::new(),
                });
            }
            b"del" if !is_empty => {
                self.del_depth += 1;
                let revision_id = attr_value(reader, elem, b"id").unwrap_or_default();
                let author = attr_value(reader, elem, b"author").unwrap_or_default();
                let date = attr_value(reader, elem, b"date");
                let para_id = self.para_stack.last().and_then(|p| p.para_id.clone());
                self.revision_stack.push(RevisionFrame {
                    revision_id,
                    kind: RevisionKind::Delete,
                    author,
                    date,
                    para_id,
                    text: String::new(),
                });
            }
            b"t" if !is_empty => {
                self.in_text_depth += 1;
            }
            b"delText" if !is_empty => {
                self.in_del_text_depth += 1;
            }
            b"instrText" if !is_empty => {
                self.in_instr_depth += 1;
            }
            b"fldChar" => self.on_fld_char(elem, reader),
            b"fldSimple" => {
                let instr_text = attr_value(reader, elem, b"instr").unwrap_or_default();
                let para_id = self.para_stack.last().and_then(|p| p.para_id.clone());
                let frame = FieldFrame {
                    instr_text,
                    display_text: String::new(),
                    phase: FieldPhase::Result,
                    para_id,
                    is_simple: true,
                };
                if is_empty {
                    record_external_citation(
                        self.part_name,
                        frame,
                        self.external_citations,
                        self.diagnostics,
                    );
                } else {
                    self.field_stack.push(frame);
                }
            }
            b"tab" if self.del_depth == 0 && self.in_instr_depth == 0 => {
                append_visible_text(
                    "\t",
                    &mut self.para_stack,
                    &self.active_comments,
                    self.comment_anchors,
                    &mut self.revision_stack,
                    &mut self.field_stack,
                );
            }
            b"br" | b"cr" if self.del_depth == 0 && self.in_instr_depth == 0 => {
                append_visible_text(
                    "\n",
                    &mut self.para_stack,
                    &self.active_comments,
                    self.comment_anchors,
                    &mut self.revision_stack,
                    &mut self.field_stack,
                );
            }
            _ => {}
        }
    }

    fn on_fld_char(&mut self, elem: &BytesStart<'_>, reader: &Reader<&[u8]>) {
        let Some(fld_type) = attr_value(reader, elem, b"fldCharType") else {
            return;
        };
        match fld_type.as_str() {
            "begin" => {
                let para_id = self.para_stack.last().and_then(|p| p.para_id.clone());
                self.field_stack.push(FieldFrame {
                    instr_text: String::new(),
                    display_text: String::new(),
                    phase: FieldPhase::Instr,
                    para_id,
                    is_simple: false,
                });
            }
            "separate" => {
                if let Some(frame) = self.field_stack.iter_mut().rev().find(|f| !f.is_simple) {
                    frame.phase = FieldPhase::Result;
                }
            }
            "end" => {
                if let Some(pos) = self.field_stack.iter().rposition(|f| !f.is_simple) {
                    let frame = self.field_stack.remove(pos);
                    record_external_citation(
                        self.part_name,
                        frame,
                        self.external_citations,
                        self.diagnostics,
                    );
                }
            }
            _ => {}
        }
    }

    fn on_text(&mut self, decoded: &str) {
        if self.in_instr_depth > 0 {
            if let Some(frame) = self
                .field_stack
                .iter_mut()
                .rev()
                .find(|f| f.phase == FieldPhase::Instr)
            {
                frame.instr_text.push_str(decoded);
            }
        } else if self.in_del_text_depth > 0 || (self.in_text_depth > 0 && self.del_depth > 0) {
            if let Some(rev) = self
                .revision_stack
                .iter_mut()
                .rev()
                .find(|frame| frame.kind == RevisionKind::Delete)
            {
                rev.text.push_str(decoded);
            }
        } else if self.in_text_depth > 0 {
            append_visible_text(
                decoded,
                &mut self.para_stack,
                &self.active_comments,
                self.comment_anchors,
                &mut self.revision_stack,
                &mut self.field_stack,
            );
        }
    }

    fn on_end(&mut self, name: &[u8]) {
        match local_name(name) {
            b"tbl" => {
                self.table_depth = self.table_depth.saturating_sub(1);
            }
            b"p" => {
                if let Some(builder) = self.para_stack.pop() {
                    if self.collect_paragraphs {
                        self.paragraphs_out.push(finalize_paragraph(builder));
                    }
                }
            }
            b"ins" => self.finish_revision(RevisionKind::Insert),
            b"del" => {
                self.del_depth = self.del_depth.saturating_sub(1);
                self.finish_revision(RevisionKind::Delete);
            }
            b"t" => {
                self.in_text_depth = self.in_text_depth.saturating_sub(1);
            }
            b"delText" => {
                self.in_del_text_depth = self.in_del_text_depth.saturating_sub(1);
            }
            b"instrText" => {
                self.in_instr_depth = self.in_instr_depth.saturating_sub(1);
            }
            b"fldSimple" => {
                if let Some(pos) = self.field_stack.iter().rposition(|f| f.is_simple) {
                    let frame = self.field_stack.remove(pos);
                    record_external_citation(
                        self.part_name,
                        frame,
                        self.external_citations,
                        self.diagnostics,
                    );
                }
            }
            _ => {}
        }
    }

    fn finish_revision(&mut self, kind: RevisionKind) {
        if let Some(pos) = self.revision_stack.iter().rposition(|f| f.kind == kind) {
            let frame = self.revision_stack.remove(pos);
            if !frame.text.is_empty() {
                self.revisions_out.push(TrackedRevision {
                    revision_id: frame.revision_id,
                    kind: frame.kind,
                    author: frame.author,
                    date: frame.date,
                    text: frame.text,
                    para_id: frame.para_id,
                    block_id: None,
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_word_story_xml(
    part_name: &str,
    bytes: &[u8],
    collect_paragraphs: bool,
    paragraphs_out: &mut Vec<ExtractedParagraph>,
    comment_anchors: &mut BTreeMap<String, CommentAnchorAccumulator>,
    revisions_out: &mut Vec<TrackedRevision>,
    external_citations: &mut Vec<ExternalCitationField>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), SyncError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let next_para_index = paragraphs_out.len();

    let mut parser = StoryParser {
        part_name,
        collect_paragraphs,
        paragraphs_out,
        comment_anchors,
        revisions_out,
        external_citations,
        diagnostics,
        para_stack: Vec::new(),
        pending_bookmarks: Vec::new(),
        active_comments: Vec::new(),
        revision_stack: Vec::new(),
        field_stack: Vec::new(),
        table_depth: 0,
        del_depth: 0,
        in_text_depth: 0,
        in_del_text_depth: 0,
        in_instr_depth: 0,
        next_para_index,
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(elem)) => {
                let name = elem.name().as_ref().to_vec();
                parser.on_start_or_empty(&name, &elem, false, &reader);
            }
            Ok(Event::Empty(elem)) => {
                let name = elem.name().as_ref().to_vec();
                parser.on_start_or_empty(&name, &elem, true, &reader);
            }
            Ok(Event::Text(text)) => {
                let decoded = text.unescape().map_err(|err| SyncError::XmlParse {
                    part: part_name.to_string(),
                    message: err.to_string(),
                })?;
                parser.on_text(&decoded);
            }
            Ok(Event::End(elem)) => {
                let name = elem.name().as_ref().to_vec();
                parser.on_end(&name);
            }
            Err(err) => {
                return Err(SyncError::XmlParse {
                    part: part_name.to_string(),
                    message: err.to_string(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    // Flush any unclosed field frames so external citation warnings are never lost.
    while let Some(frame) = parser.field_stack.pop() {
        record_external_citation(
            parser.part_name,
            frame,
            parser.external_citations,
            parser.diagnostics,
        );
    }

    Ok(())
}

fn parse_comments_extended_xml(
    part_name: &str,
    bytes: &[u8],
) -> Result<BTreeSet<String>, SyncError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut resolved = BTreeSet::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(elem)) | Ok(Event::Empty(elem)) => {
                if local_name(elem.name().as_ref()) == b"commentEx" {
                    let done = attr_value(&reader, &elem, b"done")
                        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                    if done {
                        if let Some(pid) = normalize_para_id(attr_value(&reader, &elem, b"paraId"))
                        {
                            resolved.insert(pid);
                        }
                    }
                }
            }
            Err(err) => {
                return Err(SyncError::XmlParse {
                    part: part_name.to_string(),
                    message: err.to_string(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(resolved)
}

fn parse_comments_xml(
    part_name: &str,
    bytes: &[u8],
    resolved_para_ids: &BTreeSet<String>,
    anchors: &BTreeMap<String, CommentAnchorAccumulator>,
) -> Result<Vec<WordComment>, SyncError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();

    let mut comments = Vec::new();
    let mut current: Option<RawComment> = None;
    let mut comment_para_count: usize = 0;
    let mut in_text_depth: usize = 0;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(elem)) => match local_name(elem.name().as_ref()) {
                b"comment" => {
                    let comment_id = attr_value(&reader, &elem, b"id").unwrap_or_default();
                    let author = attr_value(&reader, &elem, b"author").unwrap_or_default();
                    let initials =
                        attr_value(&reader, &elem, b"initials").filter(|s| !s.is_empty());
                    let date = attr_value(&reader, &elem, b"date").filter(|s| !s.is_empty());
                    let resolved_attr = attr_value(&reader, &elem, b"done")
                        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                    current = Some(RawComment {
                        comment_id,
                        author,
                        initials,
                        date,
                        text: String::new(),
                        comment_para_ids: Vec::new(),
                        resolved_attr,
                    });
                    comment_para_count = 0;
                }
                b"p" => {
                    if let Some(ref mut c) = current {
                        if comment_para_count > 0 && !c.text.is_empty() && !c.text.ends_with('\n') {
                            c.text.push('\n');
                        }
                        comment_para_count += 1;
                        if let Some(pid) = normalize_para_id(attr_value(&reader, &elem, b"paraId"))
                        {
                            c.comment_para_ids.push(pid);
                        }
                    }
                }
                b"t" => {
                    in_text_depth += 1;
                }
                _ => {}
            },
            Ok(Event::Empty(elem)) => match local_name(elem.name().as_ref()) {
                b"tab" if current.is_some() => {
                    if let Some(ref mut c) = current {
                        c.text.push('\t');
                    }
                }
                b"br" | b"cr" if current.is_some() => {
                    if let Some(ref mut c) = current {
                        c.text.push('\n');
                    }
                }
                _ => {}
            },
            Ok(Event::Text(text)) => {
                if in_text_depth > 0 {
                    if let Some(ref mut c) = current {
                        let decoded = text.unescape().map_err(|err| SyncError::XmlParse {
                            part: part_name.to_string(),
                            message: err.to_string(),
                        })?;
                        c.text.push_str(&decoded);
                    }
                }
            }
            Ok(Event::End(elem)) => match local_name(elem.name().as_ref()) {
                b"t" => {
                    in_text_depth = in_text_depth.saturating_sub(1);
                }
                b"comment" => {
                    if let Some(raw) = current.take() {
                        let anchor = anchors.get(&raw.comment_id);
                        let resolved = raw.resolved_attr
                            || raw
                                .comment_para_ids
                                .iter()
                                .any(|pid| resolved_para_ids.contains(pid));
                        comments.push(WordComment {
                            comment_id: raw.comment_id,
                            author: raw.author,
                            initials: raw.initials,
                            date: raw.date,
                            text: raw.text,
                            para_id: anchor.and_then(|a| a.para_id.clone()),
                            anchor_text: anchor.map(|a| a.text.clone()).unwrap_or_default(),
                            resolved,
                        });
                    }
                }
                _ => {}
            },
            Err(err) => {
                return Err(SyncError::XmlParse {
                    part: part_name.to_string(),
                    message: err.to_string(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(comments)
}

/// Safely reads and parses a `.docx` byte buffer within strict ZIP security boundaries.
pub fn extract_docx(docx_bytes: &[u8]) -> Result<ExtractedDocx, SyncError> {
    let mut archive = ZipArchive::new(Cursor::new(docx_bytes))?;
    let entry_count = archive.len();
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(SyncError::LimitExceeded(format!(
            "entry count {entry_count} exceeds limit {MAX_ZIP_ENTRIES}"
        )));
    }

    let mut total_bytes: u64 = 0;
    let mut xml_parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for idx in 0..entry_count {
        let entry = archive.by_index(idx)?;
        let name = entry.name().to_string();
        ensure_safe_zip_path(&name)?;

        let mut bounded = entry.take(MAX_ENTRY_UNCOMPRESSED_BYTES + 1);
        let size = if should_buffer_part(&name) {
            let mut data = Vec::new();
            bounded.read_to_end(&mut data)?;
            let len = data.len() as u64;
            if len <= MAX_ENTRY_UNCOMPRESSED_BYTES {
                xml_parts.insert(name.clone(), data);
            }
            len
        } else {
            io::copy(&mut bounded, &mut io::sink())?
        };

        if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
            return Err(SyncError::LimitExceeded(format!(
                "entry `{name}` exceeds {MAX_ENTRY_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_TOTAL_UNCOMPRESSED_BYTES {
            return Err(SyncError::LimitExceeded(format!(
                "total uncompressed bytes exceed {MAX_TOTAL_UNCOMPRESSED_BYTES}"
            )));
        }
    }

    let document_xml = xml_parts
        .get("word/document.xml")
        .ok_or_else(|| SyncError::MissingPart("word/document.xml".to_string()))?;

    let mut extracted = ExtractedDocx::default();
    let mut comment_anchors: BTreeMap<String, CommentAnchorAccumulator> = BTreeMap::new();

    parse_word_story_xml(
        "word/document.xml",
        document_xml,
        true,
        &mut extracted.paragraphs,
        &mut comment_anchors,
        &mut extracted.revisions,
        &mut extracted.external_citations,
        &mut extracted.diagnostics,
    )?;

    for (part_name, bytes) in &xml_parts {
        if is_secondary_scan_part(part_name) {
            parse_word_story_xml(
                part_name,
                bytes,
                false,
                &mut Vec::new(),
                &mut comment_anchors,
                &mut extracted.revisions,
                &mut extracted.external_citations,
                &mut extracted.diagnostics,
            )?;
        }
    }

    let resolved_para_ids = match xml_parts.get("word/commentsExtended.xml") {
        Some(bytes) => parse_comments_extended_xml("word/commentsExtended.xml", bytes)?,
        None => BTreeSet::new(),
    };

    if let Some(comments_xml) = xml_parts.get("word/comments.xml") {
        extracted.comments = parse_comments_xml(
            "word/comments.xml",
            comments_xml,
            &resolved_para_ids,
            &comment_anchors,
        )?;
    }

    Ok(extracted)
}
