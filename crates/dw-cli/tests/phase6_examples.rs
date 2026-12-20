use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_docxwright")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("dw_phase6_{prefix}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn read_zip_xml(docx_path: &Path, part: &str) -> String {
    let bytes = fs::read(docx_path).unwrap();
    let mut zip = ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    zip.by_name(part)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

fn run_json(args: &[&str]) -> (bool, Value) {
    let out = Command::new(bin_path()).args(args).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "invalid json from {:?}: {e}\nstdout:\n{stdout}\nstderr:\n{}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.success(), parsed)
}

#[test]
fn doctor_cli_reports_structured_json_without_spawning_word() {
    let (ok, json) = run_json(&["doctor", "--skip-word-com", "--format", "json"]);
    assert!(ok);
    assert_eq!(json["ok"], true);
    assert_eq!(json["word_com"]["status"], "skipped");
    assert!(json["os"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(json["fonts"].as_array().is_some_and(|a| a.len() >= 5));
}

#[test]
fn zh_thesis_example_passes_strict_check_build_blind_and_csv_alignment() {
    let src = repo_root().join("examples/zh-thesis");
    let work = temp_dir("zh_thesis");
    copy_dir_recursive(&src, &work);
    let work_s = work.display().to_string();
    let out_docx = work.join("out.docx");
    let out_blind = work.join("blind.docx");

    let (check_ok, check_json) = run_json(&[
        "check",
        "--dir",
        &work_s,
        "--strict",
        "--no-font-check",
        "--format",
        "json",
    ]);
    assert!(check_ok, "zh-thesis strict check failed: {check_json}");

    let (build_ok, build_json) = run_json(&[
        "build",
        "--dir",
        &work_s,
        "--output",
        &out_docx.display().to_string(),
        "--format",
        "json",
    ]);
    assert!(build_ok, "zh-thesis build failed: {build_json}");
    let xml = read_zip_xml(&out_docx, "word/document.xml");
    assert!(xml.contains("DocxWright-Net (Ours)"));
    assert!(xml.contains(r#"w:jc w:val="left""#));
    assert!(xml.contains(r#"w:jc w:val="center""#));
    assert!(xml.contains(r#"w:jc w:val="right""#));
    assert!(xml.contains("<m:oMath>"));
    assert!(xml.contains("感谢导师与课题组同学"));

    let (blind_ok, blind_json) = run_json(&[
        "build",
        "--dir",
        &work_s,
        "--blind",
        "--output",
        &out_blind.display().to_string(),
        "--format",
        "json",
    ]);
    assert!(blind_ok, "zh-thesis blind build failed: {blind_json}");
    let blind_xml = read_zip_xml(&out_blind, "word/document.xml");
    assert!(!blind_xml.contains("感谢导师与课题组同学"));

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn en_journal_example_switches_tpami_and_elsevier_presets_and_blind_build() {
    let src = repo_root().join("examples/en-journal");
    let work = temp_dir("en_journal");
    copy_dir_recursive(&src, &work);
    let work_s = work.display().to_string();
    let tpl_dir = work.join("templates");

    // Materialize synthetic presets into temp workspace only.
    let (p1_ok, p1_json) = run_json(&[
        "template",
        "preset",
        "--name",
        "ieee-tpami",
        "--slug",
        "tpami-synth",
        "--output-dir",
        &tpl_dir.display().to_string(),
        "--format",
        "json",
    ]);
    assert!(p1_ok, "preset tpami failed: {p1_json}");

    let (p2_ok, p2_json) = run_json(&[
        "template",
        "preset",
        "--name",
        "elsevier-nn",
        "--slug",
        "elsevier-synth",
        "--output-dir",
        &tpl_dir.display().to_string(),
        "--format",
        "json",
    ]);
    assert!(p2_ok, "preset elsevier failed: {p2_json}");

    // Base strict check & blind build.
    let (check_ok, check_json) = run_json(&[
        "check",
        "--dir",
        &work_s,
        "--strict",
        "--no-font-check",
        "--format",
        "json",
    ]);
    assert!(check_ok, "en-journal strict check failed: {check_json}");

    let base_cfg = fs::read_to_string(work.join("docxwright.toml")).unwrap();

    // Switch to IEEE TPAMI-style (two-column Letter)
    fs::write(
        work.join("docxwright.toml"),
        base_cfg.replace(
            "blind_mode = false",
            "template = \"templates/tpami-synth\"\nblind_mode = false",
        ),
    )
    .unwrap();
    let tpami_docx = work.join("tpami.docx");
    let (t_ok, t_json) = run_json(&[
        "build",
        "--dir",
        &work_s,
        "--output",
        &tpami_docx.display().to_string(),
        "--format",
        "json",
    ]);
    assert!(t_ok, "tpami build failed: {t_json}");
    let t_xml = read_zip_xml(&tpami_docx, "word/document.xml");
    assert!(t_xml.contains(r#"w:num="2""#));
    assert!(t_xml.contains(r#"w:jc w:val="right""#));
    assert!(
        !t_xml.contains("• • "),
        "unordered list items must not emit duplicate bullets"
    );

    // Switch to Elsevier Neural Networks-style (single-column A4 + continuous line numbers)
    fs::write(
        work.join("docxwright.toml"),
        base_cfg.replace(
            "blind_mode = false",
            "template = \"templates/elsevier-synth\"\nblind_mode = false",
        ),
    )
    .unwrap();
    let els_docx = work.join("elsevier.docx");
    let (e_ok, e_json) = run_json(&[
        "build",
        "--dir",
        &work_s,
        "--output",
        &els_docx.display().to_string(),
        "--format",
        "json",
    ]);
    assert!(e_ok, "elsevier build failed: {e_json}");
    let e_xml = read_zip_xml(&els_docx, "word/document.xml");
    assert!(e_xml.contains("w:lnNumType"));
    assert!(e_xml.contains("Conceptualization"));

    // Blind build hides acknowledgments & biographies.
    let blind_docx = work.join("elsevier_blind.docx");
    let (b_ok, b_json) = run_json(&[
        "build",
        "--dir",
        &work_s,
        "--blind",
        "--output",
        &blind_docx.display().to_string(),
        "--format",
        "json",
    ]);
    assert!(b_ok, "elsevier blind build failed: {b_json}");
    let b_xml = read_zip_xml(&blind_docx, "word/document.xml");
    assert!(!b_xml.contains("First Author received the B.S. degree"));
    assert!(!b_xml.contains("anonymous reviewers and lab colleagues"));

    let _ = fs::remove_dir_all(&work);
}
