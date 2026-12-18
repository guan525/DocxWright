//! End-to-end integration test requiring a local Microsoft Word installation (ADR-007, ADR-009).
//!
//! Run manually only during local acceptance verification:
//! `cargo test -p dw-winword --test word_com_qa -- --ignored`

use dw_model::sync::{PageFingerprint, PageRange, PageRenderRequest, WordComOptions};
use dw_winword::{
    load_page_fingerprints, page_png_path, refresh_fields_and_export_qa, refresh_fields_in_place,
    save_page_fingerprints, sha256_hex,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock ok")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "dw-word-com-qa-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_four_page_docx_via_word(target: &Path) {
    let script = r#"
$ErrorActionPreference = 'Stop'
$target = $env:DW_TEST_DOCX
$word = $null
$doc = $null
try {
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = 0
    $doc = $word.Documents.Add()
    $sel = $word.Selection

    for ($i = 1; $i -le 4; $i++) {
        $sel.TypeText("DocxWright QA Page $i")
        $sel.TypeParagraph()
        $sel.TypeText("Page field: ")
        $null = $doc.Fields.Add($sel.Range, 33) # wdFieldPage
        $sel.MoveRight(1, 1) | Out-Null
        $sel.TypeText(" / ")
        $null = $doc.Fields.Add($sel.Range, 26) # wdFieldNumPages
        $sel.MoveRight(1, 1) | Out-Null
        if ($i -lt 4) {
            $sel.InsertBreak(7) # wdPageBreak
        }
    }

    $doc.SaveAs2($target, 16) # wdFormatDocumentDefault (.docx)
} finally {
    $saveChanges = 0
    if ($null -ne $doc) {
        try { $doc.Close([ref]$saveChanges) } catch {}
        try { [void][System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($doc) } catch {}
    }
    if ($null -ne $word) {
        try { $word.Quit([ref]$saveChanges) } catch {}
        try { [void][System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($word) } catch {}
    }
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}
"#;

    let script_path = target.with_file_name("create_fixture.ps1");
    fs::write(&script_path, script.as_bytes()).expect("write fixture script");
    let status = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .env("DW_TEST_DOCX", target)
        .status()
        .expect("run fixture PowerShell script");
    let _ = fs::remove_file(&script_path);
    assert!(status.success(), "Word fixture creation failed: {status}");
}

fn fp(page_number: u32, text: &str) -> PageFingerprint {
    PageFingerprint {
        page_number,
        content_hash: sha256_hex(text.as_bytes()),
        block_ids: vec![format!("page-{page_number}")],
    }
}

#[test]
#[ignore = "requires local Microsoft Word"]
fn word_com_refresh_pdf_export_and_incremental_winrt_qa() {
    let dir = TempDirGuard::new("full-flow");
    let docx_path = dir.path().join("qa-sample.docx");
    let out_dir = dir.path().join("qa-out");
    let baseline_path = dir.path().join("page-fingerprints.json");

    create_four_page_docx_via_word(&docx_path);

    let com_options = WordComOptions {
        display_alerts: false,
        open_and_repair: false,
        timeout_secs: 60,
        kill_orphan_on_timeout: true,
        dpi: 120,
    };

    // 1. In-place field refresh succeeds.
    refresh_fields_in_place(&docx_path, &com_options).expect("in-place field refresh ok");

    // 2. First visual QA run performs full render across all 4 pages.
    let v1_fingerprints = vec![
        fp(1, "page-1-v1"),
        fp(2, "page-2-v1"),
        fp(3, "page-3-v1"),
        fp(4, "page-4-v1"),
    ];
    let req1 = PageRenderRequest {
        docx_path: docx_path.to_string_lossy().into_owned(),
        output_dir: out_dir.to_string_lossy().into_owned(),
        all_pages: false,
        previous_fingerprints: Vec::new(),
        neighbor_padding: 1,
        com_options: com_options.clone(),
    };
    let report1 = refresh_fields_and_export_qa(&req1, &v1_fingerprints).expect("first qa ok");
    let pdf_path = PathBuf::from(report1.pdf_path.as_deref().expect("pdf path present"));
    assert!(pdf_path.exists());
    assert!(fs::metadata(&pdf_path).expect("pdf meta").len() > 0);
    assert!(report1.diff.full_render_required);
    assert_eq!(report1.pages.len(), 4);
    for page in &report1.pages {
        assert!(page.re_rendered);
        assert!(page.width_px > 0 && page.height_px > 0);
        let bytes = fs::read(&page.png_path).expect("read rendered png");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    save_page_fingerprints(&baseline_path, &v1_fingerprints).expect("save baseline");
    let loaded = load_page_fingerprints(&baseline_path).expect("reload baseline");
    assert_eq!(loaded, v1_fingerprints);

    let page3_mtime_before = fs::metadata(page_png_path(&out_dir, 3))
        .expect("page 3 meta")
        .modified()
        .expect("page 3 mtime");
    let page4_mtime_before = fs::metadata(page_png_path(&out_dir, 4))
        .expect("page 4 meta")
        .modified()
        .expect("page 4 mtime");

    // 3. Second visual QA run modifies only page 1 with neighbor_padding=1 -> re-renders [1..=2] only.
    let mut v2_fingerprints = loaded.clone();
    v2_fingerprints[0] = fp(1, "page-1-v2");

    let req2 = PageRenderRequest {
        docx_path: docx_path.to_string_lossy().into_owned(),
        output_dir: out_dir.to_string_lossy().into_owned(),
        all_pages: false,
        previous_fingerprints: loaded,
        neighbor_padding: 1,
        com_options,
    };
    let report2 = refresh_fields_and_export_qa(&req2, &v2_fingerprints).expect("second qa ok");
    assert!(!report2.diff.full_render_required);
    assert_eq!(
        report2.diff.ranges_to_render,
        vec![PageRange {
            start_page: 1,
            end_page: 2
        }]
    );
    assert_eq!(report2.pages.len(), 4);
    assert!(report2.pages[0].re_rendered);
    assert!(report2.pages[1].re_rendered);
    assert!(!report2.pages[2].re_rendered);
    assert!(!report2.pages[3].re_rendered);

    let page3_mtime_after = fs::metadata(page_png_path(&out_dir, 3))
        .expect("page 3 meta after")
        .modified()
        .expect("page 3 mtime after");
    let page4_mtime_after = fs::metadata(page_png_path(&out_dir, 4))
        .expect("page 4 meta after")
        .modified()
        .expect("page 4 mtime after");
    assert_eq!(page3_mtime_before, page3_mtime_after);
    assert_eq!(page4_mtime_before, page4_mtime_after);
}
