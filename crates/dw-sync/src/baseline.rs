//! Baseline snapshot construction, text normalization/hashing, and atomic persistence (ADR-005).

use crate::SyncError;
use dw_model::{
    BaselineSnapshot, Block, BlockAnchorMapping, BlockKind, Document, FootnoteRestartMode,
    InlineNode, SCHEMA_VERSION,
};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Default path of the latest baseline snapshot relative to the project root.
pub const BASELINE_RELATIVE_PATH: &str = ".docxwright/baseline/latest.json";

/// Maximum Unicode scalar values stored in `BlockAnchorMapping::plain_text_preview`.
pub const PREVIEW_MAX_CHARS: usize = 120;

static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Computes lowercase hexadecimal SHA-256 digest of raw bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let slice: &[u8] = digest.as_ref();
    let mut out = String::with_capacity(slice.len() * 2);
    for byte in slice {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Normalizes text for fuzzy fingerprint matching by keeping lowercase alphanumerics
/// (including CJK ideographs) and discarding whitespace, punctuation, and symbols.
pub fn normalize_text(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Computes exact content SHA-256 hash.
pub fn hash_content(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

/// Computes SHA-256 hash of `normalize_text(text)`.
pub fn hash_normalized_text(text: &str) -> String {
    sha256_hex(normalize_text(text).as_bytes())
}

/// Collapses whitespace runs and truncates to `max_chars` Unicode characters.
pub fn plain_text_preview(text: &str, max_chars: usize) -> String {
    let mut collapsed = String::with_capacity(text.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !collapsed.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                collapsed.push(' ');
                pending_space = false;
            }
            collapsed.push(ch);
        }
    }

    if max_chars == 0 {
        return String::new();
    }
    let count = collapsed.chars().count();
    if count <= max_chars {
        return collapsed;
    }
    let keep = max_chars.saturating_sub(1);
    let mut preview: String = collapsed.chars().take(keep).collect();
    preview.push('…');
    preview
}

/// Converts a label into the Word-safe `dw_` bookmark name (`<= 40` ASCII chars).
/// Mirrors `dw_ooxml::sanitize_bookmark_name` verbatim so anchors align across crates.
pub fn sanitize_bookmark_name(label: &str) -> String {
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

/// Renders inline nodes to plain text using the same rules as `Block::plain_text`.
pub(crate) fn inlines_plain_text(inlines: &[InlineNode]) -> String {
    let mut out = String::new();
    for node in inlines {
        match node {
            InlineNode::Text(run) => out.push_str(&run.text),
            InlineNode::InlineMath(math) => {
                out.push('$');
                out.push_str(&math.latex);
                out.push('$');
            }
            InlineNode::Citation(group) => {
                out.push('[');
                let keys: Vec<String> = group.items.iter().map(|i| format!("@{}", i.key)).collect();
                out.push_str(&keys.join("; "));
                out.push(']');
            }
            InlineNode::CrossRef(r) => {
                out.push('@');
                out.push_str(&r.target_label);
            }
            InlineNode::FootnoteRef(f) => {
                out.push_str("[^");
                out.push_str(&f.id);
                out.push(']');
            }
            InlineNode::LineBreak => out.push('\n'),
        }
    }
    out
}

/// Returns the comparable plain text for a semantic block across baseline and merge checks.
pub(crate) fn block_effective_text(block: &Block) -> String {
    let direct = block.plain_text();
    if !direct.is_empty() {
        return direct;
    }
    match &block.kind {
        BlockKind::DisplayMath(math) => math.latex.trim().to_string(),
        BlockKind::Figure(figure) => figure
            .caption
            .as_deref()
            .map(inlines_plain_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| figure.alt.clone()),
        BlockKind::Table(table) => table
            .caption
            .as_deref()
            .map(inlines_plain_text)
            .unwrap_or_default(),
        _ => direct,
    }
}

/// Collects trackable semantic blocks recursively, traversing `BlockKind::Slot.children`.
/// Empty container slots and non-paragraph structural markers are skipped so they do not
/// trigger spurious missing-paragraph conflicts in Word sync.
pub(crate) fn collect_sync_blocks<'a>(blocks: &'a [Block], out: &mut Vec<&'a Block>) {
    for block in blocks {
        match &block.kind {
            BlockKind::Slot { children, .. } => {
                if !block.inlines.is_empty() {
                    out.push(block);
                }
                collect_sync_blocks(children, out);
            }
            BlockKind::FootnoteDefinitions(_)
            | BlockKind::SectionBreak(_)
            | BlockKind::TocPlaceholder { .. }
            | BlockKind::BibliographyPlaceholder { .. } => {}
            _ => out.push(block),
        }
    }
}

/// Builds a lightweight plain-text `BaselineSnapshot` linking every semantic block
/// (including nested `Slot.children`) to its `w14:paraId`, bookmark name, and hashes.
pub fn build_baseline(doc: &Document, docx_bytes: &[u8], created_at: &str) -> BaselineSnapshot {
    let mut blocks = Vec::new();
    collect_sync_blocks(&doc.blocks, &mut blocks);

    let entries = blocks
        .into_iter()
        .map(|block| {
            let text = block_effective_text(block);
            let bookmark_name = block.label.as_deref().map(sanitize_bookmark_name);
            BlockAnchorMapping {
                block_id: block.id.clone(),
                para_id: block.para_id.trim().to_ascii_uppercase(),
                bookmark_name,
                role: block.role,
                content_hash: hash_content(&text),
                normalized_text_hash: hash_normalized_text(&text),
                span: block.span.clone(),
                plain_text_preview: plain_text_preview(&text, PREVIEW_MAX_CHARS),
            }
        })
        .collect();

    BaselineSnapshot {
        schema_version: SCHEMA_VERSION.to_string(),
        created_at: created_at.to_string(),
        docx_sha256: sha256_hex(docx_bytes),
        entries,
        page_fingerprints: Vec::new(),
        footnote_restart_mode: FootnoteRestartMode::default(),
    }
}

/// Atomically persists the baseline snapshot to `<project_root>/.docxwright/baseline/latest.json`.
pub fn save_baseline(
    project_root: &Path,
    snapshot: &BaselineSnapshot,
) -> Result<PathBuf, SyncError> {
    let target = project_root.join(BASELINE_RELATIVE_PATH);
    save_baseline_to_path(&target, snapshot)?;
    Ok(target)
}

/// Loads the baseline snapshot from `<project_root>/.docxwright/baseline/latest.json`.
pub fn load_baseline(project_root: &Path) -> Result<BaselineSnapshot, SyncError> {
    load_baseline_from_path(&project_root.join(BASELINE_RELATIVE_PATH))
}

/// Atomically writes a baseline snapshot JSON file via same-directory temp file + rename.
pub fn save_baseline_to_path(path: &Path, snapshot: &BaselineSnapshot) -> Result<(), SyncError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("latest.json");
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let json = serde_json::to_vec_pretty(snapshot)?;

    {
        let mut tmp_file = File::create(&tmp_path)?;
        tmp_file.write_all(&json)?;
        tmp_file.sync_all()?;
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

/// Loads and deserializes a baseline snapshot JSON file.
pub fn load_baseline_from_path(path: &Path) -> Result<BaselineSnapshot, SyncError> {
    let bytes = fs::read(path)?;
    let snapshot: BaselineSnapshot = serde_json::from_slice(&bytes)?;
    Ok(snapshot)
}
