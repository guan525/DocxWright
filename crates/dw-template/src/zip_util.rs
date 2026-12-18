use crate::TemplateError;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Maximum number of ZIP entries allowed when reading or packing a `.docx` container (AGENTS.md).
pub const MAX_ZIP_ENTRIES: usize = 512;
/// Maximum uncompressed size allowed for any single ZIP entry (32 MiB).
pub const MAX_ENTRY_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum total uncompressed size allowed across all entries in a ZIP archive (128 MiB).
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

/// Required core OOXML parts for a valid WordprocessingML package.
pub const REQUIRED_CORE_PARTS: &[&str] = &[
    "[Content_Types].xml",
    "_rels/.rels",
    "word/document.xml",
    "word/styles.xml",
    "word/_rels/document.xml.rels",
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// In-memory `.docx` archive loaded under strict ZIP security limits, preserving entry order.
#[derive(Debug, Clone)]
pub struct DocxArchive {
    entries: Vec<(String, Vec<u8>)>,
    index: BTreeMap<String, usize>,
}

impl DocxArchive {
    /// Parses `.docx` bytes while enforcing entry count, entry size, total size,
    /// path-traversal guards, duplicate detection, and XML well-formedness.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, TemplateError> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))?;
        let entry_count = archive.len();
        if entry_count > MAX_ZIP_ENTRIES {
            return Err(TemplateError::LimitExceeded(format!(
                "ZIP entry count {entry_count} exceeds limit {MAX_ZIP_ENTRIES}"
            )));
        }

        let mut total_bytes: u64 = 0;
        let mut entries = Vec::with_capacity(entry_count);
        let mut index = BTreeMap::new();

        for i in 0..entry_count {
            let entry = archive.by_index(i)?;
            let name = entry.name().to_string();
            ensure_safe_zip_path(&name)?;

            if index.contains_key(&name) {
                return Err(TemplateError::DuplicateEntry(name));
            }

            let mut data = Vec::new();
            let mut bounded = entry.take(MAX_ENTRY_UNCOMPRESSED_BYTES + 1);
            bounded.read_to_end(&mut data)?;
            let size = data.len() as u64;
            if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
                return Err(TemplateError::LimitExceeded(format!(
                    "ZIP entry `{name}` exceeds {MAX_ENTRY_UNCOMPRESSED_BYTES} bytes"
                )));
            }
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > MAX_TOTAL_UNCOMPRESSED_BYTES {
                return Err(TemplateError::LimitExceeded(format!(
                    "ZIP total uncompressed size exceeds {MAX_TOTAL_UNCOMPRESSED_BYTES} bytes"
                )));
            }

            if (name.ends_with(".xml") || name.ends_with(".rels")) && !name.ends_with('/') {
                verify_xml_well_formed(&name, &data)?;
            }

            index.insert(name.clone(), entries.len());
            entries.push((name, data));
        }

        Ok(Self { entries, index })
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.index
            .get(name)
            .map(|&idx| self.entries[idx].1.as_slice())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }

    pub fn entries(&self) -> &[(String, Vec<u8>)] {
        &self.entries
    }

    pub fn set_entry(
        &mut self,
        name: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<(), TemplateError> {
        let name = name.into();
        ensure_safe_zip_path(&name)?;
        if (name.ends_with(".xml") || name.ends_with(".rels")) && !name.ends_with('/') {
            verify_xml_well_formed(&name, &bytes)?;
        }
        if let Some(&idx) = self.index.get(&name) {
            self.entries[idx].1 = bytes;
        } else {
            if self.entries.len() >= MAX_ZIP_ENTRIES {
                return Err(TemplateError::LimitExceeded(format!(
                    "adding `{name}` exceeds ZIP entry limit {MAX_ZIP_ENTRIES}"
                )));
            }
            self.index.insert(name.clone(), self.entries.len());
            self.entries.push((name, bytes));
        }
        Ok(())
    }

    /// Serializes the archive back to deflated `.docx` bytes while enforcing size limits.
    pub fn to_docx_bytes(&self) -> Result<Vec<u8>, TemplateError> {
        if self.entries.len() > MAX_ZIP_ENTRIES {
            return Err(TemplateError::LimitExceeded(format!(
                "ZIP entry count {} exceeds limit {MAX_ZIP_ENTRIES}",
                self.entries.len()
            )));
        }

        let mut total_bytes: u64 = 0;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, data) in &self.entries {
                ensure_safe_zip_path(name)?;
                if name.ends_with('/') {
                    zip.add_directory(name, options)?;
                    continue;
                }
                let size = data.len() as u64;
                if size > MAX_ENTRY_UNCOMPRESSED_BYTES {
                    return Err(TemplateError::LimitExceeded(format!(
                        "ZIP entry `{name}` exceeds {MAX_ENTRY_UNCOMPRESSED_BYTES} bytes"
                    )));
                }
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_TOTAL_UNCOMPRESSED_BYTES {
                    return Err(TemplateError::LimitExceeded(format!(
                        "ZIP total uncompressed size exceeds {MAX_TOTAL_UNCOMPRESSED_BYTES} bytes"
                    )));
                }
                zip.start_file(name, options)?;
                zip.write_all(data)?;
            }
            zip.finish()?;
        }
        Ok(cursor.into_inner())
    }
}

/// Validates that a ZIP entry or relative OOXML target path cannot escape the archive root.
pub fn ensure_safe_zip_path(name: &str) -> Result<(), TemplateError> {
    if name.is_empty()
        || name.contains('\0')
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\\')
        || name.contains(':')
    {
        return Err(TemplateError::UnsafeEntryPath(name.to_string()));
    }
    for segment in name.split('/') {
        if segment == ".." {
            return Err(TemplateError::UnsafeEntryPath(name.to_string()));
        }
    }
    Ok(())
}

/// Ensures a relative path declared inside a template manifest resolves strictly within `root`.
pub fn ensure_safe_subpath(root: &Path, rel: &str) -> Result<PathBuf, TemplateError> {
    if rel.is_empty()
        || rel.contains('\0')
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || rel.contains('\\')
        || rel.contains(':')
    {
        return Err(TemplateError::UnsafeTemplatePath(rel.to_string()));
    }
    for segment in rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(TemplateError::UnsafeTemplatePath(rel.to_string()));
        }
    }
    let candidate = root.join(rel);
    if root.exists() && candidate.exists() {
        let root_canon = fs::canonicalize(root)?;
        let cand_canon = fs::canonicalize(&candidate)?;
        if !cand_canon.starts_with(&root_canon) {
            return Err(TemplateError::UnsafeTemplatePath(format!(
                "{rel} escapes template root"
            )));
        }
    }
    Ok(candidate)
}

/// Parses an XML payload strictly to guarantee well-formedness, including unclosed tags at EOF.
pub fn verify_xml_well_formed(part: &str, bytes: &[u8]) -> Result<(), TemplateError> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut open_tags: Vec<String> = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                open_tags.push(String::from_utf8_lossy(e.name().as_ref()).into_owned());
            }
            Ok(Event::End(ref e)) => {
                let end_name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                match open_tags.pop() {
                    Some(expected) if expected == end_name => {}
                    Some(expected) => {
                        return Err(TemplateError::Xml {
                            part: part.to_string(),
                            source: quick_xml::Error::IllFormed(
                                quick_xml::errors::IllFormedError::MismatchedEndTag {
                                    expected,
                                    found: end_name,
                                },
                            ),
                        });
                    }
                    None => {
                        return Err(TemplateError::Xml {
                            part: part.to_string(),
                            source: quick_xml::Error::IllFormed(
                                quick_xml::errors::IllFormedError::UnmatchedEndTag(end_name),
                            ),
                        });
                    }
                }
            }
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: part.to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    if let Some(unclosed) = open_tags.pop() {
        return Err(TemplateError::Xml {
            part: part.to_string(),
            source: quick_xml::Error::IllFormed(quick_xml::errors::IllFormedError::MissingEndTag(
                unclosed,
            )),
        });
    }
    Ok(())
}

/// Validates required OOXML parts plus `[Content_Types].xml` and `document.xml.rels` closure.
pub fn validate_package_closure(archive: &DocxArchive) -> Result<(), TemplateError> {
    for &required in REQUIRED_CORE_PARTS {
        if !archive.contains(required) {
            return Err(TemplateError::MissingPart(required.to_string()));
        }
    }

    let ct_bytes = archive
        .get("[Content_Types].xml")
        .ok_or_else(|| TemplateError::MissingPart("[Content_Types].xml".to_string()))?;
    let (default_exts, overrides) = parse_content_types(ct_bytes)?;

    for part in archive.names() {
        if part.ends_with(".xml") || part.ends_with(".rels") || part.ends_with('/') {
            continue;
        }
        let ext = Path::new(part)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !default_exts.contains(&ext) && !overrides.contains(&format!("/{part}")) {
            return Err(TemplateError::InvalidRelationship(format!(
                "part `{part}` has no matching Default extension or Override in [Content_Types].xml"
            )));
        }
    }

    let rels_bytes = archive
        .get("word/_rels/document.xml.rels")
        .ok_or_else(|| TemplateError::MissingPart("word/_rels/document.xml.rels".to_string()))?;
    let rels = parse_relationships(rels_bytes, "word/_rels/document.xml.rels")?;
    let mut seen_rids = BTreeSet::new();
    for rel in rels {
        if !seen_rids.insert(rel.id.clone()) {
            return Err(TemplateError::InvalidRelationship(format!(
                "duplicate relationship Id `{}` in word/_rels/document.xml.rels",
                rel.id
            )));
        }
        if rel.target_mode.as_deref() == Some("External") {
            continue;
        }
        let resolved = resolve_rels_target("word", &rel.target)?;
        if !archive.contains(&resolved) {
            return Err(TemplateError::InvalidRelationship(format!(
                "relationship `{}` points to missing part `{resolved}`",
                rel.id
            )));
        }
    }

    // Also validate root `_rels/.rels` internal targets.
    let root_rels_bytes = archive
        .get("_rels/.rels")
        .ok_or_else(|| TemplateError::MissingPart("_rels/.rels".to_string()))?;
    let root_rels = parse_relationships(root_rels_bytes, "_rels/.rels")?;
    for rel in root_rels {
        if rel.target_mode.as_deref() == Some("External") {
            continue;
        }
        let resolved = resolve_rels_target("", &rel.target)?;
        if !archive.contains(&resolved) {
            return Err(TemplateError::InvalidRelationship(format!(
                "root relationship `{}` points to missing part `{resolved}`",
                rel.id
            )));
        }
    }

    Ok(())
}

/// Relationship entry parsed from an OOXML `.rels` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationshipEntry {
    pub id: String,
    pub rel_type: String,
    pub target: String,
    pub target_mode: Option<String>,
}

pub fn parse_relationships(
    bytes: &[u8],
    part_name: &str,
) -> Result<Vec<RelationshipEntry>, TemplateError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut rels = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"Relationship" {
                    let id = attr_local_value(&e, b"Id");
                    let rel_type = attr_local_value(&e, b"Type").unwrap_or_default();
                    let target = attr_local_value(&e, b"Target");
                    let target_mode = attr_local_value(&e, b"TargetMode");
                    if let (Some(id), Some(target)) = (id, target) {
                        rels.push(RelationshipEntry {
                            id,
                            rel_type,
                            target,
                            target_mode,
                        });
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
    Ok(rels)
}

/// Resolves an internal relationship target relative to `base_dir` (e.g. `"word"` or `""`).
pub fn resolve_rels_target(base_dir: &str, target: &str) -> Result<String, TemplateError> {
    if target.contains('\0') || target.contains('\\') || target.contains(':') {
        return Err(TemplateError::UnsafeEntryPath(target.to_string()));
    }
    let is_abs = target.starts_with('/');
    let trimmed = target.strip_prefix('/').unwrap_or(target);
    let mut parts: Vec<&str> = if is_abs || base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').collect()
    };
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                if parts.pop().is_none() {
                    return Err(TemplateError::UnsafeEntryPath(target.to_string()));
                }
            }
            other => parts.push(other),
        }
    }
    let resolved = parts.join("/");
    ensure_safe_zip_path(&resolved)?;
    Ok(resolved)
}

fn parse_content_types(
    bytes: &[u8],
) -> Result<(BTreeSet<String>, BTreeSet<String>), TemplateError> {
    let mut reader = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut exts = BTreeSet::new();
    let mut overrides = BTreeSet::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"Default" => {
                    if let Some(val) = attr_local_value(&e, b"Extension") {
                        exts.insert(val.to_ascii_lowercase());
                    }
                }
                b"Override" => {
                    if let Some(val) = attr_local_value(&e, b"PartName") {
                        overrides.insert(val);
                    }
                }
                _ => {}
            },
            Ok(_) => {}
            Err(source) => {
                return Err(TemplateError::Xml {
                    part: "[Content_Types].xml".to_string(),
                    source,
                });
            }
        }
        buf.clear();
    }
    Ok((exts, overrides))
}

/// Finds an attribute by its XML local name (ignoring namespace prefix).
pub fn attr_local_value(e: &BytesStart<'_>, target_local: &[u8]) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref() == target_local {
            if let Ok(val) = attr.unescape_value() {
                return Some(val.into_owned());
            }
        }
    }
    None
}

/// Parses an OOXML boolean toggle attribute (`w:val`). Absent attribute means enabled (`true`).
pub fn parse_ooxml_bool_element(e: &BytesStart<'_>) -> bool {
    match attr_local_value(e, b"val") {
        None => true,
        Some(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "none"
        ),
    }
}

/// Writes bytes to a sibling temporary file, fsyncs, and atomically replaces `target`.
pub fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), TemplateError> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file.tmp");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = target.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(TemplateError::Io(err));
    }
    Ok(())
}

/// Truncates a UTF-8 string cleanly at a char boundary up to `max_chars` characters.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}
