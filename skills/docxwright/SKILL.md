---
name: docxwright
description: Operate DocxWright (文匠) to author, style, validate, compile, visually inspect, and round-trip sync native Microsoft Word (.docx) academic papers and formal documents via CLI or MCP.
---

# DocxWright Workflow Skill

Use this skill whenever the task involves creating, editing, styling, compiling, visually inspecting, or reviewing a `.docx` project managed by **DocxWright** (`docxwright.toml` + `manuscript/*.md`).

## Core Principles

1. **Single source of truth**: Always edit the enhanced-Markdown source files (or call `dw_edit_section` / `dw_style_set`). Never mutate compiled `.docx` XML by hand.
2. **Never dump full papers into context**: Start with `outline` / `dw_outline`, then read/edit only the target section with `dw_read_section` / `dw_edit_section`.
3. **Preview before changing styles**: Ambiguous targets like `"小标题"` are intentionally rejected. Run `style set --dry-run` / `dw_style_preview` first to inspect affected nodes.
4. **Fail-Fast & local-first**: Respect diagnostics (`E*` errors block builds; `W3151` warns on missing local fonts; `W4101` warns on Zotero/EndNote/NoteExpress/Mendeley citation fields). Never swallow errors or delete third-party citation fields.

## Recommended Agent Loop

1. **Orient & Validate**
   - Environment check (first run or on missing Word/font issues): `dw_doctor` / `docxwright doctor --format json`
   - MCP: `dw_outline` → `dw_check`
   - CLI: `docxwright outline --dir <proj> --format json` → `docxwright check --dir <proj> --strict --format json`
2. **Targeted Content Editing**
   - Read only the needed section: `dw_read_section { target: "#sec:intro" }`
   - Replace safely and re-check: `dw_edit_section { target: "#sec:intro", new_content: "..." }`
   - For tabular experiment data, link CSV with explicit column alignment (`l`/`c`/`r`) instead of hand-copying:
     `::: table {#tbl:ablation caption="消融实验" style=three-line csv="data/ablation.csv" align=l,c,c,r}`
   - For cross-references, bookmarks wrap only label + number (`表 1`, `图 1`, `(1)`), so write `见 @tbl:ablation` / `如 @fig:acc` / `见式 @eq:loss`.
3. **Safe Styling / Template Switching**
   - Check available templates: `dw_template_list`
   - Learn from a reference `.docx`: `dw_template_learn` (or CLI `docxwright template learn --input ref.docx --slug my-journal --extract-shell`)
   - Always preview style overrides first: `dw_style_preview` / `docxwright style set --target ... --prop ... --value ... --dry-run`
4. **Compile & Refresh Word Fields**
   - MCP: `dw_build { refresh_fields: true }` (set `blind: true` for anonymous peer review)
   - CLI: `docxwright build --dir <proj> --refresh-fields` (add `--blind` for blind review)
5. **Incremental Visual QA**
   - MCP: `dw_inspect_pages` (returns changed page PNG paths via Word COM + WinRT `Windows.Data.Pdf`)
   - CLI: `docxwright inspect --dir <proj> --render-pages` (add `--all-pages` for full pass)
   - Inspect exported PNG screenshots visually to catch overflowing tables, broken equations, bad page breaks, or crowded sections.
6. **Review Diff & Advisor Round-Trip Sync**
   - Generate on-demand redline Track Changes `.docx` (includes table cell-level diffs):
     `dw_diff_track_changes` / `docxwright diff --track-changes --dir <proj> -o output/diff_review.docx`
   - When an advisor/reviewer returns an edited `.docx`:
     - Always run read-only preview first: `dw_sync { input: "mentor.docx", apply: false }` / `docxwright sync --input mentor.docx --dir <proj>`
     - Only set `apply: true` (`--apply`) when conflicts are zero; conflicts MUST be resolved explicitly with the user and never silently overwritten.
     - Use the returned `response_letter` entries (with best-effort page/line backfill from the latest `inspect` cache) to draft the rebuttal.
