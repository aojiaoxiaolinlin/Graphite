# Graphite 近期开发路线

**下一个里程碑是让画师在桌面窗口里配合 AI，交互式完成一名“边跑边挥剑”角色的动画创作、手绘修帧、IK 换装绑定，并一键导出到 Bevy 实时混合播放。**

2026-12-31 按 `develop@fb0aff098` 核对进度。上一阶段（PR #1 ~ #19，AOJIAO-1 ~ AOJIAO-19）已打通“双角色共用挥剑”的内核、G2DA v1 导出、Bevy 适配、桌面 IPC 与三端 `< 0.5 px` 精度验收。以下分支和验收门槛为下一阶段计划，完成一轮集成后追加到实施记录，再滚动更新本页。[长期路线与设计原稿](ROADMAP.md) · [实施记录](PROGRESS.md)

## 从哪里开始

| 已有能力 | 下一步要接通的部分 |
| --- | --- |
| 元件、文档时间基、嵌套时间轴、曝光换画、程序化烘焙与双骨骼蒙皮已在 Rust 内核和原生驱动落地 | 在 egui 桌面端提供时间轴、元件库、洋葱皮和骨骼视口交互，让画师脱离脚本直接创作。[egui 面板](desktop/ui-egui/src/components/panels/) · [视口覆盖层](editor/src/messages/portfolio/document/overlays/) |
| 22 个 MCP 工具与桌面 egui 本地 IPC 已跑通静态绘图实时协作（`Busy`、`StaleDocument`、共享撤销） | 将元件、时间轴、曝光换画与导出接入 MCP，支持 AI 生成关键姿势补间候选与单帧手绘替换。[MCP 接入设计](tools/graphite-mcp/README.md) · [桌面 IPC](desktop/src/mcp_ipc.rs) |
| G2DA v1 导出器、`animation-runtime` 与 `animation-bevy` 已通过 30 组姿势、312 条轮廓 `< 0.5 px` 跨端验收 | 扩展 2-bone IK 约束、皮肤换装与上下身分层动作混合，并维持核心运行时零 Bevy 依赖。[跨端验收入口](animation-bevy/acceptance.py) · [Bevy 适配](animation-bevy/README.md) |
| 压感变宽笔触已能生成可逐点编辑的闭合轮廓 | 单独补齐交点切割、共享边界与相邻区域独立上色，完善手绘上色工作流。[手绘工具](editor/src/messages/tool/tool_messages/freehand_tool.rs) · [矢量区域](node-graph/libraries/vector-types/src/vector/vector_attributes.rs) |

## Phase 0 交互视图与 AI 动画契约

**先向 `develop` 合入一个小型接口 PR，再并行切出桌面 UI 与 AI 动画分支。** 建议使用 `feature/animation-ui-contract`，只约定增量状态推送、视口覆盖层数据和 MCP 动画工具 Schema，不实现具体面板绘制或补间算法。

| 交付 | 合入前验证 |
| --- | --- |
| 编辑器 → 前端/egui 的增量动画视图状态：当前 `ticksPerSecond`、帧率、播放头 `tick`、可见轨道窗口、洋葱皮前后帧范围、当前编辑中的元件定义/实例路径 | 拖动播放头和切换文档时，仅同步可见轨道摘要与播放头变更，不每帧序列化整棵节点图。`editor` 与 `desktop/ui-egui` 单元测试验证消息往返 |
| MCP 动画工具 Schema 草案：只读（`read_symbols`、`read_timeline`、`sample_timeline`、`export_g2da`）与写入（`edit_symbols`、`edit_timeline`、`propose_inbetween`） | 沿用 `documentId` + `revision` 乐观锁、`requestId` 幂等与单步撤销，复用到 `desktop/wrapper/src/mcp_ipc.rs`。工具 Schema 与参数校验单测通过 |
| 骨骼 IK、皮肤换装与分层混合的数据扩展草案（工程侧 + G2DA 兼容策略） | 明确 2-bone IK 目标参数、皮肤附件映射表的结构与校验规则。旧版 v1 资产和既有 1,469 项测试保持零回归 |

## 第一轮并行开发

桌面 UI 和 AI 动画依赖 Phase 0 契约。进阶绑定和矢量拓扑可独立推进，互不阻塞。

| 建议分支 | 首个可交付结果 | 验收方式 |
| --- | --- | --- |
| `feature/timeline-ui` | 在 egui 桌面端实现时间轴与元件库面板：播放/暂停、按 tick 精确拖动、展开嵌套子轨道显示父子局部帧、曝光区间编辑、双击进入元件定义与实例覆盖提示 | 打开 `swing.graphite`，在桌面窗口拖动播放头到第 11、12、13、14、20 帧，画面与采样表一致；在面板中重画第 12 帧并撤销，其他曝光区间保持原画；修改共享剑身后两个实例实时同步。[egui 面板](desktop/ui-egui/src/components/panels/) · [时间轴内核](editor/src/selection/timeline.rs) |
| `feature/onion-skin` | 视口洋葱皮与绑定覆盖层：按可配置的前后帧数/透明度叠绘轮廓，在视口显示关节、挂点与活动插槽边界 | 开启洋葱皮（前 2 帧 / 后 2 帧）停在第 12 帧，用压感手绘重画 `smear` 帧；切换帧号、缩放平移视口时洋葱皮与骨架对齐无漂移；关闭后覆盖层完全清除。[覆盖层](editor/src/messages/portfolio/document/overlays/overlays_message_handler.rs) |
| `feature/ai-animation-mcp` | 将元件、时间轴、曝光与 G2DA 导出接入 `graphite-mcp`（含桌面 IPC），实现关键姿势补间候选预览、采纳替换与单帧重画 | 通过 MCP 读取 `swing.graphite` 关键帧，生成中间帧补间候选并导出对比 PNG；采纳候选或替换单帧后，桌面窗口实时刷新，一次撤销恢复原曝光。拖动时间轴期间返回 `Busy`，提交后拒绝旧版本。[MCP 后端](tools/graphite-mcp/src/backend.rs) · [桌面验收](tools/graphite-mcp/tests/e2e_desktop_ipc.py) |
| `feature/rigging-advanced` | 创作端、导出器、独立运行时与 Bevy 同步支持 2-bone IK 约束、皮肤换装表与上下身分层混合 | 同一角色下半身播放 `run`、上半身叠加 `swing`，手部 IK 跟随实时目标点，运行时切换两套皮肤不破坏剑尖挂点。`animation-runtime` 维持 0 Bevy 依赖，新增跨端单测与 Bevy 集成测试。[蒙皮内核](editor/src/selection/timeline/skin.rs) · [运行时插件](animation-bevy/src/plugin.rs) |
| `feature/vector-topology` | 手绘/矢量路径交点切割、共享边界维护与相邻区域独立填色 | 画出交叉笔触自动切割为相邻区域并分别上色；拖动共享边界后两侧填色保持贴合无漏缝；撤销与保存重开后仍保留拓扑和可编辑锚点。[手绘工具](editor/src/messages/tool/tool_messages/freehand_tool.rs) · [矢量修改](node-graph/libraries/vector-types/src/vector/vector_modification.rs) |

## 第二轮集成

1. **桌面交互与 AI 同画布动画协作。** 画师在 egui 桌面端打开双角色工程，拖动时间轴并开启洋葱皮手绘一帧，同时由 MCP 调整剑光节奏或生成补间候选。验证桌面与 MCP 共享同一撤销栈、选区不被抢占、渲染画面与 `export_png` 一致。
2. **“边跑边挥剑”一键导出与 Bevy 联调。** 从桌面端直接导出 G2DA，在 `animation-bevy` 中驱动两名角色以不同跑步相位、不同挥剑时机、不同皮肤和不同 IK 瞄准点同屏运行，验证标记事件、剑尖挂点与轮廓精度。
3. **egui 交互负载实测与 GPUI 评估决策。** 兑现[架构与测试记录](PROGRESS.md#架构建议与待验证事项)中的评估条件：在统一画稿、窗口尺寸和缩放比例下，测量三类真实交互负载——① 开启洋葱皮连续快速压感落笔、② 展开嵌套轨道连续拖动时间轴、③ 播放动画时并发接收 MCP 更新。记录输入到呈现延迟、CPU/GPU 帧耗时分布、内存和 UI 消息吞吐。若瓶颈定位在 egui 布局/绘制或事件调度，则用同一份轨道数据做 GPUI 时间轴原型对比；否则记录结论并继续深耕 egui。

## 共同验收场景

在保留现有 `swing` 30 组姿势回归（[acceptance.py](animation-bevy/acceptance.py)）零退化的前提下，新增以下四项跨端验收：

| 场景 | 预期结果 |
| --- | --- |
| 桌面时间轴与洋葱皮修帧 | 打开工程拖动至第 11、12、13、14、20 帧，桌面呈现与编辑器内核采样一致；在洋葱皮下压感重画第 12 帧，撤销恢复原画、重做后保存重开逐字节一致 |
| AI 辅助动画同画布协作 | 桌面拖动时间轴或锚点时 MCP 返回 `Busy`，提交后旧版本返回 `StaleDocument`；重读后生成补间候选并替换目标帧，桌面窗口呈现更新且一次撤销恢复原帧 |
| 边跑边挥剑（IK + 换装 + 分层混合） | 两名角色共享同一份 G2DA，分别运行 `run + swing` 混合、独立风力与独立 IK 目标；运行时切换皮肤后，公开 ID、遮挡顺序、剑尖世界坐标与可见轮廓误差仍严格 `< 0.5 px` |
| 矢量交点切割与共享边界 | 交叉轮廓切割后对两侧独立填色，拖动共享边界两侧始终贴合；一次撤销复原轮廓与填色，保存重开后可继续逐点修线 |

## 分支与工作目录

`origin` 指向 Graphite 官方仓库，`fork` 指向本项目。`master` 跟踪上游，`develop` 汇集已验收功能。功能、修复、实验和发布准备分别使用 `feature/*`、`fix/*`、`experiment/*` 和 `release/*`。现有 `agent/*` 任务分支也可直接向 `develop` 提交 PR。

Phase 0 契约合入 `fork/develop` 后，各并行任务从同一合入提交起步，使用独立 Git worktree 和独立的 `CARGO_TARGET_DIR`（主工作区、运行时、`animation-bevy` 分别隔离缓存），避免构建锁等待。

```sh
git fetch fork develop
git worktree add --no-track -b feature/timeline-ui ../Graphite-TimelineUI fork/develop
git worktree add --no-track -b feature/ai-animation-mcp ../Graphite-AiAnim fork/develop
```

日常回归基线（合入 `develop` 前按涉及范围运行）：
- 主工作区编辑器与导出：`cargo test --locked -p document-format -p graphite-editor --lib`、`cargo test --locked -p graphite-animation-export`、`cargo test --locked -p graphite-mcp`
- 桌面端与 IPC：`cargo test --locked -p graphite-desktop --no-default-features --features ui_egui --lib`、`python3 tools/graphite-mcp/tests/e2e_desktop_ipc.py`
- 独立运行时与零依赖检查：在 `animation-runtime/` 运行 `cargo test --workspace --locked` 并确认 `cargo tree --workspace` 中无 Bevy
- 跨端全量验收：`python3 animation-bevy/acceptance.py`
