# English Journal Example (`en-journal`)

This minimal pure-text example shows how **one manuscript** switches seamlessly between two sharply contrasting synthetic journal rule packs (no copyrighted publisher templates included):

```bash
# 1. Materialize synthetic equivalent presets locally (do not commit generated templates/ or output/)
docxwright template preset --name ieee-tpami --slug tpami-synth --output-dir templates
docxwright template preset --name elsevier-nn --slug elsevier-synth --output-dir templates

# 2. Check strictly
docxwright check --dir . --strict

# 3. Compile default layout, blind review copy, or switch template in docxwright.toml
docxwright build --dir . --output output/default.docx
docxwright build --dir . --blind --output output/blind.docx
```

To try either preset, add `template = "templates/tpami-synth"` (Letter, 2 columns, Roman headings, fig-below/tbl-above) or `template = "templates/elsevier-synth"` (A4, 1 column, continuous line numbers, `Highlights` + `CRediT` slots) under `[project]` in `docxwright.toml`, then rerun `docxwright build --dir .`.
