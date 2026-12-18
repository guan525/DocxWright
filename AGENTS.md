# AGENTS.md — DocxWright 开发铁律与协作规范

本文件约束所有参与 DocxWright（文匠）开发的 AI Agent（单 Agent、Swarm 或 `/teamwork` 多 Agent）。进入仓库开始任何修改前，请先阅读本文件与 `docs/` 下对应规范。

## 1. 项目核心原则（不可违背）

1. **单真相源**：`manuscript/`（增强版 Markdown）+ `templates/` + `docxwright.toml` + `assets/`（图片单份存放）+ `.docxwright/baseline/` 是唯一真相。禁止维护两份会漂移的文档状态。
2. **原生 `.docx` 一等公民 & 100% 本地离线**：引擎核心不联网、无遥测、不自研仿 Word 渲染器；视觉排版与域刷新依托本机 Microsoft Word（COM 接口）。
3. **严格报错（Fail-Fast）**：解析底稿、配置或模板遇到非法语法、未知引用、缺图等错误时，必须返回带**精确行列号、错误码、出错片段与修复建议**的结构化诊断，禁止静默吞错或瞎猜修复。
4. **安全与隐私默认开启**：
   - 读取任何外部 `.docx`（本质 ZIP+XML）时，必须限制**单条目解压大小、总解压大小、条目数量**，并校验路径无穿越（防 `..` 与绝对路径）。
   - 写入 `.docx` 必须采用**原子写入**（先写临时文件 → 校验 ZIP/XML 合法 → 原子替换），遇到 Windows 文件锁（`ERROR_SHARING_VIOLATION`）时自动落盘预览副本或明确报错，绝不毁坏已有可用稿件。
5. **测试样本版权卫生**：严禁将 IEEE、Elsevier、高校等受版权约束的官方 `.docx` 模板直接提交进本公开仓库！官方模板只能放在本地 `tests/fixtures/local/`（已加入 `.gitignore`）。仓库内仅允许存放合成、脱敏、排版特征等价的测试样本。
6. **依赖许可卫生**：本项目为 `MIT` 协议。引入新 crate 前检查其许可证兼容性；注意避免在不做署名处理的情况下默认打包 `hayagriva` 的 `archive` 特性（含 CC-BY-SA 3.0 CSL 文件）。

## 2. 架构边界与模块职责

```text
dw-model      核心文档 IR、语义角色枚举、诊断结构、配置 Schema（稳定契约层）
dw-source     增强版 Markdown 解析、source span、局部读写
dw-template   .docx 模板解剖、外壳复用、template.toml 规则合并（Phase 3）
dw-ooxml      原生 OOXML 写入、OMML 公式、原生域、Track Changes Diff（Phase 0/2/4）
dw-sync       隐形锚点提取、文本指纹模糊对齐、三方合并（Phase 4）
dw-winword    Windows 文件锁探测、Word COM 域刷新、PDF/PNG 导出（Phase 4）
dw-cli        docxwright 命令行入口（文本/JSON 双输出）
dw-mcp        MCP Server 封装（Phase 5）
```

> **禁止事项**：不要在尚无真实逻辑时提前把所有未来 crate 的空架子一次性铺满。按 `docs/ROADMAP.md` 垂直切片逐阶段新增。

## 3. 完成定义（Definition of Done）与提交纪律

用户明确要求：**“每次非常完美地完成某一个部分之后再提交”**。严禁提交半成品、编译失败代码或占位 `todo!()`。

每次 `git commit` 前必须全部通过以下门槛：

1. **格式**：`cargo fmt --all -- --check` 零差异
2. **静态检查**：`cargo clippy --workspace --all-targets -- -D warnings` 零警告
3. **测试**：`cargo test --workspace` 全绿（新增行为必须带单元/集成测试）
4. **真产物核验**（凡涉及 `.docx` 生成或修改的提交）：
   - 运行真实 CLI 生成 `.docx`，校验 ZIP 结构、关键 XML（`[Content_Types].xml`、`_rels/.rels`、`word/document.xml`、`word/styles.xml`）合法且命名空间/关系闭合；
   - 本机具备 Microsoft Word 时，通过 COM 静默打开校验（标记为 `#[ignore = "requires local Microsoft Word"]` 的测试，本机验收时执行 `cargo test -- --ignored`）。
5. **原子提交规范**：
   - 使用 Conventional Commits：`feat(scope): ...`、`fix(scope): ...`、`test(scope): ...`、`docs: ...`、`ci: ...`、`refactor(scope): ...`
   - 每个独立验通的功能切片做 1 次干净提交；每个 Phase 收官打 Git Tag（如 `v0.1.0-phase0`）。
   - 注意：禁止把临时生成的 `.docx` 输出、个人测试论文或 `tests/fixtures/local/` 提交入库。

## 4. Swarm / 多 Agent 并行开发协议（Phase 1+ 适用）

1. **契约先行**：涉及跨 crate 数据结构的变更，必须先由主控锁定 `dw-model` 公共类型并提交基线，再放开并行开发。
2. **文件所有权隔离**：并行作者使用独立工作区/分支（`share`/`branch`），每个 Agent 负责互不重叠的 crate（如 A 负责 `dw-ooxml`、B 负责 `dw-template`、C 负责 `dw-winword`、D 负责 `dw-sync`），避免同文件冲突。
3. **独立 Verifier 验收**：每个并行里程碑安排不写业务代码的验收角色，专门补充边界测试（合并单元格、中文标点、低 DPI 图片、文件锁、ZIP 炸弹、WPS 重存、真实 Word 打开），全绿后才允许合并到 `main` 并提交。

## 5. 本机 Git 推送提醒

本机全局 `.gitconfig` 可能存在未启动的本地代理配置（`http://127.0.0.1:7897`）。如 `git push` 连接被拒，请先检查代理状态或向用户确认，不要擅自修改全局 `.gitconfig`。
