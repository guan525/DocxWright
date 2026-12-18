use dw_model::{
    AlignmentStrategy, Block, BlockKind, ConflictReason, Document, InlineNode, RevisionKind,
    SemanticRole, SourceSpan, SpecialSlotKind, TodoStatus,
};
use dw_sync::{
    align_blocks, apply_safe_word_edits_preview, build_baseline, draft_response_letter,
    extract_docx, format_patch_preview, load_baseline, sanitize_bookmark_name, save_baseline,
    sync_docx_against_source, SyncError, BASELINE_RELATIVE_PATH, DEFAULT_MIN_CONFIDENCE_BP,
    MAX_ENTRY_UNCOMPRESSED_BYTES, MAX_ZIP_ENTRIES,
};
use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, opts).expect("start zip entry");
            writer.write_all(data).expect("write zip entry");
        }
        writer.finish().expect("finish zip");
    }
    buf.into_inner()
}

fn minimal_docx(
    doc_body_xml: &str,
    comments_xml: Option<&str>,
    comments_ext_xml: Option<&str>,
) -> Vec<u8> {
    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    {doc_body_xml}
  </w:body>
</w:document>"#
    );
    let mut entries: Vec<(&str, Vec<u8>)> = vec![
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#.to_vec(),
        ),
        ("word/document.xml", doc_xml.into_bytes()),
    ];
    if let Some(xml) = comments_xml {
        entries.push(("word/comments.xml", xml.as_bytes().to_vec()));
    }
    if let Some(xml) = comments_ext_xml {
        entries.push(("word/commentsExtended.xml", xml.as_bytes().to_vec()));
    }
    let borrowed: Vec<(&str, &[u8])> = entries.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    build_zip(&borrowed)
}

fn make_para_xml(para_id: Option<&str>, bookmark: Option<&str>, text: &str) -> String {
    let id_attr = match para_id {
        Some(id) => format!(r#" w14:paraId="{id}""#),
        None => String::new(),
    };
    let bm_start = match bookmark {
        Some(name) => format!(r#"<w:bookmarkStart w:id="1" w:name="{name}"/>"#),
        None => String::new(),
    };
    let bm_end = match bookmark {
        Some(_) => r#"<w:bookmarkEnd w:id="1"/>"#,
        None => "",
    };
    format!(
        r#"<w:p{id_attr}>{bm_start}<w:r><w:t xml:space="preserve">{text}</w:t></w:r>{bm_end}</w:p>"#
    )
}

fn make_block(
    id: &str,
    para_id: &str,
    role: SemanticRole,
    label: Option<&str>,
    text: &str,
    line: usize,
) -> Block {
    let kind = match role.heading_level() {
        Some(level) => BlockKind::Heading { level },
        None => BlockKind::Paragraph,
    };
    Block {
        id: id.to_string(),
        para_id: para_id.to_string(),
        role,
        kind,
        label: label.map(ToOwned::to_owned),
        inlines: vec![InlineNode::plain(text)],
        span: SourceSpan::new("01.md", line, 1),
    }
}

fn sample_document() -> Document {
    Document {
        title: "Test Paper".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            make_block(
                "blk-1",
                "00000001",
                SemanticRole::Heading1,
                Some("sec:intro"),
                "引言",
                1,
            ),
            make_block(
                "blk-2",
                "00000002",
                SemanticRole::Body,
                None,
                "本文提出一种面向学术写作的混合锚点双向同步引擎，用于安全合并审稿意见。",
                3,
            ),
            Block {
                id: "slot-abs".to_string(),
                para_id: "00000003".to_string(),
                role: SemanticRole::Abstract,
                kind: BlockKind::Slot {
                    slot_kind: SpecialSlotKind::Abstract,
                    lang: Some("zh".to_string()),
                    blind_hide: false,
                    children: vec![make_block(
                        "blk-3",
                        "00000004",
                        SemanticRole::Abstract,
                        Some("sec:very_long_academic_abstract_identifier_for_bookmark_hash"),
                        "实验表明该方法在多轮 Word 与 WPS 协作场景中具有高召回率。",
                        6,
                    )],
                },
                label: None,
                inlines: Vec::new(),
                span: SourceSpan::new("01.md", 5, 1),
            },
        ],
        ..Document::default()
    }
}

#[test]
fn baseline_includes_slot_children_and_persists_atomically() {
    let doc = sample_document();
    let docx = minimal_docx(&make_para_xml(Some("00000001"), None, "引言"), None, None);
    let snapshot = build_baseline(&doc, &docx, "2026-12-18T20:30:00Z");

    assert_eq!(snapshot.docx_sha256.len(), 64);
    let ids: Vec<&str> = snapshot
        .entries
        .iter()
        .map(|e| e.block_id.as_str())
        .collect();
    // Empty container slot is skipped while its child block is tracked.
    assert_eq!(ids, vec!["blk-1", "blk-2", "blk-3"]);
    assert_eq!(
        snapshot.entries[0].bookmark_name.as_deref(),
        Some("dw_sec_intro")
    );
    let long_bm = snapshot.entries[2]
        .bookmark_name
        .as_deref()
        .expect("long bookmark");
    assert!(long_bm.starts_with("dw_"));
    assert!(long_bm.len() <= 40);
    assert_eq!(
        long_bm,
        sanitize_bookmark_name("sec:very_long_academic_abstract_identifier_for_bookmark_hash")
    );

    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("dw_sync_test_{}_{seq}", std::process::id()));
    let saved_path = save_baseline(&dir, &snapshot).expect("save baseline");
    assert!(
        saved_path.ends_with(BASELINE_RELATIVE_PATH.replace('/', std::path::MAIN_SEPARATOR_STR))
    );

    let loaded = load_baseline(&dir).expect("load baseline");
    assert_eq!(loaded, snapshot);

    // Overwriting an existing baseline succeeds atomically.
    let updated = build_baseline(&doc, b"changed-docx", "2026-12-18T20:31:00Z");
    save_baseline(&dir, &updated).expect("overwrite baseline");
    let reloaded = load_baseline(&dir).expect("reload baseline");
    assert_eq!(reloaded.docx_sha256, updated.docx_sha256);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn exact_para_id_single_side_word_edit_auto_merges() {
    let doc = sample_document();
    let base_docx = minimal_docx("", None, None);
    let baseline = build_baseline(&doc, &base_docx, "2026-12-18T20:30:00Z");

    let body = format!(
        "{}{}{}",
        make_para_xml(Some("00000001"), Some("dw_sec_intro"), "引言"),
        make_para_xml(
            Some("00000002"),
            None,
            "本文提出一种面向学术写作的混合锚点双向同步引擎，用于安全合并导师与审稿意见。"
        ),
        make_para_xml(
            Some("00000004"),
            None,
            "实验表明该方法在多轮 Word 与 WPS 协作场景中具有高召回率。"
        ),
    );
    let edited_docx = minimal_docx(&body, None, None);

    let result = sync_docx_against_source(&baseline, &doc, &edited_docx).expect("sync ok");
    assert_eq!(result.auto_merged_blocks, vec!["blk-2".to_string()]);
    assert!(result.conflicts.is_empty());

    let patches = apply_safe_word_edits_preview(&baseline, &doc, &edited_docx).expect("preview ok");
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].strategy, AlignmentStrategy::ParaIdExact);
    assert_eq!(patches[0].confidence_bp, 10000);
    assert!(patches[0].unified_diff.contains("导师与审稿意见"));
    let summary = format_patch_preview(&patches);
    assert!(summary.contains("blk-2"));
}

#[test]
fn bookmark_fallback_aligns_when_para_id_missing() {
    let doc = sample_document();
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    let body = format!(
        "{}{}{}",
        // paraId stripped, bookmark preserved, text substantially changed
        make_para_xml(None, Some("dw_sec_intro"), "绪论与研究背景"),
        make_para_xml(
            Some("00000002"),
            None,
            "本文提出一种面向学术写作的混合锚点双向同步引擎，用于安全合并审稿意见。"
        ),
        make_para_xml(
            Some("00000004"),
            None,
            "实验表明该方法在多轮 Word 与 WPS 协作场景中具有高召回率。"
        ),
    );
    let docx = minimal_docx(&body, None, None);
    let extracted = extract_docx(&docx).expect("extract ok");
    let matches = align_blocks(
        &baseline.entries,
        &extracted.paragraphs,
        DEFAULT_MIN_CONFIDENCE_BP,
    );

    let blk1 = matches
        .iter()
        .find(|m| m.block_id.as_deref() == Some("blk-1"))
        .expect("blk-1 match");
    assert_eq!(blk1.strategy, AlignmentStrategy::BookmarkExact);
    assert_eq!(blk1.confidence_bp, 9900);

    let result = sync_docx_against_source(&baseline, &doc, &docx).expect("sync ok");
    assert_eq!(result.auto_merged_blocks, vec!["blk-1".to_string()]);
    assert!(result.conflicts.is_empty());
}

#[test]
fn wps_resave_wiped_and_replaced_para_ids_recovers_via_fuzzy_fingerprint() {
    let doc = sample_document();
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    // Simulate WPS stripping/replacing all w14:paraId values and dropping bookmarks.
    let body = format!(
        "{}{}{}",
        make_para_xml(Some("7AAAAAAA"), None, "引言！"),
        make_para_xml(
            None,
            None,
            "本文提出一种面向学术写作的混合锚点双向同步引擎，用于安全合并审稿人的修改意见。"
        ),
        make_para_xml(
            Some("7BBBBBBB"),
            None,
            "实验表明，该方法在多轮 Word 与 WPS 协作场景中具有高召回率！"
        ),
    );
    let wps_docx = minimal_docx(&body, None, None);
    let extracted = extract_docx(&wps_docx).expect("extract ok");
    let matches = align_blocks(
        &baseline.entries,
        &extracted.paragraphs,
        DEFAULT_MIN_CONFIDENCE_BP,
    );

    for id in ["blk-1", "blk-2", "blk-3"] {
        let m = matches
            .iter()
            .find(|m| m.block_id.as_deref() == Some(id))
            .expect("match found");
        assert_eq!(m.strategy, AlignmentStrategy::FingerprintFuzzy);
        assert!(m.confidence_bp >= DEFAULT_MIN_CONFIDENCE_BP);
    }

    let result = sync_docx_against_source(&baseline, &doc, &wps_docx).expect("sync ok");
    assert!(result.conflicts.is_empty());
    assert_eq!(result.auto_merged_blocks, vec!["blk-1", "blk-2", "blk-3"]);
}

#[test]
fn both_modified_and_delete_modify_conflicts_never_silently_overwrite() {
    let doc = sample_document();
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    // Source modifies blk-1 and blk-2, deletes blk-3.
    let mut current_source = doc.clone();
    current_source.blocks[0].inlines = vec![InlineNode::plain("引言（底稿修改）")];
    current_source.blocks[1].inlines = vec![InlineNode::plain("底稿中对第二段进行了全新改写。")];
    if let BlockKind::Slot {
        ref mut children, ..
    } = current_source.blocks[2].kind
    {
        children.clear();
    }

    // Word modifies blk-1, deletes blk-2, modifies blk-3.
    let body = format!(
        "{}{}",
        make_para_xml(Some("00000001"), None, "引言（Word修改）"),
        make_para_xml(
            Some("00000004"),
            None,
            "实验表明该方法在多轮协作场景中具有超高召回率。"
        ),
    );
    let docx = minimal_docx(&body, None, None);

    let result = sync_docx_against_source(&baseline, &current_source, &docx).expect("sync ok");
    assert!(result.auto_merged_blocks.is_empty());

    let reason_of = |id: &str| {
        result
            .conflicts
            .iter()
            .find(|c| c.block_id == id)
            .map(|c| c.reason)
    };
    assert_eq!(
        reason_of("blk-1"),
        Some(ConflictReason::BothModifiedSameBlock)
    );
    assert_eq!(
        reason_of("blk-2"),
        Some(ConflictReason::DeletedInWordModifiedInSource)
    );
    assert_eq!(
        reason_of("blk-3"),
        Some(ConflictReason::DeletedInSourceModifiedInWord)
    );
    let blk1_conflict = result
        .conflicts
        .iter()
        .find(|c| c.block_id == "blk-1")
        .unwrap();
    assert!(blk1_conflict.base_text.is_some());
    assert!(blk1_conflict
        .source_text
        .as_deref()
        .unwrap()
        .contains("底稿修改"));
    assert!(blk1_conflict
        .word_text
        .as_deref()
        .unwrap()
        .contains("Word修改"));
    assert!(result
        .diagnostics
        .iter()
        .any(|d| d.is_error() && d.code == "E5001"));
}

#[test]
fn split_paragraph_and_low_confidence_rewrite_trigger_conflicts() {
    let doc = sample_document();
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    // blk-1 keeps exact paraId; blk-2 is split into two paragraphs with lost paraIds;
    // blk-3 loses paraId and is rewritten with completely unrelated text.
    let body = format!(
        "{}{}{}{}",
        make_para_xml(Some("00000001"), None, "引言"),
        make_para_xml(
            None,
            None,
            "本文提出一种面向学术写作的混合锚点双向同步引擎，"
        ),
        make_para_xml(None, None, "用于安全合并审稿意见。"),
        make_para_xml(
            None,
            None,
            "完全无关的重写内容涉及量子纠缠和超导电路实验分析。"
        ),
    );
    let docx = minimal_docx(&body, None, None);

    let result = sync_docx_against_source(&baseline, &doc, &docx).expect("sync ok");
    let blk2 = result
        .conflicts
        .iter()
        .find(|c| c.block_id == "blk-2")
        .expect("split conflict");
    assert_eq!(blk2.reason, ConflictReason::SplitOrMergedParagraph);

    let blk3 = result
        .conflicts
        .iter()
        .find(|c| c.block_id == "blk-3")
        .expect("low confidence conflict");
    assert_eq!(blk3.reason, ConflictReason::LowAlignmentConfidence);
    assert!(blk3.confidence_bp < DEFAULT_MIN_CONFIDENCE_BP);
}

#[test]
fn merged_paragraph_triggers_split_or_merged_conflict() {
    let doc = Document {
        title: "Merge Test".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            make_block(
                "m-1",
                "00000011",
                SemanticRole::Body,
                None,
                "第一段说明了数据预处理流程与样本清洗规则。",
                1,
            ),
            make_block(
                "m-2",
                "00000012",
                SemanticRole::Body,
                None,
                "第二段进一步描述了评价指标和基线对比方法。",
                2,
            ),
        ],
        ..Document::default()
    };
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    let body = make_para_xml(
        Some("00000011"),
        None,
        "第一段说明了数据预处理流程与样本清洗规则。第二段进一步描述了评价指标和基线对比方法。",
    );
    let docx = minimal_docx(&body, None, None);
    let result = sync_docx_against_source(&baseline, &doc, &docx).expect("sync ok");

    assert!(result
        .conflicts
        .iter()
        .any(|c| c.block_id == "m-1" && c.reason == ConflictReason::SplitOrMergedParagraph));
    assert!(result
        .conflicts
        .iter()
        .any(|c| c.block_id == "m-2" && c.reason == ConflictReason::SplitOrMergedParagraph));
}

#[test]
fn extracts_comments_and_tracked_revisions_and_drafts_response_letter() {
    let doc = sample_document();
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    let body = r#"
<w:p w14:paraId="00000001"><w:r><w:t>引言</w:t></w:r></w:p>
<w:p w14:paraId="00000002">
  <w:r><w:t>本文提出一种</w:t></w:r>
  <w:commentRangeStart w:id="0"/>
  <w:del w:id="10" w:author="ReviewerA" w:date="2026-12-18T10:00:00Z">
    <w:r><w:delText>旧版</w:delText></w:r>
  </w:del>
  <w:ins w:id="11" w:author="ReviewerA" w:date="2026-12-18T10:01:00Z">
    <w:r><w:t>高效</w:t></w:r>
  </w:ins>
  <w:r><w:t>混合锚点双向同步引擎</w:t></w:r>
  <w:commentRangeEnd w:id="0"/>
  <w:r><w:commentReference w:id="0"/></w:r>
  <w:r><w:t>，用于安全合并审稿意见。</w:t></w:r>
</w:p>
<w:p w14:paraId="00000004">
  <w:commentRangeStart w:id="1"/>
  <w:r><w:t>实验表明该方法在多轮 Word 与 WPS 协作场景中具有高召回率。</w:t></w:r>
  <w:commentRangeEnd w:id="1"/>
  <w:r><w:commentReference w:id="1"/></w:r>
</w:p>"#;

    let comments_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
  <w:comment w:id="0" w:author="审稿人甲" w:initials="RA" w:date="2026-12-18T10:05:00Z">
    <w:p w14:paraId="10000001"><w:r><w:t>请补充该引擎的复杂度分析。</w:t></w:r></w:p>
  </w:comment>
  <w:comment w:id="1" w:author="导师" w:date="2026-12-18T11:00:00Z">
    <w:p w14:paraId="10000002"><w:r><w:t>这里表达已经清晰，可以关闭。</w:t></w:r></w:p>
  </w:comment>
</w:comments>"#;

    let comments_ext_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">
  <w15:commentEx w15:paraId="10000002" w15:done="1"/>
</w15:commentsEx>"#;

    let docx = minimal_docx(body, Some(comments_xml), Some(comments_ext_xml));
    let result = sync_docx_against_source(&baseline, &doc, &docx).expect("sync ok");

    // Accepted visible text keeps <w:ins> ("高效") and omits <w:del> ("旧版").
    assert_eq!(result.auto_merged_blocks, vec!["blk-2".to_string()]);
    assert_eq!(result.revisions.len(), 2);
    assert!(result
        .revisions
        .iter()
        .any(|r| r.kind == RevisionKind::Delete
            && r.text == "旧版"
            && r.block_id.as_deref() == Some("blk-2")));
    assert!(result
        .revisions
        .iter()
        .any(|r| r.kind == RevisionKind::Insert
            && r.text == "高效"
            && r.block_id.as_deref() == Some("blk-2")));

    assert_eq!(result.comments.len(), 2);
    assert_eq!(result.comments[0].author, "审稿人甲");
    assert_eq!(result.comments[0].anchor_text, "高效混合锚点双向同步引擎");
    assert_eq!(result.comments[0].para_id.as_deref(), Some("00000002"));
    assert!(!result.comments[0].resolved);
    assert!(result.comments[1].resolved);

    assert_eq!(result.todos.len(), 2);
    assert_eq!(result.todos[0].block_id.as_deref(), Some("blk-2"));
    assert_eq!(result.todos[0].status, TodoStatus::Pending);
    assert_eq!(result.todos[1].status, TodoStatus::Skipped);

    let letter = draft_response_letter(&result.todos, &result.comments);
    assert_eq!(letter.len(), 2);
    assert!(letter[0].reviewer_comment.contains("审稿人甲"));
    assert!(letter[0].reviewer_comment.contains("复杂度分析"));
    assert!(letter[0].revision_summary.contains("blk-2"));
    assert!(letter[1].revision_summary.contains("已跳过"));
}

#[test]
fn detects_external_citation_fields_and_emits_warnings() {
    let body = r#"
<w:p w14:paraId="00000020">
  <w:r><w:t>Zotero 引用</w:t></w:r>
  <w:r><w:fldChar w:fldCharType="begin"/></w:r>
  <w:r><w:instrText xml:space="preserve"> ADDIN </w:instrText></w:r>
  <w:r><w:instrText xml:space="preserve">ZOTERO_ITEM CSL_CITATION {"id":1} </w:instrText></w:r>
  <w:r><w:fldChar w:fldCharType="separate"/></w:r>
  <w:r><w:t>[1]</w:t></w:r>
  <w:r><w:fldChar w:fldCharType="end"/></w:r>
  <w:fldSimple w:instr=" ADDIN EN.CITE &lt;EndNote&gt; "><w:r><w:t>[2]</w:t></w:r></w:fldSimple>
  <w:fldSimple w:instr=" ADDIN NE.Ref {abc} "><w:r><w:t>[3]</w:t></w:r></w:fldSimple>
  <w:fldSimple w:instr=" ADDIN Mendeley Citation "><w:r><w:t>[4]</w:t></w:r></w:fldSimple>
</w:p>"#;

    let docx = minimal_docx(body, None, None);
    let extracted = extract_docx(&docx).expect("extract ok");

    assert_eq!(extracted.external_citations.len(), 4);
    assert_eq!(
        extracted.external_citations[0].vendor,
        dw_model::ExternalCitationVendor::Zotero
    );
    assert_eq!(extracted.external_citations[0].raw_preview, "[1]");
    assert_eq!(
        extracted.external_citations[0].para_id.as_deref(),
        Some("00000020")
    );
    assert_eq!(
        extracted.external_citations[1].vendor,
        dw_model::ExternalCitationVendor::EndNote
    );
    assert_eq!(
        extracted.external_citations[2].vendor,
        dw_model::ExternalCitationVendor::NoteExpress
    );
    assert_eq!(
        extracted.external_citations[3].vendor,
        dw_model::ExternalCitationVendor::Mendeley
    );
    assert_eq!(
        extracted
            .diagnostics
            .iter()
            .filter(|d| d.is_warning() && d.code == "W5001")
            .count(),
        4
    );
}

#[test]
fn rejects_zip_path_traversal_and_zip_bombs() {
    let doc_xml = br#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#;

    for bad_path in [
        "../evil.xml",
        "word/../../evil.xml",
        "/etc/passwd",
        r"word\document.xml",
        "C:/Windows/win.ini",
    ] {
        let zip_bytes = build_zip(&[(bad_path, doc_xml)]);
        let err = extract_docx(&zip_bytes).expect_err("unsafe path must fail");
        assert!(
            matches!(err, SyncError::UnsafeEntryPath(_)),
            "expected UnsafeEntryPath for {bad_path}, got {err:?}"
        );
    }

    // Entry count limit (> 512).
    let names: Vec<String> = (0..=MAX_ZIP_ENTRIES)
        .map(|i| format!("word/part_{i}.xml"))
        .collect();
    let entries: Vec<(&str, &[u8])> = names
        .iter()
        .map(|n| (n.as_str(), b"x".as_slice()))
        .collect();
    let too_many = build_zip(&entries);
    assert!(matches!(
        extract_docx(&too_many),
        Err(SyncError::LimitExceeded(_))
    ));

    // Per-entry uncompressed limit (> 32 MiB), highly compressible zero payload.
    let over_entry = vec![0u8; (MAX_ENTRY_UNCOMPRESSED_BYTES as usize) + 1];
    let entry_bomb = build_zip(&[
        ("word/document.xml", doc_xml),
        ("word/media/bomb.bin", &over_entry),
    ]);
    assert!(matches!(
        extract_docx(&entry_bomb),
        Err(SyncError::LimitExceeded(_))
    ));

    // Total uncompressed limit (> 128 MiB) using 5 entries of 27 MiB each.
    let chunk = vec![0u8; 27 * 1024 * 1024];
    let total_bomb = build_zip(&[
        ("word/document.xml", doc_xml),
        ("word/media/b1.bin", &chunk),
        ("word/media/b2.bin", &chunk),
        ("word/media/b3.bin", &chunk),
        ("word/media/b4.bin", &chunk),
        ("word/media/b5.bin", &chunk),
    ]);
    assert!(matches!(
        extract_docx(&total_bomb),
        Err(SyncError::LimitExceeded(_))
    ));
}

#[test]
fn source_only_edit_and_long_paragraph_wps_resave_behave_cleanly() {
    let long_text = "本段是一个超过一百二十个字符的长学术段落用于验证当WPS重存清空全部隐藏段落标识符并且正文仅发生轻微标点或措辞调整时基线预览截断不会导致模糊对齐置信度误判进而确保三方同步引擎依然能够准确识别对应段落并给出安全的自动回流结果供作者与审稿人审阅确认。";
    assert!(long_text.chars().count() > 120);

    let doc = Document {
        title: "Long & Source-Only Test".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            make_block(
                "s-1",
                "00000031",
                SemanticRole::Body,
                None,
                "第一段仅在源底稿中被修订。",
                1,
            ),
            make_block("s-2", "00000032", SemanticRole::Body, None, long_text, 2),
        ],
        ..Document::default()
    };
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    let mut current_source = doc.clone();
    current_source.blocks[0].inlines = vec![InlineNode::plain("第一段仅在源底稿中完成扩写。")];

    let wps_long = long_text.replace("轻微标点或措辞调整", "细微措辞调整");
    let body = format!(
        "{}{}",
        make_para_xml(Some("00000031"), None, "第一段仅在源底稿中被修订。"),
        make_para_xml(None, None, &wps_long),
    );
    let docx = minimal_docx(&body, None, None);

    let result = sync_docx_against_source(&baseline, &current_source, &docx).expect("sync ok");
    assert!(result.conflicts.is_empty());
    // s-1 changed only in Source -> keep Source (not in auto_merged_blocks).
    // s-2 changed only in Word with wiped paraId -> recovered & auto-merged.
    assert_eq!(result.auto_merged_blocks, vec!["s-2".to_string()]);
}

#[test]
fn word_enter_split_with_kept_para_id_triggers_split_conflict() {
    let doc = sample_document();
    let baseline = build_baseline(&doc, b"base", "2026-12-18T20:30:00Z");

    let body = format!(
        "{}{}{}{}",
        make_para_xml(Some("00000001"), None, "引言"),
        // Word Enter-key split keeps original paraId on first half and assigns new paraId to tail.
        make_para_xml(
            Some("00000002"),
            None,
            "本文提出一种面向学术写作的混合锚点双向同步引擎，"
        ),
        make_para_xml(Some("00009999"), None, "用于安全合并审稿意见。"),
        make_para_xml(
            Some("00000004"),
            None,
            "实验表明该方法在多轮 Word 与 WPS 协作场景中具有高召回率。"
        ),
    );
    let docx = minimal_docx(&body, None, None);
    let result = sync_docx_against_source(&baseline, &doc, &docx).expect("sync ok");

    let blk2 = result
        .conflicts
        .iter()
        .find(|c| c.block_id == "blk-2")
        .expect("split conflict");
    assert_eq!(blk2.reason, ConflictReason::SplitOrMergedParagraph);
}
