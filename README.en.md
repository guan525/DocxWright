<div align="center">

# DocxWright

### The Playwright for Word Documents

**An AI-first, Rust-powered native Word (`.docx`) authoring, template-learning, and round-trip sync engine.**

[![Release](https://img.shields.io/github/v/release/guan525/DocxWright?style=flat-square&color=2ea44f&label=Release)](https://github.com/guan525/DocxWright/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/guan525/DocxWright/ci.yml?style=flat-square&label=CI)](https://github.com/guan525/DocxWright/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-Single%20Binary-orange?style=flat-square&logo=rust)](Cargo.toml)
[![MCP](https://img.shields.io/badge/MCP-13%20Tools%20Ready-6f42c1?style=flat-square)](#-ai-agent-integration-mcp--skill)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%2B%20Word-0078D4?style=flat-square)](#tech-stack--privacy)
[![License](https://img.shields.io/github/license/guan525/DocxWright?style=flat-square&color=blue)](LICENSE)

[**简体中文**](README.md) · [**English**](README.en.md)

[Quickstart](#-30-second-quickstart) · [Comparison](#%EF%B8%8F-why-docxwright) · [Source Preview](#-clean-source-native-word-output) · [MCP Setup](#-ai-agent-integration-mcp--skill) · [Architecture](#%EF%B8%8F-how-it-works) · [Docs](#-documentation--examples)

</div>

---

> **Stop making AI agents wrestle with fragile, verbose OOXML.**
> With **DocxWright**, humans and AI agents collaborate on clean, semantically typed enhanced-Markdown files while Rust compiles **100% native Microsoft Word (`.docx`)** documents—complete with editable OMML equations, CSV-linked three-line tables, auto-updating TOC & cross-references, bilingual citations, advisor comment round-trip sync, on-demand **Track Changes** diffs, blind-review anonymization, and incremental visual QA.

> [!TIP]
> **100% Local-First & Offline.** Zero telemetry and zero cloud uploads—your unpublished manuscripts, experimental data, and confidential drafts stay strictly on your machine.

---

## ✨ Highlights

- 🎯 **Semantic Addressing & Dry-Run Guardrails**: Every heading, paragraph, abstract, caption, and equation carries a strict semantic role. Ambiguous requests (like `"subheadings"` / `"小标题"`) are safely rejected with candidate counts, and `--dry-run` previews every affected node before writing.
- 🧩 **Learnable Template Packs (Not Hardcoded Presets)**: Dissect reference `.docx` templates in Rust to extract exact layout rules and reusable cover/front-matter shells (`shell.docx`), merge with AI-parsed author guidelines, and switch one manuscript between **two-column IEEE** and **single-column line-numbered Elsevier** in milliseconds—or override any rule ad hoc with zero template required.
- 📊 **Native Academic Building Blocks**: LaTeX → editable Word **OMML equations** (never raster screenshots), **CSV-linked aligned three-line tables** (`align=l,c,c,r`), merged-cell grids (`::: table`), native footnotes (`EachPage` / `EachSection`), native `TOC` / `SEQ` / `REF` fields, and `hayagriva` + `citationberg` bibliographies (IEEE `[1], [5]`, Vancouver, bilingual GB/T 7714 `等.` / `et al.`).
- 🔄 **Advisor Round-Trip Sync & Three-Way Conflict Guard**: Embeds standard `w14:paraId` anchors with fuzzy fingerprint fallback (surviving WPS resaves), extracts Word comments into structured TODOs and **Response Letter** drafts, guards rendered Word fields/equations against false overwrites, and explicitly blocks conflicts instead of silently clobbering edits.
- 🖍️ **On-Demand Track Changes Diff**: History lives as tiny plain-text snapshots (assets stored once, never hoarding dozens of giant `.docx` files). Generate a native `<w:ins>`/`<w:del>` redline review `.docx`—including **table cell-level numeric edits**—whenever needed.
- 🕶️ **One-Flag Blind Review (`--blind`)**: Automatically hides flagged author/acknowledgment slots, strips document author metadata, and scans body text and nested textboxes for leaked identifiers.
- 👁️ **Zero-Dependency Incremental Visual QA**: Refreshes Word fields via local Microsoft Word COM, exports PDF, and renders **only changed pages and neighbors** to crisp PNGs via Windows-native **WinRT `Windows.Data.Pdf`** for multimodal AI layout inspection.
- 🤖 **13-Tool Pure-Rust MCP Server**: Plug directly into Antigravity, Claude Code, or Cursor with section-level read/edit tools that keep massive theses well within context budgets.

---

## ⚖️ Why DocxWright?

| Capability | Raw AI + `python-docx` | Pandoc | LaTeX / Typst | **DocxWright** |
| :--- | :---: | :---: | :---: | :---: |
| **100% Native `.docx` Output** | ⚠️ Fragile XML & style drift | ⚠️ Awkward academic control | ❌ PDF-first; lossy `.docx` | ✅ **Native OOXML first-class** |
| **Safe Semantic AI Edits** | ❌ Fragmented XML runs | ⚠️ Weak targeting | ⚠️ Macro complexity | ✅ **Typed roles + dry-run + MCP** |
| **Multi-Venue Template Switching** | ❌ Manual reformatting | ⚠️ Heavy Lua filters | ✅ Great (for PDF) | ✅ **Learnable packs + shell reuse** |
| **Advisor Word Comment Sync** | ❌ Clobbers edits | ❌ One-way export | ❌ Breaks Word loop | ✅ **Anchors + 3-way conflict guard** |
| **On-Demand Track Changes Diff** | ❌ Brittle | ❌ Unsupported | ❌ Unsupported | ✅ **Native `<w:ins>`/`<w:del>` + tables** |
| **Blind-Review Redaction** | ❌ Manual scrub | ❌ Duplicate sources | ⚠️ Conditional macros | ✅ **`--blind` slots + metadata scan** |
| **Incremental Visual Page QA** | ❌ Blind edits | ❌ None built-in | ⚠️ External tooling | ✅ **Word COM + WinRT PNG** |

---

## 📝 Clean Source, Native Word Output

Both humans and AI work on a readable single source ([`examples/en-journal/manuscript/01-main.md`](examples/en-journal/manuscript/01-main.md)):

```markdown
::: abstract {lang=en}
We present a clean single-source workflow compiling to publication-ready native Word (.docx).
:::

# Method & Experiments {#sec:exp}

Objective @eq:obj is evaluated in @tbl:bench against prior work [@he2016deep; @vaswani2017].

$$
\mathcal{J}(\phi) = \frac{1}{M} \sum_{j=1}^{M} \| g_\phi(d_j) - r_j \|_2^2
$$ {#eq:obj}

::: table {#tbl:bench caption="Benchmark comparison" style=three-line csv="data/benchmark.csv" align=l,c,c,r}
:::

::: references
:::

::: acknowledgments {blind-hide=true}
Hidden automatically during `--blind` anonymous builds.
:::
```

---

## 🚀 30-Second Quickstart

### 1. Get Single-File `docxwright.exe` (Windows, Zero External Dependencies)

- **Option A (Recommended)**: Download `docxwright-x86_64-pc-windows-msvc.zip` (~5 MB) from [**GitHub Releases**](https://github.com/guan525/DocxWright/releases/latest), unzip, and add `docxwright.exe` to your `PATH`.
- **Option B (Build from Source)**:
  ```powershell
  git clone https://github.com/guan525/DocxWright.git
  cd DocxWright
  cargo build --release --locked -p dw-cli
  # Binary: target\release\docxwright.exe
  ```

### 2. Verify Your Environment & Build a Starter Paper

```powershell
docxwright doctor

Copy-Item -Recurse examples\en-journal D:\MyJournalDemo
cd D:\MyJournalDemo

docxwright check --strict                                      # Strict validation (CI: --no-font-check)
docxwright build --refresh-fields                              # Native .docx + Word field refresh
docxwright build --blind --output output\paper-blind.docx      # Anonymous peer-review build
docxwright inspect --render-pages                              # Incremental PDF/PNG visual QA
```

---

## 🤖 AI Agent Integration (MCP + Skill)

DocxWright ships a pure-Rust **stdio JSON-RPC 2.0 MCP Server** (`docxwright mcp`) and a ready-to-use Agent Skill ([`skills/docxwright/SKILL.md`](skills/docxwright/SKILL.md)).

- **Antigravity** (`~/.gemini/config/mcp_config.json`) / **Cursor** (`.cursor/mcp.json`):
  ```json
  {
    "mcpServers": {
      "docxwright": {
        "command": "D:\\Tools\\DocxWright\\docxwright.exe",
        "args": ["mcp"]
      }
    }
  }
  ```
- **Claude Code**:
  ```powershell
  claude mcp add docxwright -- "D:\Tools\DocxWright\docxwright.exe" mcp
  ```

<details>
<summary><b>All 13 Built-in MCP Tools</b></summary>

| Tool | Purpose |
| :--- | :--- |
| `dw_doctor` | Read-only environment check (OS, Word COM, WinRT PDF, fonts) |
| `dw_outline` | Compact document outline & semantic anchors |
| `dw_read_section` / `dw_edit_section` | Targeted section read/write without flooding context |
| `dw_style_preview` / `dw_style_set` | Ambiguity-guarded dry-run preview & style overrides |
| `dw_check` | Structured Fail-Fast manuscript, citation, DPI, and font checks |
| `dw_build` | Native `.docx` compilation (`blind`, `refresh_fields`, overrides) |
| `dw_template_learn` / `dw_template_list` | Extract & list reusable `.docx` template packs |
| `dw_diff_track_changes` | On-demand `<w:ins>`/`<w:del>` review `.docx` (incl. table cells) |
| `dw_sync` | Advisor comment/edit extraction, Response Letter & safe `apply` |
| `dw_inspect_pages` | Incremental Word COM + WinRT PNG page screenshots for visual QA |

</details>

---

## 🏗️ How It Works

```mermaid
flowchart LR
    subgraph SSOT["Single Source of Truth (Plain Text · Git-Friendly)"]
        MD["Enhanced Markdown (manuscript/*.md)"]
        TPL["Learnable Template Pack (template.toml + shell.docx)"]
        DATA["Single-Copy Assets (assets/ · .bib · .csv)"]
    end

    subgraph ENGINE["DocxWright Rust Engine (100% Local Offline)"]
        SRC["dw-source / dw-model: Semantic IR & Fail-Fast"]
        OOXML["dw-ooxml / dw-template: Native OOXML · OMML · Blind · Diff"]
        SYNC["dw-sync: Anchors · Fuzzy Align · 3-Way Guard"]
        WIN["dw-winword: Lock Probe · Word COM · WinRT PNG"]
    end

    AGENT["AI Agent (CLI / 13-Tool MCP)"] <-->|"Section IO · Dry-Run · Visual QA"| ENGINE
    SSOT --> SRC --> OOXML --> WIN
    WIN -->|"Refresh Fields + Incremental PNG"| DOCX["100% Native .docx (Ready for Microsoft Word)"]
    DOCX -->|"Manual Edits & Comments (Word / WPS)"| SYNC
    SYNC -->|"Conflict-Safe Apply + Response Letter"| SSOT
```

### Dual-Journal Touchstone Benchmarks

Verified end-to-end against two sharply contrasting CS/ML venue styles (using copyright-clean synthetic fixtures + Microsoft Word 16 COM):

- **IEEE TPAMI-style** — two-column compact US Letter, centered small-caps headings, separate brackets `[1], [5]`, figure-below/table-above captions, author biographies ([official IEEE Article Templates](https://journals.ieeeauthorcenter.ieee.org/create-your-ieee-article/use-authoring-tools-and-ieee-article-templates/ieee-article-templates/)).
- **Elsevier *Neural Networks*-style** — single-column spacious A4, continuous left-margin line numbers, mandatory `Highlights` & `CRediT` statements, numbered references.

---

## 📚 Documentation & Examples

- [`examples/zh-thesis/`](examples/zh-thesis/) — Zero-binary Chinese graduate thesis starter
- [`examples/en-journal/`](examples/en-journal/) — Zero-binary English dual-journal starter (IEEE TPAMI ↔ Elsevier *Neural Networks*)
- [`docs/QUICKSTART.md`](docs/QUICKSTART.md) — 5-minute onboarding & MCP setup (Chinese)
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — 8-crate Rust architecture blueprint (Chinese)
- [`docs/ADR-BEST-PRACTICES.md`](docs/ADR-BEST-PRACTICES.md) — 9 architectural decision records (Chinese)
- [`docs/SPEC_SOURCE_SYNTAX.md`](docs/SPEC_SOURCE_SYNTAX.md) — Enhanced Markdown & template pack spec (Chinese)
- [`docs/ROADMAP.md`](docs/ROADMAP.md) — Phase 0–6 milestone ledger & future optional plans (Chinese)

---

## 🔒 Tech Stack & Privacy

- **Engine**: Pure Rust 8-crate workspace (`quick-xml`, `zip`, `pulldown-cmark`, `tex2word-math`, `hayagriva`, `citationberg`, `windows` WinRT `Windows.Data.Pdf`).
- **Platform**: Built first for **Windows + Microsoft Word** (COM field updates + WinRT PNG QA). Offline `check` / `build` / `diff` / `sync` also run cleanly without Word installed; LibreOffice fallback and a lightweight Tauri shell are optional future community milestones.
- **Safety**: Strict ZIP bomb & path-traversal bounds when inspecting external `.docx` files, atomic writes with `.preview.docx` Windows file-lock fallback, and `W4101` detection for third-party `Zotero` / `EndNote` / `NoteExpress` / `Mendeley` citation fields so existing links are never silently destroyed.

---

## 🤝 Contributing & License

Issues and PRs are welcome! Please read [`AGENTS.md`](AGENTS.md) before contributing, and never commit copyrighted official journal/university `.docx` templates into the repository.

If DocxWright saves you hours of late-night thesis or journal formatting, consider giving it a **Star ⭐**!

Released under the [MIT License](LICENSE).
