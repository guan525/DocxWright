::: abstract {lang=en}
We present a clean single-source workflow for compiling reproducible, publication-ready Word (.docx) manuscripts from structured plain text. The same source compiles cleanly under both synthetic two-column IEEE TPAMI-style rules and single-column line-numbered Elsevier Neural Networks-style review rules.
:::

::: highlights
- Single plain-text source compiles to both two-column and single-column review layouts.
- Native editable OMML equations and CSV-linked aligned three-line tables eliminate manual copy errors.
- Hidden paragraph anchors and explicit three-way conflict reporting protect advisor revisions.
:::

# Introduction {#sec:intro}

Many journals require editable Microsoft Word submissions, while collaborative review still relies on tracked changes and margin comments. Prior architectures established strong baselines [@he2016deep; @vaswani2017attention], and our framework focuses on deterministic document compilation without brittle XML edits.

## Problem Formulation {#sec:formulation}

Given a structured manuscript and a target style pack, we minimize layout drift subject to the journal slot specification using the objective in @eq:obj.

$$
\mathcal{J}(\phi) = \frac{1}{M} \sum_{j=1}^{M} \| g_\phi(d_j) - r_j \|_2^2
$$ {#eq:obj}

# Experiments {#sec:exp}

Quantitative results linked directly from `data/benchmark.csv` are reported in @tbl:bench with explicit column alignment (`align=l,c,c,r`).

::: table {#tbl:bench caption="Benchmark comparison across accuracy, model size, and latency" style=three-line csv="data/benchmark.csv" align=l,c,c,r note="Note: Metrics are averaged over three runs."}
:::

# Conclusion {#sec:conclusion}

Decoupling academic semantics from layout templates enables rapid retargeting across contrasting venue guidelines with zero manual reformatting.

::: references {title="References"}
:::

::: credit
Conceptualization, Methodology, Software, Writing - original draft, and Writing - review and editing.
:::

::: acknowledgments {blind-hide=true}
The authors thank the anonymous reviewers and lab colleagues for constructive feedback. Hidden automatically during `--blind` builds.
:::

::: biographies {blind-hide=true}
First Author received the B.S. degree in Computer Science and focuses on document engineering and reproducible scholarly tooling.
:::
