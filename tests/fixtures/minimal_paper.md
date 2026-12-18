# 引言 {#sec:intro}

欢迎使用 **DocxWright（文匠）**。这是一段包含 *英文斜体强调*、行内代码 `cargo test` 以及中英文混排的学术示例段落，旨在验证 Word 原生字体分离（Times New Roman 与宋体）与段落样式。

## 研究背景 {#sec:background}

在高校学位论文与期刊投稿流程中，最终交付物通常要求使用标准的 `.docx` 格式。传统脚本直接修改冗长的 XML 节点，容易出现样式丢失与排版错位。

### 本文核心目标 {#sec:goals}

1. 保持可读的增强版 Markdown 单一真相源。
2. 输出符合 OOXML 规范、可直接由 Microsoft Word 无警告打开的原生文档。
3. 为后续阶段的模板学习、批注回流与修订对比预留标准 `w14:paraId` 锚点。
