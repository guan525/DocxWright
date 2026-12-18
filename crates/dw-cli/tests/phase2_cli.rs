use dw_ooxml::validate_docx_file;
use serde_json::Value;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use zip::ZipArchive;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_docxwright")
}

fn temp_project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dw_phase2_cli_{name}_{}", std::process::id()));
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

/// Generates a minimal valid 1x1 RGB PNG in memory (zero binary files committed to Git).
fn write_synthetic_png(path: &Path) {
    // 1x1 blue PNG with pHYs chunk (11811 px/m ~= 300 DPI)
    let mut bytes: Vec<u8> = vec![137, 80, 78, 71, 13, 10, 26, 10];
    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xffff_ffff;
        for &b in kind.iter().chain(data.iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_chunk(&mut bytes, b"IHDR", &ihdr);
    let mut phys = Vec::new();
    phys.extend_from_slice(&11811u32.to_be_bytes());
    phys.extend_from_slice(&11811u32.to_be_bytes());
    phys.push(1);
    push_chunk(&mut bytes, b"pHYs", &phys);
    // zlib stream for single RGB scanline [0x00, 0x1F, 0x4E, 0x79]
    push_chunk(
        &mut bytes,
        b"IDAT",
        &[
            0x78, 0x9c, 0x63, 0xf8, 0xcf, 0x20, 0x05, 0x00, 0x02, 0x7f, 0x00, 0xe7,
        ],
    );
    push_chunk(&mut bytes, b"IEND", &[]);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn phase2_academic_end_to_end_check_and_build() {
    let dir = temp_project("academic");
    fs::create_dir_all(dir.join("manuscript")).unwrap();
    fs::create_dir_all(dir.join("assets")).unwrap();
    write_synthetic_png(&dir.join("assets").join("demo.png"));

    fs::write(
        dir.join("docxwright.toml"),
        r#"[project]
title = "Phase 2 学术论文示例"
language = "zh-CN"
manuscript_dir = "manuscript"
bibliography = "references.bib"

[build]
output = "output/current.docx"
embed_anchors = true
"#,
    )
    .unwrap();

    fs::write(
        dir.join("references.bib"),
        r#"@article{he2016deep,
  title={Deep Residual Learning for Image Recognition},
  author={He, Kaiming and Zhang, Xiangyu and Ren, Shaoqing and Sun, Jian},
  journal={CVPR},
  year={2016}
}
@article{orphan2025,
  title={Unused Reference},
  author={Doe, Jane},
  journal={Test},
  year={2025}
}
"#,
    )
    .unwrap();

    fs::write(
        dir.join("manuscript").join("01-paper.md"),
        r#"# 引言 {#sec:intro}

::: toc {max-level=2}
:::

::: abstract {lang=zh}
本文展示三线表、合并单元格、图片、OMML 公式、原生脚注与引用。
:::

如图@fig:demo。参见表@tbl:main，见式@eq:loss，详见文献[@he2016deep]，并附一条脚注[^fn-1]。行内公式为 $\alpha + \beta = 1$。

![合成示例图](assets/demo.png){#fig:demo width=0.5}

Table: 基础三线表 {#tbl:main style=three-line repeat-header=true}

| 方法 | Top-1 |
| :--- | :---: |
| Baseline | 76.2 |
| **Ours** | **79.4** |

::: table {#tbl:merge caption="多级表头" style=three-line repeat-header=true}
header:
  - [方法 {row=2 align=left}, 指标 {col=2 align=center}]
  - [Top-1 {align=center}, Top-5 {align=center}]
rows:
  - [Ours, 79.4, 94.5]
:::

$$
\mathcal{L}(\theta) = \frac{1}{N}\sum_{i=1}^{N} x_i^2
$$ {#eq:loss}

[^fn-1]: 这是原生脚注内容。

::: references
:::
"#,
    )
    .unwrap();

    let check = Command::new(bin())
        .args(["check", "--dir", dir.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run check");
    assert!(
        check.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    let check_json: Value = serde_json::from_slice(&check.stdout).unwrap();
    assert!(
        check_json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "W3142"),
        "expected orphan citation warning W3142: {check_json}"
    );

    let build = Command::new(bin())
        .args(["build", "--dir", dir.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run build");
    assert!(
        build.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let docx = dir.join("output").join("current.docx");
    assert!(validate_docx_file(&docx).is_ok());
    let doc_xml = read_zip_part(&docx, "word/document.xml");
    assert!(doc_xml.contains("<m:oMath"));
    assert!(doc_xml.contains("w:tblHeader"));
    assert!(doc_xml.contains("w:vMerge"));
    assert!(doc_xml.contains("w:gridSpan"));
    assert!(doc_xml.contains("w:footnoteReference"));
    assert!(doc_xml.contains("wp:inline"));
    assert!(doc_xml.contains("TOC"));
    assert!(doc_xml.contains("SEQ Figure"));
    assert!(doc_xml.contains("SEQ Table"));
    assert!(doc_xml.contains("SEQ Equation"));
    let footnotes_xml = read_zip_part(&docx, "word/footnotes.xml");
    assert!(footnotes_xml.contains("这是原生脚注内容"));

    let _ = fs::remove_dir_all(&dir);
}
