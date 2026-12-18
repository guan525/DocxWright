use dw_model::{
    BlindConfig, Block, BlockKind, CitationBracketMode, Document, ExternalCitationVendor,
    HeadingNumbering, InlineNode, PaperSize, RequiredSlots, SemanticRole, SourceSpan,
    SpecialSlotKind, TextAlignment,
};
use dw_template::{
    apply_template_to_styles, check_required_slots, detect_external_citation_fields_from_bytes,
    detect_template_conflicts, external_citation_diagnostics, extract_shell_docx,
    inject_body_into_shell, inspect_docx_bytes, inspect_docx_bytes_with_guide,
    load_template_package, merge_template_rules, sanitize_docx_file_atomic, sanitize_docx_metadata,
    sanitize_docx_with_report, save_template_package, scan_blind_risks,
    synthetic_elsevier_nn_manifest, synthetic_ieee_tpami_manifest, DocxArchive, TemplateError,
    MAX_ZIP_ENTRIES,
};
use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn build_zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, content) in parts {
            zip.start_file(*name, opts).expect("start zip entry");
            zip.write_all(content).expect("write zip entry");
        }
        zip.finish().expect("finish zip");
    }
    cursor.into_inner()
}

struct SyntheticDocxOptions<'a> {
    pg_w: u32,
    pg_h: u32,
    cols: u8,
    col_gap: u32,
    margin_top: u32,
    margin_bottom: u32,
    margin_left: u32,
    margin_right: u32,
    line_numbers: bool,
    different_first_page: bool,
    even_odd_headers: bool,
    include_external_citations: bool,
    include_cover_and_marker: bool,
    include_comments: bool,
    core_author: &'a str,
    core_company: &'a str,
    body_extra: &'a str,
    header_extra: &'a str,
}

impl<'a> Default for SyntheticDocxOptions<'a> {
    fn default() -> Self {
        Self {
            pg_w: 11906,
            pg_h: 16838,
            cols: 1,
            col_gap: 425,
            margin_top: 1440,
            margin_bottom: 1440,
            margin_left: 1440,
            margin_right: 1440,
            line_numbers: false,
            different_first_page: false,
            even_odd_headers: false,
            include_external_citations: false,
            include_cover_and_marker: false,
            include_comments: false,
            core_author: "Alice Researcher",
            core_company: "Secret Key Lab of AI",
            body_extra: "",
            header_extra: "",
        }
    }
}

fn build_synthetic_docx(opts: &SyntheticDocxOptions<'_>) -> Vec<u8> {
    let comments_ct = if opts.include_comments {
        r#"<Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/>"#
    } else {
        ""
    };
    let content_types = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
  <Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/>
  {comments_ct}
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
</Types>"#
    );

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>"#;

    let comments_rel = if opts.include_comments {
        r#"<Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#
    } else {
        ""
    };
    let doc_rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>
  <Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
  {comments_rel}
</Relationships>"#
    );

    let even_odd_tag = if opts.even_odd_headers {
        "<w:evenAndOddHeaders/>"
    } else {
        ""
    };
    let settings_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  {even_odd_tag}
</w:settings>"#
    );

    let numbering_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0"><w:numFmt w:val="upperRoman"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num>
</w:numbering>"#;

    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="SimSun" w:cs="Calibri"/>
        <w:sz w:val="22"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault>
      <w:pPr>
        <w:spacing w:after="120" w:line="276" w:lineRule="auto"/>
      </w:pPr>
    </w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:rPr>
      <w:rFonts w:ascii="Times New Roman" w:eastAsia="SimSun"/>
      <w:sz w:val="21"/>
    </w:rPr>
    <w:pPr>
      <w:jc w:val="both"/>
      <w:ind w:firstLine="240"/>
    </w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr>
      <w:jc w:val="center"/>
      <w:spacing w:before="240" w:after="80"/>
      <w:keepNext/>
      <w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:smallCaps/>
      <w:sz w:val="20"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="Heading1"/>
    <w:rPr><w:b w:val="0"/><w:i/></w:rPr>
    <w:pPr><w:jc w:val="left"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/>
    <w:basedOn w:val="Normal"/>
    <w:rPr><w:b/><w:sz w:val="20"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading4">
    <w:name w:val="heading 4"/>
    <w:basedOn w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading5">
    <w:name w:val="heading 5"/>
    <w:basedOn w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading6">
    <w:name w:val="heading 6"/>
    <w:basedOn w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Abstract">
    <w:name w:val="Abstract"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:ind w:left="420" w:right="420"/></w:pPr>
    <w:rPr><w:sz w:val="18"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="BlockQuote">
    <w:name w:val="Block Quote"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:ind w:left="567"/></w:pPr>
    <w:rPr><w:i/><w:color w:val="333333"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Caption">
    <w:name w:val="Caption"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:jc w:val="center"/></w:pPr>
    <w:rPr><w:sz w:val="16"/></w:rPr>
  </w:style>
</w:styles>"#;

    let ln_tag = if opts.line_numbers {
        r#"<w:lnNumType w:countBy="1" w:restart="continuous"/>"#
    } else {
        ""
    };
    let title_pg_tag = if opts.different_first_page {
        "<w:titlePg/>"
    } else {
        ""
    };
    let cite_blocks = if opts.include_external_citations {
        r#"<w:p w14:paraId="00000010">
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> ADDIN ZOTERO_ITEM </w:instrText></w:r>
      <w:r><w:instrText xml:space="preserve">CSL_CITATION {"citationItems":[{"id":1}]} </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>[1]</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
    </w:p>
    <w:p w14:paraId="00000011">
      <w:fldSimple w:instr=" ADDIN EN.CITE &lt;EndNote&gt;&lt;Cite&gt;&lt;Author&gt;He&lt;/Author&gt;&lt;/Cite&gt;&lt;/EndNote&gt; ">
        <w:r><w:t>[2]</w:t></w:r>
      </w:fldSimple>
    </w:p>"#
    } else {
        ""
    };

    let cover_blocks = if opts.include_cover_and_marker {
        r#"<w:p w14:paraId="00000001"><w:r><w:t>SYNTHETIC COVER PAGE</w:t></w:r></w:p>
    <w:p w14:paraId="00000002"><w:r><w:t>ORIGINALITY DECLARATION</w:t></w:r></w:p>
    <w:p w14:paraId="00000003"><w:r><w:t>{{BODY}}</w:t></w:r></w:p>"#
    } else {
        ""
    };

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
  <w:body>
    {cover_blocks}
    <w:p w14:paraId="0000000A"><w:r><w:t>Sample Template Body</w:t></w:r></w:p>
    {cite_blocks}
    {}
    <w:sectPr>
      <w:headerReference w:type="default" r:id="rId3"/>
      <w:footerReference w:type="default" r:id="rId4"/>
      <w:pgSz w:w="{}" w:h="{}"/>
      <w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="{}" w:space="{}"/>
      {ln_tag}
      {title_pg_tag}
    </w:sectPr>
  </w:body>
</w:document>"#,
        opts.body_extra,
        opts.pg_w,
        opts.pg_h,
        opts.margin_top,
        opts.margin_right,
        opts.margin_bottom,
        opts.margin_left,
        opts.cols,
        opts.col_gap
    );

    let header_cite = if opts.include_external_citations {
        r#"<w:p w14:paraId="00000020"><w:fldSimple w:instr="ADDIN NE.Ref {id:42}"><w:r><w:t>[3]</w:t></w:r></w:fldSimple></w:p>"#
    } else {
        ""
    };
    let header_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
       xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
  <w:p w14:paraId="0000001F"><w:r><w:t>Running Header {}</w:t></w:r></w:p>
  {header_cite}
</w:hdr>"#,
        opts.header_extra
    );

    let footer_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p><w:r><w:t>Page Footer</w:t></w:r></w:p>
</w:ftr>"#;

    let fn_cite = if opts.include_external_citations {
        r#"<w:footnote w:id="1">
    <w:p w14:paraId="00000030">
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> ADDIN Mendeley Citation </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>[4]</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
    </w:p>
  </w:footnote>
  <w:footnote w:id="2">
    <w:p w14:paraId="00000031">
      <w:fldSimple w:instr="ADDIN CSL_CITATION {&quot;id&quot;:99}"><w:r><w:t>[5]</w:t></w:r></w:fldSimple>
    </w:p>
  </w:footnote>"#
    } else {
        ""
    };
    let footnotes_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
             xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
  <w:footnote w:type="separator" w:id="-1"><w:p/></w:footnote>
  <w:footnote w:type="continuationSeparator" w:id="0"><w:p/></w:footnote>
  {fn_cite}
</w:footnotes>"#
    );

    let comments_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
  <w:comment w:id="1" w:author="Prof. Zhang" w:initials="PZ">
    <w:p w14:paraId="00000040"><w:r><w:t>Please double-check grant 62400001 from Secret Key Lab of AI.</w:t></w:r></w:p>
  </w:comment>
</w:comments>"#;

    let core_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
                   xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>Synthetic Research Paper</dc:title>
  <dc:creator>{}</dc:creator>
  <cp:lastModifiedBy>Dr. Bob Supervisor</cp:lastModifiedBy>
  <dc:description>Internal draft for Tsinghua University</dc:description>
  <dc:subject>Grant-62400001</dc:subject>
</cp:coreProperties>"#,
        opts.core_author
    );

    let app_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>DocxWright Synthetic Builder</Application>
  <Company>{}</Company>
  <Manager>Dean Carol</Manager>
</Properties>"#,
        opts.core_company
    );

    let mut parts: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/settings.xml", settings_xml.as_bytes()),
        ("word/numbering.xml", numbering_xml.as_bytes()),
        ("word/styles.xml", styles_xml.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
        ("word/header1.xml", header_xml.as_bytes()),
        ("word/footer1.xml", footer_xml.as_bytes()),
        ("word/footnotes.xml", footnotes_xml.as_bytes()),
        ("docProps/core.xml", core_xml.as_bytes()),
        ("docProps/app.xml", app_xml.as_bytes()),
    ];
    if opts.include_comments {
        parts.push(("word/comments.xml", comments_xml.as_bytes()));
    }
    build_zip(&parts)
}

fn slot_block(id: &str, kind: SpecialSlotKind, role: SemanticRole, text: &str) -> Block {
    Block {
        id: id.to_string(),
        para_id: "00000001".to_string(),
        role,
        kind: BlockKind::Slot {
            slot_kind: kind,
            lang: None,
            blind_hide: false,
            children: vec![Block {
                id: format!("{id}-p"),
                para_id: "00000002".to_string(),
                role,
                kind: BlockKind::Paragraph,
                label: None,
                inlines: vec![InlineNode::plain(text)],
                span: SourceSpan::new("paper.md", 1, 1),
            }],
        },
        label: None,
        inlines: Vec::new(),
        span: SourceSpan::new("paper.md", 1, 1),
    }
}

fn base_paper_doc(extra_blocks: Vec<Block>) -> Document {
    let mut blocks = vec![
        slot_block(
            "abs",
            SpecialSlotKind::Abstract,
            SemanticRole::Abstract,
            "A compact method.",
        ),
        Block {
            id: "sec1".to_string(),
            para_id: "00000003".to_string(),
            role: SemanticRole::Heading1,
            kind: BlockKind::Heading { level: 1 },
            label: Some("sec:intro".to_string()),
            inlines: vec![InlineNode::plain("Introduction")],
            span: SourceSpan::new("paper.md", 5, 1),
        },
        Block {
            id: "refs".to_string(),
            para_id: "00000004".to_string(),
            role: SemanticRole::Bibliography,
            kind: BlockKind::BibliographyPlaceholder { title: None },
            label: None,
            inlines: Vec::new(),
            span: SourceSpan::new("paper.md", 10, 1),
        },
    ];
    blocks.extend(extra_blocks);
    Document {
        title: "Touchstone Paper".to_string(),
        language: "en-US".to_string(),
        blocks,
        footnotes: Vec::new(),
        ..Document::default()
    }
}

#[test]
fn inspect_extracts_geometry_styles_numbering_headers_and_draft_manifest() {
    let bytes = build_synthetic_docx(&SyntheticDocxOptions {
        pg_w: 12240,
        pg_h: 15840,
        cols: 2,
        col_gap: 288, // 0.2in
        margin_top: 1080,
        margin_bottom: 1440,
        margin_left: 900,
        margin_right: 900,
        line_numbers: false,
        different_first_page: true,
        even_odd_headers: true,
        ..SyntheticDocxOptions::default()
    });

    let report = inspect_docx_bytes("IEEE_Sample.docx", &bytes).expect("inspect ok");
    assert_eq!(report.detected_page.size, PaperSize::Letter);
    assert_eq!(report.detected_page.columns, 2);
    assert_eq!(report.detected_page.column_gap.twips, 288);
    assert_eq!(report.detected_page.margins.top.twips, 1080);
    assert_eq!(report.detected_page.margins.left.twips, 900);
    assert!(!report.detected_page.line_numbers);
    assert!(report.detected_page.different_first_page);
    assert!(report.detected_page.even_odd_headers);
    assert_eq!(
        report.detected_headers_footers.header_odd.as_deref(),
        Some("Running Header")
    );
    assert_eq!(
        report.detected_headers_footers.footer_odd.as_deref(),
        Some("Page Footer")
    );

    assert_eq!(report.detected_fonts.ascii, "Times New Roman");
    assert_eq!(report.detected_fonts.east_asia, "SimSun");
    assert_eq!(report.detected_fonts.body_size_half_pt, 21);

    // Inheritance + numbering check across Heading1..6, Normal, Abstract, BlockQuote, Caption.
    for key in [
        "heading.level1",
        "heading.level2",
        "heading.level3",
        "heading.level4",
        "heading.level5",
        "heading.level6",
        "body",
        "abstract",
        "quote",
        "caption.figure",
        "caption.table",
    ] {
        assert!(
            report.detected_styles.contains_key(key),
            "missing extracted style `{key}`"
        );
    }

    let h1 = &report.detected_styles["heading.level1"];
    assert_eq!(h1.size_half_pt, Some(20));
    assert_eq!(h1.bold, Some(true));
    assert_eq!(h1.small_caps, Some(true));
    assert_eq!(h1.alignment, Some(TextAlignment::Center));
    assert_eq!(h1.numbering, Some(HeadingNumbering::RomanUpper));

    let h2 = &report.detected_styles["heading.level2"];
    assert_eq!(h2.bold, Some(false));
    assert_eq!(h2.italic, Some(true));
    assert_eq!(h2.size_half_pt, Some(20)); // inherited from Heading1!

    assert_eq!(report.draft_manifest.meta.slug, "ieee-sample");
    assert_eq!(report.draft_manifest.captions.size_half_pt, 16);

    // Draft manifest must round-trip cleanly through TOML and JSON.
    let toml_text = toml::to_string_pretty(&report.draft_manifest).expect("serialize toml");
    let reparsed: dw_model::TemplateManifest = toml::from_str(&toml_text).expect("parse toml");
    assert_eq!(reparsed.page.size, PaperSize::Letter);
    assert_eq!(reparsed.page.columns, 2);
    let json_text = serde_json::to_string(&report).expect("serialize report json");
    let reparsed_report: dw_model::TemplateInspectionReport =
        serde_json::from_str(&json_text).expect("parse report json");
    assert_eq!(reparsed_report.detected_page.columns, 2);
}

#[test]
fn detects_third_party_citation_fields_across_body_header_and_footnotes() {
    let bytes = build_synthetic_docx(&SyntheticDocxOptions {
        include_external_citations: true,
        ..SyntheticDocxOptions::default()
    });

    let fields = detect_external_citation_fields_from_bytes(&bytes).expect("scan ok");
    assert_eq!(fields.len(), 5, "unexpected fields: {fields:#?}");

    assert!(fields
        .iter()
        .any(|f| f.vendor == ExternalCitationVendor::Zotero
            && f.part_name == "word/document.xml"
            && f.para_id.as_deref() == Some("00000010")));
    assert!(fields
        .iter()
        .any(|f| f.vendor == ExternalCitationVendor::EndNote
            && f.part_name == "word/document.xml"
            && f.para_id.as_deref() == Some("00000011")));
    assert!(fields
        .iter()
        .any(|f| f.vendor == ExternalCitationVendor::NoteExpress
            && f.part_name == "word/header1.xml"));
    assert!(fields.iter().any(
        |f| f.vendor == ExternalCitationVendor::Mendeley && f.part_name == "word/footnotes.xml"
    ));
    assert!(fields
        .iter()
        .any(|f| f.vendor == ExternalCitationVendor::Unknown
            && f.instr_text.contains("ADDIN CSL_CITATION")));

    let diags = external_citation_diagnostics(&fields);
    assert_eq!(diags.len(), 5);
    assert!(diags.iter().all(|d| d.code == "W4101" && d.is_warning()));
}

#[test]
fn touchstone_conflict_detection_between_docx_and_written_guide() {
    // Sample .docx follows A4 / single-column / line numbers (Elsevier-like),
    // while written guide is IEEE TPAMI (Letter / two-column / no line numbers).
    let elsevier_docx = build_synthetic_docx(&SyntheticDocxOptions {
        pg_w: 11906,
        pg_h: 16838,
        cols: 1,
        margin_top: 1440,
        margin_bottom: 1440,
        margin_left: 1440,
        margin_right: 1440,
        line_numbers: true,
        include_external_citations: true,
        ..SyntheticDocxOptions::default()
    });

    let ieee_guide = synthetic_ieee_tpami_manifest();
    let report = inspect_docx_bytes_with_guide("mismatch.docx", &elsevier_docx, Some(&ieee_guide))
        .expect("inspect with guide");

    assert!(!report.detected_external_citations.is_empty());
    let conflict_fields: Vec<&str> = report.conflicts.iter().map(|c| c.field.as_str()).collect();
    for expected in [
        "page.size",
        "page.columns",
        "page.line_numbers",
        "page.margins.top",
        "page.margins.left",
        "fonts.body_size_half_pt",
    ] {
        assert!(
            conflict_fields.contains(&expected),
            "expected conflict `{expected}`, got {conflict_fields:?}"
        );
    }

    let (merged_guide, conflicts) = merge_template_rules(&report.draft_manifest, &ieee_guide, true);
    assert_eq!(conflicts.len(), report.conflicts.len());
    assert_eq!(merged_guide.page.size, PaperSize::Letter);
    assert_eq!(merged_guide.page.columns, 2);
    assert_eq!(
        merged_guide.citations.bracket_mode,
        CitationBracketMode::Separate
    );

    let (merged_docx, _) = merge_template_rules(&report.draft_manifest, &ieee_guide, false);
    assert_eq!(merged_docx.page.size, PaperSize::A4);
    assert_eq!(merged_docx.page.columns, 1);
    // Semantic guideline fields not encoded in styles.xml are still preserved from guide.
    assert_eq!(
        merged_docx.required_slots.sections,
        vec!["abstract", "references", "biographies"]
    );

    let resolved = apply_template_to_styles(&ieee_guide, None);
    assert_eq!(resolved.page.paper_size, PaperSize::Letter);
    assert_eq!(resolved.page.columns, 2);
    assert_eq!(
        resolved.role(SemanticRole::Heading1).numbering,
        HeadingNumbering::RomanUpper
    );
    assert!(detect_template_conflicts(&ieee_guide, &ieee_guide).is_empty());
}

#[test]
fn touchstone_dual_journal_required_slots_validation() {
    let ieee = synthetic_ieee_tpami_manifest();
    let elsevier = synthetic_elsevier_nn_manifest();

    // Base manuscript lacks biographies, highlights, and credit.
    let minimal_doc = base_paper_doc(Vec::new());
    let ieee_diags = check_required_slots(&minimal_doc, &ieee.required_slots);
    assert_eq!(ieee_diags.len(), 1);
    assert_eq!(ieee_diags[0].code, "E4010");
    assert!(ieee_diags[0].message.contains("biographies"));

    let els_diags = check_required_slots(&minimal_doc, &elsevier.required_slots);
    assert_eq!(els_diags.len(), 2);
    assert!(els_diags.iter().any(|d| d.message.contains("highlights")));
    assert!(els_diags.iter().any(|d| d.message.contains("credit")));

    // Adding all slots makes the same manuscript satisfy both top-journal manifests.
    let complete_doc = base_paper_doc(vec![
        slot_block(
            "hl",
            SpecialSlotKind::Highlights,
            SemanticRole::Highlights,
            "Novel architecture.",
        ),
        slot_block(
            "cr",
            SpecialSlotKind::Credit,
            SemanticRole::Credit,
            "Conceptualization, Writing.",
        ),
        slot_block(
            "bio",
            SpecialSlotKind::Biographies,
            SemanticRole::Biographies,
            "Author received the Ph.D. degree.",
        ),
    ]);
    assert!(check_required_slots(&complete_doc, &ieee.required_slots).is_empty());
    assert!(check_required_slots(&complete_doc, &elsevier.required_slots).is_empty());

    // Empty declared slot yields warning W4110 instead of silent pass.
    let empty_hl_doc = base_paper_doc(vec![Block {
        id: "hl-empty".to_string(),
        para_id: "00000009".to_string(),
        role: SemanticRole::Highlights,
        kind: BlockKind::Slot {
            slot_kind: SpecialSlotKind::Highlights,
            lang: None,
            blind_hide: false,
            children: Vec::new(),
        },
        label: None,
        inlines: Vec::new(),
        span: SourceSpan::new("paper.md", 12, 1),
    }]);
    let warn_diags = check_required_slots(
        &empty_hl_doc,
        &RequiredSlots {
            sections: vec!["highlights".to_string()],
        },
    );
    assert_eq!(warn_diags.len(), 1);
    assert_eq!(warn_diags[0].code, "W4110");
}

#[test]
fn shell_extraction_body_injection_and_template_package_round_trip() {
    let shell_src = build_synthetic_docx(&SyntheticDocxOptions {
        pg_w: 12240,
        pg_h: 15840,
        cols: 2,
        include_cover_and_marker: true,
        include_external_citations: true,
        ..SyntheticDocxOptions::default()
    });

    let extracted = extract_shell_docx(&shell_src).expect("extract shell");
    assert_eq!(extracted.external_citation_fields.len(), 5);
    assert_eq!(extracted.diagnostics.len(), 5);

    let injected = inject_body_into_shell(
        &extracted.bytes,
        r#"<w:p w14:paraId="0000BEEF"><w:r><w:t>Injected Manuscript Content</w:t></w:r></w:p>"#,
        Some("{{BODY}}"),
    )
    .expect("inject body");
    assert_eq!(injected.external_citation_fields.len(), 5);

    let injected_archive = DocxArchive::from_bytes(&injected.bytes).expect("valid output docx");
    let doc_xml = std::str::from_utf8(injected_archive.get("word/document.xml").unwrap()).unwrap();
    assert!(doc_xml.contains("SYNTHETIC COVER PAGE"));
    assert!(doc_xml.contains("ORIGINALITY DECLARATION"));
    assert!(doc_xml.contains("Injected Manuscript Content"));
    assert!(!doc_xml.contains("{{BODY}}"));
    assert!(!doc_xml.contains("Sample Template Body"));
    assert!(doc_xml.contains("<w:sectPr>"));
    assert!(doc_xml.contains("w:w=\"12240\""));

    // Marker missing must Fail-Fast.
    let err = inject_body_into_shell(
        &extracted.bytes,
        r#"<w:p><w:r><w:t>X</w:t></w:r></w:p>"#,
        Some("{{MISSING_MARKER}}"),
    )
    .expect_err("missing marker must fail");
    assert!(matches!(err, TemplateError::InvalidDocumentXml(_)));

    // Malformed XML fragment must Fail-Fast.
    let err = inject_body_into_shell(&extracted.bytes, "<w:p><w:unclosed>", None)
        .expect_err("malformed fragment must fail");
    assert!(matches!(err, TemplateError::Xml { .. }));

    // Save & load package round-trip in temp dir (cleaned automatically on drop).
    let tmp = TempDirGuard::new("dw_tpl_pkg");
    let mut manifest = synthetic_ieee_tpami_manifest();
    manifest.shell_path = Some("shell.docx".to_string());
    let saved_toml = save_template_package(
        tmp.path(),
        &manifest,
        Some(&extracted.bytes),
        Some("# Submission Checklist\n- Check biographies.\n"),
    )
    .expect("save package");
    assert!(saved_toml.is_file());

    let loaded = load_template_package(tmp.path()).expect("load package");
    assert!(loaded.has_shell_docx);
    assert!(loaded.checklist_path.is_some());
    assert_eq!(loaded.manifest.meta.slug, "ieee-tpami-synthetic");
    assert_eq!(loaded.external_citation_fields.len(), 5);
}

#[test]
fn blind_review_metadata_stripping_and_residual_keyword_scan() {
    let dirty_docx = build_synthetic_docx(&SyntheticDocxOptions {
        include_comments: true,
        core_author: "Alice Researcher",
        core_company: "Secret Key Lab of AI",
        body_extra: r#"<w:p w14:paraId="00000055"><w:r><w:t>Funded by Tsinghua University grant 62400001.</w:t></w:r></w:p>"#,
        header_extra: "Secret Key Lab of AI",
        ..SyntheticDocxOptions::default()
    });

    let blind_cfg = BlindConfig {
        hidden_slots: vec!["acknowledgments".to_string()],
        strip_metadata_fields: Vec::new(), // uses DEFAULT_STRIP_METADATA_FIELDS
        forbidden_keywords: vec![
            "Tsinghua University".to_string(),
            "Secret Key Lab of AI".to_string(),
            "62400001".to_string(),
        ],
    };

    // Pre-sanitize scan catches metadata, body, header, comments, and author attribution.
    let pre_diags = scan_blind_risks(&dirty_docx, &blind_cfg).expect("scan ok");
    assert!(pre_diags
        .iter()
        .any(|d| d.file == "docProps/core.xml" && d.code == "E4020"));
    assert!(pre_diags
        .iter()
        .any(|d| d.file == "docProps/app.xml" && d.code == "E4020"));
    assert!(pre_diags
        .iter()
        .any(|d| d.file == "word/header1.xml" && d.code == "E4020"));
    assert!(pre_diags
        .iter()
        .any(|d| d.file == "word/comments.xml" && d.code == "W4120"));

    let clean_bytes = sanitize_docx_metadata(&dirty_docx, &blind_cfg).expect("sanitize ok");
    let clean_archive = DocxArchive::from_bytes(&clean_bytes).expect("valid zip/xml");
    let core_xml = std::str::from_utf8(clean_archive.get("docProps/core.xml").unwrap()).unwrap();
    assert!(!core_xml.contains("Alice Researcher"));
    assert!(!core_xml.contains("Dr. Bob Supervisor"));
    assert!(!core_xml.contains("Tsinghua University"));
    assert!(!core_xml.contains("Grant-62400001"));
    assert!(core_xml.contains("Synthetic Research Paper")); // title preserved

    let app_xml = std::str::from_utf8(clean_archive.get("docProps/app.xml").unwrap()).unwrap();
    assert!(!app_xml.contains("Secret Key Lab of AI"));
    assert!(!app_xml.contains("Dean Carol"));

    let report = sanitize_docx_with_report(&dirty_docx, &blind_cfg).expect("report ok");
    assert_eq!(report.stripped_fields.len(), 6);
    // Metadata fields are gone, while body/header/comment leaks remain flagged.
    assert!(!report
        .residual_diagnostics
        .iter()
        .any(|d| d.file.starts_with("docProps/")));
    assert!(report
        .residual_diagnostics
        .iter()
        .any(|d| d.file == "word/document.xml" && d.code == "E4020"));
    assert!(report
        .residual_diagnostics
        .iter()
        .any(|d| d.file == "word/header1.xml" && d.code == "E4020"));
    assert!(report
        .residual_diagnostics
        .iter()
        .any(|d| d.file == "word/comments.xml" && d.code == "E4020"));
    assert!(report
        .residual_diagnostics
        .iter()
        .any(|d| d.file == "word/comments.xml" && d.code == "W4120"));

    // Atomic file sanitization helper test.
    let tmp = TempDirGuard::new("dw_blind_atomic");
    let file_path = tmp.path().join("paper.docx");
    fs::write(&file_path, &dirty_docx).expect("write seed");
    let file_report = sanitize_docx_file_atomic(&file_path, &blind_cfg).expect("atomic sanitize");
    assert_eq!(file_report.stripped_fields.len(), 6);
    let post_bytes = fs::read(&file_path).expect("read sanitized");
    let post_archive = DocxArchive::from_bytes(&post_bytes).expect("valid sanitized zip");
    let post_core = std::str::from_utf8(post_archive.get("docProps/core.xml").unwrap()).unwrap();
    assert!(!post_core.contains("Alice Researcher"));
}

#[test]
fn rejects_zip_security_violations() {
    // 1. Path traversal entry
    let traversal = build_zip(&[("../evil.xml", b"<x/>")]);
    assert!(matches!(
        inspect_docx_bytes("evil.docx", &traversal),
        Err(TemplateError::UnsafeEntryPath(_))
    ));

    // 2. Backslash / absolute path
    let backslash = build_zip(&[("word\\document.xml", b"<x/>")]);
    assert!(matches!(
        inspect_docx_bytes("bs.docx", &backslash),
        Err(TemplateError::UnsafeEntryPath(_))
    ));

    // 3. Entry count bomb (> MAX_ZIP_ENTRIES)
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();
        for i in 0..=MAX_ZIP_ENTRIES {
            zip.start_file(format!("p_{i}.xml"), opts).unwrap();
            zip.write_all(b"<x/>").unwrap();
        }
        zip.finish().unwrap();
    }
    assert!(matches!(
        inspect_docx_bytes("bomb.docx", &cursor.into_inner()),
        Err(TemplateError::LimitExceeded(_))
    ));

    // 4. Broken XML inside archive
    let broken_xml = build_zip(&[("word/document.xml", b"<w:document><w:body>")]);
    assert!(matches!(
        inspect_docx_bytes("broken.docx", &broken_xml),
        Err(TemplateError::Xml { .. })
    ));

    // 5. Template manifest path traversal check
    let tmp = TempDirGuard::new("dw_tpl_escape");
    let mut bad = synthetic_ieee_tpami_manifest();
    bad.shell_path = Some("../escape.docx".to_string());
    assert!(matches!(
        save_template_package(tmp.path(), &bad, None, None),
        Err(TemplateError::UnsafeTemplatePath(_))
    ));

    // 6. Single-entry uncompressed size limit (> 32 MiB)
    let oversized = vec![b'A'; (dw_template::MAX_ENTRY_UNCOMPRESSED_BYTES as usize) + 1];
    let oversized_zip = build_zip(&[("word/document.xml", &oversized)]);
    assert!(matches!(
        inspect_docx_bytes("huge.docx", &oversized_zip),
        Err(TemplateError::LimitExceeded(_))
    ));
}

#[test]
fn inject_without_marker_and_blind_nested_textbox_chinese_keywords() {
    // Inject with `preserve_prefix_until_marker = None` replaces body while keeping sectPr.
    let shell = build_synthetic_docx(&SyntheticDocxOptions {
        pg_w: 11906,
        pg_h: 16838,
        cols: 2,
        include_cover_and_marker: true,
        body_extra: r#"<w:p w14:paraId="00000077"><w:drawing><w:txbxContent><w:p w14:paraId="00000078"><w:r><w:t>某某大学重点实验室</w:t></w:r></w:p></w:txbxContent></w:drawing><w:r><w:t>外层段落含基金号NSFC-999999。</w:t></w:r></w:p>"#,
        ..SyntheticDocxOptions::default()
    });
    let replaced = inject_body_into_shell(
        &shell,
        r#"<w:p w14:paraId="0000CAFE"><w:r><w:t>Fresh Body Only</w:t></w:r></w:p>"#,
        None,
    )
    .expect("inject without marker");
    let replaced_archive = DocxArchive::from_bytes(&replaced.bytes).expect("valid zip");
    let doc_xml = std::str::from_utf8(replaced_archive.get("word/document.xml").unwrap()).unwrap();
    assert!(!doc_xml.contains("SYNTHETIC COVER PAGE"));
    assert!(!doc_xml.contains("Sample Template Body"));
    assert!(doc_xml.contains("Fresh Body Only"));
    assert!(doc_xml.contains("w:num=\"2\""));

    // Nested textbox + outer paragraph Chinese keywords + custom strip field (`dc:title`).
    let cfg = BlindConfig {
        hidden_slots: Vec::new(),
        strip_metadata_fields: vec!["dc:title".to_string()],
        forbidden_keywords: vec!["某某大学".to_string(), "NSFC-999999".to_string()],
    };
    let report = sanitize_docx_with_report(&shell, &cfg).expect("sanitize ok");
    let core_xml = std::str::from_utf8(
        DocxArchive::from_bytes(&report.bytes)
            .unwrap()
            .get("docProps/core.xml")
            .unwrap(),
    )
    .unwrap()
    .to_string();
    assert!(!core_xml.contains("Synthetic Research Paper"));
    assert!(report.residual_diagnostics.iter().any(|d| {
        d.code == "E4020" && d.message.contains("00000078") && d.message.contains("某某大学")
    }));
    assert!(report.residual_diagnostics.iter().any(|d| {
        d.code == "E4020" && d.message.contains("00000077") && d.message.contains("NSFC-999999")
    }));
}
