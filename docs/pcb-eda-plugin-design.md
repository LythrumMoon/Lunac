# Lunac 硬件 PCB / 平面电路图插件设计备忘

- **状态**：Draft / Deferred（暂存留用，尚未排期实施）
- **日期**：2026-12-02
- **定位**：以 **Lunac v2 独立插件** 形式接入左工作台预览区，零侵入主壳体积与启动性能，支持 **平面电路图（2D Schematic）**、**PCB 布线与制造层（2D PCB / Gerber）** 及 **立体板卡与结构预览（3D PCB / STEP / glTF）**，并打通 **国产嘉立创 EDA / 立创商城（LCSC）** 与 **KiCad** 等多硬件库生态。

---

## 一、核心架构原则

1. **不从零造完整 EDA 内核**：采用「**文本化电路源码 + 预览区 WebView2 2D/3D 渲染标签页 + 外部 EDA/CLI 规则校验与导出**」路线。
2. **主壳保持轻量**：所有 WebGL / Three.js / KiCanvas / 格式解析与器件拉库逻辑封装在独立插件（`plugins/pcb-eda/`）与专用预览标签类型（`kind: "pcb"`）中，未打开时零内存占用。
3. **AI-First 协同闭环**：
   - AI 通过 `Read` / `Edit` / `ApplyPatch` 编辑电路源码或网表；
   - 左工作区复用现有 **Myers 左右分栏 Diff** 审查器件与连线变更；
   - 旁边标签页热更新 **2D 原理图 + 2D PCB + 3D 立体板**；
   - 强制结合真实器件库与 ERC/DRC 校验，杜绝 AI 编造引脚编号与封装尺寸导致打板报废。

---

## 二、分层架构（统一预览层 + 多源适配器）

```text
  [器件库源]                 [工程格式适配器]              [左工作区预览标签页 (WebView2)]
  · 立创商城 (LCSC)           · 嘉立创 (.epro / JSON)       · 2D 平面原理图 (SVG / Canvas)
  · KiCad 官方库       --->   · KiCad (.kicad_sch/.pcb) --> · 2D PCB / Gerber 光绘制造层
  · SnapEDA / DigiKey         · Altium (转换导入预览)        · 3D 立体 PCB + 外壳 (Three.js)
  · 本地自定义封装库           · 代码画板 (tscircuit/ato)    · BOM 成本表 & ERC/DRC 报告
```

### 1. 国产嘉立创 EDA 与立创商城（LCSC）支持
- **工程解析**：
  - 嘉立创 EDA 专业版 `.epro`（ZIP 容器，内含结构化 `.esch` 原理图、`.epcb` PCB、封装与 BOM）与标准版 JSON 均可直接解包解析并在预览区渲染。
  - 导出支持嘉立创打板与 SMT 贴片标准三件套：**Gerber + BOM + 坐标文件（CPL）**。
  - 复杂高频/高速手工走线时，支持一键拉起本机「嘉立创 EDA 专业版」精修。
- **立创器件库 MCP 工具（防 AI 幻觉核心）**：
  - `ComponentSearch`：按关键字或立创料号（如 `C2040`、`C2913202`）查询真实参数、库存、单价，并标注 **立创基础库 / 扩展库**（辅助节省 SMT 换料费）。
  - `FetchFootprint`：按料号自动拉取真实原理图符号（Symbol）、PCB 封装（Footprint）与 3D 模型（OBJ / STEP，参考 `easyeda2kicad` 管线）落盘到工作区。

### 2. KiCad 与其他硬件库支持
- **KiCad 深度联动**：
  - 原生兼容 `.kicad_sch` / `.kicad_pcb` / `.kicad_sym` / `.kicad_mod` 纯文本 S-Expression。
  - 2D 视图可集成开源 `KiCanvas`；通过本机 `kicad-cli` 自动执行 ERC（电气规则检查）、DRC（设计规则检查）、导出 3D `.glb`/`.step` 与 Gerber。
- **代码画板（AI-First 快速原型）**：
  - 可选支持 `tscircuit`（TSX）或 `atopile`（`.ato`），AI 写代码即同步生成 2D 原理图、2D PCB、3D 视图与 Gerber。
- **其他主流库与通用制造格式**：
  - SnapEDA / Ultra Librarian / DigiKey / Mouser 均可导出标准 KiCad 符号封装与 STEP 3D 模型，直接复用同一管线。
  - Altium（`.SchDoc` / `.PcbDoc`）可通过转换器转入中间格式做只读预览与 AI 审查。
  - 通用 **Gerber（`.gbr` / `.drl`）** 与 **STEP / glTF / OBJ** 可直接导入预览区做光绘层检查与 PCB+外壳 3D 干涉检查。

---

## 三、左工作区交互设计要点

1. **2D 平面原理图标签页**：
   - 无极缩放、拖拽、点击高亮同一 Net 网络、双击器件跳转到对应源码/属性行。
2. **3D 立体 PCB 标签页**：
   - Three.js 渲染板框、顶底层铜皮/焊盘/过孔/阻焊绿油（可切换板色）/丝印 + 元器件 3D 模型，支持 60fps 旋转、翻面、分层透视与简单测距。
3. **规则检查与 BOM 抽屉**：
   - 展示 ERC/DRC 错误列表（点击直接定位到 2D/3D 坐标）以及立创基础库/扩展库统计与预估成本。

---

## 四、分阶段落地路线（启动时按此推进）

- **Phase 1（最小可用预览 + 拉库）**：
  - 建立 `plugins/pcb-eda/` 插件骨架与预览区 `kind: "pcb"` WebView2 标签页；
  - 接入立创料号查询与符号/封装/3D 模型拉取 MCP 工具；
  - 支持 KiCad（`.kicad_sch` / `.kicad_pcb`）与嘉立创 `.epro` 的 2D 预览 + Three.js 3D 预览。
- **Phase 2（AI 闭环设计 + 自动校验与打板导出）**：
  - 接入 `kicad-cli` / 规则引擎自动跑 ERC/DRC，AI 根据报错自动修正；
  - 支持一键导出嘉立创 Gerber + BOM + CPL 贴片包；
  - 补充 `tscircuit` 代码画板热更新模式。
- **Phase 3（交互增强与结构协同）**：
  - 支持在 2D 视图直接微调器件摆放位置并回写源码；
  - 支持导入 STEP / STL 外壳模型与 PCB 联合 3D 装配干涉检查。
