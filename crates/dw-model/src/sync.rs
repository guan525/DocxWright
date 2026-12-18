use crate::academic::{ExternalCitationField, FootnoteRestartMode};
use crate::diagnostic::{Diagnostic, SourceSpan};
use crate::document::SemanticRole;
use crate::SCHEMA_VERSION;
use serde::{Deserialize, Serialize};

/// Anchor mapping linking a semantic block to its Word `w14:paraId` and content hash (ADR-005).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockAnchorMapping {
    pub block_id: String,
    pub para_id: String,
    #[serde(default)]
    pub bookmark_name: Option<String>,
    pub role: SemanticRole,
    pub content_hash: String,
    pub normalized_text_hash: String,
    pub span: SourceSpan,
    pub plain_text_preview: String,
}

/// Lightweight plain-text baseline persisted under `.docxwright/baseline/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineSnapshot {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub created_at: String,
    pub docx_sha256: String,
    #[serde(default)]
    pub entries: Vec<BlockAnchorMapping>,
    #[serde(default)]
    pub page_fingerprints: Vec<PageFingerprint>,
    #[serde(default)]
    pub footnote_restart_mode: FootnoteRestartMode,
}

fn default_schema_version() -> String {
    SCHEMA_VERSION.to_string()
}

/// Safety and resilience options for Microsoft Word COM automation (ADR-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordComOptions {
    #[serde(default)]
    pub display_alerts: bool,
    #[serde(default)]
    pub open_and_repair: bool,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_true")]
    pub kill_orphan_on_timeout: bool,
    #[serde(default = "default_render_dpi")]
    pub dpi: u32,
}

fn default_timeout_secs() -> u64 {
    60
}

fn default_true() -> bool {
    true
}

fn default_render_dpi() -> u32 {
    150
}

impl Default for WordComOptions {
    fn default() -> Self {
        Self {
            display_alerts: false,
            open_and_repair: false,
            timeout_secs: default_timeout_secs(),
            kill_orphan_on_timeout: true,
            dpi: default_render_dpi(),
        }
    }
}

/// Content fingerprint of a single rendered page for incremental visual QA (ADR-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageFingerprint {
    pub page_number: u32,
    pub content_hash: String,
    #[serde(default)]
    pub block_ids: Vec<String>,
}

/// Inclusive 1-based page range to re-render during incremental visual QA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRange {
    pub start_page: u32,
    pub end_page: u32,
}

/// Request parameters for exporting PDF/PNG pages via `dw-winword` (ADR-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRenderRequest {
    pub docx_path: String,
    pub output_dir: String,
    /// When `true` (`--all-pages`), bypasses incremental diff and exports every page.
    #[serde(default)]
    pub all_pages: bool,
    #[serde(default)]
    pub previous_fingerprints: Vec<PageFingerprint>,
    /// Adjacent context pages included before and after each modified page range.
    #[serde(default = "default_neighbor_padding")]
    pub neighbor_padding: u32,
    #[serde(default)]
    pub com_options: WordComOptions,
}

fn default_neighbor_padding() -> u32 {
    1
}

/// Result of comparing current page fingerprints against the previous visual QA run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDiffResult {
    #[serde(default)]
    pub total_pages_before: Option<u32>,
    pub total_pages_after: u32,
    pub full_render_required: bool,
    pub reason: String,
    #[serde(default)]
    pub ranges_to_render: Vec<PageRange>,
}

/// Rendered PNG artifact metadata for a single page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageImageArtifact {
    pub page_number: u32,
    pub png_path: String,
    pub width_px: u32,
    pub height_px: u32,
    pub re_rendered: bool,
}

/// Aggregate visual QA report emitted by `dw-winword` (ADR-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualQaReport {
    #[serde(default)]
    pub pdf_path: Option<String>,
    pub diff: PageDiffResult,
    #[serde(default)]
    pub pages: Vec<PageImageArtifact>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub warnings: Vec<Diagnostic>,
}

/// Comment extracted from `word/comments.xml` (Word or WPS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordComment {
    pub comment_id: String,
    pub author: String,
    #[serde(default)]
    pub initials: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    pub text: String,
    #[serde(default)]
    pub para_id: Option<String>,
    pub anchor_text: String,
    #[serde(default)]
    pub resolved: bool,
}

/// Kind of OOXML tracked change (`<w:ins>` / `<w:del>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RevisionKind {
    Insert,
    Delete,
}

/// Tracked revision extracted from or generated into OOXML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedRevision {
    pub revision_id: String,
    pub kind: RevisionKind,
    pub author: String,
    #[serde(default)]
    pub date: Option<String>,
    pub text: String,
    #[serde(default)]
    pub para_id: Option<String>,
    #[serde(default)]
    pub block_id: Option<String>,
}

/// Strategy that produced an alignment between a Word paragraph and a source block (ADR-005).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlignmentStrategy {
    ParaIdExact,
    BookmarkExact,
    FingerprintFuzzy,
    Unmatched,
}

/// Alignment result with integer confidence in basis points (`0..=10000`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignmentMatch {
    #[serde(default)]
    pub block_id: Option<String>,
    #[serde(default)]
    pub word_para_id: Option<String>,
    pub strategy: AlignmentStrategy,
    pub confidence_bp: u16,
}

/// Explicit cause of a three-way merge conflict during `dw-sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictReason {
    BothModifiedSameBlock,
    DeletedInWordModifiedInSource,
    DeletedInSourceModifiedInWord,
    LowAlignmentConfidence,
    SplitOrMergedParagraph,
}

/// Three-way merge conflict (Base / Source / Word) reported instead of silently overwriting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflict {
    pub block_id: String,
    #[serde(default)]
    pub para_id: Option<String>,
    #[serde(default)]
    pub span: Option<SourceSpan>,
    pub reason: ConflictReason,
    pub confidence_bp: u16,
    #[serde(default)]
    pub base_text: Option<String>,
    #[serde(default)]
    pub source_text: Option<String>,
    #[serde(default)]
    pub word_text: Option<String>,
    pub suggestion: String,
}

/// Processing status of a comment-derived revision TODO item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TodoStatus {
    #[default]
    Pending,
    Applied,
    NeedsUserDecision,
    Skipped,
}

/// Actionable revision task extracted from reviewer/advisor comments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncTodoItem {
    pub id: String,
    #[serde(default)]
    pub source_comment_id: Option<String>,
    #[serde(default)]
    pub block_id: Option<String>,
    #[serde(default)]
    pub para_id: Option<String>,
    #[serde(default)]
    pub page_number: Option<u32>,
    #[serde(default)]
    pub line_number: Option<u32>,
    pub excerpt: String,
    pub instruction: String,
    #[serde(default)]
    pub status: TodoStatus,
}

/// Entry used when drafting a point-by-point Response Letter with page/line citations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseLetterEntry {
    pub item_id: String,
    pub reviewer_comment: String,
    pub author_response: String,
    #[serde(default)]
    pub page_number: Option<u32>,
    #[serde(default)]
    pub line_number: Option<u32>,
    pub revision_summary: String,
}

/// Aggregate result returned by `dw-sync`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncResult {
    #[serde(default)]
    pub auto_merged_blocks: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<MergeConflict>,
    #[serde(default)]
    pub comments: Vec<WordComment>,
    #[serde(default)]
    pub revisions: Vec<TrackedRevision>,
    #[serde(default)]
    pub external_citations: Vec<ExternalCitationField>,
    #[serde(default)]
    pub todos: Vec<SyncTodoItem>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}
