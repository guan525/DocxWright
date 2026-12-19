//! Hybrid anchor extraction (`w14:paraId` + bookmarks + fuzzy fingerprints),
//! comment/revision parsing, and three-way merge conflict detection (Phase 4).

pub mod align;
pub mod apply;
pub mod baseline;
pub mod extract;
pub mod merge;

pub use align::{
    align_blocks, similarity_bp, BOOKMARK_EXACT_CONFIDENCE_BP, DEFAULT_MIN_CONFIDENCE_BP,
    PARA_ID_EXACT_CONFIDENCE_BP,
};
pub use apply::{apply_safe_patches_to_project, backfill_page_and_line_hints, ApplyPatchesOutcome};
pub use baseline::{
    build_baseline, hash_content, hash_normalized_text, load_baseline, load_baseline_from_path,
    normalize_text, plain_text_preview, sanitize_bookmark_name, save_baseline,
    save_baseline_to_path, sha256_hex, BASELINE_RELATIVE_PATH, PREVIEW_MAX_CHARS,
};
pub use extract::{
    extract_docx, ExtractedDocx, ExtractedParagraph, MAX_ENTRY_UNCOMPRESSED_BYTES,
    MAX_TOTAL_UNCOMPRESSED_BYTES, MAX_ZIP_ENTRIES,
};
pub use merge::{
    apply_safe_word_edits_preview, draft_response_letter, format_patch_preview,
    sync_docx_against_source, sync_docx_against_source_with_threshold, SafeWordEditPatch,
};

use thiserror::Error;

/// Errors returned by `dw-sync` baseline I/O, ZIP/XML extraction, and merge pipelines.
#[derive(Debug, Error)]
pub enum SyncError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("XML parse error in `{part}`: {message}")]
    XmlParse { part: String, message: String },
    #[error("unsafe ZIP entry path rejected: `{0}`")]
    UnsafeEntryPath(String),
    #[error("ZIP safety limit exceeded: {0}")]
    LimitExceeded(String),
    #[error("missing required OOXML part: `{0}`")]
    MissingPart(String),
}
