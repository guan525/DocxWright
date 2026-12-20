//! Read-only environment self-check (`docxwright doctor` / `dw_doctor`, Phase 6).
//!
//! Probes OS/architecture, local Microsoft Word COM availability & version (never leaves orphan
//! `WINWORD` processes behind), WinRT `Windows.Data.Pdf` availability, and common academic CJK/Latin
//! fonts without modifying user files or global settings.

use crate::com::{filter_orphan_pids, WordProcessInfo};
use crate::fonts::{font_matches_installed, list_installed_fonts};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Default academic fonts checked by `docxwright doctor`.
pub const RECOMMENDED_ACADEMIC_FONTS: &[&str] = &[
    "SimSun",
    "SimHei",
    "KaiTi",
    "FangSong",
    "Times New Roman",
    "Cambria Math",
    "Consolas",
];

/// Result status for a single doctor check item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorStatus {
    Ok,
    Warn,
    Missing,
    Unsupported,
    Skipped,
}

/// Single diagnostic row in [`DoctorReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheckItem {
    pub name: String,
    pub status: DoctorStatus,
    pub detail: String,
    #[serde(default)]
    pub suggestion: Option<String>,
}

/// Availability status for a single recommended font family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorFontItem {
    pub font: String,
    pub installed: bool,
}

/// Complete environment diagnostic report returned by `run_doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub all_ready: bool,
    pub os: String,
    pub arch: String,
    pub word_com: DoctorCheckItem,
    pub winrt_pdf: DoctorCheckItem,
    pub fonts: Vec<DoctorFontItem>,
    pub missing_fonts: Vec<String>,
    pub font_summary: DoctorCheckItem,
    pub summary: String,
}

/// Runs read-only environment checks.
/// Set `check_word_com = false` in headless CI or automated unit tests to skip spawning Word COM.
pub fn run_doctor(check_word_com: bool) -> DoctorReport {
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();

    let word_com = if check_word_com {
        probe_word_com()
    } else {
        DoctorCheckItem {
            name: "Microsoft Word COM".to_string(),
            status: DoctorStatus::Skipped,
            detail: "已按请求跳过 Word COM 启动检测".to_string(),
            suggestion: Some(
                "移除 `--skip-word-com` 以验证本机 Word 版本与域刷新能力。".to_string(),
            ),
        }
    };

    let winrt_pdf = probe_winrt_pdf();
    let installed_fonts = list_installed_fonts();
    let (fonts, missing_fonts, font_summary) = evaluate_fonts(installed_fonts.as_ref());

    let word_ready = matches!(word_com.status, DoctorStatus::Ok | DoctorStatus::Skipped);
    let winrt_ready = winrt_pdf.status == DoctorStatus::Ok;
    let all_ready = word_com.status == DoctorStatus::Ok && winrt_ready && missing_fonts.is_empty();
    let ok = word_ready;

    let summary = if all_ready {
        "环境全部就绪：Microsoft Word COM、WinRT PDF 渲染与常用学术字体均可用。".to_string()
    } else {
        let mut notes = Vec::new();
        if word_com.status != DoctorStatus::Ok {
            notes.push(format!("Word COM={:?}", word_com.status));
        }
        if winrt_pdf.status != DoctorStatus::Ok {
            notes.push(format!("WinRT PDF={:?}", winrt_pdf.status));
        }
        if !missing_fonts.is_empty() {
            notes.push(format!("缺失字体 {} 项", missing_fonts.len()));
        }
        format!("离线编译可用，部分增强能力需关注（{}）。", notes.join("，"))
    };

    DoctorReport {
        ok,
        all_ready,
        os,
        arch,
        word_com,
        winrt_pdf,
        fonts,
        missing_fonts,
        font_summary,
        summary,
    }
}

/// Evaluates [`RECOMMENDED_ACADEMIC_FONTS`] against an optional installed-font set.
pub fn evaluate_fonts(
    installed: Option<&BTreeSet<String>>,
) -> (Vec<DoctorFontItem>, Vec<String>, DoctorCheckItem) {
    let Some(set) = installed else {
        let items = RECOMMENDED_ACADEMIC_FONTS
            .iter()
            .map(|f| DoctorFontItem {
                font: (*f).to_string(),
                installed: false,
            })
            .collect();
        let summary = DoctorCheckItem {
            name: "Academic Fonts".to_string(),
            status: DoctorStatus::Unsupported,
            detail: "当前平台不支持通过 Windows 注册表枚举已安装字体".to_string(),
            suggestion: Some(
                "非 Windows 环境请在导出设备上核对 SimSun/SimHei/Times New Roman/Cambria Math。"
                    .to_string(),
            ),
        };
        return (items, Vec::new(), summary);
    };

    let mut items = Vec::with_capacity(RECOMMENDED_ACADEMIC_FONTS.len());
    let mut missing = Vec::new();
    for &font in RECOMMENDED_ACADEMIC_FONTS {
        let present = font_matches_installed(font, set);
        if !present {
            missing.push(font.to_string());
        }
        items.push(DoctorFontItem {
            font: font.to_string(),
            installed: present,
        });
    }

    let summary = if missing.is_empty() {
        DoctorCheckItem {
            name: "Academic Fonts".to_string(),
            status: DoctorStatus::Ok,
            detail: format!("已检测到全部 {} 款常用学术字体", items.len()),
            suggestion: None,
        }
    } else {
        DoctorCheckItem {
            name: "Academic Fonts".to_string(),
            status: DoctorStatus::Warn,
            detail: format!("缺失常用学术字体：{}", missing.join(", ")),
            suggestion: Some(
                "请安装缺失字体，或在 `docxwright.toml` `[fonts]` / `[overrides]` 中改用本机已安装字体以免 Word 替换排版。"
                    .to_string(),
            ),
        }
    };

    (items, missing, summary)
}

#[cfg(windows)]
fn probe_word_com() -> DoctorCheckItem {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    // Fast read-only registry check before launching COM.
    let reg_ok = Command::new("reg")
        .args(["query", r"HKCR\Word.Application"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !reg_ok {
        return DoctorCheckItem {
            name: "Microsoft Word COM".to_string(),
            status: DoctorStatus::Missing,
            detail: "未检测到本机 Microsoft Word COM 注册项（HKCR\\Word.Application）".to_string(),
            suggestion: Some(
                "纯离线编译 `.docx` 仍可用；如需自动刷新 TOC/REF 域及导出 PDF/PNG 质检，请安装 Microsoft Word 桌面版。"
                    .to_string(),
            ),
        };
    }

    let pre_pids = list_winword_pids();
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$word = $null
try {
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = 0
    try { $word.AutomationSecurity = 3 } catch {}
    Write-Output ("DW_WORD_VER=" + [string]$word.Version + "|BUILD=" + [string]$word.Build)
} finally {
    $saveChanges = 0
    if ($null -ne $word) {
        try {
            $word.Quit([ref]$saveChanges)
        } catch {
            try { $word.Quit([ref]$false) } catch { try { $word.Quit() } catch {} }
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

    let mut child = match Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            return DoctorCheckItem {
                name: "Microsoft Word COM".to_string(),
                status: DoctorStatus::Missing,
                detail: format!("无法启动 PowerShell 探测 Word COM: {err}"),
                suggestion: Some("请确认系统 PATH 中包含 powershell.exe。".to_string()),
            };
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_string(&mut s);
        }
        s
    });
    let err_handle = thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_string(&mut s);
        }
        s
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let timed_out = loop {
        match child.try_wait() {
            Ok(Some(_)) => break false,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break true;
                }
                thread::sleep(Duration::from_millis(100));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break true;
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();

    if timed_out {
        // Safely clean only newly spawned headless WINWORD processes.
        let candidates = list_winword_infos();
        for pid in filter_orphan_pids(&pre_pids, &candidates) {
            let _ = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!("Stop-Process -Id {pid} -Force -ErrorAction SilentlyContinue"),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        return DoctorCheckItem {
            name: "Microsoft Word COM".to_string(),
            status: DoctorStatus::Warn,
            detail: "Word COM 探测超时（20s）".to_string(),
            suggestion: Some("请先手动打开一次 Microsoft Word 完成首次激活或弹窗确认，再重新运行 `docxwright doctor`。".to_string()),
        };
    }

    if let Some(line) = stdout.lines().find(|l| l.starts_with("DW_WORD_VER=")) {
        let clean = line
            .trim_start_matches("DW_WORD_VER=")
            .replace("|BUILD=", " (Build ");
        return DoctorCheckItem {
            name: "Microsoft Word COM".to_string(),
            status: DoctorStatus::Ok,
            detail: format!("Microsoft Word {clean}) 可用"),
            suggestion: None,
        };
    }

    DoctorCheckItem {
        name: "Microsoft Word COM".to_string(),
        status: DoctorStatus::Missing,
        detail: format!(
            "Word COM 初始化失败: {}",
            stderr.trim().lines().next().unwrap_or("unknown error")
        ),
        suggestion: Some(
            "请确认已正确安装并激活 Microsoft Word 桌面版（非仅网页版）。".to_string(),
        ),
    }
}

#[cfg(windows)]
fn list_winword_infos() -> Vec<WordProcessInfo> {
    use std::process::{Command, Stdio};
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
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (pid_s, title) = line.split_once('|')?;
            Some(WordProcessInfo {
                pid: pid_s.trim().parse().ok()?,
                main_window_title: title.to_string(),
            })
        })
        .collect()
}

#[cfg(windows)]
fn list_winword_pids() -> BTreeSet<u32> {
    list_winword_infos().into_iter().map(|p| p.pid).collect()
}

#[cfg(not(windows))]
fn probe_word_com() -> DoctorCheckItem {
    DoctorCheckItem {
        name: "Microsoft Word COM".to_string(),
        status: DoctorStatus::Unsupported,
        detail: "Microsoft Word COM 仅支持 Windows 桌面环境".to_string(),
        suggestion: Some("当前平台仍可正常使用 check/build/diff/sync/MCP 离线功能。".to_string()),
    }
}

#[cfg(windows)]
fn probe_winrt_pdf() -> DoctorCheckItem {
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let res = std::thread::spawn(|| {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        if !should_uninit && hr != RPC_E_CHANGED_MODE {
            return Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32));
        }
        // Zero-cost activation factory check for Windows.Data.Pdf.PdfDocument (no PDF file needed).
        let ok =
            windows::core::factory::<windows::Data::Pdf::PdfDocument, windows::core::IInspectable>(
            )
            .is_ok();
        if should_uninit {
            unsafe { CoUninitialize() };
        }
        if ok {
            Ok(())
        } else {
            Err("Windows.Data.Pdf.PdfDocument activation factory unavailable".to_string())
        }
    })
    .join();

    match res {
        Ok(Ok(())) => DoctorCheckItem {
            name: "WinRT Windows.Data.Pdf".to_string(),
            status: DoctorStatus::Ok,
            detail: "Windows.Data.Pdf 原生 PDF→PNG 渲染引擎可用（零外部依赖）".to_string(),
            suggestion: None,
        },
        Ok(Err(reason)) => DoctorCheckItem {
            name: "WinRT Windows.Data.Pdf".to_string(),
            status: DoctorStatus::Warn,
            detail: format!("WinRT PDF 渲染不可用：{reason}"),
            suggestion: Some("`inspect --render-pages` 将优雅降级为仅导出 PDF；建议使用 Windows 10/11 桌面会话。".to_string()),
        },
        Err(_) => DoctorCheckItem {
            name: "WinRT Windows.Data.Pdf".to_string(),
            status: DoctorStatus::Warn,
            detail: "WinRT PDF 探测线程异常终止".to_string(),
            suggestion: Some("`inspect --render-pages` 将降级为仅导出 PDF。".to_string()),
        },
    }
}

#[cfg(not(windows))]
fn probe_winrt_pdf() -> DoctorCheckItem {
    DoctorCheckItem {
        name: "WinRT Windows.Data.Pdf".to_string(),
        status: DoctorStatus::Unsupported,
        detail: "WinRT Windows.Data.Pdf 仅支持 Windows 10/11".to_string(),
        suggestion: Some("非 Windows 平台仍支持离线编译与校验。".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_fonts_detects_missing_and_aliases() {
        let mut set = BTreeSet::new();
        for f in [
            "simsun",
            "simhei",
            "kaiti",
            "fangsong",
            "times new roman",
            "cambria math",
        ] {
            set.insert(f.to_string());
        }
        let (items, missing, summary) = evaluate_fonts(Some(&set));
        assert_eq!(items.len(), RECOMMENDED_ACADEMIC_FONTS.len());
        assert_eq!(missing, vec!["Consolas".to_string()]);
        assert_eq!(summary.status, DoctorStatus::Warn);

        let report = run_doctor(false);
        assert!(report.ok);
        assert_eq!(report.word_com.status, DoctorStatus::Skipped);
        assert!(!report.os.is_empty());
    }
}
