//! Hybrid anchor alignment (ADR-005):
//! 1. Exact `w14:paraId` match (`10000` bp)
//! 2. Exact `dw_<label>` bookmark match (`9900` bp)
//! 3. Normalized fingerprint hash + `similar` sequence fuzzy alignment (`0..=10000` bp)

use crate::baseline::normalize_text;
use crate::extract::ExtractedParagraph;
use dw_model::{AlignmentMatch, AlignmentStrategy, BlockAnchorMapping};
use similar::TextDiff;
use std::collections::BTreeMap;

/// Default minimum confidence threshold (in basis points) required to accept a fuzzy match.
pub const DEFAULT_MIN_CONFIDENCE_BP: u16 = 6500;
/// Confidence assigned to exact `w14:paraId` matches.
pub const PARA_ID_EXACT_CONFIDENCE_BP: u16 = 10000;
/// Confidence assigned to exact `dw_<label>` bookmark matches.
pub const BOOKMARK_EXACT_CONFIDENCE_BP: u16 = 9900;
/// Confidence assigned to exact normalized text fingerprint matches when IDs/bookmarks are lost.
pub(crate) const FINGERPRINT_EXACT_CONFIDENCE_BP: u16 = 9800;

/// Internal alignment details preserving slice indices when WPS wipes `w14:paraId`.
#[derive(Debug, Clone)]
pub(crate) struct AlignmentDetail {
    pub base_index: usize,
    pub block_id: String,
    pub word_para_index: Option<usize>,
    pub best_candidate_word_index: Option<usize>,
    pub strategy: AlignmentStrategy,
    pub confidence_bp: u16,
}

/// Internal alignment output covering every baseline entry and any extra Word paragraphs.
#[derive(Debug, Clone)]
pub(crate) struct AlignmentPlan {
    pub details: Vec<AlignmentDetail>,
    pub unmatched_word_indices: Vec<usize>,
    pub matches: Vec<AlignmentMatch>,
}

/// Computes normalized character-level similarity in basis points (`0..=10000`).
pub fn similarity_bp(a: &str, b: &str) -> u16 {
    let norm_a = normalize_text(a);
    let norm_b = normalize_text(b);
    if norm_a.is_empty() && norm_b.is_empty() {
        let trim_a = a.trim();
        let trim_b = b.trim();
        if trim_a.is_empty() && trim_b.is_empty() {
            return 10000;
        }
        if trim_a.is_empty() || trim_b.is_empty() {
            return 0;
        }
        return ratio_to_bp(TextDiff::from_chars(trim_a, trim_b).ratio());
    }
    if norm_a.is_empty() || norm_b.is_empty() {
        return 0;
    }
    ratio_to_bp(TextDiff::from_chars(&norm_a, &norm_b).ratio())
}

fn ratio_to_bp(ratio: f32) -> u16 {
    (ratio.clamp(0.0, 1.0) * 10_000.0).round() as u16
}

/// Computes similarity between a baseline preview (which may be truncated with `…`)
/// and an extracted Word paragraph.
fn preview_similarity_bp(base_preview: &str, word_para: &ExtractedParagraph) -> u16 {
    let truncated = base_preview.ends_with('…');
    let base_raw = base_preview.strip_suffix('…').unwrap_or(base_preview);
    let norm_base = normalize_text(base_raw);
    if norm_base.is_empty() {
        return similarity_bp(base_raw, &word_para.text);
    }
    if word_para.normalized_text.is_empty() {
        return 0;
    }
    if truncated {
        let base_len = norm_base.chars().count();
        let word_len = word_para.normalized_text.chars().count();
        let word_slice: String = if word_len > base_len {
            word_para.normalized_text.chars().take(base_len).collect()
        } else {
            word_para.normalized_text.clone()
        };
        ratio_to_bp(TextDiff::from_chars(&norm_base, &word_slice).ratio())
    } else {
        ratio_to_bp(TextDiff::from_chars(&norm_base, &word_para.normalized_text).ratio())
    }
}

fn index_distance(base_idx: usize, base_len: usize, word_idx: usize, word_len: usize) -> usize {
    if base_len == 0 || word_len == 0 {
        return base_idx.abs_diff(word_idx);
    }
    // Compare normalized positions scaled to 1000 so insertions/deletions bias nearby matches.
    let rel_base = (base_idx * 1000) / base_len;
    let rel_word = (word_idx * 1000) / word_len;
    rel_base.abs_diff(rel_word)
}

fn pick_best_candidate(
    base_idx: usize,
    base_len: usize,
    base: &BlockAnchorMapping,
    candidates: &[usize],
    word_paragraphs: &[ExtractedParagraph],
    matched_word: &[bool],
) -> Option<usize> {
    candidates
        .iter()
        .copied()
        .filter(|&w_idx| !matched_word[w_idx])
        .max_by_key(|&w_idx| {
            let sim = preview_similarity_bp(&base.plain_text_preview, &word_paragraphs[w_idx]);
            let dist = index_distance(base_idx, base_len, w_idx, word_paragraphs.len());
            (sim, std::cmp::Reverse(dist), std::cmp::Reverse(w_idx))
        })
}

/// Aligns baseline anchor mappings to extracted Word paragraphs using ADR-005 priority order.
/// Any candidate whose confidence falls below `min_confidence_bp` is returned as `Unmatched`.
pub fn align_blocks(
    baseline_entries: &[BlockAnchorMapping],
    word_paragraphs: &[ExtractedParagraph],
    min_confidence_bp: u16,
) -> Vec<AlignmentMatch> {
    align_blocks_detailed(baseline_entries, word_paragraphs, min_confidence_bp).matches
}

pub(crate) fn align_blocks_detailed(
    baseline_entries: &[BlockAnchorMapping],
    word_paragraphs: &[ExtractedParagraph],
    min_confidence_bp: u16,
) -> AlignmentPlan {
    let base_len = baseline_entries.len();
    let word_len = word_paragraphs.len();

    let mut matched_base = vec![false; base_len];
    let mut matched_word = vec![false; word_len];
    let mut details: Vec<AlignmentDetail> = baseline_entries
        .iter()
        .enumerate()
        .map(|(idx, entry)| AlignmentDetail {
            base_index: idx,
            block_id: entry.block_id.clone(),
            word_para_index: None,
            best_candidate_word_index: None,
            strategy: AlignmentStrategy::Unmatched,
            confidence_bp: 0,
        })
        .collect();

    // Pass 1: exact `w14:paraId` match.
    let mut by_para_id: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (w_idx, para) in word_paragraphs.iter().enumerate() {
        if let Some(ref pid) = para.para_id {
            by_para_id
                .entry(pid.trim().to_ascii_uppercase())
                .or_default()
                .push(w_idx);
        }
    }
    for (b_idx, entry) in baseline_entries.iter().enumerate() {
        let key = entry.para_id.trim().to_ascii_uppercase();
        if key.is_empty() {
            continue;
        }
        if let Some(candidates) = by_para_id.get(&key) {
            if let Some(w_idx) = pick_best_candidate(
                b_idx,
                base_len,
                entry,
                candidates,
                word_paragraphs,
                &matched_word,
            ) {
                matched_base[b_idx] = true;
                matched_word[w_idx] = true;
                details[b_idx].word_para_index = Some(w_idx);
                details[b_idx].strategy = AlignmentStrategy::ParaIdExact;
                details[b_idx].confidence_bp = PARA_ID_EXACT_CONFIDENCE_BP;
            }
        }
    }

    // Pass 2: exact `dw_<label>` bookmark match.
    let mut by_bookmark: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (w_idx, para) in word_paragraphs.iter().enumerate() {
        if matched_word[w_idx] {
            continue;
        }
        for bm in &para.bookmarks {
            by_bookmark.entry(bm.as_str()).or_default().push(w_idx);
        }
    }
    for (b_idx, entry) in baseline_entries.iter().enumerate() {
        if matched_base[b_idx] {
            continue;
        }
        if let Some(ref bm) = entry.bookmark_name {
            if let Some(candidates) = by_bookmark.get(bm.as_str()) {
                if let Some(w_idx) = pick_best_candidate(
                    b_idx,
                    base_len,
                    entry,
                    candidates,
                    word_paragraphs,
                    &matched_word,
                ) {
                    matched_base[b_idx] = true;
                    matched_word[w_idx] = true;
                    details[b_idx].word_para_index = Some(w_idx);
                    details[b_idx].strategy = AlignmentStrategy::BookmarkExact;
                    details[b_idx].confidence_bp = BOOKMARK_EXACT_CONFIDENCE_BP;
                }
            }
        }
    }

    // Pass 3a: exact normalized text fingerprint hash (recovers WPS-wiped paraIds of any length).
    let mut by_norm_hash: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (w_idx, para) in word_paragraphs.iter().enumerate() {
        if matched_word[w_idx] || para.normalized_text.is_empty() {
            continue;
        }
        by_norm_hash
            .entry(para.normalized_hash.as_str())
            .or_default()
            .push(w_idx);
    }
    for (b_idx, entry) in baseline_entries.iter().enumerate() {
        if matched_base[b_idx] || normalize_text(&entry.plain_text_preview).is_empty() {
            continue;
        }
        if let Some(candidates) = by_norm_hash.get(entry.normalized_text_hash.as_str()) {
            let best = candidates
                .iter()
                .copied()
                .filter(|&w_idx| !matched_word[w_idx])
                .min_by_key(|&w_idx| (index_distance(b_idx, base_len, w_idx, word_len), w_idx));
            if let Some(w_idx) = best {
                matched_base[b_idx] = true;
                matched_word[w_idx] = true;
                details[b_idx].word_para_index = Some(w_idx);
                details[b_idx].strategy = AlignmentStrategy::FingerprintFuzzy;
                details[b_idx].confidence_bp = FINGERPRINT_EXACT_CONFIDENCE_BP;
            }
        }
    }

    // Pass 3b: greedy highest-similarity fuzzy alignment over remaining non-empty entries.
    let mut fuzzy_pairs: Vec<(u16, usize, usize, usize)> = Vec::new();
    for (b_idx, entry) in baseline_entries.iter().enumerate() {
        if matched_base[b_idx] || entry.plain_text_preview.trim().is_empty() {
            continue;
        }
        for (w_idx, para) in word_paragraphs.iter().enumerate() {
            if matched_word[w_idx] || para.text.trim().is_empty() {
                continue;
            }
            let score = preview_similarity_bp(&entry.plain_text_preview, para);
            if score > 0 {
                let dist = index_distance(b_idx, base_len, w_idx, word_len);
                fuzzy_pairs.push((score, dist, b_idx, w_idx));
            }
        }
    }
    fuzzy_pairs.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    for (score, _dist, b_idx, w_idx) in fuzzy_pairs {
        if matched_base[b_idx] || matched_word[w_idx] {
            continue;
        }
        if score >= min_confidence_bp {
            matched_base[b_idx] = true;
            matched_word[w_idx] = true;
            details[b_idx].word_para_index = Some(w_idx);
            details[b_idx].strategy = AlignmentStrategy::FingerprintFuzzy;
            details[b_idx].confidence_bp = score;
        }
    }

    // Record best below-threshold candidate for unmatched baseline entries (for conflict reporting).
    for (b_idx, entry) in baseline_entries.iter().enumerate() {
        if matched_base[b_idx] || entry.plain_text_preview.trim().is_empty() {
            continue;
        }
        let mut best: Option<(u16, usize, usize)> = None;
        for (w_idx, para) in word_paragraphs.iter().enumerate() {
            if matched_word[w_idx] || para.text.trim().is_empty() {
                continue;
            }
            let score = preview_similarity_bp(&entry.plain_text_preview, para);
            if score == 0 {
                continue;
            }
            let dist = index_distance(b_idx, base_len, w_idx, word_len);
            let replace = match best {
                None => true,
                Some((best_score, best_dist, best_idx)) => {
                    (score, std::cmp::Reverse(dist), std::cmp::Reverse(w_idx))
                        > (
                            best_score,
                            std::cmp::Reverse(best_dist),
                            std::cmp::Reverse(best_idx),
                        )
                }
            };
            if replace {
                best = Some((score, dist, w_idx));
            }
        }
        if let Some((score, _dist, w_idx)) = best {
            details[b_idx].best_candidate_word_index = Some(w_idx);
            details[b_idx].confidence_bp = score;
        }
    }

    let unmatched_word_indices: Vec<usize> = (0..word_len)
        .filter(|&w_idx| !matched_word[w_idx] && !word_paragraphs[w_idx].text.trim().is_empty())
        .collect();

    let mut matches: Vec<AlignmentMatch> = details
        .iter()
        .map(|d| AlignmentMatch {
            block_id: Some(d.block_id.clone()),
            word_para_id: d
                .word_para_index
                .and_then(|w_idx| word_paragraphs[w_idx].para_id.clone()),
            strategy: d.strategy,
            confidence_bp: d.confidence_bp,
        })
        .collect();

    for &w_idx in &unmatched_word_indices {
        matches.push(AlignmentMatch {
            block_id: None,
            word_para_id: word_paragraphs[w_idx].para_id.clone(),
            strategy: AlignmentStrategy::Unmatched,
            confidence_bp: 0,
        });
    }

    AlignmentPlan {
        details,
        unmatched_word_indices,
        matches,
    }
}
