::: abstract {lang=zh}
本文以纯文本增强型 Markdown 作为单一真相源，研究面向中文硕博学位论文的原生 Word（.docx）语义排版、实验数据直连表格及人机双向协同回流机制。本示例演示中英文摘要、目录占位、原生公式、三线表、CSV 直连列对齐表、脚注、交叉引用、GB/T 7714 双语参考文献及盲审脱敏致谢等完整要素。
:::

::: abstract {lang=en}
This minimal thesis example demonstrates a single-source-of-truth enhanced Markdown workflow that compiles directly to native Microsoft Word (.docx) documents with equations, three-line and CSV-linked aligned tables, footnotes, cross-references, bilingual references, and blind-review-ready acknowledgments.
:::

::: toc {title="目  录" max-level=3}
:::

# 绪论 {#sec:intro}

学术文档在高校提交环节普遍要求使用原生 Word 格式，而直接修改 OOXML 极易破坏样式、公式与表格列宽。本文方法首先对语义角色建模，相关基础研究见文献 [@he2016deep; @zhang2025doc]，实验环境说明见脚注[^fn-env]。

## 主要特性概览 {#sec:overview}

核心能力对比见 @tbl:overview，消融实验数据通过外部 CSV 文件自动导入，详细指标与列对齐效果见 @tbl:ablation，优化目标定义见式 @eq:loss。

Table: 文档工作流核心能力对比 {#tbl:overview style=three-line repeat-header=true}

| 方案类别 | 语义寻址 | 原生公式 | 双向冲突检测 |
| :--- | :---: | :---: | :---: |
| 手工脚本修改 XML | 弱 | 易损 | 无 |
| **DocxWright（本文）** | **强类型** | **原生 OMML** | **显式三方报告** |

# 方法与实验 {#sec:exp}

为了度量预测值与真实标签之间的偏差，定义均方误差损失函数如下：

$$
\mathcal{L}(\theta) = \frac{1}{N} \sum_{i=1}^{N} (y_i - f_\theta(x_i))^2
$$ {#eq:loss}

## 消融实验结果 {#sec:ablation}

直接绑定外部实验输出文件 `data/ablation.csv` 可避免人工抄错数字；通过 `align=l,c,c,r` 指定文本左对齐、百分比与参数量居中、耗时右对齐：

::: table {#tbl:ablation caption="各模块消融实验对比结果" style=three-line csv="data/ablation.csv" align=l,c,c,r note="注：所有实验均在本地受控环境下重复三次取平均值。"}
:::

[^fn-env]: 本示例不含任何二进制模板或第三方受版权保护素材，全部可在离线环境下通过 `check --strict` 与 `build` 编译。

# 结论 {#sec:conclusion}

通过将内容真相源、模板规则包与原生 Word 编译解耦，作者与 AI 助手可以在不损伤排版的条件下高效完成多轮写作、导师批注回流与匿名盲审切换。

::: references {title="参考文献"}
:::

::: acknowledgments {blind-hide=true}
感谢导师与课题组同学在写作与实验复现过程中的指导与支持。在执行 `--blind` 盲审构建时，本段将自动隐藏并剥离文档作者元数据。
:::
