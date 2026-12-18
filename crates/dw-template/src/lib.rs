//! Template learning, `shell.docx` reuse, rule merging, external citation detection,
//! and blind-review redaction/metadata auditing (Phase 3).

pub mod blind;
pub mod inspect;
pub mod merge;
pub mod package;
pub mod presets;
pub mod zip_util;

pub use blind::{
    sanitize_docx_file_atomic, sanitize_docx_metadata, sanitize_docx_with_report, scan_blind_risks,
    BlindSanitizeReport,
};
pub use inspect::{
    detect_external_citation_fields, detect_external_citation_fields_from_bytes,
    external_citation_diagnostics, inspect_docx_bytes, inspect_docx_bytes_with_guide,
    inspect_docx_file,
};
pub use merge::{
    apply_template_to_styles, check_required_slots, detect_template_conflicts, merge_template_rules,
};
pub use package::{
    extract_shell_docx, inject_body_into_shell, load_template_package, save_template_package,
    ShellReuseResult,
};
pub use presets::{
    synthetic_elsevier_nn_manifest, synthetic_ieee_tpami_manifest, DEFAULT_STRIP_METADATA_FIELDS,
};
pub use zip_util::{
    ensure_safe_subpath, ensure_safe_zip_path, validate_package_closure, verify_xml_well_formed,
    write_file_atomic, DocxArchive, MAX_ENTRY_UNCOMPRESSED_BYTES, MAX_TOTAL_UNCOMPRESSED_BYTES,
    MAX_ZIP_ENTRIES, REQUIRED_CORE_PARTS,
};

use std::io;
use thiserror::Error;

/// Errors emitted while inspecting, merging, packaging, reusing, or redacting templates.
#[derive(Debug, Error)]
pub enum TemplateError {
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("XML parse error in `{part}`: {source}")]
    Xml {
        part: String,
        source: quick_xml::Error,
    },
    #[error("XML serialization error: {0}")]
    XmlWrite(#[from] quick_xml::Error),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("TOML parse error: {0}")]
    TomlDeserialize(#[from] toml::de::Error),
    #[error("TOML serialization error: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("Unsafe ZIP entry path rejected: `{0}`")]
    UnsafeEntryPath(String),
    #[error("Unsafe template path rejected: `{0}`")]
    UnsafeTemplatePath(String),
    #[error("ZIP security limit exceeded: {0}")]
    LimitExceeded(String),
    #[error("Missing required OOXML part: `{0}`")]
    MissingPart(String),
    #[error("Duplicate ZIP entry: `{0}`")]
    DuplicateEntry(String),
    #[error("Invalid document.xml structure: {0}")]
    InvalidDocumentXml(String),
    #[error("Invalid OOXML relationship or content-type: {0}")]
    InvalidRelationship(String),
    #[error("Invalid template manifest: {0}")]
    InvalidManifest(String),
}
