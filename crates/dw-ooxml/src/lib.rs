use dw_model::{Block, BlockKind, Document, FontConfig, TextRun};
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

/// Compiles a semantic `Document` into complete, valid `.docx` bytes.
pub fn compile_to_docx_bytes(
    doc: &Document,
    fonts: &FontConfig,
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
            &build_styles_xml(fonts, &doc.language)?,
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
            &build_document_xml(&doc.blocks, embed_anchors)?,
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

fn build_styles_xml(fonts: &FontConfig, language: &str) -> Result<Vec<u8>, OoxmlError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut styles = BytesStart::new("w:styles");
    styles.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    writer.write_event(Event::Start(styles))?;

    // docDefaults
    writer.write_event(Event::Start(BytesStart::new("w:docDefaults")))?;
    writer.write_event(Event::Start(BytesStart::new("w:rPrDefault")))?;
    writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
    let mut rfonts = BytesStart::new("w:rFonts");
    rfonts.push_attribute(("w:ascii", fonts.ascii.as_str()));
    rfonts.push_attribute(("w:hAnsi", fonts.ascii.as_str()));
    rfonts.push_attribute(("w:eastAsia", fonts.east_asia.as_str()));
    rfonts.push_attribute(("w:cs", fonts.ascii.as_str()));
    writer.write_event(Event::Empty(rfonts))?;
    write_empty_val(&mut writer, "w:sz", &fonts.body_size_half_pt.to_string())?;
    write_empty_val(&mut writer, "w:szCs", &fonts.body_size_half_pt.to_string())?;
    let mut lang = BytesStart::new("w:lang");
    lang.push_attribute(("w:val", "en-US"));
    lang.push_attribute(("w:eastAsia", language));
    writer.write_event(Event::Empty(lang))?;
    writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;
    writer.write_event(Event::End(BytesEnd::new("w:rPrDefault")))?;

    writer.write_event(Event::Start(BytesStart::new("w:pPrDefault")))?;
    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    let mut spacing = BytesStart::new("w:spacing");
    spacing.push_attribute(("w:after", "120"));
    spacing.push_attribute(("w:line", "300"));
    spacing.push_attribute(("w:lineRule", "auto"));
    writer.write_event(Event::Empty(spacing))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;
    writer.write_event(Event::End(BytesEnd::new("w:pPrDefault")))?;
    writer.write_event(Event::End(BytesEnd::new("w:docDefaults")))?;

    // Normal style
    let mut normal = BytesStart::new("w:style");
    normal.push_attribute(("w:type", "paragraph"));
    normal.push_attribute(("w:default", "1"));
    normal.push_attribute(("w:styleId", "Normal"));
    writer.write_event(Event::Start(normal))?;
    write_empty_val(&mut writer, "w:name", "Normal")?;
    writer.write_event(Event::Empty(BytesStart::new("w:qFormat")))?;
    writer.write_event(Event::End(BytesEnd::new("w:style")))?;

    // Heading1 .. Heading6 styles with outline levels for Word Navigation Pane
    let heading_specs = [
        (1, "Heading1", "heading 1", 32, 240, 120),
        (2, "Heading2", "heading 2", 28, 200, 100),
        (3, "Heading3", "heading 3", 24, 160, 80),
        (4, "Heading4", "heading 4", 24, 120, 60),
        (5, "Heading5", "heading 5", 22, 100, 40),
        (6, "Heading6", "heading 6", 20, 80, 40),
    ];
    for (lvl, style_id, name, size_half_pt, before, after) in heading_specs {
        let mut style = BytesStart::new("w:style");
        style.push_attribute(("w:type", "paragraph"));
        style.push_attribute(("w:styleId", style_id));
        writer.write_event(Event::Start(style))?;
        write_empty_val(&mut writer, "w:name", name)?;
        write_empty_val(&mut writer, "w:basedOn", "Normal")?;
        write_empty_val(&mut writer, "w:next", "Normal")?;
        writer.write_event(Event::Empty(BytesStart::new("w:qFormat")))?;

        writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
        writer.write_event(Event::Empty(BytesStart::new("w:keepNext")))?;
        let mut sp = BytesStart::new("w:spacing");
        sp.push_attribute(("w:before", before.to_string().as_str()));
        sp.push_attribute(("w:after", after.to_string().as_str()));
        writer.write_event(Event::Empty(sp))?;
        write_empty_val(&mut writer, "w:outlineLvl", &(lvl - 1).to_string())?;
        writer.write_event(Event::End(BytesEnd::new("w:pPr")))?;

        writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
        writer.write_event(Event::Empty(BytesStart::new("w:b")))?;
        write_empty_val(&mut writer, "w:sz", &size_half_pt.to_string())?;
        write_empty_val(&mut writer, "w:szCs", &size_half_pt.to_string())?;
        writer.write_event(Event::End(BytesEnd::new("w:rPr")))?;

        writer.write_event(Event::End(BytesEnd::new("w:style")))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:styles")))?;
    Ok(writer.into_inner().into_inner())
}

fn build_document_xml(blocks: &[Block], embed_anchors: bool) -> Result<Vec<u8>, OoxmlError> {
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
        write_block(&mut writer, block, embed_anchors, &mut next_bookmark_id)?;
    }

    // Standard A4 section with 1 inch (1440 twips) margins
    writer.write_event(Event::Start(BytesStart::new("w:sectPr")))?;
    let mut pg_sz = BytesStart::new("w:pgSz");
    pg_sz.push_attribute(("w:w", "11906"));
    pg_sz.push_attribute(("w:h", "16838"));
    writer.write_event(Event::Empty(pg_sz))?;
    let mut pg_mar = BytesStart::new("w:pgMar");
    pg_mar.push_attribute(("w:top", "1440"));
    pg_mar.push_attribute(("w:right", "1440"));
    pg_mar.push_attribute(("w:bottom", "1440"));
    pg_mar.push_attribute(("w:left", "1440"));
    pg_mar.push_attribute(("w:header", "851"));
    pg_mar.push_attribute(("w:footer", "992"));
    pg_mar.push_attribute(("w:gutter", "0"));
    writer.write_event(Event::Empty(pg_mar))?;
    writer.write_event(Event::End(BytesEnd::new("w:sectPr")))?;

    writer.write_event(Event::End(BytesEnd::new("w:body")))?;
    writer.write_event(Event::End(BytesEnd::new("w:document")))?;
    Ok(writer.into_inner().into_inner())
}

fn write_block(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    block: &Block,
    embed_anchors: bool,
    next_bookmark_id: &mut usize,
) -> Result<(), OoxmlError> {
    let mut p = BytesStart::new("w:p");
    if embed_anchors {
        p.push_attribute(("w14:paraId", block.para_id.as_str()));
        p.push_attribute(("w14:textId", "77777777"));
    }
    writer.write_event(Event::Start(p))?;

    writer.write_event(Event::Start(BytesStart::new("w:pPr")))?;
    write_empty_val(writer, "w:pStyle", block.role.style_id())?;
    if matches!(block.kind, BlockKind::Paragraph) {
        write_empty_val(writer, "w:jc", "both")?;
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
        write_run(writer, run)?;
    }

    if let Some((id, _)) = bookmark_id {
        let mut bm_end = BytesStart::new("w:bookmarkEnd");
        bm_end.push_attribute(("w:id", id.to_string().as_str()));
        writer.write_event(Event::Empty(bm_end))?;
    }

    writer.write_event(Event::End(BytesEnd::new("w:p")))?;
    Ok(())
}

fn write_run(writer: &mut Writer<Cursor<Vec<u8>>>, run: &TextRun) -> Result<(), OoxmlError> {
    let segments: Vec<&str> = run.text.split('\n').collect();
    for (idx, seg) in segments.iter().enumerate() {
        writer.write_event(Event::Start(BytesStart::new("w:r")))?;

        let has_props = run.style.bold
            || run.style.italic
            || run.style.code
            || run.style.superscript
            || run.style.subscript;
        if has_props {
            writer.write_event(Event::Start(BytesStart::new("w:rPr")))?;
            if run.style.code {
                let mut rfonts = BytesStart::new("w:rFonts");
                rfonts.push_attribute(("w:ascii", "Consolas"));
                rfonts.push_attribute(("w:hAnsi", "Consolas"));
                rfonts.push_attribute(("w:eastAsia", "Consolas"));
                rfonts.push_attribute(("w:cs", "Consolas"));
                writer.write_event(Event::Empty(rfonts))?;
                let mut shd = BytesStart::new("w:shd");
                shd.push_attribute(("w:val", "clear"));
                shd.push_attribute(("w:color", "auto"));
                shd.push_attribute(("w:fill", "F2F2F2"));
                writer.write_event(Event::Empty(shd))?;
            }
            if run.style.bold {
                writer.write_event(Event::Empty(BytesStart::new("w:b")))?;
            }
            if run.style.italic {
                writer.write_event(Event::Empty(BytesStart::new("w:i")))?;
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

fn sanitize_bookmark_name(label: &str) -> String {
    let mut name = String::from("dw_");
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch);
        } else {
            name.push('_');
        }
    }
    name.truncate(40);
    name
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
    use dw_model::{deterministic_para_id, InlineNode, RunStyle, SemanticRole, SourceSpan};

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
                    id: "blk-0002".to_string(),
                    para_id: deterministic_para_id("01.md", 1),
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
                    span: SourceSpan::new("01.md", 3, 1),
                },
            ],
            ..Document::default()
        }
    }

    #[test]
    fn compiles_valid_docx_with_anchors_and_bookmarks() {
        let doc = sample_doc();
        let bytes = compile_to_docx_bytes(&doc, &FontConfig::default(), true).expect("compile");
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
        assert!(doc_xml.contains("DocxWright"));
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
        let bytes = compile_to_docx_bytes(&sample_doc(), &FontConfig::default(), true).unwrap();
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
