use dw_model::{
    AlignmentStrategy, ConflictReason, MergeConflict, ResponseLetterEntry, SourceSpan, SyncResult,
    SyncTodoItem, TodoStatus,
};
use dw_sync::{
    apply_safe_patches_to_project, backfill_page_and_line_hints, ApplyPatchesOutcome,
    SafeWordEditPatch,
};
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!(
        "dw_sync_apply_{prefix}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(d.join("manuscript")).unwrap();
    d
}

#[test]
fn apply_safe_patches_preserves_bom_crlf_and_blocks_conflicts_or_traversal() {
    let dir = temp_dir("bom");
    let md_path = dir.join("manuscript/01.md");
    fs::write(
        &md_path,
        "\u{FEFF}# 引言\r\n\r\n原句甲。\r\n\r\n原句乙。\r\n",
    )
    .unwrap();

    let patch = SafeWordEditPatch {
        block_id: "blk-1".to_string(),
        para_id: Some("00000001".to_string()),
        span: SourceSpan::new("manuscript/01.md", 3, 1),
        strategy: AlignmentStrategy::ParaIdExact,
        confidence_bp: 10000,
        source_text: "原句甲。".to_string(),
        word_text: "导师修订句甲。".to_string(),
        unified_diff: String::new(),
    };

    // 1. Conflict present => strictly blocked, file untouched.
    let conflict_res = SyncResult {
        conflicts: vec![MergeConflict {
            block_id: "blk-2".to_string(),
            para_id: Some("00000002".to_string()),
            span: Some(SourceSpan::new("manuscript/01.md", 5, 1)),
            reason: ConflictReason::BothModifiedSameBlock,
            confidence_bp: 9500,
            base_text: Some("原句乙。".to_string()),
            source_text: Some("作者句乙。".to_string()),
            word_text: Some("导师句乙。".to_string()),
            suggestion: "manual".to_string(),
        }],
        ..SyncResult::default()
    };
    let blocked =
        apply_safe_patches_to_project(&dir, &conflict_res, std::slice::from_ref(&patch)).unwrap();
    assert!(matches!(
        blocked,
        ApplyPatchesOutcome::BlockedByConflicts { .. }
    ));
    assert!(fs::read_to_string(&md_path).unwrap().contains("原句甲。"));

    // 2. Clean conflict-free apply preserves BOM and CRLF.
    let clean_res = SyncResult::default();
    let applied = apply_safe_patches_to_project(&dir, &clean_res, &[patch]).unwrap();
    assert!(matches!(
        applied,
        ApplyPatchesOutcome::Applied {
            applied_count: 1,
            ..
        }
    ));
    let updated = fs::read_to_string(&md_path).unwrap();
    assert!(updated.starts_with('\u{FEFF}'));
    assert!(updated.contains("导师修订句甲。\r\n"));
    assert!(updated.contains("原句乙。"));

    // 3. Path traversal rejected.
    let evil_patch = SafeWordEditPatch {
        span: SourceSpan::new("../outside.md", 1, 1),
        block_id: "evil".to_string(),
        para_id: None,
        strategy: AlignmentStrategy::ParaIdExact,
        confidence_bp: 10000,
        source_text: "a".to_string(),
        word_text: "b".to_string(),
        unified_diff: String::new(),
    };
    assert!(apply_safe_patches_to_project(&dir, &clean_res, &[evil_patch]).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn backfill_populates_page_and_line_hints_on_todos_and_response_letter() {
    let page_texts = vec![
        (1, "标题\n这是第一页正文。".to_string()),
        (
            2,
            "第二页开头\n模型在消融实验中提升显著。\n第三行。".to_string(),
        ),
    ];
    let mut todos = vec![SyncTodoItem {
        id: "todo-1".to_string(),
        source_comment_id: Some("c1".to_string()),
        block_id: Some("blk-5".to_string()),
        para_id: None,
        page_number: None,
        line_number: None,
        excerpt: "模型在消融实验中提升显著".to_string(),
        instruction: "请补充方差说明".to_string(),
        status: TodoStatus::Pending,
    }];
    let mut letter = vec![ResponseLetterEntry {
        item_id: "todo-1".to_string(),
        reviewer_comment: "请补充方差说明".to_string(),
        author_response: "待补充".to_string(),
        page_number: None,
        line_number: None,
        revision_summary: "待处理".to_string(),
    }];

    backfill_page_and_line_hints(&mut todos, &mut letter, &page_texts);
    assert_eq!(todos[0].page_number, Some(2));
    assert_eq!(todos[0].line_number, Some(2));
    assert_eq!(letter[0].page_number, Some(2));
    assert_eq!(letter[0].line_number, Some(2));
}
