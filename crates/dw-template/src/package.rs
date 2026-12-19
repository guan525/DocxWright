use crate::inspect::{
    detect_external_citation_fields, external_citation_diagnostics, inspect_docx_bytes,
};
use crate::merge::detect_template_conflicts;
use crate::zip_util::{
    ensure_safe_subpath, validate_package_closure, verify_xml_well_formed, write_file_atomic,
    DocxArchive,
};
use crate::TemplateError;
use dw_model::{Diagnostic, ExternalCitationField, TemplateManifest, TemplatePackage};
use quick_xml::events::{BytesEnd, BytesStart, Event};
use quick_xml::reader::Reader;
use quick_xml::writer::Writer;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

/// Output of extracting or reusing a `shell.docx` template container.
#[derive(Debug, Clone)]
pub struct ShellReuseResult {
    pub bytes: Vec<u8>,
    pub external_citation_fields: Vec<ExternalCitationField>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Loads a portable template package from `templates/<slug>/` (`template.toml`, optional
/// `shell.docx`, optional `checklist.md`).
pub fn load_template_package(root_dir: &Path) -> Result<TemplatePackage, TemplateError> {
    let manifest_path = ensure_safe_subpath(root_dir, "template.toml")?;
    let raw_toml = fs::read_to_string(&manifest_path)?;
    let manifest: TemplateManifest = toml::from_str(dw_model::strip_utf8_bom(&raw_toml))?;
    validate_manifest(&manifest)?;

    let shell_rel = manifest.shell_path.as_deref().unwrap_or("shell.docx");
    let shell_path = ensure_safe_subpath(root_dir, shell_rel)?;

    let mut has_shell_docx = false;
    let mut conflicts = Vec::new();
    let mut external_citation_fields = Vec::new();

    if shell_path.is_file() {
        let shell_bytes = fs::read(&shell_path)?;
        let archive = DocxArchive::from_bytes(&shell_bytes)?;
        validate_package_closure(&archive)?;
        let report = inspect_docx_bytes(shell_rel, &shell_bytes)?;
        conflicts = detect_template_conflicts(&report.draft_manifest, &manifest);
        external_citation_fields = report.detected_external_citations;
        has_shell_docx = true;
    }

    let checklist_candidate = ensure_safe_subpath(root_dir, "checklist.md")?;
    let checklist_path = checklist_candidate
        .is_file()
        .then(|| checklist_candidate.display().to_string());

    Ok(TemplatePackage {
        root_dir: root_dir.display().to_string(),
        manifest,
        has_shell_docx,
        checklist_path,
        conflicts,
        external_citation_fields,
    })
}

/// Saves a template package to `root_dir`, atomically writing `template.toml` and optional
/// validated `shell.docx` and `checklist.md`.
pub fn save_template_package(
    root_dir: &Path,
    manifest: &TemplateManifest,
    shell_docx: Option<&[u8]>,
    checklist_md: Option<&str>,
) -> Result<PathBuf, TemplateError> {
    validate_manifest(manifest)?;
    fs::create_dir_all(root_dir)?;

    let manifest_path = ensure_safe_subpath(root_dir, "template.toml")?;
    if let Some(shell_bytes) = shell_docx {
        let shell_rel = manifest.shell_path.as_deref().unwrap_or("shell.docx");
        let shell_path = ensure_safe_subpath(root_dir, shell_rel)?;
        let archive = DocxArchive::from_bytes(shell_bytes)?;
        validate_package_closure(&archive)?;
        write_file_atomic(&shell_path, shell_bytes)?;
    }

    if let Some(checklist) = checklist_md {
        let checklist_path = ensure_safe_subpath(root_dir, "checklist.md")?;
        write_file_atomic(&checklist_path, checklist.as_bytes())?;
    }

    let toml_text = toml::to_string_pretty(manifest)?;
    write_file_atomic(&manifest_path, toml_text.as_bytes())?;
    Ok(manifest_path)
}

/// Validates and extracts a clean reusable `shell.docx`, preserving cover/declaration pages,
/// native styles, themes, media, headers/footers, and OOXML closure while surfacing third-party
/// citation field warnings without stripping them (ADR-008).
pub fn extract_shell_docx(source_docx_bytes: &[u8]) -> Result<ShellReuseResult, TemplateError> {
    let archive = DocxArchive::from_bytes(source_docx_bytes)?;
    validate_package_closure(&archive)?;
    let external_citation_fields = detect_external_citation_fields(&archive)?;
    let diagnostics = external_citation_diagnostics(&external_citation_fields);
    let bytes = archive.to_docx_bytes()?;
    Ok(ShellReuseResult {
        bytes,
        external_citation_fields,
        diagnostics,
    })
}

/// Injects well-formed OOXML body fragment XML into `shell.docx`'s `word/document.xml`.
///
/// - Preserves cover/declaration pages, headers/footers, styles, media, `rels`, and
///   `[Content_Types].xml` closure.
/// - Always keeps the trailing document-level `<w:sectPr>` inside `<w:body>`.
/// - When `preserve_prefix_until_marker` is `Some(marker)`, preserves every top-level child of
///   `<w:body>` before the element containing `marker` (removing the marker element itself),
///   injects `body_inner_xml`, and appends the trailing `<w:sectPr>`.
/// - Reports any third-party citation fields detected anywhere in the shell (ADR-008).
pub fn inject_body_into_shell(
    shell_docx_bytes: &[u8],
    body_inner_xml: &str,
    preserve_prefix_until_marker: Option<&str>,
) -> Result<ShellReuseResult, TemplateError> {
    let mut archive = DocxArchive::from_bytes(shell_docx_bytes)?;
    validate_package_closure(&archive)?;

    // Capture third-party citation warnings before replacing body content so nothing is
    // silently swallowed (ADR-008).
    let external_citation_fields = detect_external_citation_fields(&archive)?;
    let diagnostics = external_citation_diagnostics(&external_citation_fields);

    validate_body_fragment(body_inner_xml)?;

    let doc_xml = archive
        .get("word/document.xml")
        .ok_or_else(|| TemplateError::MissingPart("word/document.xml".to_string()))?;

    let updated_doc_xml =
        replace_document_body(doc_xml, body_inner_xml, preserve_prefix_until_marker)?;
    verify_xml_well_formed("word/document.xml", &updated_doc_xml)?;
    archive.set_entry("word/document.xml", updated_doc_xml)?;
    validate_package_closure(&archive)?;

    let bytes = archive.to_docx_bytes()?;
    Ok(ShellReuseResult {
        bytes,
        external_citation_fields,
        diagnostics,
    })
}

fn validate_manifest(manifest: &TemplateManifest) -> Result<(), TemplateError> {
    if manifest.meta.slug.trim().is_empty() {
        return Err(TemplateError::InvalidManifest(
            "meta.slug must not be empty".to_string(),
        ));
    }
    if !manifest
        .meta
        .slug
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(TemplateError::InvalidManifest(format!(
            "meta.slug `{}` may only contain ASCII letters, digits, `-`, and `_`",
            manifest.meta.slug
        )));
    }
    if manifest.page.columns == 0 {
        return Err(TemplateError::InvalidManifest(
            "page.columns must be >= 1".to_string(),
        ));
    }
    if let Some(ref shell) = manifest.shell_path {
        let _ = ensure_safe_subpath(Path::new("."), shell)?;
    }
    Ok(())
}

fn validate_body_fragment(fragment: &str) -> Result<(), TemplateError> {
    let wrapped = format!(
        r#"<w:body xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">{fragment}</w:body>"#
    );
    verify_xml_well_formed("body_inner_xml", wrapped.as_bytes())
}

struct BodyChildBuffer {
    writer: Writer<Cursor<Vec<u8>>>,
    text: String,
    is_sect_pr: bool,
}

fn replace_document_body(
    doc_xml: &[u8],
    body_inner_xml: &str,
    preserve_prefix_until_marker: Option<&str>,
) -> Result<Vec<u8>, TemplateError> {
    let mut reader = Reader::from_reader(doc_xml);
    reader.config_mut().trim_text(false);

    let mut out_writer = Writer::new(Cursor::new(Vec::new()));
    let mut buf = Vec::new();

    let mut seen_body = false;
    let mut in_body = false;
    let mut body_depth: usize = 0;

    let mut cur_child: Option<BodyChildBuffer> = None;
    let mut prefix_children: Vec<Vec<u8>> = Vec::new();
    let mut trailing_sect_pr: Option<Vec<u8>> = None;
    let mut marker_found = preserve_prefix_until_marker.is_none();

    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|source| TemplateError::Xml {
                part: "word/document.xml".to_string(),
                source,
            })?;

        match ev {
            Event::Eof => break,
            Event::Start(e) => {
                if !in_body && e.local_name().as_ref() == b"body" {
                    seen_body = true;
                    in_body = true;
                    body_depth = 0;
                    out_writer.write_event(Event::Start(e.into_owned()))?;
                } else if in_body {
                    body_depth += 1;
                    if body_depth == 1 {
                        let is_sect_pr = e.local_name().as_ref() == b"sectPr";
                        let mut writer = Writer::new(Cursor::new(Vec::new()));
                        writer.write_event(Event::Start(e.into_owned()))?;
                        cur_child = Some(BodyChildBuffer {
                            writer,
                            text: String::new(),
                            is_sect_pr,
                        });
                    } else if let Some(ref mut child) = cur_child {
                        child.writer.write_event(Event::Start(e.into_owned()))?;
                    }
                } else {
                    out_writer.write_event(Event::Start(e.into_owned()))?;
                }
            }
            Event::Empty(e) => {
                if !in_body && e.local_name().as_ref() == b"body" {
                    seen_body = true;
                    if preserve_prefix_until_marker.is_some() {
                        return Err(TemplateError::InvalidDocumentXml(
                            "body marker requested, but <w:body/> is empty".to_string(),
                        ));
                    }
                    let start = BytesStart::from_content(
                        std::str::from_utf8(e.as_ref()).unwrap_or("w:body"),
                        e.name().as_ref().len(),
                    );
                    out_writer.write_event(Event::Start(start))?;
                    out_writer.get_mut().write_all(body_inner_xml.as_bytes())?;
                    out_writer.write_event(Event::End(BytesEnd::new("w:body")))?;
                } else if in_body {
                    if body_depth == 0 {
                        let is_sect_pr = e.local_name().as_ref() == b"sectPr";
                        let mut cw = Writer::new(Cursor::new(Vec::new()));
                        cw.write_event(Event::Empty(e.into_owned()))?;
                        let raw = cw.into_inner().into_inner();
                        if is_sect_pr {
                            trailing_sect_pr = Some(raw);
                        } else if !marker_found {
                            prefix_children.push(raw);
                        }
                    } else if let Some(ref mut child) = cur_child {
                        child.writer.write_event(Event::Empty(e.into_owned()))?;
                    }
                } else {
                    out_writer.write_event(Event::Empty(e.into_owned()))?;
                }
            }
            Event::End(e) => {
                if in_body && body_depth == 0 && e.local_name().as_ref() == b"body" {
                    if !marker_found {
                        return Err(TemplateError::InvalidDocumentXml(format!(
                            "marker `{}` not found inside <w:body>",
                            preserve_prefix_until_marker.unwrap_or_default()
                        )));
                    }
                    for prefix in prefix_children.drain(..) {
                        out_writer.get_mut().write_all(&prefix)?;
                    }
                    out_writer.get_mut().write_all(body_inner_xml.as_bytes())?;
                    if let Some(sect_pr) = trailing_sect_pr.take() {
                        out_writer.get_mut().write_all(&sect_pr)?;
                    }
                    out_writer.write_event(Event::End(e.into_owned()))?;
                    in_body = false;
                } else if in_body {
                    if let Some(ref mut child) = cur_child {
                        child.writer.write_event(Event::End(e.into_owned()))?;
                    }
                    if body_depth == 1 {
                        if let Some(child) = cur_child.take() {
                            let raw = child.writer.into_inner().into_inner();
                            if child.is_sect_pr {
                                // Only keep the latest top-level sectPr as the final section spec.
                                trailing_sect_pr = Some(raw);
                            } else if let Some(marker) = preserve_prefix_until_marker {
                                if !marker_found {
                                    if child.text.contains(marker) {
                                        marker_found = true;
                                    } else {
                                        prefix_children.push(raw);
                                    }
                                }
                            }
                        }
                    }
                    body_depth = body_depth.saturating_sub(1);
                } else {
                    out_writer.write_event(Event::End(e.into_owned()))?;
                }
            }
            Event::Text(t) => {
                if in_body {
                    if let Some(ref mut child) = cur_child {
                        if let Ok(unescaped) = t.unescape() {
                            child.text.push_str(&unescaped);
                        }
                        child.writer.write_event(Event::Text(t.into_owned()))?;
                    }
                } else {
                    out_writer.write_event(Event::Text(t.into_owned()))?;
                }
            }
            other => {
                if in_body {
                    if let Some(ref mut child) = cur_child {
                        child.writer.write_event(other.into_owned())?;
                    }
                } else {
                    out_writer.write_event(other.into_owned())?;
                }
            }
        }
        buf.clear();
    }

    if !seen_body {
        return Err(TemplateError::InvalidDocumentXml(
            "word/document.xml is missing <w:body>".to_string(),
        ));
    }

    Ok(out_writer.into_inner().into_inner())
}
