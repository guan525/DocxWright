use dw_ooxml::validate_docx_file;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_docxwright")
}

fn temp_project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dw_phase3_cli_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp project");
    dir
}

fn read_zip_part(path: &Path, part: &str) -> String {
    let file = File::open(path).expect("open docx");
    let mut zip = ZipArchive::new(file).expect("read zip");
    let mut text = String::new();
    zip.by_name(part)
        .expect("part exists")
        .read_to_string(&mut text)
        .expect("read xml");
    text
}

fn write_synthetic_zotero_docx(path: &Path) {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();
        zip.start_file("[Content_Types].xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#,
        )
        .unwrap();
        zip.start_file("_rels/.rels", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
        )
        .unwrap();
        zip.start_file("word/_rels/document.xml.rels", opts)
            .unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
        )
        .unwrap();
        zip.start_file("word/styles.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>
</w:styles>"#,
        )
        .unwrap();
        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:instrText xml:space="preserve"> ADDIN ZOTERO_ITEM CSL_CITATION {"id":"demo"} </w:instrText></w:r>
      <w:r><w:t>[1]</w:t></w:r>
    </w:p>
    <w:sectPr>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1080" w:right="900" w:bottom="1440" w:left="900" w:header="720" w:footer="720" w:gutter="0"/>
      <w:cols w:num="2" w:space="288"/>
    </w:sectPr>
  </w:body>
</w:document>"#,
        )
        .unwrap();
        zip.finish().unwrap();
    }
    fs::write(path, buf.into_inner()).unwrap();
}

fn setup_shared_dual_journal_project(dir: &Path) {
    fs::create_dir_all(dir.join("manuscript")).unwrap();
    fs::write(
        dir.join("references.bib"),
        r#"@article{he2016deep,
  title={Deep Residual Learning},
  author={He, Kaiming and Zhang, Xiangyu and Ren, Shaoqing and Sun, Jian},
  journal={CVPR},
  year={2016}
}
@article{vaswani2017,
  title={Attention Is All You Need},
  author={Vaswani, Ashish},
  journal={NeurIPS},
  year={2017}
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("manuscript").join("01-paper.md"),
        r#"# Introduction {#sec:intro}

::: abstract {lang=en}
We evaluate one shared manuscript under two journal template packages.
:::

::: highlights
- Dual-journal switching via declarative templates.
- Zero copyrighted templates committed to the repository.
:::

Prior work [@he2016deep; @vaswani2017] shows strong representations.

::: credit
Author A: Conceptualization. Author B: Writing.
:::

::: acknowledgments {blind-hide=true}
Supported by National Grant Secret-12345.
:::

::: biographies
Author A is a synthetic researcher used for verification.
:::

::: references
:::
"#,
    )
    .unwrap();
}

#[test]
fn phase3_template_learn_dual_journals_and_blind_mode() {
    let dir = temp_project("dual");
    setup_shared_dual_journal_project(&dir);

    // 1. template learn detects Zotero citation fields and writes template.toml + shell.docx.
    let ref_docx = dir.join("synthetic_ref.docx");
    write_synthetic_zotero_docx(&ref_docx);
    let learn = Command::new(bin())
        .args([
            "template",
            "learn",
            "--input",
            ref_docx.to_str().unwrap(),
            "--slug",
            "learned-ref",
            "--output-dir",
            dir.join("templates").to_str().unwrap(),
            "--extract-shell",
            "--format",
            "json",
        ])
        .output()
        .expect("template learn");
    assert!(learn.status.success());
    let learn_json: Value = serde_json::from_slice(&learn.stdout).unwrap();
    assert_eq!(learn_json["external_citation_count"], 1);
    assert!(dir.join("templates/learned-ref/template.toml").exists());
    assert!(dir.join("templates/learned-ref/shell.docx").exists());

    // 2. Materialize synthetic IEEE TPAMI and Elsevier Neural Networks presets.
    for (preset, slug) in [("ieee-tpami", "tpami"), ("elsevier-nn", "nn")] {
        let out = Command::new(bin())
            .args([
                "template",
                "preset",
                "--name",
                preset,
                "--slug",
                slug,
                "--output-dir",
                dir.join("templates").to_str().unwrap(),
            ])
            .output()
            .expect("template preset");
        assert!(out.status.success());
    }

    // 3. Build shared manuscript under TPAMI (Letter, 2 columns, [1], [2]).
    fs::write(
        dir.join("docxwright.toml"),
        r#"[project]
title = "Dual Journal Test"
language = "en-US"
manuscript_dir = "manuscript"
bibliography = "references.bib"
template = "templates/tpami"

[build]
output = "output/tpami.docx"
"#,
    )
    .unwrap();
    let b1 = Command::new(bin())
        .args(["build", "--dir", dir.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("build tpami");
    assert!(
        b1.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&b1.stdout),
        String::from_utf8_lossy(&b1.stderr)
    );
    let tpami_path = dir.join("output/tpami.docx");
    assert!(validate_docx_file(&tpami_path).is_ok());
    let tpami_xml = read_zip_part(&tpami_path, "word/document.xml");
    assert!(tpami_xml.contains("w:cols w:num=\"2\""));
    assert!(tpami_xml.contains("w:w=\"12240\"")); // Letter
    assert!(tpami_xml.contains("[1], [2]"));

    // 4. Switch to Elsevier Neural Networks (A4, 1 column, continuous line numbers).
    fs::write(
        dir.join("docxwright.toml"),
        r#"[project]
title = "Dual Journal Test"
language = "en-US"
manuscript_dir = "manuscript"
bibliography = "references.bib"
template = "templates/nn"

[build]
output = "output/nn.docx"
"#,
    )
    .unwrap();
    let b2 = Command::new(bin())
        .args(["build", "--dir", dir.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("build nn");
    assert!(
        b2.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&b2.stdout),
        String::from_utf8_lossy(&b2.stderr)
    );
    let nn_path = dir.join("output/nn.docx");
    assert!(validate_docx_file(&nn_path).is_ok());
    let nn_xml = read_zip_part(&nn_path, "word/document.xml");
    assert!(!nn_xml.contains("w:cols w:num=\"2\""));
    assert!(nn_xml.contains("w:lnNumType"));

    // 5. Build with --blind hides acknowledgments and scrubs core.xml metadata.
    let blind_path = dir.join("output/nn_blind.docx");
    let b3 = Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "--blind",
            "-o",
            blind_path.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("build blind");
    assert!(b3.status.success());
    let blind_xml = read_zip_part(&blind_path, "word/document.xml");
    assert!(!blind_xml.contains("Secret-12345"));
    let core_xml = read_zip_part(&blind_path, "docProps/core.xml");
    assert!(!core_xml.contains("DocxWright"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires local Microsoft Word"]
fn word_16_opens_synthetic_tpami_and_neural_networks_docx_cleanly() {
    let dir = temp_project("word_dual");
    setup_shared_dual_journal_project(&dir);
    for (preset, slug) in [("ieee-tpami", "tpami"), ("elsevier-nn", "nn")] {
        let out = Command::new(bin())
            .args([
                "template",
                "preset",
                "--name",
                preset,
                "--slug",
                slug,
                "--output-dir",
                dir.join("templates").to_str().unwrap(),
            ])
            .output()
            .expect("preset");
        assert!(out.status.success());
    }

    let tpami_path = dir.join("output/tpami.docx");
    fs::write(
        dir.join("docxwright.toml"),
        "[project]\ntitle = \"TPAMI Synthetic\"\nlanguage = \"en-US\"\nmanuscript_dir = \"manuscript\"\nbibliography = \"references.bib\"\ntemplate = \"templates/tpami\"\n",
    )
    .unwrap();
    assert!(Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "-o",
            tpami_path.to_str().unwrap(),
        ])
        .output()
        .unwrap()
        .status
        .success());

    let nn_path = dir.join("output/nn.docx");
    fs::write(
        dir.join("docxwright.toml"),
        "[project]\ntitle = \"NN Synthetic\"\nlanguage = \"en-US\"\nmanuscript_dir = \"manuscript\"\nbibliography = \"references.bib\"\ntemplate = \"templates/nn\"\n",
    )
    .unwrap();
    assert!(Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "-o",
            nn_path.to_str().unwrap(),
        ])
        .output()
        .unwrap()
        .status
        .success());

    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$tpami = '{}'
$nn = '{}'
$word = $null
$d1 = $null
$d2 = $null
try {{
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = 0
    $d1 = $word.Documents.Open($tpami, $false, $true, $false, '', '', $false, '', '', 0, 0, $false, $false)
    $c1 = $d1.Sections.Item(1).PageSetup.TextColumns.Count
    $d1.Close($false)
    [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($d1) | Out-Null
    $d1 = $null

    $d2 = $word.Documents.Open($nn, $false, $true, $false, '', '', $false, '', '', 0, 0, $false, $false)
    $c2 = $d2.Sections.Item(1).PageSetup.TextColumns.Count
    $ln = [int]$d2.Sections.Item(1).PageSetup.LineNumbering.Active
    $d2.Close($false)
    [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($d2) | Out-Null
    $d2 = $null

    Write-Output "OK tpami_cols=$c1 nn_cols=$c2 nn_ln=$ln"
}} finally {{
    if ($d1 -ne $null) {{ $d1.Close($false); [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($d1) | Out-Null }}
    if ($d2 -ne $null) {{ $d2.Close($false); [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($d2) | Out-Null }}
    if ($word -ne $null) {{ $word.Quit([ref]$false); [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($word) | Out-Null }}
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
}}
"#,
        tpami_path.display().to_string().replace('\'', "''"),
        nn_path.display().to_string().replace('\'', "''")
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
    assert!(stdout.contains("tpami_cols=2"), "unexpected: {stdout}");
    assert!(stdout.contains("nn_cols=1"), "unexpected: {stdout}");
    assert!(
        stdout.contains("nn_ln=-1") || stdout.contains("nn_ln=1"),
        "unexpected: {stdout}"
    );
}
