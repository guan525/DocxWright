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
    let dir = std::env::temp_dir().join(format!("dw_phase4_cli_{name}_{}", std::process::id()));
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

/// Simulates a WPS re-save that strips `w14:paraId` attributes, modifies a body paragraph,
/// and injects a Zotero field so `sync` exercises fuzzy alignment + ADR-008 detection.
fn rewrite_docx_simulating_wps_and_edit(
    src_docx: &Path,
    dst_docx: &Path,
    replace_from: &str,
    replace_to: &str,
    inject_zotero: bool,
) {
    let raw = fs::read(src_docx).unwrap();
    let mut reader = ZipArchive::new(Cursor::new(raw)).unwrap();
    let mut out = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut out);
        let opts = SimpleFileOptions::default();
        for i in 0..reader.len() {
            let mut entry = reader.by_index(i).unwrap();
            let name = entry.name().to_string();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name == "word/document.xml" {
                let mut xml = String::from_utf8(bytes).unwrap();
                // Strip w14:paraId values by replacing them with random-like new IDs.
                let mut counter = 0x1234_0001u32;
                while let Some(pos) = xml.find("w14:paraId=\"") {
                    let start = pos + "w14:paraId=\"".len();
                    if let Some(end_rel) = xml[start..].find('"') {
                        let repl = format!("{counter:08X}");
                        counter += 1;
                        xml.replace_range(start..start + end_rel, &repl);
                        // Temporarily swap attribute name so loop advances.
                        xml.replace_range(pos..pos + 10, "w14:TMP__I");
                    } else {
                        break;
                    }
                }
                xml = xml.replace("w14:TMP__I", "w14:paraId");
                xml = xml.replace(replace_from, replace_to);
                if inject_zotero {
                    let zotero_p = r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> ADDIN ZOTERO_ITEM CSL_CITATION {} </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>[1]</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p><w:sectPr>"#;
                    xml = xml.replace("<w:sectPr>", zotero_p);
                }
                bytes = xml.into_bytes();
            }
            writer.start_file(name, opts).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    fs::write(dst_docx, out.into_inner()).unwrap();
}

#[test]
fn phase4_baseline_diff_wps_sync_conflict_and_blind_block() {
    let dir = temp_project("sync_diff");
    fs::create_dir_all(dir.join("manuscript")).unwrap();
    fs::write(
        dir.join("docxwright.toml"),
        "[project]\ntitle = \"Phase 4 Sync Test\"\nlanguage = \"zh-CN\"\nmanuscript_dir = \"manuscript\"\n\n[build]\noutput = \"output/current.docx\"\nembed_anchors = true\n",
    )
    .unwrap();
    let md_path = dir.join("manuscript").join("01-main.md");
    fs::write(
        &md_path,
        "# 引言 {#sec:intro}\n\n本文提出的模型在基准测试中准确率达到 76.2%，显著优于传统基线方法。\n\n## 实验 {#sec:exp}\n\n实验在统一硬件环境下完成并多次复现。\n",
    )
    .unwrap();

    // 1. Initial build writes output/current.docx and .docxwright/baseline/latest.json.
    let build = Command::new(bin())
        .args(["build", "--dir", dir.to_str().unwrap()])
        .output()
        .expect("build");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(dir.join(".docxwright/baseline/latest.json").exists());
    let base_docx = dir.join("output/current.docx");

    // 2. Simulate WPS re-save (changed paraIds) + single-side Word edit + Zotero field.
    let wps_docx = dir.join("output/advisor_wps.docx");
    rewrite_docx_simulating_wps_and_edit(&base_docx, &wps_docx, "76.2%", "79.4%", true);
    let sync_ok = Command::new(bin())
        .args([
            "sync",
            "--dir",
            dir.to_str().unwrap(),
            "--input",
            wps_docx.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("sync ok");
    assert!(
        sync_ok.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&sync_ok.stdout),
        String::from_utf8_lossy(&sync_ok.stderr)
    );
    let sync_json: Value = serde_json::from_slice(&sync_ok.stdout).unwrap();
    assert_eq!(sync_json["conflict_count"], 0);
    assert!(sync_json["auto_merged_count"].as_u64().unwrap() >= 1);
    assert_eq!(sync_json["external_citation_count"], 1);
    assert!(sync_json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "W5001"));

    // 3. Edit the same paragraph in source -> diff --track-changes & sync must report conflict!
    fs::write(
        &md_path,
        "# 引言 {#sec:intro}\n\n本文提出的模型在基准测试中准确率达到 80.1%，显著优于传统基线方法。\n\n## 实验 {#sec:exp}\n\n实验在统一硬件环境下完成并多次复现。\n",
    )
    .unwrap();
    let diff_out = dir.join("output/diff_review.docx");
    let diff = Command::new(bin())
        .args([
            "diff",
            "--track-changes",
            "--dir",
            dir.to_str().unwrap(),
            "-o",
            diff_out.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("diff");
    assert!(diff.status.success());
    assert!(validate_docx_file(&diff_out).is_ok());
    let diff_xml = read_zip_part(&diff_out, "word/document.xml");
    assert!(diff_xml.contains("<w:ins "));
    assert!(diff_xml.contains("<w:del "));
    assert!(diff_xml.contains("80.1"));
    assert!(diff_xml.contains("76.2"));

    let sync_conflict = Command::new(bin())
        .args([
            "sync",
            "--dir",
            dir.to_str().unwrap(),
            "--input",
            wps_docx.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("sync conflict");
    assert!(!sync_conflict.status.success());
    let conflict_json: Value = serde_json::from_slice(&sync_conflict.stdout).unwrap();
    assert!(conflict_json["conflict_count"].as_u64().unwrap() >= 1);

    // 4. Blind-review forbidden keyword residual must block build (E4020).
    let tpl_dir = dir.join("templates/blind-check");
    fs::create_dir_all(&tpl_dir).unwrap();
    fs::write(
        tpl_dir.join("template.toml"),
        r#"schema_version = "1.0"
[meta]
slug = "blind-check"
name = "Blind Check"
[blind]
hidden_slots = ["acknowledgments"]
strip_metadata_fields = ["dc:creator", "cp:lastModifiedBy"]
forbidden_keywords = ["SecretAdvisorName"]
"#,
    )
    .unwrap();
    fs::write(
        dir.join("docxwright.toml"),
        "[project]\ntitle = \"Leak Test\"\nlanguage = \"zh-CN\"\nmanuscript_dir = \"manuscript\"\ntemplate = \"templates/blind-check\"\n",
    )
    .unwrap();
    fs::write(
        &md_path,
        "# 引言\n\n正文中不小心留下了 SecretAdvisorName。\n",
    )
    .unwrap();
    let leak_out = dir.join("output/should_not_exist.docx");
    let leak = Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "--blind",
            "-o",
            leak_out.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("blind leak");
    assert!(!leak.status.success());
    assert!(!leak_out.exists());
    let leak_json: Value = serde_json::from_slice(&leak.stdout).unwrap();
    assert!(leak_json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "E4020"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires local Microsoft Word"]
fn word_16_cli_refresh_fields_and_incremental_visual_qa() {
    let dir = temp_project("word_qa");
    fs::create_dir_all(dir.join("manuscript")).unwrap();
    fs::write(
        dir.join("docxwright.toml"),
        "[project]\ntitle = \"Visual QA Test\"\nlanguage = \"zh-CN\"\nmanuscript_dir = \"manuscript\"\n\n[build]\noutput = \"output/current.docx\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("manuscript/01-main.md"),
        "# 引言 {#sec:intro}\n\n::: toc {max-level=2}\n:::\n\n这是一段用于验证 Word COM 域刷新与 WinRT PDF 转 PNG 的示例正文。\n\n## 实验设置 {#sec:exp}\n\n验证增量视觉质检。\n",
    )
    .unwrap();

    let build = Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "--refresh-fields",
            "--format",
            "json",
        ])
        .output()
        .expect("build refresh");
    assert!(
        build.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let qa1 = Command::new(bin())
        .args([
            "inspect",
            "--render-pages",
            "--dir",
            dir.to_str().unwrap(),
            "--timeout",
            "45",
            "--format",
            "json",
        ])
        .output()
        .expect("inspect 1");
    assert!(
        qa1.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&qa1.stdout),
        String::from_utf8_lossy(&qa1.stderr)
    );
    let q1: Value = serde_json::from_slice(&qa1.stdout).unwrap();
    assert_eq!(q1["qa"]["diff"]["full_render_required"], true);
    assert!(dir.join("output/qa_pages/current.pdf").exists());

    // Second run with no changes must NOT require full re-render!
    let qa2 = Command::new(bin())
        .args([
            "inspect",
            "--render-pages",
            "--dir",
            dir.to_str().unwrap(),
            "--timeout",
            "45",
            "--format",
            "json",
        ])
        .output()
        .expect("inspect 2");
    assert!(qa2.status.success());
    let q2: Value = serde_json::from_slice(&qa2.stdout).unwrap();
    assert_eq!(q2["qa"]["diff"]["full_render_required"], false);

    let _ = fs::remove_dir_all(&dir);
}
