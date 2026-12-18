use crate::merge::detect_template_conflicts;
use crate::presets::DEFAULT_STRIP_METADATA_FIELDS;
use crate::zip_util::{
    attr_local_value, parse_ooxml_bool_element, parse_relationships, resolve_rels_target,
    truncate_chars, DocxArchive,
};
use crate::TemplateError;
use dw_model::{
    BlindConfig, CaptionRules, CitationRules, Diagnostic, ExternalCitationField,
    ExternalCitationVendor, FontConfig, FootnoteRules, HeaderFooterConfig, HeadingNumbering,
    IndentValue, LengthValue, LineSpacing, PageTemplateConfig, PaperSize, RequiredSlots, RgbColor,
    RoleStylePatch, SourceSpan, TableRules, TemplateInspectionReport, TemplateManifest,
    TemplateMeta, TextAlignment, SCHEMA_VERSION,
};
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const PAPER_SIZE_TOLERANCE_TWIPS: i32 = 20;

/// Inspects a `.docx` file on disk with strict ZIP security bounds and returns a full report.
pub fn inspect_docx_file(path: &Path) -> Result<TemplateInspectionReport, TemplateError> {
    let bytes = fs::read(path)?;
    let source_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("template.docx");
    inspect_docx_bytes(source_name, &bytes)
}

/// Inspects `.docx` bytes in memory with strict ZIP security bounds and produces a draft manifest.
pub fn inspect_docx_bytes(
    source_name: &str,
    bytes: &[u8],
) -> Result<TemplateInspectionReport, TemplateError> {
    inspect_docx_bytes_with_guide(source_name, bytes, None)
}

/// Inspects `.docx` bytes and optionally diffs the extracted layout against a written guide manifest.
pub fn inspect_docx_bytes_with_guide(
    source_name: &str,
    bytes: &[u8],
    guide: Option<&TemplateManifest>,
) -> Result<TemplateInspectionReport, TemplateError> {
    let archive = DocxArchive::from_bytes(bytes)?;
    let doc_xml = archive
        .get("word/document.xml")
        .ok_or_else(|| TemplateError::MissingPart("word/document.xml".to_string()))?;

    let mut page = parse_primary_section(doc_xml)?;
    let hf_refs = parse_section_hf_refs(doc_xml)?;

    if let Some(settings_xml) = archive.get("word/settings.xml") {
        if parse_even_and_odd_headers(settings_xml)? {
            page.even_odd_headers = true;
        }
    }

    let rels_map = match archive.get("word/_rels/document.xml.rels") {
        Some(rels_bytes) => {
            let entries = parse_relationships(rels_bytes, "word/_rels/document.xml.rels")?;
            let mut map = BTreeMap::new();
            for rel in entries {
                if rel.target_mode.as_deref() == Some("External") {
                    continue;
                }
                if let Ok(resolved) = resolve_rels_target("word", &rel.target) {
                    map.insert(rel.id, resolved);
                }
            }
            map
        }
        None => BTreeMap::new(),
    };

    let headers_footers = extract_headers_footers(&archive, &rels_map, &hf_refs)?;
    page.header_footer = headers_footers.clone();

    let numbering_map = match archive.get("word/numbering.xml") {
        Some(num_xml) => parse_numbering_formats(num_xml)?,
        None => BTreeMap::new(),
    };

    let (detected_fonts, detected_styles) = match archive.get("word/styles.xml") {
        Some(styles_xml) => parse_styles_xml(styles_xml, &numbering_map)?,
        None => (FontConfig::default(), BTreeMap::new()),
    };

    let detected_external_citations = detect_external_citation_fields(&archive)?;

    let slug = derive_slug(source_name);
    let mut captions = CaptionRules::default();
    if let Some(sz) = detected_styles
        .get("caption.figure")
        .and_then(|s| s.size_half_pt)
        .or_else(|| {
            detected_styles
                .get("caption.table")
                .and_then(|s| s.size_half_pt)
        })
    {
        captions.size_half_pt = sz;
    }

    let draft_manifest = TemplateManifest {
        schema_version: SCHEMA_VERSION.to_string(),
        meta: TemplateMeta {
            slug: slug.clone(),
            name: slug_to_display_name(&slug),
            version: "0.1".to_string(),
            source_notes: format!("Draft extracted from `{source_name}` by dw-template."),
            copyright_notice: None,
            languages: Vec::new(),
        },
        page: page.clone(),
        fonts: detected_fonts.clone(),
        styles: detected_styles.clone(),
        captions,
        tables: TableRules::default(),
        citations: CitationRules::default(),
        footnotes: FootnoteRules::default(),
        required_slots: RequiredSlots::default(),
        blind: BlindConfig {
            hidden_slots: vec!["acknowledgments".to_string()],
            strip_metadata_fields: DEFAULT_STRIP_METADATA_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            forbidden_keywords: Vec::new(),
        },
        shell_path: Some("shell.docx".to_string()),
    };

    let conflicts = guide
        .map(|g| detect_template_conflicts(&draft_manifest, g))
        .unwrap_or_default();

    Ok(TemplateInspectionReport {
        source_file: source_name.to_string(),
        detected_page: page,
        detected_fonts,
        detected_styles,
        detected_headers_footers: headers_footers,
        detected_external_citations,
        conflicts,
        draft_manifest,
    })
}

/// Scans `.docx` bytes for third-party reference manager fields (`Zotero`, `EndNote`,
/// `NoteExpress`, `CSL_CITATION`, `Mendeley`, etc.) per ADR-008.
pub fn detect_external_citation_fields_from_bytes(
    bytes: &[u8],
) -> Result<Vec<ExternalCitationField>, TemplateError> {
    let archive = DocxArchive::from_bytes(bytes)?;
    detect_external_citation_fields(&archive)
}

/// Scans `word/document.xml`, headers, footers, footnotes, endnotes, and comments
/// inside an opened `DocxArchive` for third-party citation fields (ADR-008).
pub fn detect_external_citation_fields(
    archive: &DocxArchive,
) -> Result<Vec<ExternalCitationField>, TemplateError> {
    let mut found = Vec::new();
    for (name, data) in archive.entries() {
        if !is_citation_scan_part(name) {
            continue;
        }
        scan_part_for_external_citations(name, data, &mut found)?;
    }
    Ok(found)
}

/// Converts detected third-party citation fields into non-silent `W4101` warning diagnostics.
pub fn external_citation_diagnostics(fields: &[ExternalCitationField]) -> Vec<Diagnostic> {
    fields
        .iter()
        .map(|field| {
            let vendor_name = match field.vendor {
                ExternalCitationVendor::Zotero => "Zotero",
                ExternalCitationVendor::EndNote => "EndNote",
                ExternalCitationVendor::NoteExpress => "NoteExpress",
                ExternalCitationVendor::Mendeley => "Mendeley",
                ExternalCitationVendor::Unknown => "未知第三方文献插件",
            };
            let para_note = field
                .para_id
                .as_deref()
                .map(|id| format!("（paraId={id}）"))
                .unwrap_or_default();
            Diagnostic::warning(
                "W4101",
                &SourceSpan::new(&field.part_name, 1, 1),
                &field.raw_preview,
                format!(
                    "在 `{}`{para_note} 检测到 {vendor_name} 动态文献域，未做静默删除（ADR-008）",
                    field.part_name
                ),
                "请先保留原稿副本，并从对应文献管理软件导出 `.bib` 或 `.csljson` 后在 `docxwright.toml` 中引用；如需复用 `shell.docx`，请人工确认是否保留该域。",
            )
        })
        .collect()
}

fn is_citation_scan_part(name: &str) -> bool {
    if !name.starts_with("word/") || !name.ends_with(".xml") {
        return false;
    }
    let file = &name["word/".len()..];
    if file.contains('/') {
        return false;
    }
    file == "document.xml"
        || file == "footnotes.xml"
        || file == "endnotes.xml"
        || file == "comments.xml"
        || file.starts_with("header")
        || file.starts_with("footer")
}

#[derive(Debug)]
struct FieldFrame {
    in_instr: bool,
    instr: String,
    flushed: bool,
    para_id: Option<String>,
}

fn scan_part_for_external_citations(
    part_name: &str,
    bytes: &[u8],
    out: &mut Vec<ExternalCitationField>,
) -> Result<(), TemplateError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut para_id_stack: Vec<Option<String>> = Vec::new();
    let mut in_instr_text = false;
    let mut stack: Vec<FieldFrame> = Vec::new();
    let mut orphan_instr = String::new();

    loop {
        let current_para_id = para_id_stack.last().and_then(|o| o.as_deref());
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                b"p" => {
                    para_id_stack.push(attr_local_value(e, b"paraId"));
                }
                b"fldSimple" => {
                    if let Some(instr) = attr_local_value(e, b"instr") {
                        maybe_record_citation(part_name, current_para_id, &instr, out);
                    }
                }
                b"fldChar" => {
                    handle_fld_char(e, part_name, current_para_id, &mut stack, out);
                }
                b"instrText" => {
                    in_instr_text = true;
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.local_name().as_ref() {
                b"fldSimple" => {
                    if let Some(instr) = attr_local_value(e, b"instr") {
                        maybe_record_citation(part_name, current_para_id, &instr, out);
                    }
                }
                b"fldChar" => {
                    handle_fld_char(e, part_name, current_para_id, &mut stack, out);
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"instrText" => {
                    in_instr_text = false;
                }
                b"p" => {
                    if !orphan_instr.trim().is_empty() {
                        maybe_record_citation(part_name, current_para_id, &orphan_instr, out);
                        orphan_instr.clear();
                    }
                    para_id_stack.pop();
                }
                _ => {}
            },
            Ok(Event::Text(ref t)) if in_instr_text => {
                let text = t.unescape().map_err(|source| TemplateError::Xml {
                    part: part_name.to_string(),
                    source,
                })?;
                if let Some(frame) = stack.iter_mut().rev().find(|f| f.in_instr) {
                    frame.instr.push_str(&text);
                } else {
                    orphan_instr.push_str(&text);
                }
            }
            Ok(Event::CData(ref t)) if in_instr_text => {
                let text = String::from_utf8_lossy(t.as_ref());
                if let Some(frame) = stack.iter_mut().rev().find(|f| f.in_instr) {
                    frame.instr.push_str(&text);
                } else {
                    orphan_instr.push_str(&text);
                }
            }
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: part_name.to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }

    for frame in stack {
        if !frame.flushed && !frame.instr.trim().is_empty() {
            maybe_record_citation(part_name, frame.para_id.as_deref(), &frame.instr, out);
        }
    }
    if !orphan_instr.trim().is_empty() {
        let last_para_id = para_id_stack.last().and_then(|o| o.as_deref());
        maybe_record_citation(part_name, last_para_id, &orphan_instr, out);
    }

    Ok(())
}

fn handle_fld_char(
    e: &BytesStart<'_>,
    part_name: &str,
    para_id: Option<&str>,
    stack: &mut Vec<FieldFrame>,
    out: &mut Vec<ExternalCitationField>,
) {
    let Some(kind) = attr_local_value(e, b"fldCharType") else {
        return;
    };
    match kind.as_str() {
        "begin" => {
            stack.push(FieldFrame {
                in_instr: true,
                instr: String::new(),
                flushed: false,
                para_id: para_id.map(ToString::to_string),
            });
        }
        "separate" => {
            if let Some(frame) = stack.last_mut() {
                if frame.in_instr && !frame.flushed {
                    maybe_record_citation(part_name, frame.para_id.as_deref(), &frame.instr, out);
                    frame.flushed = true;
                }
                frame.in_instr = false;
            }
        }
        "end" => {
            if let Some(frame) = stack.pop() {
                if !frame.flushed && !frame.instr.trim().is_empty() {
                    maybe_record_citation(part_name, frame.para_id.as_deref(), &frame.instr, out);
                }
            }
        }
        _ => {}
    }
}

fn maybe_record_citation(
    part_name: &str,
    para_id: Option<&str>,
    raw_instr: &str,
    out: &mut Vec<ExternalCitationField>,
) {
    let trimmed = raw_instr.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some(vendor) = classify_external_citation(trimmed) else {
        return;
    };
    out.push(ExternalCitationField {
        vendor,
        instr_text: trimmed.to_string(),
        part_name: part_name.to_string(),
        para_id: para_id.map(ToString::to_string),
        raw_preview: truncate_chars(trimmed, 160),
    });
}

fn classify_external_citation(instr: &str) -> Option<ExternalCitationVendor> {
    let upper = instr.to_ascii_uppercase();
    if upper.contains("ADDIN ZOTERO")
        || upper.contains("ZOTERO_ITEM")
        || upper.contains("ZOTERO_BIBL")
        || upper.contains("ZOTERO_TEMP")
    {
        return Some(ExternalCitationVendor::Zotero);
    }
    if upper.contains("ADDIN EN.CITE")
        || upper.contains("ADDIN EN.REFLIST")
        || upper.contains("ADDIN EN.")
    {
        return Some(ExternalCitationVendor::EndNote);
    }
    if upper.contains("ADDIN NE.REF")
        || upper.contains("ADDIN NE.BIB")
        || upper.contains("ADDIN NE.")
    {
        return Some(ExternalCitationVendor::NoteExpress);
    }
    if upper.contains("ADDIN MENDELEY") {
        return Some(ExternalCitationVendor::Mendeley);
    }
    if upper.contains("ADDIN CSL_CITATION") {
        if upper.contains("ZOTERO") {
            return Some(ExternalCitationVendor::Zotero);
        }
        if upper.contains("MENDELEY") {
            return Some(ExternalCitationVendor::Mendeley);
        }
        return Some(ExternalCitationVendor::Unknown);
    }
    if upper.contains("ADDIN ")
        && (upper.contains("CITATION")
            || upper.contains("REF")
            || upper.contains("BIBL")
            || upper.contains("ENDNOTE")
            || upper.contains("NOTEEXPRESS"))
    {
        return Some(ExternalCitationVendor::Unknown);
    }
    None
}

#[derive(Debug, Default)]
struct SectionHeaderFooterRefs {
    header_default: Option<String>,
    header_even: Option<String>,
    header_first: Option<String>,
    footer_default: Option<String>,
    footer_even: Option<String>,
    footer_first: Option<String>,
}

fn parse_primary_section(doc_xml: &[u8]) -> Result<PageTemplateConfig, TemplateError> {
    let mut reader = Reader::from_reader(doc_xml);
    let mut buf = Vec::new();
    let mut in_body = false;
    let mut body_depth: usize = 0;

    let mut body_sect: Option<PageTemplateConfig> = None;
    let mut fallback_sect: Option<PageTemplateConfig> = None;
    let mut active_sect: Option<(usize, PageTemplateConfig)> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let local = e.local_name();
                if local.as_ref() == b"body" {
                    in_body = true;
                    body_depth = 0;
                    continue;
                }
                if !in_body {
                    continue;
                }
                body_depth += 1;
                if local.as_ref() == b"sectPr" {
                    active_sect = Some((body_depth, PageTemplateConfig::default()));
                } else if let Some((_, ref mut cfg)) = active_sect {
                    apply_sect_pr_child(e, cfg);
                }
            }
            Ok(Event::Empty(ref e)) => {
                if !in_body {
                    continue;
                }
                let local = e.local_name();
                if local.as_ref() == b"sectPr" {
                    let cfg = PageTemplateConfig::default();
                    if body_depth == 0 {
                        body_sect = Some(cfg);
                    } else {
                        fallback_sect = Some(cfg);
                    }
                } else if let Some((_, ref mut cfg)) = active_sect {
                    apply_sect_pr_child(e, cfg);
                }
            }
            Ok(Event::End(ref e)) => {
                let local = e.local_name();
                if local.as_ref() == b"body" {
                    in_body = false;
                    body_depth = 0;
                    continue;
                }
                if !in_body {
                    continue;
                }
                if local.as_ref() == b"sectPr" {
                    if let Some((depth, cfg)) = active_sect.take() {
                        if depth == 1 {
                            body_sect = Some(cfg);
                        } else {
                            fallback_sect = Some(cfg);
                        }
                    }
                }
                body_depth = body_depth.saturating_sub(1);
            }
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: "word/document.xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }

    Ok(body_sect.or(fallback_sect).unwrap_or_default())
}

fn apply_sect_pr_child(e: &BytesStart<'_>, cfg: &mut PageTemplateConfig) {
    match e.local_name().as_ref() {
        b"pgSz" => {
            if let (Some(w), Some(h)) = (
                attr_local_value(e, b"w").and_then(|v| v.parse::<u32>().ok()),
                attr_local_value(e, b"h").and_then(|v| v.parse::<u32>().ok()),
            ) {
                cfg.size = classify_paper_size(w, h);
            }
        }
        b"pgMar" => {
            let mut margins = cfg.margins;
            if let Some(v) = parse_attr_i32(e, b"top") {
                margins.top = LengthValue::from_twips(v);
            }
            if let Some(v) = parse_attr_i32(e, b"bottom") {
                margins.bottom = LengthValue::from_twips(v);
            }
            if let Some(v) = parse_attr_i32(e, b"left") {
                margins.left = LengthValue::from_twips(v);
            }
            if let Some(v) = parse_attr_i32(e, b"right") {
                margins.right = LengthValue::from_twips(v);
            }
            if let Some(v) = parse_attr_i32(e, b"header") {
                margins.header = LengthValue::from_twips(v);
            }
            if let Some(v) = parse_attr_i32(e, b"footer") {
                margins.footer = LengthValue::from_twips(v);
            }
            if let Some(v) = parse_attr_i32(e, b"gutter") {
                margins.gutter = LengthValue::from_twips(v);
            }
            cfg.margins = margins;
        }
        b"cols" => {
            if let Some(num) = attr_local_value(e, b"num").and_then(|v| v.parse::<u8>().ok()) {
                cfg.columns = num.max(1);
            }
            if let Some(space) = parse_attr_i32(e, b"space") {
                cfg.column_gap = LengthValue::from_twips(space);
            } else if cfg.columns > 1 {
                cfg.column_gap = LengthValue::from_twips(720);
            }
        }
        b"lnNumType" => {
            cfg.line_numbers = true;
            cfg.line_number_restart = attr_local_value(e, b"restart");
        }
        b"titlePg" => {
            cfg.different_first_page = parse_ooxml_bool_element(e);
        }
        _ => {}
    }
}

fn classify_paper_size(width_twips: u32, height_twips: u32) -> PaperSize {
    let (a4_w, a4_h) = PaperSize::A4.dimensions_twips();
    if is_near(width_twips, a4_w) && is_near(height_twips, a4_h) {
        return PaperSize::A4;
    }
    let (lt_w, lt_h) = PaperSize::Letter.dimensions_twips();
    if is_near(width_twips, lt_w) && is_near(height_twips, lt_h) {
        return PaperSize::Letter;
    }
    PaperSize::Custom {
        width_twips,
        height_twips,
    }
}

fn is_near(a: u32, b: u32) -> bool {
    (a as i64 - b as i64).abs() <= i64::from(PAPER_SIZE_TOLERANCE_TWIPS)
}

fn parse_section_hf_refs(doc_xml: &[u8]) -> Result<SectionHeaderFooterRefs, TemplateError> {
    let mut reader = Reader::from_reader(doc_xml);
    let mut buf = Vec::new();
    let mut in_body = false;
    let mut body_depth: usize = 0;

    let mut body_refs: Option<SectionHeaderFooterRefs> = None;
    let mut fallback_refs: Option<SectionHeaderFooterRefs> = None;
    let mut active_refs: Option<(usize, SectionHeaderFooterRefs)> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let local = e.local_name();
                if local.as_ref() == b"body" {
                    in_body = true;
                    body_depth = 0;
                    continue;
                }
                if !in_body {
                    continue;
                }
                body_depth += 1;
                if local.as_ref() == b"sectPr" {
                    active_refs = Some((body_depth, SectionHeaderFooterRefs::default()));
                } else if let Some((_, ref mut refs)) = active_refs {
                    record_hf_ref(e, refs);
                }
            }
            Ok(Event::Empty(ref e)) => {
                if !in_body {
                    continue;
                }
                if let Some((_, ref mut refs)) = active_refs {
                    record_hf_ref(e, refs);
                }
            }
            Ok(Event::End(ref e)) => {
                let local = e.local_name();
                if local.as_ref() == b"body" {
                    in_body = false;
                    body_depth = 0;
                    continue;
                }
                if !in_body {
                    continue;
                }
                if local.as_ref() == b"sectPr" {
                    if let Some((depth, refs)) = active_refs.take() {
                        if depth == 1 {
                            body_refs = Some(refs);
                        } else {
                            fallback_refs = Some(refs);
                        }
                    }
                }
                body_depth = body_depth.saturating_sub(1);
            }
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: "word/document.xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }

    Ok(body_refs.or(fallback_refs).unwrap_or_default())
}

fn record_hf_ref(e: &BytesStart<'_>, refs: &mut SectionHeaderFooterRefs) {
    let local = e.local_name();
    if local.as_ref() != b"headerReference" && local.as_ref() != b"footerReference" {
        return;
    }
    let Some(rid) = attr_local_value(e, b"id") else {
        return;
    };
    let kind = attr_local_value(e, b"type").unwrap_or_else(|| "default".to_string());
    match (local.as_ref(), kind.as_str()) {
        (b"headerReference", "even") => refs.header_even = Some(rid),
        (b"headerReference", "first") => refs.header_first = Some(rid),
        (b"headerReference", _) => refs.header_default = Some(rid),
        (b"footerReference", "even") => refs.footer_even = Some(rid),
        (b"footerReference", "first") => refs.footer_first = Some(rid),
        (b"footerReference", _) => refs.footer_default = Some(rid),
        _ => {}
    }
}

fn parse_even_and_odd_headers(settings_xml: &[u8]) -> Result<bool, TemplateError> {
    let mut reader = Reader::from_reader(settings_xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if e.local_name().as_ref() == b"evenAndOddHeaders" {
                    return Ok(parse_ooxml_bool_element(e));
                }
            }
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: "word/settings.xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok(false)
}

fn extract_headers_footers(
    archive: &DocxArchive,
    rels_map: &BTreeMap<String, String>,
    hf_refs: &SectionHeaderFooterRefs,
) -> Result<HeaderFooterConfig, TemplateError> {
    let extract = |rid: &Option<String>| -> Result<Option<String>, TemplateError> {
        let Some(rid) = rid.as_deref() else {
            return Ok(None);
        };
        let Some(part) = rels_map.get(rid) else {
            return Ok(None);
        };
        let Some(bytes) = archive.get(part) else {
            return Ok(None);
        };
        extract_visible_text(part, bytes)
    };

    Ok(HeaderFooterConfig {
        header_odd: extract(&hf_refs.header_default)?,
        header_even: extract(&hf_refs.header_even)?,
        header_first: extract(&hf_refs.header_first)?,
        footer_odd: extract(&hf_refs.footer_default)?,
        footer_even: extract(&hf_refs.footer_even)?,
        footer_first: extract(&hf_refs.footer_first)?,
    })
}

fn extract_visible_text(part_name: &str, bytes: &[u8]) -> Result<Option<String>, TemplateError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut in_t = false;
    let mut paragraphs = Vec::new();
    let mut cur_para = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                b"t" => in_t = true,
                b"tab" => cur_para.push('\t'),
                b"br" | b"cr" => cur_para.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.local_name().as_ref() {
                b"tab" => cur_para.push('\t'),
                b"br" | b"cr" => cur_para.push('\n'),
                _ => {}
            },
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"t" => in_t = false,
                b"p" => {
                    let trimmed = cur_para.trim();
                    if !trimmed.is_empty() {
                        paragraphs.push(trimmed.to_string());
                    }
                    cur_para.clear();
                }
                _ => {}
            },
            Ok(Event::Text(ref t)) if in_t => {
                let text = t.unescape().map_err(|source| TemplateError::Xml {
                    part: part_name.to_string(),
                    source,
                })?;
                cur_para.push_str(&text);
            }
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: part_name.to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }

    let trimmed_last = cur_para.trim();
    if !trimmed_last.is_empty() {
        paragraphs.push(trimmed_last.to_string());
    }
    if paragraphs.is_empty() {
        Ok(None)
    } else {
        Ok(Some(paragraphs.join("\n")))
    }
}

fn parse_numbering_formats(
    num_xml: &[u8],
) -> Result<BTreeMap<String, HeadingNumbering>, TemplateError> {
    let mut reader = Reader::from_reader(num_xml);
    let mut buf = Vec::new();
    let mut abstract_fmt: BTreeMap<String, HeadingNumbering> = BTreeMap::new();
    let mut num_to_abstract: BTreeMap<String, String> = BTreeMap::new();

    let mut cur_abstract_id: Option<String> = None;
    let mut cur_lvl: Option<String> = None;
    let mut cur_num_id: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                b"abstractNum" => cur_abstract_id = attr_local_value(e, b"abstractNumId"),
                b"lvl" => cur_lvl = attr_local_value(e, b"ilvl"),
                b"numFmt" => {
                    if let (Some(abs_id), Some("0"), Some(fmt)) = (
                        cur_abstract_id.as_deref(),
                        cur_lvl.as_deref(),
                        attr_local_value(e, b"val"),
                    ) {
                        if let Some(mapped) = map_num_fmt(&fmt) {
                            abstract_fmt.insert(abs_id.to_string(), mapped);
                        }
                    }
                }
                b"num" => cur_num_id = attr_local_value(e, b"numId"),
                b"abstractNumId" => {
                    if let (Some(num_id), Some(abs_id)) =
                        (cur_num_id.as_deref(), attr_local_value(e, b"val"))
                    {
                        num_to_abstract.insert(num_id.to_string(), abs_id);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.local_name().as_ref() {
                b"numFmt" => {
                    if let (Some(abs_id), Some("0"), Some(fmt)) = (
                        cur_abstract_id.as_deref(),
                        cur_lvl.as_deref(),
                        attr_local_value(e, b"val"),
                    ) {
                        if let Some(mapped) = map_num_fmt(&fmt) {
                            abstract_fmt.insert(abs_id.to_string(), mapped);
                        }
                    }
                }
                b"abstractNumId" => {
                    if let (Some(num_id), Some(abs_id)) =
                        (cur_num_id.as_deref(), attr_local_value(e, b"val"))
                    {
                        num_to_abstract.insert(num_id.to_string(), abs_id);
                    }
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"abstractNum" => cur_abstract_id = None,
                b"lvl" => cur_lvl = None,
                b"num" => cur_num_id = None,
                _ => {}
            },
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: "word/numbering.xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }

    let mut out = BTreeMap::new();
    for (num_id, abs_id) in num_to_abstract {
        if let Some(&fmt) = abstract_fmt.get(&abs_id) {
            out.insert(num_id, fmt);
        }
    }
    Ok(out)
}

fn map_num_fmt(fmt: &str) -> Option<HeadingNumbering> {
    match fmt {
        "upperRoman" => Some(HeadingNumbering::RomanUpper),
        "decimal" => Some(HeadingNumbering::ArabicDot),
        "chineseCounting" | "chineseCountingThousand" => Some(HeadingNumbering::ZhChapter),
        _ => None,
    }
}

#[derive(Debug, Default, Clone)]
struct RawStyleDef {
    name: Option<String>,
    based_on: Option<String>,
    is_paragraph: bool,
    patch: RoleStylePatch,
    num_id: Option<String>,
}

fn parse_styles_xml(
    styles_xml: &[u8],
    numbering_map: &BTreeMap<String, HeadingNumbering>,
) -> Result<(FontConfig, BTreeMap<String, RoleStylePatch>), TemplateError> {
    let mut reader = Reader::from_reader(styles_xml);
    let mut buf = Vec::new();

    let mut doc_defaults = RoleStylePatch::default();
    let mut raw_styles: BTreeMap<String, RawStyleDef> = BTreeMap::new();

    let mut in_doc_defaults = false;
    let mut in_rpr = false;
    let mut in_ppr = false;
    let mut in_num_pr = false;
    let mut active_style: Option<(String, RawStyleDef)> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let local = e.local_name();
                match local.as_ref() {
                    b"docDefaults" => in_doc_defaults = true,
                    b"style" => {
                        let style_id = attr_local_value(e, b"styleId").unwrap_or_default();
                        let style_type =
                            attr_local_value(e, b"type").unwrap_or_else(|| "paragraph".to_string());
                        if !style_id.is_empty() {
                            active_style = Some((
                                style_id,
                                RawStyleDef {
                                    is_paragraph: style_type == "paragraph",
                                    ..RawStyleDef::default()
                                },
                            ));
                        }
                    }
                    b"rPr" => in_rpr = true,
                    b"pPr" => in_ppr = true,
                    b"numPr" => in_num_pr = true,
                    b"name" => {
                        if let Some((_, ref mut st)) = active_style {
                            if !in_rpr && !in_ppr {
                                st.name = attr_local_value(e, b"val");
                            }
                        }
                    }
                    b"basedOn" => {
                        if let Some((_, ref mut st)) = active_style {
                            st.based_on = attr_local_value(e, b"val");
                        }
                    }
                    b"numId" if in_num_pr => {
                        if let Some((_, ref mut st)) = active_style {
                            st.num_id = attr_local_value(e, b"val");
                        }
                    }
                    _ => {
                        let target = if let Some((_, ref mut st)) = active_style {
                            Some(&mut st.patch)
                        } else if in_doc_defaults {
                            Some(&mut doc_defaults)
                        } else {
                            None
                        };
                        if let Some(patch) = target {
                            if in_rpr {
                                apply_rpr_element(e, patch);
                            } else if in_ppr {
                                apply_ppr_element(e, patch);
                            }
                        }
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                let local = e.local_name();
                match local.as_ref() {
                    b"name" => {
                        if let Some((_, ref mut st)) = active_style {
                            if !in_rpr && !in_ppr {
                                st.name = attr_local_value(e, b"val");
                            }
                        }
                    }
                    b"basedOn" => {
                        if let Some((_, ref mut st)) = active_style {
                            st.based_on = attr_local_value(e, b"val");
                        }
                    }
                    b"numId" if in_num_pr => {
                        if let Some((_, ref mut st)) = active_style {
                            st.num_id = attr_local_value(e, b"val");
                        }
                    }
                    _ => {
                        let target = if let Some((_, ref mut st)) = active_style {
                            Some(&mut st.patch)
                        } else if in_doc_defaults {
                            Some(&mut doc_defaults)
                        } else {
                            None
                        };
                        if let Some(patch) = target {
                            if in_rpr {
                                apply_rpr_element(e, patch);
                            } else if in_ppr {
                                apply_ppr_element(e, patch);
                            }
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"docDefaults" => in_doc_defaults = false,
                b"rPr" => in_rpr = false,
                b"pPr" => in_ppr = false,
                b"numPr" => in_num_pr = false,
                b"style" => {
                    if let Some((id, st)) = active_style.take() {
                        raw_styles.insert(id, st);
                    }
                }
                _ => {}
            },
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: "word/styles.xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }

    let mut role_patches: BTreeMap<String, RoleStylePatch> = BTreeMap::new();
    let mut explicit_caption_fig = false;
    let mut explicit_caption_tbl = false;

    for (style_id, raw) in &raw_styles {
        if !raw.is_paragraph {
            continue;
        }
        let targets = map_style_to_role_keys(style_id, raw.name.as_deref());
        if targets.is_empty() {
            continue;
        }
        let mut resolved = resolve_style_inheritance(style_id, &raw_styles, &doc_defaults);
        if resolved.numbering.is_none() {
            if let Some(num_id) = raw.num_id.as_deref() {
                if let Some(&numbering) = numbering_map.get(num_id) {
                    resolved.numbering = Some(numbering);
                }
            }
        }

        if style_id.eq_ignore_ascii_case("CaptionFigure") {
            explicit_caption_fig = true;
        } else if style_id.eq_ignore_ascii_case("CaptionTable") {
            explicit_caption_tbl = true;
        }

        for key in targets {
            if key == "caption.figure"
                && explicit_caption_fig
                && style_id.eq_ignore_ascii_case("Caption")
            {
                continue;
            }
            if key == "caption.table"
                && explicit_caption_tbl
                && style_id.eq_ignore_ascii_case("Caption")
            {
                continue;
            }
            role_patches.insert(key.to_string(), resolved.clone());
        }
    }

    let mut fonts = FontConfig::default();
    if let Some(v) = doc_defaults.font_ascii.as_deref() {
        fonts.ascii = v.to_string();
    }
    if let Some(v) = doc_defaults.font_east_asia.as_deref() {
        fonts.east_asia = v.to_string();
    }
    if let Some(v) = doc_defaults.size_half_pt {
        fonts.body_size_half_pt = v;
    }
    if let Some(normal) = role_patches.get("body") {
        if let Some(v) = normal.font_ascii.as_deref() {
            fonts.ascii = v.to_string();
        }
        if let Some(v) = normal.font_east_asia.as_deref() {
            fonts.east_asia = v.to_string();
        }
        if let Some(v) = normal.size_half_pt {
            fonts.body_size_half_pt = v;
        }
    }

    Ok((fonts, role_patches))
}

fn resolve_style_inheritance(
    style_id: &str,
    all_styles: &BTreeMap<String, RawStyleDef>,
    doc_defaults: &RoleStylePatch,
) -> RoleStylePatch {
    let mut chain = Vec::new();
    let mut visited = BTreeSet::new();
    let mut cur = Some(style_id);
    while let Some(id) = cur {
        if !visited.insert(id.to_string()) {
            break;
        }
        if let Some(def) = all_styles.get(id) {
            chain.push(&def.patch);
            cur = def.based_on.as_deref();
        } else {
            break;
        }
    }

    let mut merged = doc_defaults.clone();
    for patch in chain.into_iter().rev() {
        merged.merge_from(patch);
    }
    merged
}

fn map_style_to_role_keys(style_id: &str, style_name: Option<&str>) -> Vec<&'static str> {
    let id_norm = style_id.trim().to_ascii_lowercase();
    let name_norm = style_name.unwrap_or("").trim().to_ascii_lowercase();

    for candidate in [id_norm.as_str(), name_norm.as_str()] {
        let mapped = match candidate {
            "heading1" | "heading 1" => Some(vec!["heading.level1"]),
            "heading2" | "heading 2" => Some(vec!["heading.level2"]),
            "heading3" | "heading 3" => Some(vec!["heading.level3"]),
            "heading4" | "heading 4" => Some(vec!["heading.level4"]),
            "heading5" | "heading 5" => Some(vec!["heading.level5"]),
            "heading6" | "heading 6" => Some(vec!["heading.level6"]),
            "normal" => Some(vec!["body"]),
            "abstract" => Some(vec!["abstract"]),
            "highlights" => Some(vec!["highlights"]),
            "credit" => Some(vec!["credit"]),
            "acknowledgments" | "acknowledgements" => Some(vec!["acknowledgments"]),
            "biographies" => Some(vec!["biographies"]),
            "blockquote" | "block quote" | "quote" | "intensequote" | "intense quote" => {
                Some(vec!["quote"])
            }
            "captionfigure" | "caption figure" => Some(vec!["caption.figure"]),
            "captiontable" | "caption table" => Some(vec!["caption.table"]),
            "caption" => Some(vec!["caption.figure", "caption.table"]),
            "listitem" | "list item" => Some(vec!["list_item"]),
            "footnotetext" | "footnote text" => Some(vec!["footnote"]),
            "bibliography" => Some(vec!["bibliography"]),
            _ => None,
        };
        if let Some(keys) = mapped {
            return keys;
        }
    }
    Vec::new()
}

fn apply_rpr_element(e: &BytesStart<'_>, patch: &mut RoleStylePatch) {
    match e.local_name().as_ref() {
        b"rFonts" => {
            if let Some(v) = attr_local_value(e, b"ascii") {
                patch.font_ascii = Some(v);
            }
            if let Some(v) = attr_local_value(e, b"hAnsi") {
                patch.font_h_ansi = Some(v);
            }
            if let Some(v) = attr_local_value(e, b"eastAsia") {
                patch.font_east_asia = Some(v);
            }
            if let Some(v) = attr_local_value(e, b"cs") {
                patch.font_cs = Some(v);
            }
        }
        b"sz" => {
            if let Some(v) = attr_local_value(e, b"val").and_then(|s| s.parse::<u32>().ok()) {
                patch.size_half_pt = Some(v);
            }
        }
        b"szCs" => {
            if patch.size_half_pt.is_none() {
                if let Some(v) = attr_local_value(e, b"val").and_then(|s| s.parse::<u32>().ok()) {
                    patch.size_half_pt = Some(v);
                }
            }
        }
        b"b" => patch.bold = Some(parse_ooxml_bool_element(e)),
        b"i" => patch.italic = Some(parse_ooxml_bool_element(e)),
        b"smallCaps" => patch.small_caps = Some(parse_ooxml_bool_element(e)),
        b"color" => {
            if let Some(v) = attr_local_value(e, b"val") {
                if !v.eq_ignore_ascii_case("auto") {
                    if let Ok(rgb) = RgbColor::parse(&v) {
                        patch.color = Some(rgb);
                    }
                }
            }
        }
        _ => {}
    }
}

fn apply_ppr_element(e: &BytesStart<'_>, patch: &mut RoleStylePatch) {
    match e.local_name().as_ref() {
        b"jc" => {
            if let Some(v) = attr_local_value(e, b"val") {
                let align = match v.to_ascii_lowercase().as_str() {
                    "left" | "start" => Some(TextAlignment::Left),
                    "center" => Some(TextAlignment::Center),
                    "right" | "end" => Some(TextAlignment::Right),
                    "both" | "justify" | "distribute" => Some(TextAlignment::Both),
                    _ => None,
                };
                if let Some(a) = align {
                    patch.alignment = Some(a);
                }
            }
        }
        b"spacing" => {
            if let Some(before) = parse_attr_i32(e, b"before") {
                patch.space_before = Some(LengthValue::from_twips(before));
            }
            if let Some(after) = parse_attr_i32(e, b"after") {
                patch.space_after = Some(LengthValue::from_twips(after));
            }
            if let Some(line) = attr_local_value(e, b"line").and_then(|s| s.parse::<u32>().ok()) {
                let rule = attr_local_value(e, b"lineRule").unwrap_or_else(|| "auto".to_string());
                patch.line_spacing = Some(match rule.to_ascii_lowercase().as_str() {
                    "exact" => LineSpacing::Exact { twips: line },
                    "atleast" => LineSpacing::AtLeast { twips: line },
                    _ => LineSpacing::Multiple { lines_240ths: line },
                });
            }
        }
        b"ind" => {
            if let Some(chars) = parse_attr_i32(e, b"firstLineChars") {
                patch.first_line_indent = Some(IndentValue::Chars(chars));
            } else if let Some(fl) = parse_attr_i32(e, b"firstLine") {
                patch.first_line_indent = Some(IndentValue::Length(LengthValue::from_twips(fl)));
            }
            if let Some(left) = parse_attr_i32(e, b"left").or_else(|| parse_attr_i32(e, b"start")) {
                patch.left_indent = Some(LengthValue::from_twips(left));
            }
            if let Some(right) = parse_attr_i32(e, b"right").or_else(|| parse_attr_i32(e, b"end")) {
                patch.right_indent = Some(LengthValue::from_twips(right));
            }
        }
        b"keepNext" => patch.keep_next = Some(parse_ooxml_bool_element(e)),
        b"widowControl" => patch.widow_control = Some(parse_ooxml_bool_element(e)),
        _ => {}
    }
}

fn parse_attr_i32(e: &BytesStart<'_>, local: &[u8]) -> Option<i32> {
    attr_local_value(e, local).and_then(|v| v.trim().parse::<i32>().ok())
}

fn derive_slug(source_name: &str) -> String {
    let stem = Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("custom-template");
    let mut out = String::new();
    let mut last_dash = false;
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if (ch == '-' || ch == '_' || ch == ' ') && !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "custom-template".to_string()
    } else {
        trimmed
    }
}

fn slug_to_display_name(slug: &str) -> String {
    slug.split('-')
        .filter(|s| !s.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
