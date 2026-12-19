use dw_model::{
    deterministic_para_id, BibliographyFormat, Block, BlockKind, CaptionPosition, CaptionRules,
    CitationBracketMode, CitationGroup, CitationItem, CitationRules, CrossRef, CrossRefTargetKind,
    DisplayMathBlock, Document, FigureBlock, FontConfig, FootnoteDef, FootnoteNumberFormat,
    FootnoteRef, FootnoteRestartMode, FootnoteRules, InlineMath, InlineNode, MathDisplayMode,
    MathFallbackPolicy, PageNumberFormat, PageTemplateConfig, ResolvedStyles, SectionBreakKind,
    SectionBreakSpec, SemanticRole, SourceSpan, SpecialSlotKind, TableBlock, TableCell,
    TableColumnSpec, TableRow, TableRules, TableStyleKind, TableVerticalAlign, TextAlignment,
    TextRun,
};
use dw_ooxml::math::{MathConverter, Tex2WordMathConverter};
use dw_ooxml::{
    compile_to_docx_bytes_with_context, extract_bibliography_keys, validate_docx_bytes,
    CompileContext, OoxmlError,
};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::PathBuf;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

fn span(line: usize) -> SourceSpan {
    SourceSpan::new("test.md", line, 1)
}

fn read_zip_text(bytes: &[u8], part: &str) -> String {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).expect("open zip");
    let mut s = String::new();
    archive
        .by_name(part)
        .unwrap_or_else(|_| panic!("missing zip part {part}"))
        .read_to_string(&mut s)
        .expect("read utf8");
    s
}

fn temp_project_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dw_p2_ooxml_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(dir.join("assets")).expect("create temp assets dir");
    dir
}

/// Builds a valid uncompressed-metadata PNG with an explicit `pHYs` DPI chunk using `image`
/// and manual chunk injection (pure in-memory, zero binary fixtures in git).
fn synth_png_with_dpi(width: u32, height: u32, dpi: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    });
    let mut raw = Vec::new();
    img.write_to(&mut Cursor::new(&mut raw), image::ImageFormat::Png)
        .expect("encode png");

    // Inject `pHYs` right after IHDR (8-byte sig + 4-byte len + 4-byte type + 13-byte IHDR + 4-byte crc = 33).
    let ppm = (f64::from(dpi) / 0.0254).round() as u32;
    let mut phys_data = Vec::with_capacity(9);
    phys_data.extend_from_slice(&ppm.to_be_bytes());
    phys_data.extend_from_slice(&ppm.to_be_bytes());
    phys_data.push(1); // meters

    let mut chunk_body = Vec::with_capacity(13);
    chunk_body.extend_from_slice(b"pHYs");
    chunk_body.extend_from_slice(&phys_data);
    let crc = crc32(&chunk_body);

    let mut out = Vec::with_capacity(raw.len() + 21);
    out.extend_from_slice(&raw[..33]);
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(&chunk_body);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&raw[33..]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn synth_jpeg_with_jfif_dpi(width: u32, height: u32, dpi: u16) -> Vec<u8> {
    let img = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 200])
    });
    let mut raw = Vec::new();
    img.write_to(&mut Cursor::new(&mut raw), image::ImageFormat::Jpeg)
        .expect("encode jpeg");
    // Patch APP0 JFIF density if present right after SOI.
    if raw.len() > 18 && raw[0..4] == [0xFF, 0xD8, 0xFF, 0xE0] && &raw[6..11] == b"JFIF\0" {
        raw[13] = 1; // dots per inch
        raw[14..16].copy_from_slice(&dpi.to_be_bytes());
        raw[16..18].copy_from_slice(&dpi.to_be_bytes());
    }
    raw
}

fn synth_tiff(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([64, (x % 256) as u8, (y % 256) as u8])
    });
    let mut raw = Vec::new();
    img.write_to(&mut Cursor::new(&mut raw), image::ImageFormat::Tiff)
        .expect("encode tiff");
    raw
}

fn cell(text: &str, col_span: u16, row_span: u16) -> TableCell {
    TableCell {
        col_span,
        row_span,
        align: None,
        valign: TableVerticalAlign::Center,
        bold: false,
        underline: false,
        shading: None,
        inlines: vec![InlineNode::plain(text)],
        span: span(1),
    }
}

#[test]
fn three_line_table_with_merged_header_and_caption_position() {
    let make_table = |style: TableStyleKind, cap_pos: Option<CaptionPosition>| TableBlock {
        label: Some("tbl:main".to_string()),
        caption: Some(vec![InlineNode::plain("主要实验结果对比")]),
        caption_position: cap_pos,
        style,
        repeat_header: true,
        columns: vec![
            TableColumnSpec {
                width_bp: Some(3000),
                align: TextAlignment::Left,
                ..TableColumnSpec::default()
            },
            TableColumnSpec {
                width_bp: Some(3500),
                align: TextAlignment::Center,
                ..TableColumnSpec::default()
            },
            TableColumnSpec {
                width_bp: Some(3500),
                align: TextAlignment::Center,
                ..TableColumnSpec::default()
            },
        ],
        header_rows: vec![
            TableRow {
                is_header: true,
                cant_split: true,
                cells: vec![cell("模型", 1, 2), cell("指标", 2, 1)],
            },
            TableRow {
                is_header: true,
                cant_split: true,
                cells: vec![cell("Precision", 1, 1), cell("Recall", 1, 1)],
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
        note: Some(vec![InlineNode::plain("注：数值越高越好。")]),
        data_source: None,
    };

    let doc = Document {
        title: "Table Test".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![Block {
            id: "blk-tbl-1".to_string(),
            para_id: deterministic_para_id("blk-tbl-1", 0),
            role: SemanticRole::Body,
            kind: BlockKind::Table(Box::new(make_table(TableStyleKind::ThreeLine, None))),
            label: Some("tbl:main".to_string()),
            inlines: Vec::new(),
            span: span(1),
        }],
        ..Document::default()
    };

    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let ctx = CompileContext {
        caption_rules: CaptionRules {
            table_position: CaptionPosition::Above,
            ..CaptionRules::default()
        },
        table_rules: TableRules::default(),
        ..CompileContext::default()
    };
    let report = compile_to_docx_bytes_with_context(&doc, &styles, &ctx).expect("compile");
    validate_docx_bytes(&report.bytes).expect("valid docx");
    let xml = read_zip_text(&report.bytes, "word/document.xml");

    assert!(xml.contains(r#"w:top w:val="single" w:sz="12""#));
    assert!(xml.contains(r#"w:bottom w:val="single" w:sz="12""#));
    assert!(xml.contains(r#"w:insideV w:val="none""#));
    assert!(xml.contains(r#"w:bottom w:val="single" w:sz="6""#)); // header midrule
    assert!(xml.contains("w:tblHeader"));
    assert!(xml.contains("w:cantSplit"));
    assert!(xml.contains("w:tcMar"));
    assert!(xml.contains(r#"w:gridSpan w:val="2""#));
    assert!(xml.contains(r#"w:vMerge w:val="restart""#));
    assert!(xml.contains("<w:vMerge/>"));
    assert!(xml.contains("SEQ Table"));
    assert!(xml.contains("dw_tbl_main"));
    let cap_pos = xml.find("SEQ Table").unwrap();
    let tbl_pos = xml.find("<w:tbl>").unwrap();
    assert!(cap_pos < tbl_pos, "table caption should appear above table");

    // Check Below position + Grid / Plain / Borderless presets
    for style in [
        TableStyleKind::Grid,
        TableStyleKind::Plain,
        TableStyleKind::Borderless,
    ] {
        let doc_b = Document {
            blocks: vec![Block {
                id: "blk-tbl".to_string(),
                para_id: deterministic_para_id("blk-tbl", 0),
                role: SemanticRole::Body,
                kind: BlockKind::Table(Box::new(make_table(style, Some(CaptionPosition::Below)))),
                label: None,
                inlines: Vec::new(),
                span: span(1),
            }],
            ..Document::default()
        };
        let rep = compile_to_docx_bytes_with_context(&doc_b, &styles, &ctx).expect("compile");
        validate_docx_bytes(&rep.bytes).expect("valid");
        let x = read_zip_text(&rep.bytes, "word/document.xml");
        assert!(x.find("SEQ Table").unwrap() > x.find("</w:tbl>").unwrap());
    }
}

#[test]
fn table_rejects_overlap_zero_span_cross_section_and_ragged_rows() {
    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let ctx = CompileContext::default();
    let run = |tbl: TableBlock| {
        let doc = Document {
            blocks: vec![Block {
                id: "t".to_string(),
                para_id: deterministic_para_id("t", 0),
                role: SemanticRole::Body,
                kind: BlockKind::Table(Box::new(tbl)),
                label: None,
                inlines: Vec::new(),
                span: span(1),
            }],
            ..Document::default()
        };
        compile_to_docx_bytes_with_context(&doc, &styles, &ctx)
    };

    // Overlapping merge
    let overlap = TableBlock {
        body_rows: vec![
            TableRow {
                cells: vec![cell("A", 1, 1), cell("B", 1, 2), cell("C", 1, 1)],
                ..TableRow::default()
            },
            TableRow {
                cells: vec![cell("D", 2, 1), cell("E", 1, 1)], // collides with B
                ..TableRow::default()
            },
        ],
        ..TableBlock::default()
    };
    assert!(matches!(run(overlap), Err(OoxmlError::InvalidTable(m)) if m.contains("overlapping")));

    // Zero span
    let zero = TableBlock {
        body_rows: vec![TableRow {
            cells: vec![cell("Z", 0, 1)],
            ..TableRow::default()
        }],
        ..TableBlock::default()
    };
    assert!(matches!(run(zero), Err(OoxmlError::InvalidTable(m)) if m.contains("zero span")));

    // Ragged columns
    let ragged = TableBlock {
        body_rows: vec![
            TableRow {
                cells: vec![cell("A", 1, 1), cell("B", 1, 1)],
                ..TableRow::default()
            },
            TableRow {
                cells: vec![cell("C", 1, 1)],
                ..TableRow::default()
            },
        ],
        ..TableBlock::default()
    };
    assert!(matches!(run(ragged), Err(OoxmlError::InvalidTable(m)) if m.contains("ragged")));

    // Header row_span escaping into body
    let escape = TableBlock {
        header_rows: vec![TableRow {
            is_header: true,
            cells: vec![cell("H", 1, 2)],
            ..TableRow::default()
        }],
        body_rows: vec![TableRow {
            cells: vec![cell("B", 1, 1)],
            ..TableRow::default()
        }],
        ..TableBlock::default()
    };
    assert!(matches!(run(escape), Err(OoxmlError::InvalidTable(m)) if m.contains("exceeds")));
}

#[test]
fn image_embedding_checks_dpi_formats_dedup_and_path_traversal() {
    let dir = temp_project_dir("img");
    fs::write(
        dir.join("assets/high.png"),
        synth_png_with_dpi(1800, 900, 300),
    )
    .unwrap();
    fs::write(
        dir.join("assets/low.jpg"),
        synth_jpeg_with_jfif_dpi(200, 100, 72),
    )
    .unwrap();
    fs::write(dir.join("assets/sample.tiff"), synth_tiff(300, 300)).unwrap();

    let fig = |id: &str, path: &str, width_bp: u16, lbl: Option<&str>| Block {
        id: id.to_string(),
        para_id: deterministic_para_id(id, 0),
        role: SemanticRole::Body,
        kind: BlockKind::Figure(FigureBlock {
            label: lbl.map(str::to_string),
            path: path.to_string(),
            alt: format!("alt {id}"),
            caption: Some(vec![InlineNode::plain(format!("图注 {id}"))]),
            caption_position: None,
            width_bp: Some(width_bp),
            width: None,
            height: None,
            max_height: None,
            min_dpi: Some(300),
            keep_aspect_ratio: true,
            alignment: TextAlignment::Center,
        }),
        label: lbl.map(str::to_string),
        inlines: Vec::new(),
        span: span(10),
    };

    let doc = Document {
        title: "Images".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            fig("f1", "assets/high.png", 9000, Some("fig:high")),
            fig("f2", "assets/high.png", 5000, None), // duplicate asset should reuse media part
            fig("f3", "assets/low.jpg", 8000, Some("fig:low")),
            fig("f4", "assets/sample.tiff", 1500, None),
        ],
        ..Document::default()
    };

    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let ctx = CompileContext {
        project_dir: Some(dir.clone()),
        ..CompileContext::default()
    };
    let report = compile_to_docx_bytes_with_context(&doc, &styles, &ctx).expect("compile");
    validate_docx_bytes(&report.bytes).expect("valid docx");

    assert_eq!(report.image_reports.len(), 4);
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "W3121" && d.message.contains("low.jpg")));

    let doc_xml = read_zip_text(&report.bytes, "word/document.xml");
    assert!(doc_xml.contains("<w:drawing>"));
    assert!(doc_xml.contains("<wp:inline"));
    assert!(doc_xml.contains("<a:blip r:embed="));
    assert!(doc_xml.contains("<pic:pic>"));
    assert!(doc_xml.contains("SEQ Figure"));
    assert!(doc_xml.contains("dw_fig_high"));

    let ct_xml = read_zip_text(&report.bytes, "[Content_Types].xml");
    assert!(ct_xml.contains(r#"Extension="png" ContentType="image/png""#));
    assert!(ct_xml.contains(r#"Extension="jpeg" ContentType="image/jpeg""#));
    assert!(ct_xml.contains(r#"Extension="tiff" ContentType="image/tiff""#));

    let rels_xml = read_zip_text(&report.bytes, "word/_rels/document.xml.rels");
    assert_eq!(rels_xml.matches("media/image").count(), 3); // deduplicated high.png

    // Path traversal must fail fast
    for bad in [
        "../secret.png",
        r"..\..\evil.png",
        "/etc/passwd",
        "C:\\x.png",
    ] {
        let bad_doc = Document {
            blocks: vec![fig("bad", bad, 5000, None)],
            ..Document::default()
        };
        let err = compile_to_docx_bytes_with_context(&bad_doc, &styles, &ctx)
            .expect_err("must reject traversal");
        assert!(matches!(err, OoxmlError::UnsafeAssetPath(_)), "got {err:?}");
    }

    // Missing asset must fail fast
    let miss_doc = Document {
        blocks: vec![fig("miss", "assets/nope.png", 5000, None)],
        ..Document::default()
    };
    assert!(matches!(
        compile_to_docx_bytes_with_context(&miss_doc, &styles, &ctx),
        Err(OoxmlError::ImageError(_))
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tex2word_math_converter_academic_benchmark_and_display_table() {
    let conv = Tex2WordMathConverter::new("SimSun");
    let cases = [
        ("fraction", r"\frac{a+b}{c-d}", "m:f"),
        (
            "integral",
            r"\int_{0}^{\infty} e^{-x^2} dx = \frac{\sqrt{\pi}}{2}",
            "m:nary",
        ),
        ("sum", r"\sum_{i=1}^{n} x_i^2", "m:nary"),
        ("prod", r"\prod_{k=1}^{m} (1 + a_k)", "m:nary"),
        (
            "pmatrix",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            "m:m",
        ),
        (
            "bmatrix",
            r"\begin{bmatrix} 1 & 0 \\ 0 & 1 \end{bmatrix}",
            "m:m",
        ),
        (
            "cases",
            r"f(x) = \begin{cases} x^2 & x \ge 0 \\ -x & x < 0 \end{cases}",
            "m:m",
        ),
        (
            "aligned",
            r"\begin{aligned} y &= ax + b \\ &= c \end{aligned}",
            "m:m",
        ),
        ("greek", r"\alpha + \beta \gamma = \Omega", "α"),
        ("subsup", r"x_{i,j}^{(k+1)}", "m:sSubSup"),
        (
            "accents",
            r"\hat{\theta} + \vec{v} + \bar{x} + \tilde{y}",
            "m:acc",
        ),
        (
            "cjk_text",
            r"\text{损失函数} = \mathcal{L}(\theta)",
            r#"w:eastAsia="SimSun""#,
        ),
        ("root", r"\sqrt[3]{x^2 + y^2}", "m:rad"),
        (
            "limit",
            r"\lim_{n \to \infty} \left(1 + \frac{1}{n}\right)^n = e",
            "m:d",
        ),
    ];

    for (name, latex, expect_tag) in cases {
        let res = conv
            .convert(latex, MathDisplayMode::Display)
            .unwrap_or_else(|e| panic!("formula `{name}` failed: {e}"));
        println!(
            "MATH_BENCH|{name}|ok={}|len={}|has_{expect_tag}={}",
            res.omml_xml.contains("<m:oMathPara>"),
            res.omml_xml.len(),
            res.omml_xml.contains(expect_tag)
        );
        assert!(
            res.omml_xml.contains("<m:oMathPara>"),
            "{name}: {}",
            res.omml_xml
        );
        assert!(
            res.omml_xml.contains(expect_tag),
            "{name}: expected `{expect_tag}` in {}",
            res.omml_xml
        );
        assert!(
            !res.omml_xml.contains("w:drawing"),
            "{name}: must never downgrade to image"
        );
    }

    // StrictError rejects malformed math
    assert!(conv.convert("", MathDisplayMode::Inline).is_err());

    let doc = Document {
        title: "Math".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            Block {
                id: "p1".to_string(),
                para_id: deterministic_para_id("p1", 0),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![
                    InlineNode::plain("行内公式 "),
                    InlineNode::InlineMath(InlineMath {
                        latex: r"\alpha + \beta".to_string(),
                        span: span(1),
                    }),
                    InlineNode::plain("，见 "),
                    InlineNode::CrossRef(CrossRef {
                        target_label: "eq:loss".to_string(),
                        kind: CrossRefTargetKind::Equation,
                        span: span(1),
                    }),
                    InlineNode::plain("。"),
                ],
                span: span(1),
            },
            Block {
                id: "eq1".to_string(),
                para_id: deterministic_para_id("eq1", 1),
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
                span: span(2),
            },
            Block {
                id: "eq-fallback".to_string(),
                para_id: deterministic_para_id("eq-fallback", 2),
                role: SemanticRole::Body,
                kind: BlockKind::DisplayMath(DisplayMathBlock {
                    label: None,
                    latex: r"\frac{1}{2".to_string(), // unclosed brace
                    numbered: false,
                    custom_number: None,
                    fallback_policy: MathFallbackPolicy::AllowFallbackNote,
                }),
                label: None,
                inlines: Vec::new(),
                span: span(3),
            },
        ],
        ..Document::default()
    };

    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let report = compile_to_docx_bytes_with_context(&doc, &styles, &CompileContext::default())
        .expect("compile");
    validate_docx_bytes(&report.bytes).expect("valid docx");
    let xml = read_zip_text(&report.bytes, "word/document.xml");
    assert!(xml.contains("<m:oMath>"));
    assert!(
        !xml.contains("<m:oMathPara>"),
        "numbered display equation inside table cell must unwrap <m:oMathPara>"
    );
    assert!(xml.contains("SEQ Equation"));
    assert!(xml.contains("dw_eq_loss"));
    assert!(xml.contains("REF dw_eq_loss \\h"));
    assert!(xml.contains("OMML conversion fallback"));
    assert!(report.diagnostics.iter().any(|d| d.code == "W3131"));
}

#[test]
fn footnotes_each_page_toc_ref_and_validation() {
    let doc = Document {
        title: "Fields & Footnotes".to_string(),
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
                span: span(1),
            },
            Block {
                id: "sec:intro".to_string(),
                para_id: deterministic_para_id("sec:intro", 1),
                role: SemanticRole::Heading1,
                kind: BlockKind::Heading { level: 1 },
                label: Some("sec:intro".to_string()),
                inlines: vec![InlineNode::plain("引言")],
                span: span(2),
            },
            Block {
                id: "p1".to_string(),
                para_id: deterministic_para_id("p1", 2),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![
                    InlineNode::plain("见第"),
                    InlineNode::CrossRef(CrossRef {
                        target_label: "sec:intro".to_string(),
                        kind: CrossRefTargetKind::Section,
                        span: span(3),
                    }),
                    InlineNode::plain("节"),
                    InlineNode::FootnoteRef(FootnoteRef {
                        id: "fn-1".to_string(),
                        span: span(3),
                    }),
                    InlineNode::plain("。"),
                ],
                span: span(3),
            },
            Block {
                id: "sb".to_string(),
                para_id: deterministic_para_id("sb", 3),
                role: SemanticRole::Body,
                kind: BlockKind::SectionBreak(Box::new(SectionBreakSpec {
                    kind: SectionBreakKind::NextPage,
                    page_config: Some(PageTemplateConfig {
                        columns: 2,
                        ..PageTemplateConfig::default()
                    }),
                    page_number_format: Some(PageNumberFormat::Decimal),
                    page_number_start: Some(1),
                })),
                label: None,
                inlines: Vec::new(),
                span: span(4),
            },
            Block {
                id: "p2".to_string(),
                para_id: deterministic_para_id("p2", 4),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![InlineNode::plain("第二节双栏正文。")],
                span: span(5),
            },
        ],
        footnotes: vec![FootnoteDef {
            id: "fn-1".to_string(),
            inlines: vec![InlineNode::plain("这是原生 Word 脚注内容。")],
            span: span(10),
        }],
        ..Document::default()
    };

    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let ctx = CompileContext {
        footnote_rules: FootnoteRules {
            restart_mode: FootnoteRestartMode::EachPage,
            number_format: FootnoteNumberFormat::LowerRoman,
        },
        ..CompileContext::default()
    };
    let report = compile_to_docx_bytes_with_context(&doc, &styles, &ctx).expect("compile");
    validate_docx_bytes(&report.bytes).expect("valid docx");

    let doc_xml = read_zip_text(&report.bytes, "word/document.xml");
    assert!(
        doc_xml.contains(r#"TOC \o &quot;1-3&quot; \h \z \u"#)
            || doc_xml.contains(r#"TOC \o "1-3" \h \z \u"#),
        "missing TOC field instrText: {doc_xml}"
    );
    assert!(doc_xml.contains(r#"REF dw_sec_intro \h"#));
    assert!(doc_xml.contains(r#"w:footnoteReference w:id="1""#));
    assert!(doc_xml.contains(r#"w:numRestart w:val="eachPage""#));
    assert!(doc_xml.contains(r#"w:numFmt w:val="lowerRoman""#));
    assert!(doc_xml.contains(r#"w:pgNumType w:fmt="decimal" w:start="1""#));

    let settings_xml = read_zip_text(&report.bytes, "word/settings.xml");
    assert!(settings_xml.contains(r#"w:numRestart w:val="eachPage""#));
    assert!(settings_xml.contains(r#"w:numFmt w:val="lowerRoman""#));

    let fn_xml = read_zip_text(&report.bytes, "word/footnotes.xml");
    assert!(fn_xml.contains(r#"w:type="separator" w:id="-1""#));
    assert!(fn_xml.contains(r#"w:type="continuationSeparator" w:id="0""#));
    assert!(fn_xml.contains("这是原生 Word 脚注内容。"));

    // Corrupt footnotes.xml (missing separator) must be rejected by validator
    let mut bad_buf = Cursor::new(Vec::new());
    {
        let mut src = ZipArchive::new(Cursor::new(&report.bytes)).unwrap();
        let mut dst = ZipWriter::new(&mut bad_buf);
        let opts = SimpleFileOptions::default();
        for i in 0..src.len() {
            let mut f = src.by_index(i).unwrap();
            let name = f.name().to_string();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            dst.start_file(&name, opts).unwrap();
            if name == "word/footnotes.xml" {
                dst.write_all(
                    br#"<?xml version="1.0"?><w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#,
                )
                .unwrap();
            } else {
                dst.write_all(&data).unwrap();
            }
        }
        dst.finish().unwrap();
    }
    assert!(matches!(
        validate_docx_bytes(&bad_buf.into_inner()),
        Err(OoxmlError::Footnote(_))
    ));
}

#[test]
fn bibliography_formats_post_process_bracket_modes_and_external_csl() {
    let bibtex = r#"
@article{he2016deep,
  author = {He, Kaiming and Zhang, Xiangyu and Ren, Shaoqing and Sun, Jian},
  title = {Deep Residual Learning for Image Recognition},
  journal = {IEEE Transactions on Pattern Analysis and Machine Intelligence},
  volume = {38},
  number = {4},
  pages = {770--778},
  year = {2016},
  doi = {10.1109/TPAMI.2016.0001}
}

@article{zhang2024zh,
  author = {张三 and 李四 and 王五 and 赵六},
  title = {面向学术文档的原生排版引擎研究},
  journal = {软件学报},
  volume = {35},
  number = {2},
  pages = {100--115},
  year = {2024},
  language = {zh}
}

@article{vaswani2017,
  author = {Vaswani, Ashish and Shazeer, Noam and Parmar, Niki and Uszkoreit, Jakob},
  title = {Attention Is All You Need},
  journal = {Advances in Neural Information Processing Systems},
  year = {2017}
}

@article{unused2020,
  author = {Doe, Jane},
  title = {Uncited Reference},
  journal = {Example Journal},
  year = {2020}
}
"#;

    let keys = extract_bibliography_keys(bibtex, BibliographyFormat::BibTex).expect("keys");
    assert_eq!(keys.len(), 4);
    assert!(keys.contains("he2016deep"));
    assert!(keys.contains("zhang2024zh"));
    assert!(keys.contains("unused2020"));

    // Verify Hayagriva YAML parsing
    let yaml = r#"
smith2023:
  type: article
  title: Clean Academic Publishing
  author: Smith, Alice
  date: 2023
  parent:
    type: periodical
    title: Journal of Typesetting
"#;
    assert!(
        extract_bibliography_keys(yaml, BibliographyFormat::HayagrivaYaml)
            .unwrap()
            .contains("smith2023")
    );

    // Verify CSL-JSON parsing
    let csl_json = r#"[
  {
    "id": "chen2022json",
    "type": "article-journal",
    "title": "基于CSL-JSON的文献管理",
    "author": [{"family": "陈", "given": "明"}],
    "issued": {"date-parts": [[2022]]},
    "container-title": "计算机学报"
  }
]"#;
    assert!(
        extract_bibliography_keys(csl_json, BibliographyFormat::CslJson)
            .unwrap()
            .contains("chen2022json")
    );

    let doc = Document {
        title: "Bib".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            Block {
                id: "p1".to_string(),
                para_id: deterministic_para_id("p1", 0),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![
                    InlineNode::plain("相关工作"),
                    InlineNode::Citation(CitationGroup {
                        items: vec![
                            CitationItem {
                                key: "he2016deep".to_string(),
                                prefix: None,
                                locator: None,
                                suffix: None,
                            },
                            CitationItem {
                                key: "zhang2024zh".to_string(),
                                prefix: None,
                                locator: None,
                                suffix: None,
                            },
                            CitationItem {
                                key: "vaswani2017".to_string(),
                                prefix: None,
                                locator: None,
                                suffix: None,
                            },
                        ],
                        suppress_author: false,
                        span: span(1),
                    }),
                    InlineNode::plain("。"),
                ],
                span: span(1),
            },
            Block {
                id: "bib".to_string(),
                para_id: deterministic_para_id("bib", 1),
                role: SemanticRole::Body,
                kind: BlockKind::BibliographyPlaceholder { title: None },
                label: None,
                inlines: Vec::new(),
                span: span(2),
            },
        ],
        ..Document::default()
    };

    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());

    // 1. Separate mode + GB/T 7714 (default)
    let ctx_sep = CompileContext {
        bibliography_raw: Some((bibtex.to_string(), BibliographyFormat::BibTex)),
        citation_rules: CitationRules {
            style: "gb-t-7714".to_string(),
            bracket_mode: CitationBracketMode::Separate,
            ..CitationRules::default()
        },
        ..CompileContext::default()
    };
    let rep_sep = compile_to_docx_bytes_with_context(&doc, &styles, &ctx_sep).expect("sep");
    validate_docx_bytes(&rep_sep.bytes).unwrap();
    let x_sep = read_zip_text(&rep_sep.bytes, "word/document.xml");
    assert!(x_sep.contains("[1], [2], [3]"));
    assert!(x_sep.contains("et al.")); // English entry
    assert!(x_sep.contains("等.")); // Chinese entry
    assert!(x_sep.contains("[J]."));

    // 2. Merged mode + IEEE
    let ctx_merged = CompileContext {
        bibliography_raw: Some((bibtex.to_string(), BibliographyFormat::BibTex)),
        citation_rules: CitationRules {
            style: "ieee".to_string(),
            bracket_mode: CitationBracketMode::Merged,
            ..CitationRules::default()
        },
        ..CompileContext::default()
    };
    let rep_m = compile_to_docx_bytes_with_context(&doc, &styles, &ctx_merged).expect("merged");
    let x_m = read_zip_text(&rep_m.bytes, "word/document.xml");
    assert!(x_m.contains("[1–3]"));
    assert!(x_m.contains("vol. 38"));

    // 3. Superscript mode
    let ctx_sup = CompileContext {
        bibliography_raw: Some((bibtex.to_string(), BibliographyFormat::BibTex)),
        citation_rules: CitationRules {
            bracket_mode: CitationBracketMode::Superscript,
            ..CitationRules::default()
        },
        ..CompileContext::default()
    };
    let rep_sup = compile_to_docx_bytes_with_context(&doc, &styles, &ctx_sup).expect("sup");
    let x_sup = read_zip_text(&rep_sup.bytes, "word/document.xml");
    assert!(x_sup.contains(r#"w:vertAlign w:val="superscript""#));

    // 4. External custom CSL 1.0.2 XML (rendered via hayagriva BibliographyDriver + language post-process)
    let custom_csl = r#"<?xml version="1.0" encoding="utf-8"?>
<style xmlns="http://purl.org/net/xbiblio/csl" class="in-text" version="1.0">
  <info>
    <title>Minimal Test Numeric</title>
    <id>http://example.org/styles/minimal-test</id>
  </info>
  <locale xml:lang="en">
    <terms>
      <term name="et-al">et al.</term>
    </terms>
  </locale>
  <citation>
    <layout prefix="[" suffix="]" delimiter=", ">
      <text variable="citation-number"/>
    </layout>
  </citation>
  <bibliography et-al-min="4" et-al-use-first="3">
    <layout suffix=".">
      <text variable="citation-number" prefix="[" suffix="] "/>
      <names variable="author" suffix=". ">
        <name delimiter=", "/>
        <et-al term="et-al"/>
      </names>
      <text variable="title"/>
    </layout>
  </bibliography>
</style>"#;
    let ctx_csl = CompileContext {
        bibliography_raw: Some((bibtex.to_string(), BibliographyFormat::BibTex)),
        csl_xml: Some(custom_csl.to_string()),
        ..CompileContext::default()
    };
    let rep_csl = compile_to_docx_bytes_with_context(&doc, &styles, &ctx_csl).expect("csl");
    validate_docx_bytes(&rep_csl.bytes).unwrap();
    let x_csl = read_zip_text(&rep_csl.bytes, "word/document.xml");
    assert!(x_csl.contains("Deep Residual Learning for Image Recognition"));
    assert!(x_csl.contains("等")); // post-processed Chinese entry!

    // 5. Missing citation key fails fast when bibliography database is loaded
    let bad_doc = Document {
        blocks: vec![Block {
            id: "p".to_string(),
            para_id: deterministic_para_id("p", 0),
            role: SemanticRole::Body,
            kind: BlockKind::Paragraph,
            label: None,
            inlines: vec![InlineNode::Citation(CitationGroup {
                items: vec![CitationItem {
                    key: "missing_key".to_string(),
                    prefix: None,
                    locator: None,
                    suffix: None,
                }],
                suppress_author: false,
                span: span(1),
            })],
            span: span(1),
        }],
        ..Document::default()
    };
    assert!(matches!(
        compile_to_docx_bytes_with_context(&bad_doc, &styles, &ctx_sep),
        Err(OoxmlError::Bibliography(_))
    ));
}

#[test]
fn blind_mode_hides_flagged_slots_and_strips_last_modified_by() {
    let doc = Document {
        title: "Blind Test".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            Block {
                id: "ack-slot".to_string(),
                para_id: deterministic_para_id("ack-slot", 0),
                role: SemanticRole::Acknowledgments,
                kind: BlockKind::Slot {
                    slot_kind: SpecialSlotKind::Acknowledgments,
                    lang: None,
                    blind_hide: true,
                    children: vec![Block {
                        id: "ack-p".to_string(),
                        para_id: deterministic_para_id("ack-p", 1),
                        role: SemanticRole::Acknowledgments,
                        kind: BlockKind::Paragraph,
                        label: None,
                        inlines: vec![InlineNode::Text(TextRun::plain("感谢某大学实验室。"))],
                        span: span(1),
                    }],
                },
                label: None,
                inlines: Vec::new(),
                span: span(1),
            },
            Block {
                id: "body-p".to_string(),
                para_id: deterministic_para_id("body-p", 2),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![InlineNode::plain("匿名正文。")],
                span: span(2),
            },
        ],
        ..Document::default()
    };

    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let ctx = CompileContext {
        blind_mode: true,
        ..CompileContext::default()
    };
    let report = compile_to_docx_bytes_with_context(&doc, &styles, &ctx).expect("compile");
    validate_docx_bytes(&report.bytes).unwrap();
    let doc_xml = read_zip_text(&report.bytes, "word/document.xml");
    assert!(!doc_xml.contains("感谢某大学实验室"));
    assert!(doc_xml.contains("匿名正文"));
    let core_xml = read_zip_text(&report.bytes, "docProps/core.xml");
    assert!(!core_xml.contains("cp:lastModifiedBy"));
}

#[test]
fn footnote_each_section_symbol_and_author_year_and_no_inline_locale_csl() {
    let bibtex = r#"
@article{he2016deep,
  author = {He, Kaiming and Zhang, Xiangyu and Ren, Shaoqing and Sun, Jian},
  title = {Deep Residual Learning},
  journal = {TPAMI},
  year = {2016}
}
@article{wang2025zh,
  author = {王一 and 李二 and 张三 and 刘四},
  title = {中文学术排版研究},
  journal = {计算机研究与发展},
  year = {2025},
  language = {zh}
}
"#;
    let doc = Document {
        title: "Modes".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            Block {
                id: "p1".to_string(),
                para_id: deterministic_para_id("p1", 0),
                role: SemanticRole::Body,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![
                    InlineNode::Citation(CitationGroup {
                        items: vec![
                            CitationItem {
                                key: "he2016deep".to_string(),
                                prefix: None,
                                locator: None,
                                suffix: None,
                            },
                            CitationItem {
                                key: "wang2025zh".to_string(),
                                prefix: None,
                                locator: None,
                                suffix: None,
                            },
                        ],
                        suppress_author: false,
                        span: span(1),
                    }),
                    InlineNode::FootnoteRef(FootnoteRef {
                        id: "fn-a".to_string(),
                        span: span(1),
                    }),
                ],
                span: span(1),
            },
            Block {
                id: "bib".to_string(),
                para_id: deterministic_para_id("bib", 1),
                role: SemanticRole::Body,
                kind: BlockKind::BibliographyPlaceholder { title: None },
                label: None,
                inlines: Vec::new(),
                span: span(2),
            },
        ],
        footnotes: vec![FootnoteDef {
            id: "fn-a".to_string(),
            inlines: vec![InlineNode::plain("符号脚注。")],
            span: span(3),
        }],
        ..Document::default()
    };
    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let ctx = CompileContext {
        bibliography_raw: Some((bibtex.to_string(), BibliographyFormat::BibTex)),
        citation_rules: CitationRules {
            bracket_mode: CitationBracketMode::AuthorYear,
            ..CitationRules::default()
        },
        footnote_rules: FootnoteRules {
            restart_mode: FootnoteRestartMode::EachSection,
            number_format: FootnoteNumberFormat::Symbol,
        },
        ..CompileContext::default()
    };
    let rep = compile_to_docx_bytes_with_context(&doc, &styles, &ctx).expect("compile");
    validate_docx_bytes(&rep.bytes).unwrap();
    let xml = read_zip_text(&rep.bytes, "word/document.xml");
    assert!(xml.contains("He et al., 2016"));
    assert!(xml.contains("王一等, 2025"));
    assert!(xml.contains(r#"w:numRestart w:val="eachSect""#));
    assert!(xml.contains(r#"w:numFmt w:val="chicago""#));

    // External CSL without inline <locale> must still expand `et-al` via built-in fallback locale.
    let no_locale_csl = r#"<?xml version="1.0" encoding="utf-8"?>
<style xmlns="http://purl.org/net/xbiblio/csl" class="in-text" version="1.0">
  <info><title>No Locale Test</title><id>http://example.org/no-locale</id></info>
  <citation><layout prefix="[" suffix="]"><text variable="citation-number"/></layout></citation>
  <bibliography et-al-min="4" et-al-use-first="3">
    <layout suffix=".">
      <names variable="author" suffix=". "><name delimiter=", "/><et-al term="et-al"/></names>
      <text variable="title"/>
    </layout>
  </bibliography>
</style>"#;
    let ctx_nl = CompileContext {
        bibliography_raw: Some((bibtex.to_string(), BibliographyFormat::BibTex)),
        csl_xml: Some(no_locale_csl.to_string()),
        ..CompileContext::default()
    };
    let rep_nl = compile_to_docx_bytes_with_context(&doc, &styles, &ctx_nl).expect("csl");
    validate_docx_bytes(&rep_nl.bytes).unwrap();
    let x_nl = read_zip_text(&rep_nl.bytes, "word/document.xml");
    assert!(x_nl.contains("et al."), "missing et al.: {x_nl}");
    assert!(x_nl.contains("等."), "missing 等.: {x_nl}");
}

#[test]
fn v051_regression_math_table_indent_bookmark_scope_and_ack_spacing() {
    let doc = Document {
        title: "v0.5.1 Regressions".to_string(),
        language: "zh-CN".to_string(),
        blocks: vec![
            Block {
                id: "sec:1".to_string(),
                para_id: deterministic_para_id("sec:1", 0),
                role: SemanticRole::Heading1,
                kind: BlockKind::Heading { level: 1 },
                label: Some("sec:1".to_string()),
                inlines: vec![InlineNode::plain("引言")],
                span: span(1),
            },
            Block {
                id: "eq:loss".to_string(),
                para_id: deterministic_para_id("eq:loss", 1),
                role: SemanticRole::Body,
                kind: BlockKind::DisplayMath(DisplayMathBlock {
                    label: Some("eq:loss".to_string()),
                    latex: r"\mathcal{L} = \frac{1}{N} \sum_{i=1}^{N} y_i".to_string(),
                    numbered: true,
                    custom_number: None,
                    fallback_policy: MathFallbackPolicy::StrictError,
                }),
                label: Some("eq:loss".to_string()),
                inlines: Vec::new(),
                span: span(2),
            },
            Block {
                id: "tbl:main".to_string(),
                para_id: deterministic_para_id("tbl:main", 2),
                role: SemanticRole::Body,
                kind: BlockKind::Table(Box::new(TableBlock {
                    label: Some("tbl:main".to_string()),
                    caption: Some(vec![InlineNode::plain("各模块消融实验结果（%）")]),
                    style: TableStyleKind::ThreeLine,
                    columns: vec![TableColumnSpec::default(), TableColumnSpec::default()],
                    header_rows: vec![TableRow {
                        is_header: true,
                        cant_split: true,
                        cells: vec![
                            TableCell {
                                col_span: 1,
                                row_span: 1,
                                align: None,
                                valign: TableVerticalAlign::Center,
                                bold: true,
                                underline: false,
                                shading: None,
                                inlines: vec![InlineNode::plain("模型")],
                                span: span(3),
                            },
                            TableCell {
                                col_span: 1,
                                row_span: 1,
                                align: None,
                                valign: TableVerticalAlign::Center,
                                bold: true,
                                underline: false,
                                shading: None,
                                inlines: vec![InlineNode::plain("准确率")],
                                span: span(3),
                            },
                        ],
                    }],
                    body_rows: vec![TableRow {
                        is_header: false,
                        cant_split: true,
                        cells: vec![
                            TableCell {
                                col_span: 1,
                                row_span: 1,
                                align: None,
                                valign: TableVerticalAlign::Center,
                                bold: false,
                                underline: false,
                                shading: None,
                                inlines: vec![InlineNode::plain("Ours")],
                                span: span(4),
                            },
                            TableCell {
                                col_span: 1,
                                row_span: 1,
                                align: None,
                                valign: TableVerticalAlign::Center,
                                bold: false,
                                underline: false,
                                shading: None,
                                inlines: vec![InlineNode::plain("79.4")],
                                span: span(4),
                            },
                        ],
                    }],
                    ..TableBlock::default()
                })),
                label: Some("tbl:main".to_string()),
                inlines: Vec::new(),
                span: span(3),
            },
            Block {
                id: "fig:acc".to_string(),
                para_id: deterministic_para_id("fig:acc", 3),
                role: SemanticRole::Body,
                kind: BlockKind::Figure(FigureBlock {
                    label: Some("fig:acc".to_string()),
                    path: "assets/fig.png".to_string(),
                    alt: "acc".to_string(),
                    caption: Some(vec![InlineNode::plain("训练收敛曲线图")]),
                    caption_position: None,
                    width_bp: Some(5000),
                    width: None,
                    height: None,
                    max_height: None,
                    min_dpi: Some(150),
                    keep_aspect_ratio: true,
                    alignment: TextAlignment::Center,
                }),
                label: Some("fig:acc".to_string()),
                inlines: Vec::new(),
                span: span(5),
            },
        ],
        ..Document::default()
    };

    let dir = temp_project_dir("v051");
    fs::write(
        dir.join("assets/fig.png"),
        synth_png_with_dpi(600, 300, 150),
    )
    .unwrap();
    let ctx = CompileContext {
        project_dir: Some(dir.clone()),
        ..CompileContext::default()
    };
    let styles = ResolvedStyles::defaults_with_fonts(&FontConfig::default());
    let rep = compile_to_docx_bytes_with_context(&doc, &styles, &ctx).expect("compile");
    let _ = fs::remove_dir_all(&dir);
    validate_docx_bytes(&rep.bytes).expect("valid docx");

    let doc_xml = read_zip_text(&rep.bytes, "word/document.xml");
    // 1. Numbered display equation inside layout table must NOT nest `<m:oMathPara>`.
    assert!(doc_xml.contains("<m:oMath>"));
    assert!(
        !doc_xml.contains("<m:oMathPara>"),
        "numbered table-cell equation should unwrap m:oMathPara"
    );
    // 2. Zero-indent attributes explicitly emitted on table & equation cell paragraphs.
    assert!(doc_xml.contains(r#"w:firstLine="0" w:firstLineChars="0""#));
    assert!(doc_xml.contains(r#"<w:tblCellMar><w:top w:w="0""#));
    // 3. Bookmark ends BEFORE caption text for both table and figure captions.
    let tbl_bm_start = doc_xml.find(r#"w:name="dw_tbl_main""#).expect("tbl bm");
    let tbl_bm_end = doc_xml[tbl_bm_start..]
        .find("<w:bookmarkEnd")
        .expect("tbl bm end")
        + tbl_bm_start;
    let tbl_cap_pos = doc_xml
        .find("各模块消融实验结果（%）")
        .expect("tbl caption text");
    assert!(
        tbl_bm_end < tbl_cap_pos,
        "table bookmarkEnd must precede caption text"
    );

    let fig_bm_start = doc_xml.find(r#"w:name="dw_fig_acc""#).expect("fig bm");
    let fig_bm_end = doc_xml[fig_bm_start..]
        .find("<w:bookmarkEnd")
        .expect("fig bm end")
        + fig_bm_start;
    let fig_cap_pos = doc_xml.find("训练收敛曲线图").expect("fig caption text");
    assert!(
        fig_bm_end < fig_cap_pos,
        "figure bookmarkEnd must precede caption text"
    );

    // 4. Styles emit `w:firstLineChars="0"` for non-indented roles and space_before for Acknowledgments.
    let styles_xml = read_zip_text(&rep.bytes, "word/styles.xml");
    let ack_pos = styles_xml
        .find(r#"w:styleId="Acknowledgments""#)
        .expect("ack style");
    let ack_slice = &styles_xml[ack_pos..ack_pos + 500.min(styles_xml.len() - ack_pos)];
    assert!(
        ack_slice.contains(r#"w:before="240""#),
        "Acknowledgments must have 12pt space_before: {ack_slice}"
    );
    let h1_pos = styles_xml
        .find(r#"w:styleId="Heading1""#)
        .expect("h1 style");
    let h1_slice = &styles_xml[h1_pos..h1_pos + 500.min(styles_xml.len() - h1_pos)];
    assert!(
        h1_slice.contains(r#"w:firstLineChars="0""#),
        "Heading1 must clear firstLineChars: {h1_slice}"
    );
}
