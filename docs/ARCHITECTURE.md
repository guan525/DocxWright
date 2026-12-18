# DocxWright 架构设计蓝图

## 1. 定位与设计边界

**DocxWright（文匠）** 是一套面向 AI Agent 协作的本地 Rust 文档编译与双向协同引擎，以 **Microsoft Word 原生 `.docx` 为一等交付产物**。

### 目标（In Scope）
- 覆盖学术论文与正式文档约 95% 的核心原生 Word 能力：
  - 页面/分节（纸张、页边距、单/双栏混排、首页不同/奇偶页不同页眉页脚、罗马/阿拉伯页码切换）
  - 中英文混排字体体系（`eastAsia` / `ascii` / `hAnsi` 独立控制、磅值字号、固定/多倍行距、按字符首行缩进、避头尾标点 `kinsoku`）
  - 多级自动编号、大纲级别、Word 原生自动目录域（`TOC`）与图/表目录
  - 数学公式（源码写 LaTeX，编译为 Word 原生可编辑 OMML 公式，支持居中 + 右对齐编号）
  - 专业学术表格（三线表、合并单元格、跨页重复表头、精准列宽、题注与续表）
  - 图片与矢量图预检、题注与原生交叉引用（`SEQ` + `REF`）
  - 参考文献与脚注（对接 BibTeX / CSL，覆盖 GB/T 7714 国标、IEEE、Vancouver、APA 等）
  - 隐形锚点回流、导师批注提取、三方合并冲突检测、按需生成 `<w:ins>`/`<w:del>` 红线修订版
  - Windows + Microsoft Word COM 自动刷新域与导出 PDF/PNG 供多模态视觉质检
  - 可学习/可记忆的模板包机制 + 无模板时的即时规则覆盖

### 明确非目标（Out of Scope）
- **不自研与 Word 显示 100% 一致的渲染引擎**（Word 本身是最终渲染端，视觉质检借助 Word COM 导出 PDF/截图）
- **不追求任意外部历史 `.docx` 的无损全能双向互转**（双向回流以 DocxWright 编译产物及带锚点衍生稿为主，外部复杂模板走“只读解剖 + 外壳复用”）
- **不实现历史包袱功能**：SmartArt、艺术字、自由拖拽形状画布、VBA 宏、三维渐变特效等

---

## 2. 项目目录与单真相源（Single Source of Truth）

```text
my-paper/
├── docxwright.toml          # 项目元数据、当前选用的模板包、临时样式覆盖、构建选项
├── manuscript/              # 正文底稿（增强版 Markdown，可按章节拆分，人/AI/Git 友好）
│   ├── 00-frontmatter.md    # 标题、作者、单位、中英文摘要、关键词、Highlights、CRediT 等
│   ├── 01-intro.md
│   └── 02-method.md
├── references.bib           # 参考文献库（BibTeX / CSL-JSON）
├── assets/                  # 图片与矢量图素材（永远只存 1 份，按相对路径引用）
├── templates/               # 可移植的模板记忆包（可跨项目/同实验室复用）
│   └── ieee-tpami/
│       ├── template.toml    # 强校验的样式与结构规则
│       ├── shell.docx       # 可选：从官方模板保留的封面/声明页/原生样式外壳
│       └── checklist.md     # 模板来源说明、待人工确认项与投稿核对清单
├── .docxwright/             # 引擎内部状态（轻量纯文本，可按需加入或部分加入 .gitignore）
│   ├── baseline/            # 上次编译/同步的 AST 与锚点基线快照（纯文本/JSON，仅数十~数百 KB）
│   ├── history/             # 轻量纯文本版本记录（用于按需生成 Track Changes Diff）
│   └── cache/               # 增量编译缓存
└── output/                  # 构建输出（不囤积大量二进制 Word）
    ├── current.docx         # 最新预览/交付文档（若被 Word 锁定则自动切预览副本）
    ├── diff_review.docx     # 按需生成：带 Word 原生红线修订痕迹的对比稿
    └── qa_pages/            # 按需生成：Word COM 导出的 PDF 与逐页 PNG 截图
```

---

## 3. 核心模块拆解（Rust Workspace 规划）

建议后续开发拆分为清晰的 Cargo workspace（按里程碑逐步落地，切忌一次性空建过多抽象）：

1. `dw-model`（核心文档 IR & 语义 Schema）：
   - 强类型块/行内节点（`Heading(1..=6)`, `Paragraph`, `Abstract`, `Highlights`, `Figure`, `Table`, `Formula`, `Cite`, `Ref`, `Footnote`, `RawSlot` 等）
   - 稳定节点 ID 与语义角色枚举（防止“小标题”改错）
   - 强类型模板配置 Schema（页面、分节、字体、段落、表格、题注、引用、必选结构槽位）
2. `dw-source`（源语法解析与局部改写）：
   - 解析增强版 Markdown + 轻量语义扩展，保留源位置 span 以便精确报错
   - 支持按章节/节点 ID 局部读取与修改，确保 AI 无需吞下整篇博士论文上下文
3. `dw-template`（模板学习与规则合并）：
   - `.docx` 模板解剖器：读取 `styles.xml`、`document.xml` 节属性、页眉页脚、表格默认边框、字号与中英文字体映射
   - 合并优先级：`官方 shell/模板基线 < template.toml 记忆规则 < docxwright.toml 项目覆盖 < 单次临时指令`
   - 规范冲突检测（例如样张与 PDF 规范文字不一致时生成待确认项供 AI 提示用户）
4. `dw-ooxml`（原生 `.docx` 编译、锚点与修订 Diff）：
   - 基于 `zip` + `quick-xml` 生成/无损复用 `.docx` 外壳，严格管理关系文件 `rels`、`[Content_Types].xml`、编号 `numbering.xml`、脚注与批注部件
   - LaTeX → OMML 数学公式转换（先覆盖常用学术子集，预留扩展）
   - 原生域输出：`TOC`、`SEQ`、`REF`、`PAGE`、`NUMPAGES`
   - 按需 Diff 引擎：对比基线与当前 AST/文本，生成原生 `<w:ins>` / `<w:del>` 修订稿
5. `dw-sync`（反向回流与三方合并）：
   - 读取用户或导师保存的 `.docx`，解析段落文本、修订痕迹（`<w:ins>`/`<w:del>`）、批注（`comments.xml`）
   - 锚点优先匹配（Word 原生 `w14:paraId` + 可选隐藏书签权衡）→ 失配时退化为文本指纹 + 模糊序列对齐（Myers/Patience Diff）
   - 三方合并（Base / Source / Word）：互不冲突的改动自动合并，同段冲突生成显式冲突报告交给人/AI 决策，绝不静默覆盖
6. `dw-winword`（Windows + Microsoft Word COM 适配层）：
   - 文件锁检测（规避 `Permission denied`，自动切 `current.preview.docx` 或提示）
   - 自动刷新所有域（`TOC` / `SEQ` / `REF` / 页码）、导出 PDF 与逐页 PNG 截图（用于视觉质检与页数预算核验）
   - 预留抽象 trait，未来可扩展 LibreOffice 退路
7. `dw-cli` & `dw-mcp`（人机与 Agent 双入口）：
   - `docxwright` CLI 子命令（JSON/文本双输出模式）
   - MCP Server 工具暴露：大纲读取、按节点/章节读写、引用/图片/格式校验、干跑预览（`--dry-run`）、模板参数提取、编译、Diff、同步、渲染截图

---

## 4. 关键技术难点与对策

| 难点 | 风险 | 对策 |
| :--- | :--- | :--- |
| **Windows Word 文件锁** | 用户开着 Word 看稿时覆盖失败 | 写前探测锁状态 → 自动写入带序号预览副本或提示重载；COM 模式支持安全关闭重开 |
| **隐形锚点被破坏** | 删段重写、拆分/合并、粘贴、WPS 重存导致 `paraId` 丢失或漂移 | 锚点主用 Word 标准 `w14:paraId`（不依赖易被清理的私有 XML）+ 文本指纹模糊对齐兜底；无法确定映射时明确报错 |
| **GB/T 7714 与中英文文献** | 规则琐碎（“等” vs “et al.”、全角半角标点、双语对照） | 优先调研复用 Rust 生态现有引用格式化方案（如 `hayagriva` / CSL 处理思路），按期刊样式输出并保持正文 `[1], [5]` 等精细规则 |
| **公式对齐与跨页表格** | 纯文本居中无法对齐 `(1)` 编号；表格跨页断表头 | 编号公式采用无边框三列表格或制表位；表格原生设置 `tblHeader`（跨页重复表头）与 `cantSplit` |
| **安全与隐私** | 恶意 `.docx` ZIP 炸弹/路径穿越；未发表论文泄密 | 解压强制字节上限、条目数上限与路径规范化校验；Rust 引擎 100% 离线无遥测无联网 |
| **视觉与页数硬约束** | 源码全对但正文超页（如 TPAMI 12 页）或签名页掉单行 | `build --refresh-fields` → `inspect --render-pages` → 多模态 AI 看图自检闭环 |
| **跨机器字体漂移** | 本机正常但导师电脑/WPS 缺字体导致跑偏 | 内置字体可用性检测与替代风险警告，可选导出前提醒嵌入字体 |

---

## 5. 模板学习（Template Learning）工作流

```text
用户上传参考材料
  ├─ 情况 A：官方模板 .docx ──▶ Rust 精确解剖 XML 确定性参数 + 可选保留 shell.docx
  ├─ 情况 B：PDF/文字版投稿指南 ──▶ AI 阅读理解，映射为强校验 template.toml 草稿
  └─ 情况 C：两者都有（最常见） ──▶ Rust 提取骨架 + AI 对照规范核查差异与冲突
                                        │
                                        ▼
                            用户确认一次冲突项与必选结构槽位
                                        │
                                        ▼
                        保存为独立模板包 templates/<slug>/（可复用、可分享）
```

> **重要**：模板包不是“把用户锁死在模板里”。用户随时可以不加载任何模板，直接通过自然语言对任意语义角色或单个节点下发覆盖指令。
