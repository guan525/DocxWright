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
    let dir = std::env::temp_dir().join(format!("dw_phase1_cli_{name}_{}", std::process::id()));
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

#[test]
fn phase1_end_to_end_semantic_addressing_overrides_dry_run_and_check() {
    let dir = temp_project("e2e");

    // 1. init & strict check must pass with zero warnings.
    let init = Command::new(bin())
        .args(["init", dir.to_str().unwrap(), "--title", "Phase 1 示例"])
        .output()
        .expect("run init");
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );

    let check = Command::new(bin())
        .args([
            "check",
            "--dir",
            dir.to_str().unwrap(),
            "--strict",
            "--no-font-check",
            "--format",
            "json",
        ])
        .output()
        .expect("run check");
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stdout)
    );
    let check_json: Value = serde_json::from_slice(&check.stdout).expect("json");
    assert_eq!(check_json["ok"], true);
    assert_eq!(check_json["warnings"], 0);

    // 2. outline returns abstract slot and #sec:intro label.
    let outline = Command::new(bin())
        .args([
            "outline",
            "--dir",
            dir.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .expect("run outline");
    assert!(outline.status.success());
    let outline_json: Value = serde_json::from_slice(&outline.stdout).expect("json");
    let items = outline_json["items"].as_array().expect("items array");
    assert!(items.iter().any(|i| i["label"] == "sec:intro"));
    assert!(items.iter().any(|i| i["role"] == "abstract"));

    // 3. Ambiguous target "小标题" must fail without altering docxwright.toml.
    let cfg_path = dir.join("docxwright.toml");
    let cfg_before = fs::read_to_string(&cfg_path).unwrap();
    let amb = Command::new(bin())
        .args([
            "style",
            "set",
            "--dir",
            dir.to_str().unwrap(),
            "--target",
            "小标题",
            "--prop",
            "size",
            "--value",
            "14pt",
            "--format",
            "json",
        ])
        .output()
        .expect("run ambiguous style set");
    assert!(!amb.status.success());
    let amb_json: Value = serde_json::from_slice(&amb.stdout).expect("json");
    assert_eq!(amb_json["resolution"]["status"], "ambiguous");
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), cfg_before);

    // 4. --dry-run reports affected nodes without modifying docxwright.toml.
    let dry = Command::new(bin())
        .args([
            "style",
            "set",
            "--dir",
            dir.to_str().unwrap(),
            "--target",
            "heading.level2",
            "--prop",
            "size",
            "--value",
            "四号",
            "--dry-run",
            "--format",
            "json",
        ])
        .output()
        .expect("run dry-run style set");
    assert!(dry.status.success());
    let dry_json: Value = serde_json::from_slice(&dry.stdout).expect("json");
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["plan"]["new_value"], "14pt");
    assert_eq!(
        dry_json["plan"]["affected_nodes"].as_array().unwrap().len(),
        1
    );
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), cfg_before);

    // 5. Persist role & single-node overrides and verify provenance via `style list`.
    let set_role = Command::new(bin())
        .args([
            "style",
            "set",
            "--dir",
            dir.to_str().unwrap(),
            "--target",
            "heading.level2",
            "--prop",
            "font.east_asia",
            "--value",
            "KaiTi",
        ])
        .output()
        .expect("set role");
    assert!(set_role.status.success());

    let set_node = Command::new(bin())
        .args([
            "style",
            "set",
            "--dir",
            dir.to_str().unwrap(),
            "--target",
            "#sec:intro",
            "--prop",
            "color",
            "--value",
            "#1F4E79",
        ])
        .output()
        .expect("set node");
    assert!(set_node.status.success());

    let list = Command::new(bin())
        .args([
            "style",
            "list",
            "--dir",
            dir.to_str().unwrap(),
            "--role",
            "heading.level2",
            "--format",
            "json",
        ])
        .output()
        .expect("style list");
    assert!(list.status.success());
    let list_json: Value = serde_json::from_slice(&list.stdout).expect("json");
    let h2 = list_json["roles"]["heading.level2"].as_array().unwrap();
    assert!(h2.iter().any(|e| e["property"] == "font.east_asia"
        && e["value"] == "KaiTi"
        && e["source"] == "override"));

    // 6. build --dry-run must NOT emit output/current.docx.
    let default_docx = dir.join("output").join("current.docx");
    let dry_build = Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "--dry-run",
            "--format",
            "json",
        ])
        .output()
        .expect("dry build");
    assert!(dry_build.status.success());
    assert!(!default_docx.exists());

    // 7. build with ephemeral CLI overrides applies them without persisting into docxwright.toml.
    let custom_docx = dir.join("output").join("two_col.docx");
    let build = Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "-o",
            custom_docx.to_str().unwrap(),
            "--override",
            "page.columns=2",
            "--override",
            "body.alignment=left",
            "--format",
            "json",
        ])
        .output()
        .expect("build");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stdout)
    );
    assert!(validate_docx_file(&custom_docx).is_ok());

    let doc_xml = read_zip_part(&custom_docx, "word/document.xml");
    let styles_xml = read_zip_part(&custom_docx, "word/styles.xml");
    assert!(doc_xml.contains("w:cols w:num=\"2\""));
    assert!(doc_xml.contains("1F4E79"));
    assert!(styles_xml.contains("KaiTi"));
    assert!(!fs::read_to_string(&cfg_path)
        .unwrap()
        .contains("page.columns"));

    // 8. Check detects lint warnings and --strict fails.
    let md_path = dir.join("manuscript").join("01-main.md");
    let mut md = fs::read_to_string(&md_path).unwrap();
    md.push_str("\n#### 跳级小节\n\n这里有 TODO,需补全.\n");
    fs::write(&md_path, md).unwrap();

    let check_warn = Command::new(bin())
        .args(["check", "--dir", dir.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("check warn");
    assert!(check_warn.status.success());
    let cw: Value = serde_json::from_slice(&check_warn.stdout).expect("json");
    assert!(cw["warnings"].as_u64().unwrap() >= 2);

    let check_strict = Command::new(bin())
        .args([
            "check",
            "--dir",
            dir.to_str().unwrap(),
            "--strict",
            "--no-font-check",
            "--format",
            "json",
        ])
        .output()
        .expect("check strict");
    assert!(!check_strict.status.success());

    // 9. unset removes persisted override cleanly.
    let unset = Command::new(bin())
        .args([
            "style",
            "unset",
            "--dir",
            dir.to_str().unwrap(),
            "--target",
            "heading.level2",
            "--prop",
            "font.east_asia",
        ])
        .output()
        .expect("unset");
    assert!(unset.status.success());
    assert!(!fs::read_to_string(&cfg_path)
        .unwrap()
        .contains("heading.level2.font.east_asia"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires local Microsoft Word"]
fn word_16_opens_cli_built_phase1_docx_cleanly() {
    let dir = temp_project("word_cli");
    let init = Command::new(bin())
        .args(["init", dir.to_str().unwrap(), "--title", "CLI Word 16 验通"])
        .output()
        .expect("init");
    assert!(init.status.success());

    let build = Command::new(bin())
        .args([
            "build",
            "--dir",
            dir.to_str().unwrap(),
            "--override",
            "page.columns=2",
        ])
        .output()
        .expect("build");
    assert!(build.status.success());

    let docx = dir.join("output").join("current.docx");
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
    Write-Output "OK paras=$($doc.Paragraphs.Count) cols=$($doc.Sections.Item(1).PageSetup.TextColumns.Count)"
}} finally {{
    if ($doc -ne $null) {{ $doc.Close($false); [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($doc) | Out-Null }}
    if ($word -ne $null) {{ $word.Quit(); [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($word) | Out-Null }}
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
}}
"#,
        docx.display().to_string().replace('\'', "''")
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
    assert!(stdout.contains("cols=2"), "unexpected: {stdout}");
    assert!(stdout.contains("paras=5"), "unexpected: {stdout}");
}
