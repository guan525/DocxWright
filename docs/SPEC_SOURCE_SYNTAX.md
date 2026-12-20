# 源语法与模板包草案（Draft Spec）

本文档定义 DocxWright 底层纯文本底稿（增强版 Markdown）与模板记忆包的初步约定，供开发阶段落地与微调。

> 设计准则：**让人类扫一眼就能懂、让 AI 极少写错语法、让 Rust 解析器零歧义报错。**

---

## 1. 增强版 Markdown 底稿约定

### 1.1 标题与语义层级
标准 `#` ~ `######` 自动映射为 `heading.level1` ~ `heading.level6`（严禁靠“加粗一段普通文字”冒充标题）：

```markdown
# 引言 {#sec:intro}

## 研究背景 {#sec:background}

### 现有方法的局限 {#sec:limits}
```

> 具体是否渲染为 `I.`、`1.1`、`第一章` 或 `(一)`，**全部由模板包控制**，底稿里永远不写死章节编号！

### 1.2 行内格式、上下标与引用
```markdown
本文提出的方法准确率**提升了 3.2%**，在 H~2~O 溶液中于 25^°^C 测得（*p* < 0.05）。

如 @fig:acc 所示，对比结果见 @tbl:main，理论推导见式 @eq:loss，详见文献 [@he2016deep; @vaswani2017]。
```

> 交叉引用书签范围约定：图/表书签仅包裹标签前缀与自动编号（如 `图 1`、`表 1`），不含整条题注文字；因此推荐直接写 `见 @tbl:main` / `见 @fig:acc`（无需重复写 `表`/`图` 前缀，渲染为 `见 表 1` / `见 图 1`）。公式书签包裹 `(1)`，可写 `见式 @eq:loss` 或 `见 @eq:loss`。

- 脚注：
```markdown
该定义源自相关司法解释[^fn-1]。

[^fn-1]: 参见《……》第十二条，2025 年修订版。
```

### 1.3 数学公式（LaTeX → Word 原生 OMML）
- 行内公式：`$ \alpha + \beta = 1 $`
- 独立编号公式（居中 + 右对齐自动编号）：
```markdown
$$
\mathcal{L}(\theta) = \frac{1}{N}\sum_{i=1}^{N} \| f_\theta(x_i) - y_i \|_2^2
$$ {#eq:loss}
```

### 1.4 图片与题注
```markdown
![不同模型在验证集上的准确率对比](assets/acc_curve.png){#fig:acc width=0.92}
```
> 图题注放图上方还是下方、字号居中方式、前缀是 `Fig. 1` 还是 `图 1-1`，**全部由模板包控制**。

### 1.5 学术表格与三线表（含复杂合并单元格契约）
普通数据表沿用简洁表格 + 块级属性（后续可扩展 `csv="data/ablation.csv"` 直连）：

```markdown
Table: 各模块消融实验结果（%） {#tbl:main style=three-line repeat-header=true}

| 模型 | Top-1 | Top-5 | 参数量 (M) |
| :--- | :---: | :---: | :---: |
| Baseline | 76.2 | 92.8 | 25.6 |
| **Ours** | **79.4** | **94.5** | **21.3** |
```

需要**跨行/跨列合并单元格**时，使用显式无歧义的扩展块语法 `::: table`（Phase 2/3 实现）：

```markdown
::: table {#tbl:complex caption="多级表头对比" style=three-line repeat-header=true}
header:
  - [方法 {row=2 align=left}, 指标 {col=2 align=center}]
  - [Top-1 {align=center}, Top-5 {align=center}]
rows:
  - [Baseline, 76.2, 92.8]
  - [**Ours**, **79.4**, **94.5**]
:::
```

也可以直接绑定外部 CSV 数据文件（自动剥离 UTF-8 BOM、校验路径不越界且无 symlink 逃逸），并通过 `align=` 控制逐列对齐（支持 `left`/`l`、`center`/`c`、`right`/`r`）：

```markdown
::: table {#tbl:ablation caption="消融实验结果（%）" style=three-line csv="data/ablation.csv" align=l,c,c,r note="注：均为三次实验平均值。"}
:::
```

> 若 `align=` 含非法取值报 `E3016`，列数与 CSV 实际列数不一致报 `E3014`，缺失或越界 CSV 报 `E3020`。可选 `has-header=false` 将首行作为数据行处理。

> 语法错误一律采用 **Fail-Fast 严格报错**：若列宽网格展开后各行总列数不一致、存在非法重叠合并、或引用了不存在的标签，解析器直接报错并给出行列号与修复建议。

### 1.6 特殊语义槽位（结构层）
用于适配中英文摘要、Elsevier `Highlights`、`CRediT`、致谢、盲审脱敏标记：

```markdown
::: abstract {lang=zh}
本文针对……
:::

::: abstract {lang=en}
In this paper, we propose ...
:::

::: highlights
- 提出……框架，显著降低……
- 在三个公开基准上取得……
:::

::: acknowledgments {blind-hide=true}
感谢国家自然科学基金……
:::
```

### 1.7 稳定隐形锚点与局部修订
- 源码本身不强制手写每个段落的 ID，避免污染可读性。
- 普通段落/标题采用 **Word 原生标准 `w14:paraId`** 作为主锚点（零肉眼干扰），并在 `.docxwright/baseline/` 中记录 `block_id <-> w14:paraId <-> content_hash <-> source_span` 的映射；
- 用户或 AI 显式标注交叉引用目标（`{#sec:...}` / `{#fig:...}` / `{#tbl:...}` / `{#eq:...}`）时，同时写入 Word 原生书签（`w:bookmarkStart` / `w:bookmarkEnd`）供 `REF` 域引用并强化定位；
- 锚点因重写/拆分/WPS 重存失配时，自动退化为规范化文本指纹 + 序列 Diff 对齐，置信度不足或同段冲突则显式报告三方合并冲突。

### 1.8 中英文标点与引用邻接约定
- 引用记号 `@fig:acc` / `[@key]` 紧邻中文全角标点（如 `见图@fig:acc。`、`如文献[@he2016deep]，`）必须能正确分词，不吞并标点符号；
- 行内错误一律严格报出 `file:line:col` + 错误码 + 修复建议（详见 [ADR-BEST-PRACTICES.md](ADR-BEST-PRACTICES.md)）。

---

## 2. `docxwright.toml` 项目配置示例

```toml
[project]
title = "Example Research Paper"
language = "zh-CN" # 或 "en-US"
template = "templates/ieee-tpami"
bibliography = "references.bib"
blind_mode = false

[build]
output = "output/current.docx"
refresh_fields = true          # Windows Word COM 自动更新目录与域
check_fonts = true             # 检测本机缺失字体
embed_anchors = true           # 写入隐形锚点支持双向回流

[overrides]
# 无模板或临时微调场景：直接覆盖模板里的任意语义规则
"heading.level3.font.east_asia" = "SimHei"
"heading.level3.size" = "12pt"
"heading.level3.space_before" = "6pt"
```

---

## 3. 模板包 `templates/<slug>/template.toml` 概念结构

```toml
[meta]
name = "IEEE TPAMI"
version = "0.1"
source_notes = "Extracted from IEEE Article Templates + TPAMI guidelines"

[page]
size = "letter" # 或 "a4"
columns = 2
column_gap = "0.2in"
margins = { top = "0.75in", bottom = "1in", left = "0.625in", right = "0.625in" }
line_numbers = false
page_limit = 12

[fonts]
ascii = "Times New Roman"
east_asia = "SimSun"

[styles.heading.level1]
numbering = "roman_upper" # I., II., III.
size = "10pt"
bold = true
small_caps = true

[styles.captions]
figure_position = "below"
table_position = "above"
size = "8pt"

[citations]
style = "ieee"
multi_bracket_mode = "separate" # [1], [5] 而非 [1, 5]

[required_slots]
sections = ["abstract", "references", "biographies"]
# Elsevier Neural Networks 示例：["abstract", "highlights", "credit", "references"]
```
*(注：具体数值在开发阶段用官方最新下载的 `.docx` 模板实测校准。)*
