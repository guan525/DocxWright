use dw_model::{
    deterministic_para_id, Block, BlockKind, Document, FontConfig, InlineNode, PaperSize,
    ResolvedStyles, RgbColor, RoleStylePatch, SemanticRole, SourceSpan, SpecialSlotKind,
    TextAlignment,
};
use dw_ooxml::{compile_to_docx_bytes, write_docx_atomic};
use std::fs;
use std::process::Command;

#[test]
#[ignore = "requires local Microsoft Word"]
fn word_16_opens_styled_single_and_two_column_docx_cleanly() {
    let dir = std::env::temp_dir().join(format!("dw_word_smoke_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let docx_path = dir.join("styled_two_col.docx");

    let doc = Document {
        title: "Phase 1 样式与分栏验通".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            Block {
                id: "sec:intro".to_string(),
                para_id: deterministic_para_id("sec:intro", 0),
                role: SemanticRole::Heading1,
                kind: BlockKind::Heading { level: 1 },
                label: Some("sec:intro".to_string()),
                inlines: vec![InlineNode::plain("引言")],
                span: SourceSpan::new("01.md", 1, 1),
            },
            Block {
                id: "slot-abs-1".to_string(),
                para_id: deterministic_para_id("slot-abs", 1),
                role: SemanticRole::Abstract,
                kind: BlockKind::Slot {
                    slot_kind: SpecialSlotKind::Abstract,
                    lang: Some("zh".to_string()),
                    blind_hide: false,
                    children: vec![Block {
                        id: "blk-abs-p".to_string(),
                        para_id: deterministic_para_id("blk-abs-p", 2),
                        role: SemanticRole::Abstract,
                        kind: BlockKind::Paragraph,
                        label: None,
                        inlines: vec![InlineNode::plain("这是中文摘要段落。")],
                        span: SourceSpan::new("01.md", 4, 1),
                    }],
                },
                label: None,
                inlines: Vec::new(),
                span: SourceSpan::new("01.md", 3, 1),
            },
            Block {
                id: "blk-body-1".to_string(),
                para_id: deterministic_para_id("blk-body-1", 3),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![InlineNode::plain(
                    "正文段落验证 Times New Roman 与宋体混排、两端对齐及双栏布局。",
                )],
                span: SourceSpan::new("01.md", 7, 1),
            },
            Block {
                id: "blk-quote-1".to_string(),
                para_id: deterministic_para_id("blk-quote-1", 4),
                role: SemanticRole::BlockQuote,
                kind: BlockKind::BlockQuote,
                label: None,
                inlines: vec![InlineNode::plain("这是一段学术引文块。")],
                span: SourceSpan::new("01.md", 9, 1),
            },
        ],
        ..Document::default()
    };

    let mut styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    styles.page.paper_size = PaperSize::A4;
    styles.page.columns = 2;
    styles.page.line_numbers = true;
    styles.node_overrides.insert(
        "sec:intro".to_string(),
        RoleStylePatch {
            color: Some(RgbColor("1F4E79".to_string())),
            alignment: Some(TextAlignment::Center),
            ..RoleStylePatch::default()
        },
    );

    let bytes = compile_to_docx_bytes(&doc, &styles, true).expect("compile");
    write_docx_atomic(&docx_path, &bytes).expect("atomic write");

    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$docx = '{}'
$word = $null
$doc = $null
try {{
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = 0
    $doc = $word.Documents.Open($docx, $false, $true, $false, '', '', $false, '', '', 0, 0, $false, $false)
    $cols = $doc.Sections.Item(1).PageSetup.TextColumns.Count
    $paras = $doc.Paragraphs.Count
    $style1 = $doc.Paragraphs.Item(1).Style.NameLocal
    $align1 = [int]$doc.Paragraphs.Item(1).Format.Alignment
    $color1 = [int]$doc.Paragraphs.Item(1).Range.Font.Color
    Write-Output "OK cols=$cols paras=$paras style1=$style1 align1=$align1 color1=$color1"
}} finally {{
    if ($doc -ne $null) {{ $doc.Close($false); [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($doc) | Out-Null }}
    if ($word -ne $null) {{ $word.Quit(); [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($word) | Out-Null }}
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
}}
"#,
        docx_path.display().to_string().replace('\'', "''")
    );

    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .expect("run powershell");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "Word COM failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("cols=2"), "expected 2 columns: {stdout}");
    assert!(
        stdout.contains("paras=4"),
        "expected 4 paragraphs: {stdout}"
    );
    assert!(
        stdout.contains("align1=1"),
        "expected center alignment (1) on #sec:intro: {stdout}"
    );
    // Word COM reports RGB colors in BGR integer layout: #1F4E79 -> 0x794E1F (7949855).
    assert!(
        stdout.contains("color1=7949855"),
        "expected #1F4E79 (7949855) on #sec:intro: {stdout}"
    );
    assert!(
        stdout.contains("style1=标题 1") || stdout.contains("style1=Heading 1"),
        "expected Heading 1 style on first paragraph: {stdout}"
    );
}
