<div align="center">

# DocxWright

**The Playwright for Word Documents**

**An AI-first, Rust-powered native Word (`.docx`) authoring, template-learning, and round-trip sync engine.**

[简体中文](README.md) · [English](README.en.md)

[![Status](https://img.shields.io/badge/status-phase%200%20complete-brightgreen)](#current-status)
[![Language](https://img.shields.io/badge/engine-Rust-orange)](#tech-stack--target-platform)
[![Platform](https://img.shields.io/badge/platform-Windows%20%2B%20Word-0078D4)](#tech-stack--target-platform)
[![License](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

---

> **One-liner**: Stop making AI agents wrestle with fragile, verbose OOXML. Let humans and agents collaborate on clean, semantically typed source files, compile **100% native `.docx`** documents ready for Microsoft Word, sync advisor edits/comments back without losing work, and generate on-demand **Track Changes** diff views without bloating disk space.

## Current Status

**Phase 0 (`v0.1.0-phase0`) is complete and verified against Microsoft Word 16!** The `dw-model` / `dw-source` / `dw-ooxml` / `dw-cli` workspace now delivers a working `init → check → build` pipeline with Fail-Fast diagnostics, intraword sub/superscript, separated CJK/Latin fonts, `w14:paraId` anchors, and atomic writes with Windows file-lock preview fallback. See [`docs/ROADMAP.md`](docs/ROADMAP.md) for Phase 1–4.

---

## Key Ideas

- **Single Source of Truth, Dual Entry**: Clean enhanced-Markdown content + standalone template packs + single-copy `assets/` + lightweight text baselines. Both humans and AI agents (via CLI / MCP) operate on the same source.
- **Learnable Template Packs (Not Hardcoded Presets)**: Extract deterministic layout properties from reference `.docx` files via Rust, pair with AI-parsed PDF/text author guidelines, verify once, and save as portable template packs—plus support ad-hoc natural-language style overrides without needing a template.
- **Semantic Addressing & Dry-Run Safety**: Every block has an explicit semantic role (`heading.level1..6`, `body`, `abstract`, `figure.caption`, `table.caption`, `formula`). Preview affected nodes before applying style changes to prevent accidental edits.
- **Hidden Anchors & Three-Way Round-Trip Sync**: Embed native anchors in compiled `.docx` files with content-fingerprint fallback so edits, tracked changes, and comments from Microsoft Word can be pulled back cleanly with explicit conflict reporting.
- **On-Demand Track Changes Diff**: Keep history as tiny plain-text diffs (never hoarding dozens of giant `.docx` binaries), and generate a `<w:ins>`/`<w:del>` Word diff file whenever you want to inspect exactly what changed.
- **Local-First & Privacy-Preserving**: The Rust engine runs 100% offline—crucial for unpublished papers and confidential research.

## Validation Benchmarks

Design and incremental verification target two sharply contrasting CS/ML journal formats that both accept Word submissions:

- **IEEE TPAMI** — dense two-column layout, Roman-numeral headings, figure-below/table-above captions, `[1], [5]` citations, 12-page target incl. author biographies ([official IEEE Article Templates](https://journals.ieeeauthorcenter.ieee.org/create-your-ieee-article/use-authoring-tools-and-ieee-article-templates/ieee-article-templates/)).
- **Elsevier *Neural Networks*** — single-column review layout, continuous line numbers, mandatory `Highlights` & `CRediT` statements, numbered final references (Vancouver).

## Tech Stack & Target Platform

- **Engine**: Rust (strict typing, reliable OOXML manipulation, single-binary distribution)
- **Primary Target**: Windows + Microsoft Word (COM automation for field updates, TOC pagination, and PDF/PNG visual QA; LibreOffice fallback planned later)
- **Agent Interface**: CLI + MCP Server with section/node-level partial read/write

## License

Released under the [MIT License](LICENSE).
