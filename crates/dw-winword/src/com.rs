//! Microsoft Word COM automation isolated inside a PowerShell subprocess with hard timeout,
//! dialog suppression, and safe orphan cleanup (ADR-009).

use crate::error::WinWordError;
use crate::incremental::compute_page_diff;
use crate::lock::{
    probe_file_lock, resolve_safe_output_path, FileLockStatus, OutputPathResolution,
};
use crate::pdf_render::{render_pdf_pages, PdfRenderOutcome};
use dw_model::diagnostic::{Diagnostic, SourceSpan};
use dw_model::sync::{PageFingerprint, PageRenderRequest, VisualQaReport, WordComOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Abstraction over a Word-compatible layout/field engine (reserving future LibreOffice fallback).
pub trait WordBackend {
    /// Updates all fields (including headers/footers) and tables of contents in place and saves.
    fn refresh_fields_in_place(
        &self,
        docx_path: &Path,
        options: &WordComOptions,
    ) -> Result<(), WinWordError>;

    /// Updates all fields and tables of contents, optionally saves `docx_path`, and exports PDF.
    fn refresh_fields_and_export_pdf(
        &self,
        docx_path: &Path,
        pdf_path: &Path,
        options: &WordComOptions,
    ) -> Result<(), WinWordError>;
}

/// Local Microsoft Word COM backend running via an isolated PowerShell subprocess.
#[derive(Debug, Default, Clone, Copy)]
pub struct MicrosoftWordBackend;

impl MicrosoftWordBackend {
    pub fn new() -> Self {
        Self
    }
}

/// Refreshes all fields and tables of contents inside `docx_path` using local Microsoft Word.
///
/// Fails fast if `docx_path` does not exist or is currently locked by another process.
pub fn refresh_fields_in_place(
    docx_path: &Path,
    com_options: &WordComOptions,
) -> Result<(), WinWordError> {
    ensure_unlocked_existing_docx(docx_path)?;
    MicrosoftWordBackend::new().refresh_fields_in_place(docx_path, com_options)
}

/// Refreshes fields, exports PDF via local Microsoft Word, and renders only changed pages
/// via WinRT `Windows.Data.Pdf` (ADR-009).
pub fn refresh_fields_and_export_qa(
    request: &PageRenderRequest,
    current_fingerprints: &[PageFingerprint],
) -> Result<VisualQaReport, WinWordError> {
    refresh_fields_and_export_qa_with_backend(
        &MicrosoftWordBackend::new(),
        request,
        current_fingerprints,
    )
}

/// Same as [`refresh_fields_and_export_qa`] using a caller-supplied [`WordBackend`].
pub fn refresh_fields_and_export_qa_with_backend<B: WordBackend>(
    backend: &B,
    request: &PageRenderRequest,
    current_fingerprints: &[PageFingerprint],
) -> Result<VisualQaReport, WinWordError> {
    let started = Instant::now();
    if request.docx_path.trim().is_empty() {
        return Err(WinWordError::InvalidRequest(
            "docx_path must not be empty".to_string(),
        ));
    }
    if request.output_dir.trim().is_empty() {
        return Err(WinWordError::InvalidRequest(
            "output_dir must not be empty".to_string(),
        ));
    }

    let docx_path = Path::new(&request.docx_path);
    let output_dir = Path::new(&request.output_dir);
    if !docx_path.exists() {
        return Err(WinWordError::FileNotFound(docx_path.to_path_buf()));
    }

    fs::create_dir_all(output_dir).map_err(|source| WinWordError::Io {
        path: output_dir.to_path_buf(),
        source,
    })?;

    let diff = compute_page_diff(
        &request.previous_fingerprints,
        current_fingerprints,
        request.all_pages,
        request.neighbor_padding,
    );

    let mut warnings = Vec::new();
    let working_docx: PathBuf = match resolve_safe_output_path(docx_path) {
        OutputPathResolution::Direct { path } => path,
        OutputPathResolution::PreviewFallback {
            target,
            fallback_path,
            os_code,
            reason,
        } => {
            fs::copy(&target, &fallback_path).map_err(|err| WinWordError::FileLocked {
                target: target.clone(),
                code: os_code,
                message: format!(
                    "{reason}; failed to stage preview copy '{}': {err}",
                    fallback_path.display()
                ),
            })?;
            let notice = OutputPathResolution::PreviewFallback {
                target: target.clone(),
                fallback_path: fallback_path.clone(),
                os_code,
                reason,
            }
            .notice()
            .unwrap_or_default();
            warnings.push(Diagnostic::warning(
                "W5102",
                &SourceSpan::new(request.docx_path.clone(), 1, 1),
                fallback_path.display().to_string(),
                notice,
                "Close the locked document in Word/WPS when you want fields refreshed in place.",
            ));
            fallback_path
        }
    };

    let stem = docx_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    let pdf_path = output_dir.join(format!("{stem}.pdf"));

    backend.refresh_fields_and_export_pdf(&working_docx, &pdf_path, &request.com_options)?;

    let pages = match render_pdf_pages(&pdf_path, output_dir, &diff, request.com_options.dpi) {
        PdfRenderOutcome::Rendered { pages, .. } => pages,
        PdfRenderOutcome::DegradedPdfOnly { reason, pages, .. } => {
            warnings.push(Diagnostic::warning(
                "W5101",
                &SourceSpan::new(pdf_path.display().to_string(), 1, 1),
                "Windows.Data.Pdf",
                reason,
                "Inspect the exported PDF directly, or run visual QA on a Windows desktop session with WinRT PDF support.",
            ));
            pages
        }
    };

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(VisualQaReport {
        pdf_path: Some(pdf_path.to_string_lossy().into_owned()),
        diff,
        pages,
        elapsed_ms,
        warnings,
    })
}

fn ensure_unlocked_existing_docx(docx_path: &Path) -> Result<(), WinWordError> {
    match probe_file_lock(docx_path) {
        FileLockStatus::NotFound => Err(WinWordError::FileNotFound(docx_path.to_path_buf())),
        FileLockStatus::Locked { os_code, reason } => Err(WinWordError::FileLocked {
            target: docx_path.to_path_buf(),
            code: os_code,
            message: reason,
        }),
        FileLockStatus::AccessDenied { os_code, reason } => Err(WinWordError::FileLocked {
            target: docx_path.to_path_buf(),
            code: os_code,
            message: reason,
        }),
        FileLockStatus::Error { reason, .. } => Err(WinWordError::InvalidRequest(format!(
            "cannot inspect '{}': {reason}",
            docx_path.display()
        ))),
        FileLockStatus::Available => Ok(()),
    }
}

/// Snapshot of a running `WINWORD.EXE` process used for safe orphan cleanup after timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WordProcessInfo {
    pub pid: u32,
    pub main_window_title: String,
}

/// Selects ONLY newly launched headless `WINWORD` processes (absent before automation started
/// AND with an empty `MainWindowTitle`), guaranteeing we never kill a user's open Word window.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn filter_orphan_pids(
    pre_existing_pids: &std::collections::BTreeSet<u32>,
    candidates: &[WordProcessInfo],
) -> Vec<u32> {
    candidates
        .iter()
        .filter(|proc_info| {
            !pre_existing_pids.contains(&proc_info.pid)
                && proc_info.main_window_title.trim().is_empty()
        })
        .map(|proc_info| proc_info.pid)
        .collect()
}

#[cfg(windows)]
mod win_impl {
    use super::{filter_orphan_pids, WordBackend, WordProcessInfo};
    use crate::error::WinWordError;
    use dw_model::sync::WordComOptions;
    use std::collections::BTreeSet;
    use std::fs;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    static SCRIPT_SEQ: AtomicU64 = AtomicU64::new(0);

    // Pure-ASCII script so PowerShell 5.1 reads it identically regardless of ANSI codepage;
    // all Unicode paths and flags are injected via process environment variables.
    const WORD_COM_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$docxPath = $env:DW_DOCX_PATH
$pdfPath = $env:DW_PDF_PATH
$saveDocx = ($env:DW_SAVE_DOCX -eq '1')
$exportPdf = ($env:DW_EXPORT_PDF -eq '1')
$displayAlerts = if ($env:DW_DISPLAY_ALERTS -eq '1') { -1 } else { 0 }
$openAndRepair = ($env:DW_OPEN_AND_REPAIR -eq '1')

$prePids = @(Get-Process -Name 'WINWORD' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
Write-Output ("DW_PRE_PIDS=" + ($prePids -join ','))

$word = $null
$doc = $null
try {
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = $displayAlerts
    try { $word.AutomationSecurity = 3 } catch {}

    $missing = [System.Reflection.Missing]::Value
    $readOnly = (-not $saveDocx)
    $doc = $word.Documents.Open(
        $docxPath,
        $false,
        $readOnly,
        $false,
        $missing,
        $missing,
        $false,
        $missing,
        $missing,
        $missing,
        $missing,
        $false,
        $openAndRepair,
        $missing,
        $true
    )

    $null = $doc.Fields.Update()
    foreach ($toc in @($doc.TablesOfContents)) {
        if ($null -ne $toc) { $toc.Update() }
    }
    foreach ($tof in @($doc.TablesOfFigures)) {
        if ($null -ne $tof) { $tof.Update() }
    }
    foreach ($section in @($doc.Sections)) {
        try {
            foreach ($hdr in @($section.Headers)) {
                if ($null -ne $hdr -and $null -ne $hdr.Range) { $null = $hdr.Range.Fields.Update() }
            }
            foreach ($ftr in @($section.Footers)) {
                if ($null -ne $ftr -and $null -ne $ftr.Range) { $null = $ftr.Range.Fields.Update() }
            }
        } catch {}
    }

    if ($saveDocx) {
        $doc.Save()
    }
    if ($exportPdf) {
        $doc.ExportAsFixedFormat($pdfPath, 17)
    }
} finally {
    $saveChanges = 0
    if ($null -ne $doc) {
        try {
            $doc.Close([ref]$saveChanges)
        } catch {
            try { $doc.Close($false) } catch {}
        }
        try { [void][System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($doc) } catch {}
        $doc = $null
    }
    if ($null -ne $word) {
        try {
            $word.Quit([ref]$saveChanges)
        } catch {
            try {
                $word.Quit([ref]$false)
            } catch {
                try { $word.Quit() } catch {}
            }
        }
        try { [void][System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($word) } catch {}
        $word = $null
    }
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}
"#;

    struct TempScriptGuard(PathBuf);
    impl TempScriptGuard {
        fn create(contents: &str) -> Result<Self, WinWordError> {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "dw-word-com-{}-{nanos}-{seq}.ps1",
                std::process::id()
            ));
            fs::write(&path, contents.as_bytes()).map_err(|source| WinWordError::Io {
                path: path.clone(),
                source,
            })?;
            Ok(Self(path))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempScriptGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn list_winword_processes() -> Vec<WordProcessInfo> {
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-Process -Name 'WINWORD' -ErrorAction SilentlyContinue | ForEach-Object { '{0}|{1}' -f $_.Id, ($_.MainWindowTitle -replace '[\\r\\n]+',' ') }",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();

        let Ok(out) = output else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .filter_map(|line| {
                let (pid_str, title) = line.split_once('|')?;
                let pid = pid_str.trim().parse::<u32>().ok()?;
                Some(WordProcessInfo {
                    pid,
                    main_window_title: title.to_string(),
                })
            })
            .collect()
    }

    fn kill_pid(pid: u32) -> bool {
        let cmd = format!("Stop-Process -Id {pid} -Force -ErrorAction Stop");
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn absolute_path_string(path: &Path) -> String {
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        let raw = abs.to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            raw.into_owned()
        }
    }

    fn run_word_script(
        docx_path: &Path,
        pdf_path: Option<&Path>,
        save_docx: bool,
        options: &WordComOptions,
    ) -> Result<(), WinWordError> {
        let script = TempScriptGuard::create(WORD_COM_SCRIPT)?;
        let pre_existing_pids: BTreeSet<u32> = list_winword_processes()
            .into_iter()
            .map(|p| p.pid)
            .collect();

        let timeout_secs = options.timeout_secs.max(1);
        let timeout = Duration::from_secs(timeout_secs);

        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script.path())
        .env("DW_DOCX_PATH", absolute_path_string(docx_path))
        .env("DW_SAVE_DOCX", if save_docx { "1" } else { "0" })
        .env("DW_EXPORT_PDF", if pdf_path.is_some() { "1" } else { "0" })
        .env(
            "DW_DISPLAY_ALERTS",
            if options.display_alerts { "1" } else { "0" },
        )
        .env(
            "DW_OPEN_AND_REPAIR",
            if options.open_and_repair { "1" } else { "0" },
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        if let Some(pdf) = pdf_path {
            cmd.env("DW_PDF_PATH", absolute_path_string(pdf));
        }

        let mut child = cmd.spawn().map_err(|err| {
            WinWordError::WordNotAvailable(format!("failed to launch powershell.exe: {err}"))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_reader = thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut pipe) = stdout_pipe {
                let _ = pipe.read_to_string(&mut buf);
            }
            buf
        });
        let stderr_reader = thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_string(&mut buf);
            }
            buf
        });

        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(exit_status)) => break exit_status,
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_reader.join();
                        let _ = stderr_reader.join();

                        let mut killed_pids = Vec::new();
                        if options.kill_orphan_on_timeout {
                            let candidates = list_winword_processes();
                            for pid in filter_orphan_pids(&pre_existing_pids, &candidates) {
                                if kill_pid(pid) {
                                    killed_pids.push(pid);
                                }
                            }
                        }

                        return Err(WinWordError::WordTimeout {
                            timeout_secs,
                            killed_pids,
                            message: "PowerShell Word COM subprocess exceeded timeout and was terminated; pre-existing or visible WINWORD windows were left untouched.".to_string(),
                        });
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(WinWordError::WordAutomation {
                        exit_code: None,
                        message: format!("failed while waiting for PowerShell subprocess: {err}"),
                    });
                }
            }
        };

        let _stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();

        if !status.success() {
            let trimmed = stderr.trim();
            return Err(WinWordError::WordAutomation {
                exit_code: status.code(),
                message: if trimmed.is_empty() {
                    "Word COM script exited with a non-zero status".to_string()
                } else {
                    trimmed.to_string()
                },
            });
        }

        Ok(())
    }

    impl WordBackend for super::MicrosoftWordBackend {
        fn refresh_fields_in_place(
            &self,
            docx_path: &Path,
            options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            run_word_script(docx_path, None, true, options)
        }

        fn refresh_fields_and_export_pdf(
            &self,
            docx_path: &Path,
            pdf_path: &Path,
            options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            if let Some(parent) = pdf_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|source| WinWordError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
            }
            run_word_script(docx_path, Some(pdf_path), true, options)
        }
    }
}

#[cfg(not(windows))]
impl WordBackend for MicrosoftWordBackend {
    fn refresh_fields_in_place(
        &self,
        _docx_path: &Path,
        _options: &WordComOptions,
    ) -> Result<(), WinWordError> {
        Err(WinWordError::UnsupportedPlatform(
            "Microsoft Word COM automation is only supported on Windows".to_string(),
        ))
    }

    fn refresh_fields_and_export_pdf(
        &self,
        _docx_path: &Path,
        _pdf_path: &Path,
        _options: &WordComOptions,
    ) -> Result<(), WinWordError> {
        Err(WinWordError::UnsupportedPlatform(
            "Microsoft Word COM automation is only supported on Windows".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::incremental::sha256_hex;
    use dw_model::sync::PageRange;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock ok")
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dw-winword-com-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    struct StubBackend;

    impl WordBackend for StubBackend {
        fn refresh_fields_in_place(
            &self,
            _docx_path: &Path,
            _options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            Ok(())
        }

        fn refresh_fields_and_export_pdf(
            &self,
            _docx_path: &Path,
            pdf_path: &Path,
            _options: &WordComOptions,
        ) -> Result<(), WinWordError> {
            fs::write(pdf_path, b"%PDF-1.4\n%stub\n").map_err(|source| WinWordError::Io {
                path: pdf_path.to_path_buf(),
                source,
            })
        }
    }

    #[test]
    fn filter_orphan_pids_never_kills_existing_or_visible_word_windows() {
        let mut pre_existing = BTreeSet::new();
        pre_existing.insert(1001);
        pre_existing.insert(1002);

        let candidates = vec![
            WordProcessInfo {
                pid: 1001,
                main_window_title: String::new(), // Pre-existing headless -> KEEP
            },
            WordProcessInfo {
                pid: 1002,
                main_window_title: "Thesis.docx - Word".to_string(), // Pre-existing visible -> KEEP
            },
            WordProcessInfo {
                pid: 2003,
                main_window_title: "UserDraft.docx - Word".to_string(), // New visible -> KEEP
            },
            WordProcessInfo {
                pid: 2004,
                main_window_title: String::new(), // New headless orphan -> KILL
            },
            WordProcessInfo {
                pid: 2005,
                main_window_title: "   ".to_string(), // Blank title orphan -> KILL
            },
        ];

        assert_eq!(
            filter_orphan_pids(&pre_existing, &candidates),
            vec![2004, 2005]
        );
    }

    #[test]
    fn qa_orchestration_computes_diff_and_warns_when_pdf_is_invalid_for_winrt() {
        let dir = temp_dir("qa-stub");
        let docx = dir.join("paper.docx");
        let out_dir = dir.join("qa");
        fs::write(&docx, b"stub-docx").expect("write stub docx");

        let prev = vec![
            PageFingerprint {
                page_number: 1,
                content_hash: sha256_hex(b"p1"),
                block_ids: vec!["b1".to_string()],
            },
            PageFingerprint {
                page_number: 2,
                content_hash: sha256_hex(b"p2"),
                block_ids: vec!["b2".to_string()],
            },
            PageFingerprint {
                page_number: 3,
                content_hash: sha256_hex(b"p3"),
                block_ids: vec!["b3".to_string()],
            },
        ];
        let mut curr = prev.clone();
        curr[0].content_hash = sha256_hex(b"p1-changed");

        let req = PageRenderRequest {
            docx_path: docx.to_string_lossy().into_owned(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            all_pages: false,
            previous_fingerprints: prev,
            neighbor_padding: 0,
            com_options: WordComOptions::default(),
        };

        let report =
            refresh_fields_and_export_qa_with_backend(&StubBackend, &req, &curr).expect("qa ok");
        assert_eq!(
            report.pdf_path.as_deref(),
            Some(out_dir.join("paper.pdf").to_string_lossy().as_ref())
        );
        assert!(!report.diff.full_render_required);
        assert_eq!(
            report.diff.ranges_to_render,
            vec![PageRange {
                start_page: 1,
                end_page: 1
            }]
        );
        // Stub PDF bytes are not a valid PDF document, so WinRT must degrade cleanly with W5101.
        assert!(report.warnings.iter().any(|w| w.code == "W5101"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn qa_orchestration_uses_preview_copy_when_target_docx_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = temp_dir("qa-locked");
        let docx = dir.join("thesis.docx");
        let out_dir = dir.join("qa");
        fs::write(&docx, b"stub-docx").expect("write stub docx");

        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(1)
            .open(&docx)
            .expect("hold read-shared lock");

        let req = PageRenderRequest {
            docx_path: docx.to_string_lossy().into_owned(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            all_pages: false,
            previous_fingerprints: Vec::new(),
            neighbor_padding: 1,
            com_options: WordComOptions::default(),
        };

        let report =
            refresh_fields_and_export_qa_with_backend(&StubBackend, &req, &[]).expect("qa ok");
        assert!(report.warnings.iter().any(|w| w.code == "W5102"));
        assert!(dir.join("thesis.preview.docx").exists());

        drop(held);
        let _ = fs::remove_dir_all(&dir);
    }
}
