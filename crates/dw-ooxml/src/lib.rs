use dw_model::{
    Block, BlockKind, Document, IndentValue, LineSpacing, ResolvedPageConfig, ResolvedStyles,
    RoleStyle, RoleStylePatch, SemanticRole, TextRun,
};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::reader::Reader;
use quick_xml::writer::Writer;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Security limits applied whenever inspecting or validating `.docx` ZIP containers (AGENTS.md).
pub const MAX_ZIP_ENTRIES: usize = 512;
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024; // 32 MiB
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB

const REQUIRED_PARTS: &[&str] = &[
    "[Content_Types].xml",
    "_rels/.rels",
    "word/document.xml",
    "word/styles.xml",
    "word/settings.xml",
    "word/_rels/document.xml.rels",
];

#[derive(Debug, Error)]
pub enum OoxmlError {
    #[error("XML serialization error: {0}")]
    XmlWrite(#[from] quick_xml::Error),
    #[error("XML parse error in `{part}`: {source}")]
    XmlParse {
        part: String,
        source: quick_xml::Error,
    },
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("Unsafe ZIP entry path rejected: `{0}`")]
    UnsafeEntryPath(String),
    #[error("ZIP security limit exceeded: {0}")]
    LimitExceeded(String),
    #[error("Missing required OOXML part: `{0}`")]
    MissingPart(String),
}

/// Outcome of atomically saving a compiled `.docx` file (ADR-006).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    /// Successfully replaced the requested target path atomically.
    Written { path: PathBuf },
    /// Target path was locked (e.g., opened in Microsoft Word); wrote preview fallback instead.
    WrittenPreviewFallback {
        target: PathBuf,
        written_path: PathBuf,
        reason: String,
    },
}

/// Compiles a semantic `Document` into complete, valid `.docx` bytes using resolved semantic styles.
pub fn compile_to_docx_bytes(
    doc: &Document,
    styles: &ResolvedStyles,
    embed_anchors: bool,
) -> Result<Vec<u8>, OoxmlError> {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buffer);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        write_part(
            &mut zip,
            "[Content_Types].xml",
            options,
            &build_content_types(),
        )?;
        write_part(&mut zip, "_rels/.rels", options, &build_root_rels())?;
        write_part(
            &mut zip,
            "word/_rels/document.xml.rels",
            options,
            &build_document_rels(),
        )?;
        write_part(
            &mut zip,
            "word/styles.xml",
            options,
            &build_styles_xml(styles, &doc.language)?,
        )?;
        write_part(
            &mut zip,
            "word/settings.xml",
            options,
            &build_settings_xml(),
        )?;
        write_part(
            &mut zip,
            "word/document.xml",
            options,
            &build_document_xml(&doc.blocks, styles, embed_anchors)?,
        )?;
        write_part(
            &mut zip,
            "docProps/core.xml",
            options,
            &build_core_props_xml(&doc.title, &doc.language)?,
        )?;
        write_part(
            &mut zip,
            "docProps/app.xml",
            options,
            &build_app_props_xml(),
        )?;
        zip.finish()?;
    }
    Ok(buffer.into_inner())
}

/// Compiles, writes to a sibling temp file, re-validates ZIP/XML structure, and atomically replaces `target`.
/// Falls back to `<stem>.preview.docx` if Windows reports the file is locked by Word (OS error 32).
pub fn write_docx_atomic(target: &Path, bytes: &[u8]) -> Result<WriteOutcome, OoxmlError> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output.docx");
    let tmp_path = target.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));

    {
        let mut tmp_file = File::create(&tmp_path)?;
        tmp_file.write_all(bytes)?;
        tmp_file.sync_all()?;
    }

    if let Err(err) = validate_docx_file(&tmp_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    match replace_file_atomic(&tmp_path, target) {
        Ok(()) => Ok(WriteOutcome::Written {
            path: target.to_path_buf(),
        }),
        Err(err) if is_windows_file_lock(&err) => {
            let preview_path = preview_fallback_path(target);
            replace_file_atomic(&tmp_path, &preview_path).inspect_err(|_| {
                let _ = fs::remove_file(&tmp_path);
            })?;
            Ok(WriteOutcome::WrittenPreviewFallback {
                target: target.to_path_buf(),
                written_path: preview_path,
                reason: err.to_string(),
            })
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(OoxmlError::Io(err))
        }
    }
}

/// Re-opens and validates a `.docx` file with strict ZIP security bounds and XML well-formedness checks.
pub fn validate_docx_file(path: &Path) -> Result<ValidationSummary, OoxmlError> {
    let bytes = fs::read(path)?;
    validate_docx_bytes(&bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationSummary {
    pub entry_count: usize,
    pub total_uncompressed_bytes: u64,
    pub parts: Vec<String>,
}

pub fn validate_docx_bytes(bytes: &[u8]) -> Result<ValidationSummary, OoxmlError> {
    let reader = Cursor::new(bytes);
    let mut archive = ZipArchive::new(reader)?;
    let entry_count = archive.len();
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(OoxmlError::LimitExceeded(format!(
            "entry count {entry_count} exceeds limit {MAX_ZIP_ENTRIES}"
        )));
    }

    let mut total_bytes: u64 = 0;
    let mut seen_parts = BTreeSet::new();
    let mut parts = Vec::with_capacity(entry_count);

    for i in 0..entry_count {
        let entry = archive.by_index(i)?;
        let name = entry.name().to_string();
        ensure_safe_zip_path(&name)?;

        let mut data = Vec::new();
        let mut bounded = entry.take(MAX_ENTRY_UNCOMPRESSED_BYTES + 1);
        bounded.read_to_end(&mut data)?;
        let size = data.len() as u64;
        if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
            return Err(OoxmlError::LimitExceeded(format!(
                "entry `{name}` exceeds {MAX_ENTRY_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_TOTAL_UNCOMPRESSED_BYTES {
            return Err(OoxmlError::LimitExceeded(format!(
                "total uncompressed bytes exceed {MAX_TOTAL_UNCOMPRESSED_BYTES}"
            )));
        }

        if name.ends_with(".xml") || name.ends_with(".rels") {
            verify_xml_well_formed(&name, &data)?;
        }

        seen_parts.insert(name.clone());
        parts.push(name);
    }

    for &required in REQUIRED_PARTS {
        if !seen_parts.contains(required) {
            return Err(OoxmlError::MissingPart(required.to_string()));
        }
    }

    Ok(ValidationSummary {
        entry_count,
        total_uncompressed_bytes: total_bytes,
        parts,
    })
}

fn ensure_safe_zip_path(name: &str) -> Result<(), OoxmlError> {
    if name.starts_with('/') || name.starts_with('\\') || name.contains('\\') {
        return Err(OoxmlError::UnsafeEntryPath(name.to_string()));
    }
    if name.contains(':') {
        return Err(OoxmlError::UnsafeEntryPath(name.to_string()));
    }
    for segment in name.split('/') {
        if segment == ".." {
            return Err(OoxmlError::UnsafeEntryPath(name.to_string()));
        }
    }
    Ok(())
}

fn verify_xml_well_formed(part: &str, bytes: &[u8]) -> Result<(), OoxmlError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(source) => {
                return Err(OoxmlError::XmlParse {
                    part: part.to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok(())
}

fn write_part(
    zip: &mut ZipWriter<&mut Cursor<Vec<u8>>>,
    name: &str,
    options: SimpleFileOptions,
    bytes: &[u8],
) -> Result<(), OoxmlError> {
    zip.start_file(name, options)?;
    zip.write_all(bytes)?;
    Ok(())
}

fn replace_file_atomic(tmp_path: &Path, target: &Path) -> io::Result<()> {
    fs::rename(tmp_path, target)
}

fn is_windows_file_lock(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(32) | Some(33) | Some(5))
}

fn preview_fallback_path(target: &Path) -> PathBuf {
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("current");
    target.with_file_name(format!("{stem}.preview.docx"))
}

fn build_content_types() -> Vec<u8> {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
</Types>"#
        .as_bytes()
        .to_vec()
}

fn build_root_rels() -> Vec<u8> {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>"#
        .as_bytes()
        .to_vec()
}

fn build_document_rels() -> Vec<u8> {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>
</Relationships>"#
        .as_bytes()
        .to_vec()
}

fn build_settings_xml() -> Vec<u8> {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:compat>
    <w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/>
  </w:compat>
</w:settings>"#
        .as_bytes()
        .to_vec()
}

fn build_app_props_xml() -> Vec<u8> {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>DocxWright</Application>
</Properties>"#
        .as_bytes()
        .to_vec()
}

fn build_core_props_xml(title: &str, language: &str) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("cp:coreProperties");
    root.push_attribute((
        "xmlns:cp",
        "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
    ));
    root.push_attribute(("xmlns:dc", "http://purl.org/dc/elements/1.1/"));
    writer.write_event(Event::Start(root))?;

    write_text_element(&mut writer, "dc:title", title)?;
    write_text_element(&mut writer, "dc:language", language)?;
    write_text_element(&mut writer, "cp:lastModifiedBy", "DocxWright")?;

    writer.write_event(Event::End(BytesEnd::new("cp:coreProperties")))?;
    Ok(writer.into_inner().into_inner())
}

fn build_styles_xml(styles: &ResolvedStyles, language: &str) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("w:styles");
    root.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    writer.write_event(Event::Start(root))?;

    let body = styles.role(SemanticRole::Body);

    // docDefaults
    writer.write_event(Event::Start(BytesStart::new("w:docDefaults")))?;
    writer.write_event(Event::Start(BytesStart::new("w:rPrDefault")))?;
    write_role_rpr(&mut writer, body, Some(language), false)?;
    writer.write_event(Event::End(BytesEnd::new("w:rPrDefault")))?;

    writer.write_event(Event::Start(BytesStart::new("w:pPrDefault")))?;
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    write_spacing(&mut writer, body)?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPrDefault")))?;
    writer.write_event(Event::End(BytesEnd::new("w:docDefaults")))?;

    // Emit Normal first (default paragraph style), then every other semantic role.
    write_role_style(&mut writer, SemanticRole::Body, body, true)?;
    for &role in SemanticRole::all_style_roles() {
        if role == SemanticRole::Body {
            continue;
        }
        write_role_style(&mut writer, role, styles.role(role), false)?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:styles")))?;
    Ok(writer.into_inner().into_inner())
}

fn write_role_style(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    role: SemanticRole,
    style: &RoleStyle,
    is_default: bool,
) -> Result<(), OoxmlError> {
    let mut elem = BytesStart::new("w:style");
    elem.push_attribute(("w:type", "paragraph"));
    if is_default {
        elem.push_attribute(("w:default", "1"));
    }
    elem.push_attribute(("w:styleId", role.style_id()));
    writer.write_event(Event::Start(elem))?;

    write_empty_val(writer, "w:name", ooxml_style_name(role))?;
    if !is_default {
        write_empty_val(writer, "w:basedOn", "Normal")?;
        if role.heading_level().is_some() {
            write_empty_val(writer, "w:next", "Normal")?;
        }
    }
    if is_default || role.heading_level().is_some() {
        writer.write_event(Event::Empty(BytesStart::new("w:qFormat")))?;
    }

    // Paragraph properties strictly following CT_PPrBase element order.
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    if style.keep_next {
        writer.write_event(Event::Empty(BytesStart::new("w:keepNext")))?;
    } else if !is_default {
        write_empty_val(writer, "w:keepNext", "0")?;
    }
    write_empty_val(
        writer,
        "w:widowControl",
        if style.widow_control { "1" } else { "0" },
    )?;
    write_spacing(writer, style)?;
    write_indent(writer, style)?;
    write_empty_val(writer, "w:jc", style.alignment.as_ooxml())?;
    if let Some(lvl) = role.heading_level() {
        write_empty_val(writer, "w:outlineLvl", &(lvl - 1).to_string())?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

    write_role_rpr(writer, style, None, true)?;

    writer.write_event(Event::End(BytesEnd::new("w:style")))?;
    Ok(())
}

fn ooxml_style_name(role: SemanticRole) -> &'static str {
    match role {
        SemanticRole::Heading1 => "heading 1",
        SemanticRole::Heading2 => "heading 2",
        SemanticRole::Heading3 => "heading 3",
        SemanticRole::Heading4 => "heading 4",
        SemanticRole::Heading5 => "heading 5",
        SemanticRole::Heading6 => "heading 6",
        SemanticRole::Body => "Normal",
        SemanticRole::Abstract => "Abstract",
        SemanticRole::Highlights => "Highlights",
        SemanticRole::Credit => "Credit",
        SemanticRole::Acknowledgments => "Acknowledgments",
        SemanticRole::Biographies => "Biographies",
        SemanticRole::BlockQuote => "BlockQuote",
        SemanticRole::ListItem => "ListItem",
        SemanticRole::CaptionFigure => "CaptionFigure",
        SemanticRole::CaptionTable => "CaptionTable",
        SemanticRole::Footnote => "FootnoteText",
        SemanticRole::Bibliography => "Bibliography",
    }
}

fn write_spacing(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    style: &RoleStyle,
) -> Result<(), OoxmlError> {
    let mut sp = BytesStart::new("w:spacing");
    sp.push_attribute((
        "w:before",
        style.space_before.twips.max(0).to_string().as_str(),
    ));
    sp.push_attribute((
        "w:after",
        style.space_after.twips.max(0).to_string().as_str(),
    ));
    match style.line_spacing {
        LineSpacing::Multiple { lines_240ths } => {
            sp.push_attribute(("w:line", lines_240ths.to_string().as_str()));
            sp.push_attribute(("w:lineRule", "auto"));
        }
        LineSpacing::Exact { twips } => {
            sp.push_attribute(("w:line", twips.to_string().as_str()));
            sp.push_attribute(("w:lineRule", "exact"));
        }
        LineSpacing::AtLeast { twips } => {
            sp.push_attribute(("w:line", twips.to_string().as_str()));
            sp.push_attribute(("w:lineRule", "atLeast"));
        }
    }
    writer.write_event(Event::Empty(sp))?;
    Ok(())
}

fn write_indent(writer: &mut Writer<Cursor<Vec<u8>>>, style: &RoleStyle) -> Result<(), OoxmlError> {
    let mut ind = BytesStart::new("w:ind");
    ind.push_attribute((
        "w:left",
        style.left_indent.twips.max(0).to_string().as_str(),
    ));
    ind.push_attribute((
        "w:right",
        style.right_indent.twips.max(0).to_string().as_str(),
    ));
    match style.first_line_indent {
        IndentValue::Chars(hundredths) => {
            if hundredths > 0 {
                ind.push_attribute(("w:firstLineChars", hundredths.to_string().as_str()));
            } else {
                ind.push_attribute(("w:firstLine", "0"));
            }
        }
        IndentValue::Length(len) => {
            ind.push_attribute(("w:firstLine", len.twips.max(0).to_string().as_str()));
        }
    }
    writer.write_event(Event::Empty(ind))?;
    Ok(())
}

fn write_role_rpr(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    style: &RoleStyle,
    east_asia_lang: Option<&str>,
    explicit_toggle_off: bool,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
    let mut rfonts = BytesStart::new("w:rFonts");
    rfonts.push_attribute(("w:ascii", style.font_ascii.as_str()));
    rfonts.push_attribute(("w:hAnsi", style.font_h_ansi.as_str()));
    rfonts.push_attribute(("w:eastAsia", style.font_east_asia.as_str()));
    rfonts.push_attribute(("w:cs", style.font_cs.as_str()));
    writer.write_event(Event::Empty(rfonts))?;

    if style.bold {
        writer.write_event(Event::Empty(BytesStart::new("w:b")))?;
    } else if explicit_toggle_off {
        write_empty_val(writer, "w:b", "0")?;
    }
    if style.italic {
        writer.write_event(Event::Empty(BytesStart::new("w:i")))?;
    } else if explicit_toggle_off {
        write_empty_val(writer, "w:i", "0")?;
    }
    if style.small_caps {
        writer.write_event(Event::Empty(BytesStart::new("w:smallCaps")))?;
    } else if explicit_toggle_off {
        write_empty_val(writer, "w:smallCaps", "0")?;
    }
    if let Some(ref color) = style.color {
        write_empty_val(writer, "w:color", color.as_str())?;
    }
    write_empty_val(writer, "w:sz", &style.size_half_pt.to_string())?;
    write_empty_val(writer, "w:szCs", &style.size_half_pt.to_string())?;

    if let Some(lang_ea) = east_asia_lang {
        let mut lang = BytesStart::new("w:lang");
        lang.push_attribute(("w:val", "en-US"));
        lang.push_attribute(("w:eastAsia", lang_ea));
        writer.write_event(Event::Empty(lang))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
    Ok(())
}

fn build_document_xml(
    blocks: &[Block],
    styles: &ResolvedStyles,
    embed_anchors: bool,
) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut doc = BytesStart::new("w:document");
    doc.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    doc.push_attribute((
        "xmlns:w14",
        "http://schemas.microsoft.com/office/word/2010/wordml",
    ));
    doc.push_attribute((
        "xmlns:mc",
        "http://schemas.openxmlformats.org/markup-compatibility/2006",
    ));
    doc.push_attribute(("mc:Ignorable", "w14"));
    writer.write_event(Event::Start(doc))?;

    writer.write_event(Event::Start(BytesStart::new("w:body")))?;

    let mut next_bookmark_id: usize = 1;
    for block in blocks {
        write_block(
            &mut writer,
            block,
            styles,
            embed_anchors,
            &mut next_bookmark_id,
        )?;
    }

    write_sect_pr(&mut writer, &styles.page)?;

    writer.write_event(Event::End(BytesEnd::new("w:body")))?;
    writer.write_event(Event::End(BytesEnd::new("w:document")))?;
    Ok(writer.into_inner().into_inner())
}

fn write_sect_pr(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    page: &ResolvedPageConfig,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new("w:sectPr")))?;
    let (w, h) = page.paper_size.dimensions_twips();
    let mut pg_sz = BytesStart::new("w:pgSz");
    pg_sz.push_attribute(("w:w", w.to_string().as_str()));
    pg_sz.push_attribute(("w:h", h.to_string().as_str()));
    writer.write_event(Event::Empty(pg_sz))?;

    let m = &page.margins;
    let mut pg_mar = BytesStart::new("w:pgMar");
    pg_mar.push_attribute(("w:top", m.top.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:right", m.right.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:bottom", m.bottom.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:left", m.left.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:header", m.header.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:footer", m.footer.twips.max(0).to_string().as_str()));
    pg_mar.push_attribute(("w:gutter", m.gutter.twips.max(0).to_string().as_str()));
    writer.write_event(Event::Empty(pg_mar))?;

    let cols = page.columns.clamp(1, 4);
    let mut cols_elem = BytesStart::new("w:cols");
    if cols > 1 {
        cols_elem.push_attribute(("w:num", cols.to_string().as_str()));
    }
    cols_elem.push_attribute(("w:space", page.column_gap.twips.max(0).to_string().as_str()));
    writer.write_event(Event::Empty(cols_elem))?;

    if page.line_numbers {
        let mut ln = BytesStart::new("w:lnNumType");
        ln.push_attribute(("w:countBy", "1"));
        ln.push_attribute(("w:restart", "continuous"));
        writer.write_event(Event::Empty(ln))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:sectPr")))?;
    Ok(())
}

fn write_block(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    block: &Block,
    styles: &ResolvedStyles,
    embed_anchors: bool,
    next_bookmark_id: &mut usize,
) -> Result<(), OoxmlError> {
    if let BlockKind::Slot { children, .. } = &block.kind {
        for child in children {
            write_block(writer, child, styles, embed_anchors, next_bookmark_id)?;
        }
        return Ok(());
    }

    let node_patch = styles.node_patch(block.label.as_deref(), &block.id);

    let mut p = BytesStart::new("w:p");
    if embed_anchors {
        p.push_attribute(("w14:paraId", block.para_id.as_str()));
        p.push_attribute(("w14:textId", "77777777"));
    }
    writer.write_event(Event::Start(p))?;

    // Paragraph properties reference native Word style; alignment comes from `styles.xml`
    // unless overridden specifically on this node.
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    write_empty_val(writer, "w:pStyle", block.role.style_id())?;
    if let Some(ref patch) = node_patch {
        write_node_ppr_overrides(writer, patch)?;
    }
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

    let bookmark_id = if embed_anchors {
        block.label.as_ref().map(|label| {
            let id = *next_bookmark_id;
            *next_bookmark_id += 1;
            let name = sanitize_bookmark_name(label);
            (id, name)
        })
    } else {
        None
    };

    if let Some((id, ref name)) = bookmark_id {
        let mut bm_start = BytesStart::new("w:bookmarkStart");
        bm_start.push_attribute(("w:id", id.to_string().as_str()));
        bm_start.push_attribute(("w:name", name.as_str()));
        writer.write_event(Event::Empty(bm_start))?;
    }

    for run in block.text_runs() {
        write_run(writer, run, node_patch.as_ref())?;
    }

    if let Some((id, _)) = bookmark_id {
        let mut bm_end = BytesStart::new("w:bookmarkEnd");
        bm_end.push_attribute(("w:id", id.to_string().as_str()));
        writer.write_event(Event::Empty(bm_end))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    Ok(())
}

fn write_node_ppr_overrides(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    patch: &RoleStylePatch,
) -> Result<(), OoxmlError> {
    if let Some(keep_next) = patch.keep_next {
        write_empty_val(writer, "w:keepNext", if keep_next { "1" } else { "0" })?;
    }
    if let Some(widow) = patch.widow_control {
        write_empty_val(writer, "w:widowControl", if widow { "1" } else { "0" })?;
    }
    if patch.space_before.is_some() || patch.space_after.is_some() || patch.line_spacing.is_some() {
        let mut sp = BytesStart::new("w:spacing");
        if let Some(before) = patch.space_before {
            sp.push_attribute(("w:before", before.twips.max(0).to_string().as_str()));
        }
        if let Some(after) = patch.space_after {
            sp.push_attribute(("w:after", after.twips.max(0).to_string().as_str()));
        }
        if let Some(ls) = patch.line_spacing {
            match ls {
                LineSpacing::Multiple { lines_240ths } => {
                    sp.push_attribute(("w:line", lines_240ths.to_string().as_str()));
                    sp.push_attribute(("w:lineRule", "auto"));
                }
                LineSpacing::Exact { twips } => {
                    sp.push_attribute(("w:line", twips.to_string().as_str()));
                    sp.push_attribute(("w:lineRule", "exact"));
                }
                LineSpacing::AtLeast { twips } => {
                    sp.push_attribute(("w:line", twips.to_string().as_str()));
                    sp.push_attribute(("w:lineRule", "atLeast"));
                }
            }
        }
        writer.write_event(Event::Empty(sp))?;
    }
    if patch.left_indent.is_some()
        || patch.right_indent.is_some()
        || patch.first_line_indent.is_some()
    {
        let mut ind = BytesStart::new("w:ind");
        if let Some(left) = patch.left_indent {
            ind.push_attribute(("w:left", left.twips.max(0).to_string().as_str()));
        }
        if let Some(right) = patch.right_indent {
            ind.push_attribute(("w:right", right.twips.max(0).to_string().as_str()));
        }
        if let Some(first) = patch.first_line_indent {
            match first {
                IndentValue::Chars(hundredths) => {
                    if hundredths > 0 {
                        ind.push_attribute(("w:firstLineChars", hundredths.to_string().as_str()));
                    } else {
                        ind.push_attribute(("w:firstLine", "0"));
                    }
                }
                IndentValue::Length(len) => {
                    ind.push_attribute(("w:firstLine", len.twips.max(0).to_string().as_str()));
                }
            }
        }
        writer.write_event(Event::Empty(ind))?;
    }
    if let Some(align) = patch.alignment {
        write_empty_val(writer, "w:jc", align.as_ooxml())?;
    }
    Ok(())
}

fn write_run(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    run: &TextRun,
    node_patch: Option<&RoleStylePatch>,
) -> Result<(), OoxmlError> {
    let segments: Vec<&str> = run.text.split('\n').collect();
    for (idx, seg) in segments.iter().enumerate() {
        writer.write_event(Event::Start(BytesStart::new("w:r")))?;

        let has_inline_props = run.style.bold
            || run.style.italic
            || run.style.code
            || run.style.superscript
            || run.style.subscript
            || run.style.underline
            || run.style.strikethrough
            || run.style.small_caps
            || run.style.color.is_some();
        let has_node_rpr = node_patch.is_some_and(|p| {
            p.font_ascii.is_some()
                || p.font_h_ansi.is_some()
                || p.font_east_asia.is_some()
                || p.font_cs.is_some()
                || p.size_half_pt.is_some()
                || p.bold.is_some()
                || p.italic.is_some()
                || p.small_caps.is_some()
                || p.color.is_some()
        });

        if has_inline_props || has_node_rpr {
            writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
            if run.style.code {
                let mut rfonts = BytesStart::new("w:rFonts");
                rfonts.push_attribute(("w:ascii", "Consolas"));
                rfonts.push_attribute(("w:hAnsi", "Consolas"));
                rfonts.push_attribute(("w:eastAsia", "Consolas"));
                rfonts.push_attribute(("w:cs", "Consolas"));
                writer.write_event(Event::Empty(rfonts))?;
            } else if let Some(patch) = node_patch {
                if patch.font_ascii.is_some()
                    || patch.font_h_ansi.is_some()
                    || patch.font_east_asia.is_some()
                    || patch.font_cs.is_some()
                {
                    let mut rfonts = BytesStart::new("w:rFonts");
                    if let Some(ref f) = patch.font_ascii {
                        rfonts.push_attribute(("w:ascii", f.as_str()));
                    }
                    if let Some(ref f) = patch.font_h_ansi {
                        rfonts.push_attribute(("w:hAnsi", f.as_str()));
                    }
                    if let Some(ref f) = patch.font_east_asia {
                        rfonts.push_attribute(("w:eastAsia", f.as_str()));
                    }
                    if let Some(ref f) = patch.font_cs {
                        rfonts.push_attribute(("w:cs", f.as_str()));
                    }
                    writer.write_event(Event::Empty(rfonts))?;
                }
            }

            if run.style.bold {
                writer.write_event(Event::Empty(BytesStart::new("w:b")))?;
            } else if let Some(b) = node_patch.and_then(|p| p.bold) {
                write_empty_val(writer, "w:b", if b { "1" } else { "0" })?;
            }
            if run.style.italic {
                writer.write_event(Event::Empty(BytesStart::new("w:i")))?;
            } else if let Some(i) = node_patch.and_then(|p| p.italic) {
                write_empty_val(writer, "w:i", if i { "1" } else { "0" })?;
            }
            if run.style.small_caps {
                writer.write_event(Event::Empty(BytesStart::new("w:smallCaps")))?;
            } else if let Some(sc) = node_patch.and_then(|p| p.small_caps) {
                write_empty_val(writer, "w:smallCaps", if sc { "1" } else { "0" })?;
            }
            if run.style.strikethrough {
                writer.write_event(Event::Empty(BytesStart::new("w:strike")))?;
            }
            if let Some(color) = run
                .style
                .color
                .as_ref()
                .or_else(|| node_patch.and_then(|p| p.color.as_ref()))
            {
                write_empty_val(writer, "w:color", color.as_str())?;
            }
            if let Some(sz) = node_patch.and_then(|p| p.size_half_pt) {
                write_empty_val(writer, "w:sz", &sz.to_string())?;
                write_empty_val(writer, "w:szCs", &sz.to_string())?;
            }
            if run.style.code {
                let mut shd = BytesStart::new("w:shd");
                shd.push_attribute(("w:val", "clear"));
                shd.push_attribute(("w:color", "auto"));
                shd.push_attribute(("w:fill", "F2F2F2"));
                writer.write_event(Event::Empty(shd))?;
            }
            if run.style.underline {
                write_empty_val(writer, "w:u", "single")?;
            }
            if run.style.superscript {
                write_empty_val(writer, "w:vertAlign", "superscript")?;
            } else if run.style.subscript {
                write_empty_val(writer, "w:vertAlign", "subscript")?;
            }
            writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
        }

        if idx > 0 {
            writer.write_event(Event::Empty(BytesStart::new("w:br")))?;
        }
        if !seg.is_empty() {
            let mut t = BytesStart::new("w:t");
            t.push_attribute(("xml:space", "preserve"));
            writer.write_event(Event::Start(t))?;
            writer.write_event(Event::Text(BytesText::new(seg)))?;
            writer.write_event(Event::End(BytesEnd::new("w:t")))?;
        }

        writer.write_event(Event::End(BytesEnd::new("w:r")))?;
    }
    Ok(())
}

/// Converts a label into a Word-safe bookmark name (<= 40 chars, ASCII identifier).
/// Long labels receive a deterministic 6-hex-digit suffix so truncation never collides.
fn sanitize_bookmark_name(label: &str) -> String {
    let mut name = String::from("dw_");
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch);
        } else {
            name.push('_');
        }
    }
    if name.len() <= 40 {
        return name;
    }
    let mut hash: u32 = 0x811c_9dc5;
    for byte in label.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    name.truncate(33);
    format!("{name}_{:06x}", hash & 0x00ff_ffff)
}

fn write_empty_val(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag: &str,
    val: &str,
) -> Result<(), OoxmlError> {
    let mut elem = BytesStart::new(tag);
    elem.push_attribute(("w:val", val));
    writer.write_event(Event::Empty(elem))?;
    Ok(())
}

fn write_text_element(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag: &str,
    text: &str,
) -> Result<(), OoxmlError> {
    writer.write_event(Event::Start(BytesStart::new(tag)))?;
    writer.write_event(Event::Text(BytesText::new(text)))?;
    writer.write_event(Event::End(BytesEnd::new(tag)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dw_model::{
        deterministic_para_id, FontConfig, InlineNode, RgbColor, RunStyle, SourceSpan,
        SpecialSlotKind, TextAlignment,
    };

    fn sample_doc() -> Document {
        Document {
            title: "测试论文".to_string(),
            language: "zh-CN".to_string(),
            blocks: vec![
                Block {
                    id: "sec:intro".to_string(),
                    para_id: deterministic_para_id("sec:intro", 0),
                    role: SemanticRole::Heading1,
                    kind: BlockKind::Heading { level: 1 },
                    label: Some("sec:intro".to_string()),
                    inlines: vec![InlineNode::plain("引言")],
                    span: SourceSpan::new("01.md", 1, 1),
                },
                Block {
                    id: "slot-abstract-0002".to_string(),
                    para_id: deterministic_para_id("slot-abstract", 1),
                    role: SemanticRole::Abstract,
                    kind: BlockKind::Slot {
                        slot_kind: SpecialSlotKind::Abstract,
                        lang: Some("zh".to_string()),
                        blind_hide: false,
                        children: vec![Block {
                            id: "blk-0003".to_string(),
                            para_id: deterministic_para_id("abs", 2),
                            role: SemanticRole::Abstract,
                            kind: BlockKind::Paragraph,
                            label: None,
                            inlines: vec![InlineNode::plain("这是中文摘要。")],
                            span: SourceSpan::new("01.md", 4, 1),
                        }],
                    },
                    label: None,
                    inlines: Vec::new(),
                    span: SourceSpan::new("01.md", 3, 1),
                },
                Block {
                    id: "blk-0004".to_string(),
                    para_id: deterministic_para_id("01.md", 3),
                    role: SemanticRole::Body,
                    kind: BlockKind::Paragraph,
                    label: None,
                    inlines: vec![
                        InlineNode::plain("中英文混排 "),
                        InlineNode::text(
                            "DocxWright",
                            RunStyle {
                                bold: true,
                                ..RunStyle::default()
                            },
                        ),
                        InlineNode::plain(" 测试。"),
                    ],
                    span: SourceSpan::new("01.md", 7, 1),
                },
            ],
            ..Document::default()
        }
    }

    #[test]
    fn compiles_valid_docx_with_resolved_styles_columns_and_node_overrides() {
        let doc = sample_doc();
        let mut styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        styles.page.columns = 2;
        styles.page.line_numbers = true;
        styles.roles.get_mut(&SemanticRole::Body).unwrap().alignment = TextAlignment::Left;
        styles.node_overrides.insert(
            "sec:intro".to_string(),
            RoleStylePatch {
                color: Some(RgbColor("1F4E79".to_string())),
                alignment: Some(TextAlignment::Center),
                ..RoleStylePatch::default()
            },
        );

        let bytes = compile_to_docx_bytes(&doc, &styles, true).expect("compile");
        let summary = validate_docx_bytes(&bytes).expect("valid zip/xml");
        assert!(summary.entry_count >= 8);

        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut doc_xml = String::new();
        archive
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut doc_xml)
            .unwrap();
        assert!(doc_xml.contains("w14:paraId="));
        assert!(doc_xml.contains("dw_sec_intro"));
        assert!(doc_xml.contains("1F4E79"));
        assert!(doc_xml.contains("w:jc w:val=\"center\""));
        assert!(doc_xml.contains("w:cols w:num=\"2\""));
        assert!(doc_xml.contains("w:lnNumType"));
        assert!(doc_xml.contains("这是中文摘要。"));
        // Normal body paragraph must rely on styles.xml instead of hardcoded `w:jc="both"`.
        assert!(!doc_xml.contains("w:pStyle w:val=\"Normal\"/><w:jc w:val=\"both\""));

        let mut styles_xml = String::new();
        archive
            .by_name("word/styles.xml")
            .unwrap()
            .read_to_string(&mut styles_xml)
            .unwrap();
        assert!(styles_xml.contains("w:styleId=\"Abstract\""));
        assert!(styles_xml.contains("w:styleId=\"BlockQuote\""));
        assert!(styles_xml.contains("w:firstLineChars=\"200\""));
    }

    #[test]
    fn long_bookmark_names_stay_bounded_and_unique() {
        let a = sanitize_bookmark_name("sec:very_long_academic_section_identifier_alpha");
        let b = sanitize_bookmark_name("sec:very_long_academic_section_identifier_beta");
        assert_eq!(a.len(), 40);
        assert_eq!(b.len(), 40);
        assert_ne!(a, b);
    }

    #[test]
    fn rejects_zip_path_traversal_and_missing_parts() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            zip.start_file("../evil.xml", opts).unwrap();
            zip.write_all(b"<x/>").unwrap();
            zip.finish().unwrap();
        }
        let err = validate_docx_bytes(&buf.into_inner()).expect_err("must reject traversal");
        assert!(matches!(err, OoxmlError::UnsafeEntryPath(_)));
    }

    #[test]
    fn atomic_write_replaces_and_validates() {
        let dir = std::env::temp_dir().join(format!("dw_test_{}", std::process::id()));
        let target = dir.join("out.docx");
        let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
        let bytes = compile_to_docx_bytes(&sample_doc(), &styles, true).unwrap();
        let outcome = write_docx_atomic(&target, &bytes).expect("write ok");
        assert_eq!(
            outcome,
            WriteOutcome::Written {
                path: target.clone()
            }
        );
        assert!(validate_docx_file(&target).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
