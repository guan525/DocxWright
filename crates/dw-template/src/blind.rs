use crate::presets::DEFAULT_STRIP_METADATA_FIELDS;
use crate::zip_util::{attr_local_value, truncate_chars, write_file_atomic, DocxArchive};
use crate::TemplateError;
use dw_model::{BlindConfig, Diagnostic, SourceSpan};
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use quick_xml::writer::Writer;
use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::path::Path;

/// Report produced when stripping sensitive metadata and scanning for residual blind-review leaks.
#[derive(Debug, Clone)]
pub struct BlindSanitizeReport {
    pub bytes: Vec<u8>,
    pub stripped_fields: Vec<String>,
    pub residual_diagnostics: Vec<Diagnostic>,
}

/// Scans `.docx` metadata (`core.xml`, `app.xml`), body, headers, footers, footnotes, endnotes,
/// and comments for forbidden blind-review keywords and author attribution markers.
pub fn scan_blind_risks(
    docx_bytes: &[u8],
    blind_config: &BlindConfig,
) -> Result<Vec<Diagnostic>, TemplateError> {
    let archive = DocxArchive::from_bytes(docx_bytes)?;
    scan_blind_risks_in_archive(&archive, blind_config)
}

/// Strips sensitive metadata fields from `docProps/core.xml` and `docProps/app.xml`, returning
/// sanitized `.docx` bytes. Use [`sanitize_docx_with_report`] to also retrieve residual diagnostics.
pub fn sanitize_docx_metadata(
    docx_bytes: &[u8],
    blind_config: &BlindConfig,
) -> Result<Vec<u8>, TemplateError> {
    let report = sanitize_docx_with_report(docx_bytes, blind_config)?;
    Ok(report.bytes)
}

/// Strips sensitive metadata fields, re-validates the rebuilt `.docx` archive, and returns both
/// sanitized bytes and any residual blind-review risk diagnostics.
pub fn sanitize_docx_with_report(
    docx_bytes: &[u8],
    blind_config: &BlindConfig,
) -> Result<BlindSanitizeReport, TemplateError> {
    let mut archive = DocxArchive::from_bytes(docx_bytes)?;
    let targets = effective_strip_targets(blind_config);
    let mut stripped_fields = Vec::new();

    for part in ["docProps/core.xml", "docProps/app.xml"] {
        let Some(original) = archive.get(part).map(|b| b.to_vec()) else {
            continue;
        };
        let (updated, mut stripped) = strip_metadata_xml(part, &original, &targets)?;
        if !stripped.is_empty() {
            archive.set_entry(part, updated)?;
            stripped_fields.append(&mut stripped);
        }
    }

    let bytes = archive.to_docx_bytes()?;
    let verified = DocxArchive::from_bytes(&bytes)?;
    let residual_diagnostics = scan_blind_risks_in_archive(&verified, blind_config)?;

    Ok(BlindSanitizeReport {
        bytes,
        stripped_fields,
        residual_diagnostics,
    })
}

/// Atomically sanitizes a `.docx` file on disk and returns the residual risk report.
pub fn sanitize_docx_file_atomic(
    target: &Path,
    blind_config: &BlindConfig,
) -> Result<BlindSanitizeReport, TemplateError> {
    let original = fs::read(target)?;
    let report = sanitize_docx_with_report(&original, blind_config)?;
    write_file_atomic(target, &report.bytes)?;
    Ok(report)
}

fn effective_strip_targets(blind_config: &BlindConfig) -> BTreeSet<String> {
    let mut targets = BTreeSet::new();
    for &default_field in DEFAULT_STRIP_METADATA_FIELDS {
        targets.insert(default_field.to_ascii_lowercase());
        if let Some((_, local)) = default_field.split_once(':') {
            targets.insert(local.to_ascii_lowercase());
        }
    }
    for custom in &blind_config.strip_metadata_fields {
        let norm = custom.trim().to_ascii_lowercase();
        if !norm.is_empty() {
            targets.insert(norm.clone());
            if let Some((_, local)) = norm.split_once(':') {
                targets.insert(local.to_string());
            }
        }
    }
    targets
}

fn strip_metadata_xml(
    part_name: &str,
    xml_bytes: &[u8],
    targets: &BTreeSet<String>,
) -> Result<(Vec<u8>, Vec<String>), TemplateError> {
    let mut reader = Reader::from_reader(xml_bytes);
    reader.config_mut().trim_text(false);
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    let mut buf = Vec::new();
    let mut stripped = Vec::new();

    let mut stripping_tag: Option<(Vec<u8>, String, usize, bool)> = None;

    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|source| TemplateError::Xml {
                part: part_name.to_string(),
                source,
            })?;

        match ev {
            Event::Eof => break,
            Event::Start(e) => {
                if let Some((_, _, ref mut depth, _)) = stripping_tag {
                    *depth += 1;
                    continue;
                }
                let qname_bytes = e.name().as_ref().to_vec();
                let qname_str = String::from_utf8_lossy(&qname_bytes).to_string();
                let local_str = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if targets.contains(&qname_str.to_ascii_lowercase())
                    || targets.contains(&local_str.to_ascii_lowercase())
                {
                    writer.write_event(Event::Empty(e.into_owned()))?;
                    stripping_tag =
                        Some((qname_bytes, format!("{part_name}:{qname_str}"), 1, false));
                } else {
                    writer.write_event(Event::Start(e.into_owned()))?;
                }
            }
            Event::End(e) => {
                if let Some((_, ref label, ref mut depth, had_content)) = stripping_tag {
                    *depth -= 1;
                    if *depth == 0 {
                        if had_content {
                            stripped.push(label.clone());
                        }
                        stripping_tag = None;
                    }
                    continue;
                }
                writer.write_event(Event::End(e.into_owned()))?;
            }
            Event::Text(ref t) => {
                if let Some((_, _, _, ref mut had_content)) = stripping_tag {
                    if let Ok(text) = t.unescape() {
                        if !text.trim().is_empty() {
                            *had_content = true;
                        }
                    }
                    continue;
                }
                writer.write_event(Event::Text(t.clone().into_owned()))?;
            }
            Event::CData(ref t) => {
                if let Some((_, _, _, ref mut had_content)) = stripping_tag {
                    let bytes: &[u8] = t.as_ref();
                    if !bytes.iter().all(|b| b.is_ascii_whitespace()) {
                        *had_content = true;
                    }
                    continue;
                }
                writer.write_event(Event::CData(t.clone().into_owned()))?;
            }
            other => {
                if stripping_tag.is_some() {
                    continue;
                }
                writer.write_event(other.into_owned())?;
            }
        }
        buf.clear();
    }

    Ok((writer.into_inner().into_inner(), stripped))
}

fn scan_blind_risks_in_archive(
    archive: &DocxArchive,
    blind_config: &BlindConfig,
) -> Result<Vec<Diagnostic>, TemplateError> {
    let mut diagnostics = Vec::new();
    let keywords: Vec<(String, String)> = blind_config
        .forbidden_keywords
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .map(|k| (k.to_string(), k.to_lowercase()))
        .collect();

    let strip_targets = effective_strip_targets(blind_config);

    for prop_part in ["docProps/core.xml", "docProps/app.xml"] {
        let Some(bytes) = archive.get(prop_part) else {
            continue;
        };
        scan_metadata_part(
            prop_part,
            bytes,
            &strip_targets,
            &keywords,
            &mut diagnostics,
        )?;
    }

    for (name, data) in archive.entries() {
        if !is_content_scan_part(name) {
            continue;
        }
        scan_word_xml_part(name, data, &keywords, &mut diagnostics)?;
    }

    Ok(diagnostics)
}

fn is_content_scan_part(name: &str) -> bool {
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

fn scan_metadata_part(
    part_name: &str,
    bytes: &[u8],
    strip_targets: &BTreeSet<String>,
    keywords: &[(String, String)],
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), TemplateError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut tag_stack: Vec<(String, String, String)> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let qname = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let local = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                tag_stack.push((qname, local, String::new()));
            }
            Ok(Event::Text(ref t)) => {
                let text = t.unescape().map_err(|source| TemplateError::Xml {
                    part: part_name.to_string(),
                    source,
                })?;
                if let Some((_, _, ref mut acc)) = tag_stack.last_mut() {
                    acc.push_str(&text);
                }
            }
            Ok(Event::CData(ref t)) => {
                let text = String::from_utf8_lossy(t.as_ref());
                if let Some((_, _, ref mut acc)) = tag_stack.last_mut() {
                    acc.push_str(&text);
                }
            }
            Ok(Event::End(_)) => {
                if let Some((qname, local, acc)) = tag_stack.pop() {
                    let trimmed = acc.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let is_sensitive_field = strip_targets.contains(&qname.to_ascii_lowercase())
                        || strip_targets.contains(&local.to_ascii_lowercase());
                    if is_sensitive_field {
                        diagnostics.push(Diagnostic::error(
                            "E4020",
                            &SourceSpan::new(part_name, 1, 1),
                            truncate_chars(trimmed, 80),
                            format!(
                                "盲审元数据残留：在 `{part_name}` 的 `{qname}` 字段仍存在非空内容"
                            ),
                            "请运行 `sanitize_docx_metadata` 或检查 `[blind].strip_metadata_fields` 配置。",
                        ));
                    }
                    let lowered = trimmed.to_lowercase();
                    for (raw_kw, lower_kw) in keywords {
                        if lowered.contains(lower_kw.as_str()) {
                            diagnostics.push(Diagnostic::error(
                                "E4020",
                                &SourceSpan::new(part_name, 1, 1),
                                truncate_chars(trimmed, 80),
                                format!(
                                    "盲审敏感词残留：在 `{part_name}` 的 `{qname}` 字段检测到禁用关键词 `{raw_kw}`"
                                ),
                                "请剥离或替换该元数据字段后再提交盲审稿件。",
                            ));
                        }
                    }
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

    Ok(())
}

fn scan_word_xml_part(
    part_name: &str,
    bytes: &[u8],
    keywords: &[(String, String)],
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), TemplateError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut in_text_node = false;
    // Stack handles nested `<w:p>` inside drawing text boxes (`w:txbxContent`).
    let mut para_stack: Vec<(Option<String>, String)> = Vec::new();
    let mut orphan_text = String::new();
    let mut reported_authors = BTreeSet::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let local = e.local_name();
                match local.as_ref() {
                    b"p" => {
                        para_stack.push((attr_local_value(e, b"paraId"), String::new()));
                    }
                    b"t" | b"delText" => in_text_node = true,
                    b"comment" | b"ins" | b"del" => {
                        if let Some(author) = attr_local_value(e, b"author") {
                            record_author_warning(
                                part_name,
                                local.as_ref(),
                                &author,
                                &mut reported_authors,
                                diagnostics,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                let local = e.local_name();
                if matches!(local.as_ref(), b"comment" | b"ins" | b"del") {
                    if let Some(author) = attr_local_value(e, b"author") {
                        record_author_warning(
                            part_name,
                            local.as_ref(),
                            &author,
                            &mut reported_authors,
                            diagnostics,
                        );
                    }
                }
            }
            Ok(Event::Text(ref t)) if in_text_node => {
                let text = t.unescape().map_err(|source| TemplateError::Xml {
                    part: part_name.to_string(),
                    source,
                })?;
                if let Some((_, ref mut acc)) = para_stack.last_mut() {
                    acc.push_str(&text);
                } else {
                    orphan_text.push_str(&text);
                }
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"t" | b"delText" => in_text_node = false,
                b"p" => {
                    if let Some((para_id, para_text)) = para_stack.pop() {
                        check_paragraph_keywords(
                            part_name,
                            para_id.as_deref(),
                            &para_text,
                            keywords,
                            diagnostics,
                        );
                    }
                }
                _ => {}
            },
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

    for (para_id, para_text) in para_stack {
        check_paragraph_keywords(
            part_name,
            para_id.as_deref(),
            &para_text,
            keywords,
            diagnostics,
        );
    }
    if !orphan_text.is_empty() {
        check_paragraph_keywords(part_name, None, &orphan_text, keywords, diagnostics);
    }

    Ok(())
}

fn record_author_warning(
    part_name: &str,
    local: &[u8],
    author: &str,
    reported_authors: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let trimmed = author.trim();
    if trimmed.is_empty() {
        return;
    }
    let elem_name = String::from_utf8_lossy(local);
    if reported_authors.insert(format!("{elem_name}:{trimmed}")) {
        diagnostics.push(Diagnostic::warning(
            "W4120",
            &SourceSpan::new(part_name, 1, 1),
            truncate_chars(trimmed, 80),
            format!(
                "盲审作者署名风险：在 `{part_name}` 的 `{elem_name}` 元素中发现 `w:author=\"{trimmed}\"`"
            ),
            "提交盲审前请清理批注并接受/拒绝所有修订记录。",
        ));
    }
}

fn check_paragraph_keywords(
    part_name: &str,
    para_id: Option<&str>,
    para_text: &str,
    keywords: &[(String, String)],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let trimmed = para_text.trim();
    if trimmed.is_empty() || keywords.is_empty() {
        return;
    }
    let lowered = trimmed.to_lowercase();
    let para_note = para_id
        .map(|id| format!("（paraId={id}）"))
        .unwrap_or_default();
    for (raw_kw, lower_kw) in keywords {
        if lowered.contains(lower_kw.as_str()) {
            diagnostics.push(Diagnostic::error(
                "E4020",
                &SourceSpan::new(part_name, 1, 1),
                truncate_chars(trimmed, 120),
                format!("盲审敏感词残留：在 `{part_name}`{para_note} 检测到禁用关键词 `{raw_kw}`"),
                "请删除或匿名化该处信息，或将对应语义区块标记为 `{blind-hide=true}`。",
            ));
        }
    }
}
