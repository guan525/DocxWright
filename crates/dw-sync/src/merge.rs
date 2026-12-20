//! Three-way merge conflict detection (Base / Source / Word), safe Word edit previews,
//! reviewer TODO generation, and Response Letter drafting.

use crate::align::{
    align_blocks_detailed, similarity_bp, AlignmentPlan, DEFAULT_MIN_CONFIDENCE_BP,
};
use crate::baseline::{block_effective_text, collect_sync_blocks, hash_content, normalize_text};
use crate::extract::{extract_docx, ExtractedDocx, ExtractedParagraph};
use crate::SyncError;
use dw_model::{
    AlignmentStrategy, BaselineSnapshot, Block, BlockKind, ConflictReason, Diagnostic, Document,
    InlineNode, MergeConflict, ResponseLetterEntry, SourceSpan, SyncResult, SyncTodoItem,
    TodoStatus, WordComment,
};
use serde::{Deserialize, Serialize};
use similar::TextDiff;
use std::collections::{BTreeMap, BTreeSet};

const CONFLICT_ERROR_CODE: &str = "E5001";
const DELETED_IN_WORD_WARNING_CODE: &str = "W5002";
const SPLIT_MERGE_IMPROVEMENT_BP: u16 = 500;
const LOW_CONFIDENCE_CANDIDATE_FLOOR_BP: u16 = 1500;

/// Suggested non-destructive patch for a block modified solely in Word/WPS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeWordEditPatch {
    pub block_id: String,
    #[serde(default)]
    pub para_id: Option<String>,
    pub span: SourceSpan,
    pub strategy: AlignmentStrategy,
    pub confidence_bp: u16,
    pub source_text: String,
    pub word_text: String,
    pub unified_diff: String,
}

struct SyncAnalysis {
    result: SyncResult,
    safe_patches: Vec<SafeWordEditPatch>,
}

/// Runs three-way merge analysis (Base / Source / Word) using `DEFAULT_MIN_CONFIDENCE_BP`.
pub fn sync_docx_against_source(
    baseline: &BaselineSnapshot,
    current_source: &Document,
    docx_bytes: &[u8],
) -> Result<SyncResult, SyncError> {
    sync_docx_against_source_with_threshold(
        baseline,
        current_source,
        docx_bytes,
        DEFAULT_MIN_CONFIDENCE_BP,
    )
}

/// Runs three-way merge analysis with an explicit fuzzy alignment threshold (`0..=10000`).
pub fn sync_docx_against_source_with_threshold(
    baseline: &BaselineSnapshot,
    current_source: &Document,
    docx_bytes: &[u8],
    min_confidence_bp: u16,
) -> Result<SyncResult, SyncError> {
    Ok(analyze_sync(baseline, current_source, docx_bytes, min_confidence_bp)?.result)
}

/// Generates a non-destructive list of unified-diff patches for blocks that were edited
/// solely in Word/WPS (never modifies source Markdown files on disk).
pub fn apply_safe_word_edits_preview(
    baseline: &BaselineSnapshot,
    current_source: &Document,
    docx_bytes: &[u8],
) -> Result<Vec<SafeWordEditPatch>, SyncError> {
    Ok(analyze_sync(
        baseline,
        current_source,
        docx_bytes,
        DEFAULT_MIN_CONFIDENCE_BP,
    )?
    .safe_patches)
}

/// Formats safe Word edit patches into a readable plain-text summary.
pub fn format_patch_preview(patches: &[SafeWordEditPatch]) -> String {
    if patches.is_empty() {
        return "无安全可自动回流的 Word 修订。".to_string();
    }
    let mut out = String::new();
    for (idx, patch) in patches.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "### {} ({}:{}, strategy={:?}, confidence={}bp)\n{}",
            patch.block_id,
            patch.span.file,
            patch.span.line,
            patch.strategy,
            patch.confidence_bp,
            patch.unified_diff.trim_end()
        ));
        out.push('\n');
    }
    out
}

/// Drafts point-by-point Response Letter entries from extracted TODOs and Word comments.
pub fn draft_response_letter(
    todos: &[SyncTodoItem],
    comments: &[WordComment],
) -> Vec<ResponseLetterEntry> {
    let comment_by_id: BTreeMap<&str, &WordComment> = comments
        .iter()
        .map(|c| (c.comment_id.as_str(), c))
        .collect();

    todos
        .iter()
        .map(|todo| {
            let matched = todo
                .source_comment_id
                .as_deref()
                .and_then(|cid| comment_by_id.get(cid).copied());

            let reviewer_comment = match matched {
                Some(comment) if !comment.author.trim().is_empty() => {
                    format!("[{}] {}", comment.author.trim(), comment.text.trim())
                }
                Some(comment) => comment.text.trim().to_string(),
                None => todo.instruction.trim().to_string(),
            };

            let (author_response, revision_summary) = match todo.status {
                TodoStatus::Applied => (
                    "感谢审稿人/导师的宝贵意见。我们已按要求完成相应修改。".to_string(),
                    format_summary("已应用修订", todo),
                ),
                TodoStatus::NeedsUserDecision => (
                    "感谢审稿人/导师的意见。该段在底稿与 Word 中存在冲突改动，待作者确认最终版本后补充具体答复。".to_string(),
                    format_summary("存在三方合并冲突，待人工确认", todo),
                ),
                TodoStatus::Skipped => (
                    "该批注在 Word 中已标记为已解决，无需额外改动。".to_string(),
                    format_summary("已跳过（批注已解决）", todo),
                ),
                TodoStatus::Pending => (
                    "感谢审稿人/导师的意见。待按建议修订稿件后，在此补充具体改动说明。".to_string(),
                    format_summary("待处理", todo),
                ),
            };

            ResponseLetterEntry {
                item_id: todo.id.clone(),
                reviewer_comment,
                author_response,
                page_number: todo.page_number,
                line_number: todo.line_number,
                revision_summary,
            }
        })
        .collect()
}

fn format_summary(status_label: &str, todo: &SyncTodoItem) -> String {
    let target = todo
        .block_id
        .as_deref()
        .map(|id| format!("段落 {id}"))
        .or_else(|| todo.para_id.as_deref().map(|id| format!("paraId={id}")))
        .unwrap_or_else(|| "未定位段落".to_string());
    if todo.excerpt.trim().is_empty() {
        format!("{status_label}（{target}）")
    } else {
        format!(
            "{status_label}（{target}，锚点：“{}”）",
            todo.excerpt.trim()
        )
    }
}

fn conflict_suggestion(reason: ConflictReason) -> String {
    match reason {
        ConflictReason::BothModifiedSameBlock => {
            "请人工对比 Base / Source / Word 三版文本，决定保留源底稿、采纳 Word 修订或手动合并后重新生成基线。".to_string()
        }
        ConflictReason::DeletedInWordModifiedInSource => {
            "该段在 Word 中被删除但底稿已修改，请确认是否保留底稿新增内容或同步删除源段落。".to_string()
        }
        ConflictReason::DeletedInSourceModifiedInWord => {
            "该段在底稿中已被删除但 Word 中有修改，请确认是否恢复该段落并采纳 Word 改动。".to_string()
        }
        ConflictReason::LowAlignmentConfidence => {
            "段落锚点丢失且模糊对齐置信度不足（可能是大幅重写或增删），请人工确认对应段落后手动同步。".to_string()
        }
        ConflictReason::SplitOrMergedParagraph => {
            "检测到疑似段落拆分或合并，无法安全一对一自动回流，请人工核对并手动调整源 Markdown 段落边界。".to_string()
        }
    }
}

fn push_conflict(
    conflicts: &mut Vec<MergeConflict>,
    diagnostics: &mut Vec<Diagnostic>,
    conflict: MergeConflict,
) {
    let span = conflict
        .span
        .clone()
        .unwrap_or_else(|| SourceSpan::new("word/document.xml", 1, 1));
    let snippet = conflict
        .word_text
        .as_deref()
        .or(conflict.source_text.as_deref())
        .or(conflict.base_text.as_deref())
        .unwrap_or("")
        .chars()
        .take(80)
        .collect::<String>();
    diagnostics.push(Diagnostic::error(
        CONFLICT_ERROR_CODE,
        &span,
        snippet,
        format!(
            "同步冲突 [{:?}]：块 `{}`（置信度 {}bp）。",
            conflict.reason, conflict.block_id, conflict.confidence_bp
        ),
        conflict.suggestion.clone(),
    ));
    conflicts.push(conflict);
}

fn detect_split_match(
    base_preview: &str,
    unmatched_word_indices: &[usize],
    word_paragraphs: &[ExtractedParagraph],
    single_best_score: u16,
    min_confidence_bp: u16,
) -> Option<(Vec<usize>, u16)> {
    let base_raw = base_preview.strip_suffix('…').unwrap_or(base_preview);
    if normalize_text(base_raw).is_empty() || unmatched_word_indices.len() < 2 {
        return None;
    }

    let mut best: Option<(Vec<usize>, u16)> = None;
    for start in 0..unmatched_word_indices.len() {
        let mut combined = String::new();
        let mut indices = Vec::new();
        for &w_idx in unmatched_word_indices.iter().skip(start).take(3) {
            // Only treat consecutive paragraphs in document order as a split.
            if let Some(&prev) = indices.last() {
                if w_idx != prev + 1 {
                    break;
                }
            }
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&word_paragraphs[w_idx].text);
            indices.push(w_idx);
            if indices.len() < 2 {
                continue;
            }
            let score = similarity_bp(base_raw, &combined);
            if score >= min_confidence_bp
                && score >= single_best_score.saturating_add(SPLIT_MERGE_IMPROVEMENT_BP)
            {
                let replace = best
                    .as_ref()
                    .is_none_or(|(_, best_score)| score > *best_score);
                if replace {
                    best = Some((indices.clone(), score));
                }
            }
        }
    }
    best
}

fn detect_adjacent_split_for_matched(
    base_preview: &str,
    matched_w_idx: usize,
    unmatched_word_set: &BTreeSet<usize>,
    consumed_unmatched_word: &BTreeSet<usize>,
    word_paragraphs: &[ExtractedParagraph],
    min_confidence_bp: u16,
) -> Option<(Vec<usize>, u16)> {
    let base_raw = base_preview.strip_suffix('…').unwrap_or(base_preview);
    let norm_base = normalize_text(base_raw);
    if norm_base.chars().count() < 6 {
        return None;
    }
    let single_score = similarity_bp(base_raw, &word_paragraphs[matched_w_idx].text);
    if single_score >= 9500 {
        return None;
    }

    let mut candidates: Vec<Vec<usize>> = Vec::new();
    if unmatched_word_set.contains(&(matched_w_idx + 1))
        && !consumed_unmatched_word.contains(&(matched_w_idx + 1))
    {
        candidates.push(vec![matched_w_idx, matched_w_idx + 1]);
    }
    if matched_w_idx > 0
        && unmatched_word_set.contains(&(matched_w_idx - 1))
        && !consumed_unmatched_word.contains(&(matched_w_idx - 1))
    {
        candidates.push(vec![matched_w_idx - 1, matched_w_idx]);
    }
    if matched_w_idx > 0
        && unmatched_word_set.contains(&(matched_w_idx - 1))
        && !consumed_unmatched_word.contains(&(matched_w_idx - 1))
        && unmatched_word_set.contains(&(matched_w_idx + 1))
        && !consumed_unmatched_word.contains(&(matched_w_idx + 1))
    {
        candidates.push(vec![matched_w_idx - 1, matched_w_idx, matched_w_idx + 1]);
    }

    let mut best: Option<(Vec<usize>, u16)> = None;
    for indices in candidates {
        let combined = indices
            .iter()
            .map(|&idx| word_paragraphs[idx].text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let score = similarity_bp(base_raw, &combined);
        if score >= min_confidence_bp
            && score >= single_score.saturating_add(SPLIT_MERGE_IMPROVEMENT_BP)
            && best
                .as_ref()
                .is_none_or(|(_, best_score)| score > *best_score)
        {
            best = Some((indices, score));
        }
    }
    best
}

fn detect_merge_target(
    unmatched_base_idx: usize,
    base_preview: &str,
    word_paragraphs: &[ExtractedParagraph],
    plan: &AlignmentPlan,
    min_confidence_bp: u16,
) -> Option<(usize, u16)> {
    let base_raw = base_preview.strip_suffix('…').unwrap_or(base_preview);
    let norm_base = normalize_text(base_raw);
    let char_count = norm_base.chars().count();
    if char_count < 4 {
        return None;
    }

    let mut best: Option<(usize, u16)> = None;
    for detail in &plan.details {
        let Some(w_idx) = detail.word_para_index else {
            continue;
        };
        if char_count < 6 && detail.base_index.abs_diff(unmatched_base_idx) > 2 {
            continue;
        }
        let para = &word_paragraphs[w_idx];
        // A paragraph containing the unmatched base text alongside other text indicates a merge.
        if para.normalized_text.contains(&norm_base)
            && para.normalized_text.chars().count() > char_count
        {
            let score = min_confidence_bp.max(8000);
            if best.is_none_or(|(_, best_score)| score > best_score) {
                best = Some((w_idx, score));
            }
        }
    }
    best
}

fn make_unified_diff(
    block_id: &str,
    span: &SourceSpan,
    para_id: Option<&str>,
    source_text: &str,
    word_text: &str,
) -> String {
    let old_label = format!("source/{}:{} ({block_id})", span.file, span.line);
    let new_label = format!("word/{}", para_id.unwrap_or("unanchored"));
    TextDiff::from_lines(source_text, word_text)
        .unified_diff()
        .context_radius(2)
        .header(&old_label, &new_label)
        .to_string()
}

fn resolve_comment_block_id(
    para_id: Option<&str>,
    word_para_to_block: &BTreeMap<String, String>,
    baseline_para_to_block: &BTreeMap<String, String>,
) -> Option<String> {
    let pid = para_id?.trim().to_ascii_uppercase();
    word_para_to_block
        .get(&pid)
        .or_else(|| baseline_para_to_block.get(&pid))
        .cloned()
}

fn analyze_sync(
    baseline: &BaselineSnapshot,
    current_source: &Document,
    docx_bytes: &[u8],
    min_confidence_bp: u16,
) -> Result<SyncAnalysis, SyncError> {
    let mut extracted: ExtractedDocx = extract_docx(docx_bytes)?;
    let plan = align_blocks_detailed(&baseline.entries, &extracted.paragraphs, min_confidence_bp);

    let mut source_blocks = Vec::new();
    collect_sync_blocks(&current_source.blocks, &mut source_blocks);
    let source_by_id: BTreeMap<&str, &Block> = source_blocks
        .into_iter()
        .map(|block| (block.id.as_str(), block))
        .collect();

    let mut word_para_to_block: BTreeMap<String, String> = BTreeMap::new();
    let baseline_para_to_block: BTreeMap<String, String> = baseline
        .entries
        .iter()
        .filter(|e| !e.para_id.trim().is_empty())
        .map(|e| (e.para_id.trim().to_ascii_uppercase(), e.block_id.clone()))
        .collect();

    for detail in &plan.details {
        if let Some(w_idx) = detail.word_para_index {
            if let Some(ref pid) = extracted.paragraphs[w_idx].para_id {
                word_para_to_block.insert(pid.trim().to_ascii_uppercase(), detail.block_id.clone());
            }
        }
    }

    // Populate `block_id` on extracted tracked revisions wherever anchors resolved.
    for rev in &mut extracted.revisions {
        rev.block_id = resolve_comment_block_id(
            rev.para_id.as_deref(),
            &word_para_to_block,
            &baseline_para_to_block,
        );
    }

    let mut auto_merged_blocks = Vec::new();
    let mut conflicts = Vec::new();
    let mut safe_patches = Vec::new();
    let mut diagnostics = extracted.diagnostics;
    let mut conflicted_block_ids: BTreeSet<String> = BTreeSet::new();
    let mut consumed_unmatched_word: BTreeSet<usize> = BTreeSet::new();

    // Detect baseline entries that were merged into an already-matched Word paragraph.
    let mut merge_targets: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for detail in &plan.details {
        if detail.word_para_index.is_some() {
            continue;
        }
        let base = &baseline.entries[detail.base_index];
        if let Some((target_w_idx, _score)) = detect_merge_target(
            detail.base_index,
            &base.plain_text_preview,
            &extracted.paragraphs,
            &plan,
            min_confidence_bp,
        ) {
            merge_targets
                .entry(target_w_idx)
                .or_default()
                .push(detail.base_index);
        }
    }
    let merged_base_indices: BTreeSet<usize> = merge_targets.values().flatten().copied().collect();

    // Detect baseline entries that were split across a matched Word paragraph plus adjacent
    // unmatched fragment(s) (common when Word/WPS splits a sentence with Enter).
    let unmatched_word_set: BTreeSet<usize> = plan.unmatched_word_indices.iter().copied().collect();
    let mut matched_split_targets: BTreeMap<usize, (Vec<usize>, u16)> = BTreeMap::new();
    for detail in &plan.details {
        let Some(w_idx) = detail.word_para_index else {
            continue;
        };
        if merge_targets.contains_key(&w_idx) {
            continue;
        }
        let base = &baseline.entries[detail.base_index];
        if let Some((indices, score)) = detect_adjacent_split_for_matched(
            &base.plain_text_preview,
            w_idx,
            &unmatched_word_set,
            &consumed_unmatched_word,
            &extracted.paragraphs,
            min_confidence_bp,
        ) {
            for &idx in &indices {
                if idx != w_idx {
                    consumed_unmatched_word.insert(idx);
                }
            }
            matched_split_targets.insert(detail.base_index, (indices, score));
        }
    }

    for detail in &plan.details {
        let base = &baseline.entries[detail.base_index];
        let source_block = source_by_id.get(base.block_id.as_str()).copied();
        let source_text_opt = source_block.map(block_effective_text);
        let source_changed = match source_text_opt {
            Some(ref text) => hash_content(text) != base.content_hash,
            None => true,
        };
        let span = source_block
            .map(|b| b.span.clone())
            .unwrap_or_else(|| base.span.clone());

        if let Some(w_idx) = detail.word_para_index {
            let wp = &extracted.paragraphs[w_idx];
            if let Some((split_indices, split_score)) =
                matched_split_targets.get(&detail.base_index)
            {
                let combined_text = split_indices
                    .iter()
                    .map(|&idx| extracted.paragraphs[idx].text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                conflicted_block_ids.insert(base.block_id.clone());
                push_conflict(
                    &mut conflicts,
                    &mut diagnostics,
                    MergeConflict {
                        block_id: base.block_id.clone(),
                        para_id: wp.para_id.clone().or_else(|| Some(base.para_id.clone())),
                        span: Some(span),
                        reason: ConflictReason::SplitOrMergedParagraph,
                        confidence_bp: *split_score,
                        base_text: Some(base.plain_text_preview.clone()),
                        source_text: source_text_opt,
                        word_text: Some(combined_text),
                        suggestion: conflict_suggestion(ConflictReason::SplitOrMergedParagraph),
                    },
                );
                continue;
            }
            if merge_targets.contains_key(&w_idx) {
                conflicted_block_ids.insert(base.block_id.clone());
                push_conflict(
                    &mut conflicts,
                    &mut diagnostics,
                    MergeConflict {
                        block_id: base.block_id.clone(),
                        para_id: wp.para_id.clone().or_else(|| Some(base.para_id.clone())),
                        span: Some(span),
                        reason: ConflictReason::SplitOrMergedParagraph,
                        confidence_bp: detail.confidence_bp,
                        base_text: Some(base.plain_text_preview.clone()),
                        source_text: source_text_opt,
                        word_text: Some(wp.text.clone()),
                        suggestion: conflict_suggestion(ConflictReason::SplitOrMergedParagraph),
                    },
                );
                continue;
            }

            let word_changed = wp.content_hash != base.content_hash;
            match source_text_opt {
                None => {
                    if word_changed {
                        conflicted_block_ids.insert(base.block_id.clone());
                        push_conflict(
                            &mut conflicts,
                            &mut diagnostics,
                            MergeConflict {
                                block_id: base.block_id.clone(),
                                para_id: wp.para_id.clone().or_else(|| Some(base.para_id.clone())),
                                span: Some(span),
                                reason: ConflictReason::DeletedInSourceModifiedInWord,
                                confidence_bp: detail.confidence_bp,
                                base_text: Some(base.plain_text_preview.clone()),
                                source_text: None,
                                word_text: Some(wp.text.clone()),
                                suggestion: conflict_suggestion(
                                    ConflictReason::DeletedInSourceModifiedInWord,
                                ),
                            },
                        );
                    }
                }
                Some(source_text) => {
                    // Never auto-merge plain Word text over DisplayMath (Word bookmarks sit on `(1)`
                    // and OMML cannot be losslessly round-tripped back to LaTeX).
                    if matches!(
                        source_block.map(|b| &b.kind),
                        Some(BlockKind::DisplayMath(_))
                    ) {
                        continue;
                    }

                    // For Table/Figure captions, strip Word's rendered `SEQ` prefix (e.g. `表 1 `, `Table 1 `, `Fig. 1 `)
                    // before comparing so unchanged captions never produce spurious patches.
                    let comparable_word_text = match source_block.map(|b| &b.kind) {
                        Some(BlockKind::Table(_) | BlockKind::Figure(_)) => {
                            strip_rendered_caption_prefix(&wp.text)
                        }
                        _ => wp.text.as_str(),
                    };

                    if source_text == comparable_word_text {
                        continue;
                    }

                    // Protect paragraphs containing rich Markdown inline syntax (`@ref`, `[@cite]`, `[^fn]`, `$...$`)
                    // from destructive plain-text overwrites when Word only expanded fields (e.g. `@tbl:x` -> `表 1`).
                    if source_block.is_some_and(has_field_or_math_inlines)
                        && word_change_is_likely_field_expansion(&source_text, comparable_word_text)
                    {
                        continue;
                    }

                    if !source_changed && word_changed {
                        let unified_diff = make_unified_diff(
                            &base.block_id,
                            &span,
                            wp.para_id.as_deref(),
                            &source_text,
                            comparable_word_text,
                        );
                        auto_merged_blocks.push(base.block_id.clone());
                        safe_patches.push(SafeWordEditPatch {
                            block_id: base.block_id.clone(),
                            para_id: wp.para_id.clone(),
                            span,
                            strategy: detail.strategy,
                            confidence_bp: detail.confidence_bp,
                            source_text,
                            word_text: comparable_word_text.to_string(),
                            unified_diff,
                        });
                    } else if source_changed && word_changed {
                        conflicted_block_ids.insert(base.block_id.clone());
                        push_conflict(
                            &mut conflicts,
                            &mut diagnostics,
                            MergeConflict {
                                block_id: base.block_id.clone(),
                                para_id: wp.para_id.clone().or_else(|| Some(base.para_id.clone())),
                                span: Some(span),
                                reason: ConflictReason::BothModifiedSameBlock,
                                confidence_bp: detail.confidence_bp,
                                base_text: Some(base.plain_text_preview.clone()),
                                source_text: Some(source_text),
                                word_text: Some(wp.text.clone()),
                                suggestion: conflict_suggestion(
                                    ConflictReason::BothModifiedSameBlock,
                                ),
                            },
                        );
                    }
                }
            }
            continue;
        }

        // Unmatched baseline entry: check merge target, split fragments, low confidence, or deletion.
        if merged_base_indices.contains(&detail.base_index) {
            let target_text = merge_targets
                .iter()
                .find(|(_, bases)| bases.contains(&detail.base_index))
                .map(|(&w_idx, _)| extracted.paragraphs[w_idx].text.clone());
            conflicted_block_ids.insert(base.block_id.clone());
            push_conflict(
                &mut conflicts,
                &mut diagnostics,
                MergeConflict {
                    block_id: base.block_id.clone(),
                    para_id: Some(base.para_id.clone()),
                    span: Some(span),
                    reason: ConflictReason::SplitOrMergedParagraph,
                    confidence_bp: detail.confidence_bp,
                    base_text: Some(base.plain_text_preview.clone()),
                    source_text: source_text_opt,
                    word_text: target_text,
                    suggestion: conflict_suggestion(ConflictReason::SplitOrMergedParagraph),
                },
            );
            continue;
        }

        let available_unmatched: Vec<usize> = plan
            .unmatched_word_indices
            .iter()
            .copied()
            .filter(|idx| !consumed_unmatched_word.contains(idx))
            .collect();
        if let Some((split_indices, split_score)) = detect_split_match(
            &base.plain_text_preview,
            &available_unmatched,
            &extracted.paragraphs,
            detail.confidence_bp,
            min_confidence_bp,
        ) {
            for &idx in &split_indices {
                consumed_unmatched_word.insert(idx);
            }
            let combined_text = split_indices
                .iter()
                .map(|&idx| extracted.paragraphs[idx].text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let first_para_id = extracted.paragraphs[split_indices[0]]
                .para_id
                .clone()
                .or_else(|| Some(base.para_id.clone()));
            conflicted_block_ids.insert(base.block_id.clone());
            push_conflict(
                &mut conflicts,
                &mut diagnostics,
                MergeConflict {
                    block_id: base.block_id.clone(),
                    para_id: first_para_id,
                    span: Some(span),
                    reason: ConflictReason::SplitOrMergedParagraph,
                    confidence_bp: split_score,
                    base_text: Some(base.plain_text_preview.clone()),
                    source_text: source_text_opt,
                    word_text: Some(combined_text),
                    suggestion: conflict_suggestion(ConflictReason::SplitOrMergedParagraph),
                },
            );
            continue;
        }

        let Some(source_text) = source_text_opt else {
            // Deleted in both Source and Word.
            continue;
        };

        if let Some(cand_idx) = detail.best_candidate_word_index {
            if !consumed_unmatched_word.contains(&cand_idx)
                && (!source_changed || detail.confidence_bp >= LOW_CONFIDENCE_CANDIDATE_FLOOR_BP)
            {
                let cand = &extracted.paragraphs[cand_idx];
                conflicted_block_ids.insert(base.block_id.clone());
                push_conflict(
                    &mut conflicts,
                    &mut diagnostics,
                    MergeConflict {
                        block_id: base.block_id.clone(),
                        para_id: cand.para_id.clone().or_else(|| Some(base.para_id.clone())),
                        span: Some(span),
                        reason: ConflictReason::LowAlignmentConfidence,
                        confidence_bp: detail.confidence_bp,
                        base_text: Some(base.plain_text_preview.clone()),
                        source_text: Some(source_text),
                        word_text: Some(cand.text.clone()),
                        suggestion: conflict_suggestion(ConflictReason::LowAlignmentConfidence),
                    },
                );
                continue;
            }
        }

        if source_changed {
            conflicted_block_ids.insert(base.block_id.clone());
            push_conflict(
                &mut conflicts,
                &mut diagnostics,
                MergeConflict {
                    block_id: base.block_id.clone(),
                    para_id: Some(base.para_id.clone()),
                    span: Some(span),
                    reason: ConflictReason::DeletedInWordModifiedInSource,
                    confidence_bp: detail.confidence_bp,
                    base_text: Some(base.plain_text_preview.clone()),
                    source_text: Some(source_text),
                    word_text: None,
                    suggestion: conflict_suggestion(ConflictReason::DeletedInWordModifiedInSource),
                },
            );
        } else if !base.plain_text_preview.trim().is_empty() {
            diagnostics.push(Diagnostic::warning(
                DELETED_IN_WORD_WARNING_CODE,
                &span,
                base.plain_text_preview.clone(),
                format!(
                    "段落 `{}` 在 Word 中未找到（可能已被删除）。",
                    base.block_id
                ),
                "如确认删除，请同步更新源 Markdown 并重建基线。".to_string(),
            ));
        }
    }

    let todos: Vec<SyncTodoItem> = extracted
        .comments
        .iter()
        .enumerate()
        .map(|(idx, comment)| {
            let block_id = resolve_comment_block_id(
                comment.para_id.as_deref(),
                &word_para_to_block,
                &baseline_para_to_block,
            );
            let status = if comment.resolved {
                TodoStatus::Skipped
            } else if block_id
                .as_deref()
                .is_some_and(|id| conflicted_block_ids.contains(id))
            {
                TodoStatus::NeedsUserDecision
            } else {
                TodoStatus::Pending
            };
            SyncTodoItem {
                id: format!("todo-{:03}", idx + 1),
                source_comment_id: Some(comment.comment_id.clone()),
                block_id,
                para_id: comment.para_id.clone(),
                page_number: None,
                line_number: None,
                excerpt: comment.anchor_text.clone(),
                instruction: comment.text.clone(),
                status,
            }
        })
        .collect();

    Ok(SyncAnalysis {
        result: SyncResult {
            auto_merged_blocks,
            conflicts,
            comments: extracted.comments,
            revisions: extracted.revisions,
            external_citations: extracted.external_citations,
            todos,
            diagnostics,
        },
        safe_patches,
    })
}

fn has_field_or_math_inlines(block: &Block) -> bool {
    block.inlines.iter().any(|node| {
        matches!(
            node,
            InlineNode::CrossRef(_)
                | InlineNode::Citation(_)
                | InlineNode::FootnoteRef(_)
                | InlineNode::InlineMath(_)
        )
    })
}

/// Strips Word-rendered `SEQ` caption prefixes such as `表 1 `, `图 2 `, `Table 1 `, `TABLE 1 `, `Fig. 1 `.
fn strip_rendered_caption_prefix(text: &str) -> &str {
    let trimmed = text.trim();
    for prefix in [
        "表", "图", "TABLE", "Table", "FIGURE", "Figure", "FIG.", "Fig.",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let after_ws = rest.trim_start();
            // Consume digits, hyphens, dots, or Roman numerals (e.g., `1`, `1-1`, `2.1`, `I`, `II`).
            let num_end = after_ws
                .char_indices()
                .find(|&(_, ch)| {
                    !(ch.is_ascii_digit() || matches!(ch, '.' | '-' | 'I' | 'V' | 'X' | 'L' | 'C'))
                })
                .map(|(idx, _)| idx)
                .unwrap_or(after_ws.len());
            if num_end > 0 {
                let tail = after_ws[num_end..].trim_start_matches([':', '：', '.', ' ', '\t']);
                if !tail.is_empty() {
                    return tail;
                }
            }
        }
    }
    trimmed
}

/// Checks whether every static prose chunk outside `@ref` / `[@cite]` / `[^fn]` / `$math$`
/// still appears verbatim in order in `word_text`, meaning Word only expanded fields.
fn word_change_is_likely_field_expansion(source_text: &str, word_text: &str) -> bool {
    let chunks = extract_static_prose_chunks(source_text);
    if chunks.is_empty() {
        return true;
    }
    let mut cursor = 0usize;
    for chunk in chunks {
        let needle = chunk.trim();
        if needle.is_empty() {
            continue;
        }
        let Some(pos) = word_text[cursor..].find(needle) else {
            return false;
        };
        cursor += pos + needle.len();
    }
    true
}

fn extract_static_prose_chunks(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' && i + 1 < bytes.len() && (bytes[i + 1] == b'@' || bytes[i + 1] == b'^')
        {
            if let Some(close_rel) = source[i + 2..].find(']') {
                chunks.push(&source[start..i]);
                i = i + 2 + close_rel + 1;
                start = i;
                continue;
            }
        } else if bytes[i] == b'@' {
            let mut end = i + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b':' | b'-' | b'_'))
            {
                end += 1;
            }
            if end > i + 1 {
                chunks.push(&source[start..i]);
                i = end;
                start = i;
                continue;
            }
        } else if bytes[i] == b'$' {
            if let Some(close_rel) = source[i + 1..].find('$') {
                chunks.push(&source[start..i]);
                i = i + 1 + close_rel + 1;
                start = i;
                continue;
            }
        }
        let ch_len = source[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }
    if start < source.len() {
        chunks.push(&source[start..]);
    }
    chunks
}

#[cfg(test)]
mod field_guard_tests {
    use super::*;

    #[test]
    fn strips_rendered_chinese_and_english_caption_prefixes() {
        assert_eq!(
            strip_rendered_caption_prefix("表 1  文档工作流核心能力对比"),
            "文档工作流核心能力对比"
        );
        assert_eq!(
            strip_rendered_caption_prefix("TABLE 1 Benchmark comparison"),
            "Benchmark comparison"
        );
        assert_eq!(
            strip_rendered_caption_prefix("Fig. 2-1: Architecture overview"),
            "Architecture overview"
        );
        assert_eq!(
            strip_rendered_caption_prefix("普通标题不剥离"),
            "普通标题不剥离"
        );
    }

    #[test]
    fn distinguishes_pure_field_expansion_from_real_prose_edit() {
        let src = "核心能力对比见 @tbl:overview，结果见 @tbl:ablation，目标见式 @eq:loss。";
        let rendered = "核心能力对比见 表 1，结果见 表 2，目标见式 (1)。";
        assert!(word_change_is_likely_field_expansion(src, rendered));

        let edited = "核心能力全面对比见 表 1，结果见 表 2，目标见式 (1)。";
        assert!(!word_change_is_likely_field_expansion(src, edited));
    }
}
