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

#[test]
#[ignore = "requires local Microsoft Word"]
fn word_16_opens_phase2_academic_docx_cleanly() {
    use dw_model::{
        BibliographyFormat, CitationBracketMode, CitationGroup, CitationItem, CitationRules,
        CrossRef, CrossRefTargetKind, DisplayMathBlock, FigureBlock, FootnoteDef,
        FootnoteNumberFormat, FootnoteRef, FootnoteRestartMode, FootnoteRules, InlineMath,
        MathFallbackPolicy, TableBlock, TableCell, TableRow, TableStyleKind, TableVerticalAlign,
    };
    use dw_ooxml::{compile_to_docx_bytes_with_context, CompileContext};

    let dir = std::env::temp_dir().join(format!("dw_word_p2_smoke_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("assets")).expect("create assets dir");

    // Generate a synthetic 600x300 PNG in temp dir (never committed to Git).
    let img = image::RgbaImage::from_fn(600, 300, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 160, 255])
    });
    img.save(dir.join("assets/demo.png")).expect("save png");

    let span = SourceSpan::new("01.md", 1, 1);
    let cell = |t: &str, cs: u16, rs: u16| TableCell {
        col_span: cs,
        row_span: rs,
        align: Some(TextAlignment::Center),
        valign: TableVerticalAlign::Center,
        bold: false,
        underline: false,
        shading: None,
        inlines: vec![InlineNode::plain(t)],
        span: span.clone(),
    };
    let bibtex = r#"
@article{he2016deep,
  author = {He, Kaiming and Zhang, Xiangyu and Ren, Shaoqing and Sun, Jian},
  title = {Deep Residual Learning for Image Recognition},
  journal = {IEEE TPAMI},
  volume = {38},
  pages = {770--778},
  year = {2016}
}
"#;
    let doc = Document {
        title: "Phase 2 学术元素验收".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            Block {
                id: "toc".to_string(),
                para_id: deterministic_para_id("toc", 0),
                role: SemanticRole::Body,
                kind: BlockKind::TocPlaceholder {
                    title: Some("目录".to_string()),
                    max_level: 3,
                },
                label: None,
                inlines: Vec::new(),
                span: span.clone(),
            },
            Block {
                id: "sec:intro".to_string(),
                para_id: deterministic_para_id("sec:intro", 1),
                role: SemanticRole::Heading1,
                kind: BlockKind::Heading { level: 1 },
                label: Some("sec:intro".to_string()),
                inlines: vec![InlineNode::plain("引言")],
                span: span.clone(),
            },
            Block {
                id: "p1".to_string(),
                para_id: deterministic_para_id("p1", 2),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![
                    InlineNode::plain("如 "),
                    InlineNode::CrossRef(CrossRef {
                        target_label: "tbl:res".to_string(),
                        kind: CrossRefTargetKind::Table,
                        span: span.clone(),
                    }),
                    InlineNode::plain(" 与公式 "),
                    InlineNode::InlineMath(InlineMath {
                        latex: r"\alpha + \beta".to_string(),
                        span: span.clone(),
                    }),
                    InlineNode::plain(" 所示"),
                    InlineNode::Citation(CitationGroup {
                        items: vec![CitationItem {
                            key: "he2016deep".to_string(),
                            prefix: None,
                            locator: None,
                            suffix: None,
                        }],
                        suppress_author: false,
                        span: span.clone(),
                    }),
                    InlineNode::FootnoteRef(FootnoteRef {
                        id: "fn-1".to_string(),
                        span: span.clone(),
                    }),
                    InlineNode::plain("。"),
                ],
                span: span.clone(),
            },
            Block {
                id: "tbl:res".to_string(),
                para_id: deterministic_para_id("tbl:res", 3),
                role: SemanticRole::Body,
                kind: BlockKind::Table(Box::new(TableBlock {
                    label: Some("tbl:res".to_string()),
                    caption: Some(vec![InlineNode::plain("三线表示例")]),
                    style: TableStyleKind::ThreeLine,
                    repeat_header: true,
                    header_rows: vec![
                        TableRow {
                            is_header: true,
                            cant_split: true,
                            cells: vec![cell("方法", 1, 2), cell("指标", 2, 1)],
                        },
                        TableRow {
                            is_header: true,
                            cant_split: true,
                            cells: vec![cell("P", 1, 1), cell("R", 1, 1)],
                        },
                    ],
                    body_rows: vec![TableRow {
                        is_header: false,
                        cant_split: true,
                        cells: vec![
                            cell("DocxWright", 1, 1),
                            cell("0.98", 1, 1),
                            cell("0.97", 1, 1),
                        ],
                    }],
                    ..TableBlock::default()
                })),
                label: Some("tbl:res".to_string()),
                inlines: Vec::new(),
                span: span.clone(),
            },
            Block {
                id: "eq:loss".to_string(),
                para_id: deterministic_para_id("eq:loss", 4),
                role: SemanticRole::Body,
                kind: BlockKind::DisplayMath(DisplayMathBlock {
                    label: Some("eq:loss".to_string()),
                    latex: r"\mathcal{L} = \frac{1}{N} \sum_{i=1}^{N} (y_i - \hat{y}_i)^2"
                        .to_string(),
                    numbered: true,
                    custom_number: None,
                    fallback_policy: MathFallbackPolicy::StrictError,
                }),
                label: Some("eq:loss".to_string()),
                inlines: Vec::new(),
                span: span.clone(),
            },
            Block {
                id: "fig:demo".to_string(),
                para_id: deterministic_para_id("fig:demo", 5),
                role: SemanticRole::Body,
                kind: BlockKind::Figure(FigureBlock {
                    label: Some("fig:demo".to_string()),
                    path: "assets/demo.png".to_string(),
                    alt: "示例图".to_string(),
                    caption: Some(vec![InlineNode::plain("示例图片")]),
                    caption_position: None,
                    width_bp: Some(6000),
                    width: None,
                    height: None,
                    max_height: None,
                    min_dpi: Some(72),
                    keep_aspect_ratio: true,
                    alignment: TextAlignment::Center,
                }),
                label: Some("fig:demo".to_string()),
                inlines: Vec::new(),
                span: span.clone(),
            },
            Block {
                id: "bib".to_string(),
                para_id: deterministic_para_id("bib", 6),
                role: SemanticRole::Body,
                kind: BlockKind::BibliographyPlaceholder { title: None },
                label: None,
                inlines: Vec::new(),
                span: span.clone(),
            },
        ],
        footnotes: vec![FootnoteDef {
            id: "fn-1".to_string(),
            inlines: vec![InlineNode::plain("每页重编脚注测试。")],
            span,
        }],
        ..Document::default()
    };

    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let ctx = CompileContext {
        project_dir: Some(dir.clone()),
        bibliography_raw: Some((bibtex.to_string(), BibliographyFormat::BibTex)),
        citation_rules: CitationRules {
            style: "gb-t-7714".to_string(),
            bracket_mode: CitationBracketMode::Separate,
            ..CitationRules::default()
        },
        footnote_rules: FootnoteRules {
            restart_mode: FootnoteRestartMode::EachPage,
            number_format: FootnoteNumberFormat::Decimal,
        },
        ..CompileContext::default()
    };
    let report = compile_to_docx_bytes_with_context(&doc, &styles, &ctx).expect("compile");
    let docx_path = dir.join("phase2_academic.docx");
    write_docx_atomic(&docx_path, &report.bytes).expect("atomic write");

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
    $tables = $doc.Tables.Count
    $shapes = $doc.InlineShapes.Count
    $omaths = $doc.OMaths.Count
    $footnotes = $doc.Footnotes.Count
    $fields = $doc.Fields.Count
    Write-Output "OK tables=$tables shapes=$shapes omaths=$omaths footnotes=$footnotes fields=$fields"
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
    assert!(
        stdout.contains("tables=2"),
        "expected 2 tables (data + eq): {stdout}"
    );
    assert!(
        stdout.contains("shapes=1"),
        "expected 1 inline image: {stdout}"
    );
    assert!(
        stdout.contains("omaths=2"),
        "expected 2 native OMaths: {stdout}"
    );
    assert!(
        stdout.contains("footnotes=1"),
        "expected 1 native footnote: {stdout}"
    );
}
