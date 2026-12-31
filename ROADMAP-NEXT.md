# Graphite 近期开发路线

**下一个里程碑是完成“专业二维动画工作台”的视觉交互改版，并收拢上一轮剩余的视口骨骼/IK 操纵杆、离线序列导出与曲线编辑器，交付开箱可日常中文创作的桌面工具：** 画师打开双角色工程后，能直接定位当前帧、看清编辑路径与共享实例影响范围，在中文工作台内完成压感修帧、视口 IK 摆姿、曲线微调与 AI 同画布协作，并一键导出 G2DA 或离线图像序列。

2026-12-31 按 `develop@314f350d6` 核对进度。截至目前（PR #20 ~ #31），已完成 egui 时间轴/元件库面板、视口洋葱皮与绑定覆盖层、MCP 动画协作、2-bone IK/换装/分层混合、矢量交点切割、egui 负载评估决策（**继续深耕 egui**），以及上一轮的前三项交付：**PR #29**（桌面打磨基础契约）、**PR #30**（CJK 系统字体回退、winit/egui IME 与中/英切换）和 **PR #31**（压感预览局部失效、洋葱皮相邻帧轮廓缓存与共享队列优化）。

为避免 `feature/curve-editor` 在旧时间轴样式上重复返工，本页将上一轮尚未完成的三项任务（`rig-gizmos`、`sequence-export`、`curve-editor`）与已评审通过的 [桌面动画工作台设计](DESKTOP-UI-DESIGN.md) 合并为**两波并行 + 第 3 波统一集成**。[长期路线与设计原稿](ROADMAP.md) · [工作台设计评审](DESKTOP-UI-DESIGN.md) · [实施记录](PROGRESS.md)

## 从哪里开始

| 已有能力（截至 `develop@314f350d6`） | 下一步要接通的部分 |
| --- | --- |
| PR #29 / #30 已落地 IME 预编辑与提交桥接、系统 CJK 字体回退、中/英界面切换与偏好持久化，PR #31 已落地压感局部失效与洋葱皮缓存 | 在现有 `theme.rs` 与 `i18n.rs` 上演进统一的设计系统（语义色、等宽数字角色、原创图标、基础控件与工作区预设），保留 CJK 回退链与中英切换。[主题与字体](desktop/ui-egui/src/theme.rs) · [国际化](desktop/ui-egui/src/i18n.rs) |
| 视口覆盖层已能绘制骨骼、挂点与插槽，PR #29 已合入关节旋转与 IK 目标的拖动事务契约 | 落地视口可拖拽的骨骼/IK 目标操纵杆，让画师直接在画布摆姿势并松手单步提交关键帧。[绑定覆盖层](editor/src/messages/portfolio/document/overlays/animation_overlays.rs) · [拖动契约](editor/src/messages/animation/contract.rs) |
| 时间轴已支持精确 tick 拖动、嵌套子轨道、曝光区间编辑与 `Export G2DA…` | 先补齐离线 PNG/SVG 序列导出管线；待设计系统落地后，统一改版时间轴/元件库并接入曲线/缓动编辑器。[时间轴面板](desktop/ui-egui/src/components/panels/timeline.rs) · [元件面板](desktop/ui-egui/src/components/panels/symbols.rs) |
| 桌面端已具备本地 MCP IPC 与共享文档历史事务 | 在新版工作台中提供跨工作区按需展开的 AI 协作面板，直观呈现修改范围、补间候选预览与确认/撤销。[桌面 IPC](desktop/src/mcp_ipc.rs) |

## 第 1 波并行开发（立即启动，基于 `fork/develop @ 314f350d6`）

本波三条分支文件边界清晰，不依赖新版主窗口布局，可并行推进；同时完成面向第 2 波的上游移植门禁评估。

| 建议分支 | 来源 | 首个可交付结果 | 验收方式 |
| --- | --- | --- | --- |
| `feature/rig-gizmos` | 上一轮续做 | 视口骨骼/IK 交互操纵杆：在画布直接选中并拖拽关节角度或 2-bone IK 目标点，实时驱动蒙皮变形与洋葱皮预览，松手单步写入关键帧（复用 PR #29 事务契约） | 打开 `run-swing` 工程，在视口拖动 IK 目标摆出新挥剑姿势并松手，自动写入当前 tick 关键帧；一次撤销恢复原姿势；导出 G2DA 在 Bevy 中与视口一致。[绑定覆盖层](editor/src/messages/portfolio/document/overlays/animation_overlays.rs) |
| `feature/sequence-export` | 上一轮续做 | 离线 PNG 序列与 SVG 序列导出管线（支持帧范围、分辨率缩放与透明背景），对照上游 PR #5341 交互参数；先在时间轴挂轻量入口，后续并入导出工作区 | 导出 `swing` 第 11~14 帧 PNG/SVG 序列，与 `animation-render` 离线渲染逐帧核对尺寸、曝光切换与透明通道；取消或路径非法时给出明确提示。[时间轴面板](desktop/ui-egui/src/components/panels/timeline.rs) |
| `feature/design-system` | 工作台第 1～2 周 | **第 1 周**：用双角色挥剑工程完成视觉稿与 egui 播放栏/轨道/元件行原型评审，核查 `AnimationPanelState` 是否完整覆盖顶部面包屑字段。<br>**第 2 周**：在 PR #30 的 `theme.rs` / `i18n.rs` 上沉淀语义颜色、间距、等宽数字字体角色、原创 SVG 图标（复用 `icons.rs`）与基础控件规范 | 画师在原型中能独立说明“当前帧、编辑路径与受影响角色”；中英混排、100%–200% 缩放与窄窗口无方块字、无数字跳动、无截断；`egui_kittest` 覆盖控件状态与布局。[主题](desktop/ui-egui/src/theme.rs) · [图标](desktop/ui-egui/src/icons.rs) |

**第 1 → 第 2 波门禁（上游移植决策）：** 在第 1 周原型评审后、启动第 2 波主窗口改造前，核对上游 PR #5340（移除 CEF、默认使用 egui）与 PR #5314（IME 与文本工具修复），决定先移植还是延后，避免在旧兼容壳与 `input.rs` 上叠加冲突。

## 第 2 波并行开发（待 `feature/design-system` 合入后切出）

全部基于新版设计系统落地，严格遵守 [工作台设计边界](DESKTOP-UI-DESIGN.md#实施边界)：通用面板不重写 `editor` 动态 `Layout` 结构，仅统一 egui 渲染表现。

| 建议分支 | 首个可交付结果 | 验收方式 |
| --- | --- | --- |
| `feature/desktop-workspace` | 主窗口框架、顶部“元件路径 + 共享实例数 + 覆盖状态”面包屑（直接消费 `AnimationPanelState`）、面板停靠恢复与工作区预设（首批落地 **绘制** 与 **动画** 两种预设） | 旧用户布局可恢复，切换绘制/动画工作区保留画布视点、当前帧、选区与编辑路径；100%–200% 高 DPI 缩放与窗口拖动正常。[布局模型](editor/src/messages/portfolio/utility_types.rs) · [主窗口](desktop/ui-egui/src/components/window/main_window.rs) |
| `feature/animation-workbench` | 基于新设计系统统一改版时间轴、元件库、播放栏、曝光区间与嵌套子轨道，并向曲线编辑器暴露统一的时间映射与轨道选区接口 | 在双角色 `swing` 工程中定位第 12 帧、区分共享定义与实例覆盖、编辑曝光与子轨道后撤销/重开一致；`egui_kittest` 覆盖命中与中英文关键截图。[时间轴面板](desktop/ui-egui/src/components/panels/timeline.rs) · [元件面板](desktop/ui-egui/src/components/panels/symbols.rs) |
| `feature/curve-editor` | **上一轮续做（卸下公共样式职责）**：直接复用新设计系统与时间轴视图，支持展开连续通道查看/拖拽 `hold` / `linear` / `cubic_bezier` 关键帧与贝塞尔控制柄 | 在时间轴拖动 `arm` 旋转曲线控制柄，视口与导出 G2DA 的亚刻度采样即时响应；撤销/重做与保存重开一致；`egui_kittest` 覆盖曲线拖拽。[时间轴面板](desktop/ui-egui/src/components/panels/timeline.rs) |
| `feature/ai-workbench` | 跨工作区按需展开的 AI 协作面板：展示 AI 修改范围、补间候选预览、接受/拒绝与历史定位，沿用桌面 MCP IPC 与 `Busy` / `StaleDocument` 事务契约 | 拖动期间 AI 写入返回 `Busy`，过期版本返回 `StaleDocument` 且新增零条历史；接受候选一次写入历史，桌面撤销与 MCP 重做一致。[桌面协作测试](tools/graphite-mcp/tests/e2e_desktop_ipc.py) |

## 第 3 波：全链路集成与基线收尾

1. **完整中文桌面动画工作流联调。** 在中文新版工作台中打开双角色工程，使用 IME 命名元件与标记，验证顶部路径与共享定义/实例覆盖提示，在洋葱皮下压感重画一帧、用视口 IK 操纵杆摆姿、在曲线编辑器微调缓动、通过 AI 协作面板预览并接受一次局部修改，最后一键导出 G2DA 与 PNG/SVG 序列并在 Bevy 中核对。
2. **软硬件环境性能复测。** 用 `egui_interaction_bench.py` 对比改版前后与 PR #31 优化效果（每类负载 3 轮），记录输入 P50/P95/P99、`>25 ms` 呈现间隔数、已呈现输入占比、面板耗时、共享队列等待与 RSS，分别建立软件渲染与硬件加速对照。
3. **整理实施记录基线。** 在 [PROGRESS.md](PROGRESS.md) 补齐 PR #20 ~ #31 及本阶段各 PR 的基线索引、验收结果与复现命令，再滚动更新本页。

## 共同验收场景

在保留既有双角色 `swing` / `run-swing` 跨端验收（[acceptance.py](animation-bevy/acceptance.py)）零退化前提下，统一核对以下五项验收：

| 场景 | 预期结果 |
| --- | --- |
| 范围辨识与工作区体验 | 画师打开双角色工程后能独立判断当前帧、编辑路径、共享定义与实例覆盖；切换绘制/动画工作区保留视点与选区，旧布局可恢复 |
| 中文显示、输入与高 DPI | 中英切换即时生效且重开保留；IME 命名图层、元件、标记及编辑画布文字无方块字、无数字抖动、无截断；100%–200% 缩放清晰 |
| 压感、洋葱皮与时间轴性能回归 | 运行 `egui_interaction_bench.py`（三类负载各 3 轮），验证 PR #31 优化与新版工作台无性能退化，输入延迟 P95 与掉帧数较 `develop@0ec6f23dd` 持续改善 |
| 视口 IK 摆姿 + 曲线缓动 + AI 协作 | 视口拖拽 IK 与曲线控制柄预览连续、松手单步提交、一次撤销复原；AI 协作 `Busy`/`StaleDocument` 与幂等重放行为准确；导出 G2DA 后跨端误差仍严格 `< 0.5 px` |
| 离线序列导出一致性 | 导出指定帧范围的 PNG 与 SVG 序列，帧范围、尺寸、曝光换画、遮挡顺序与透明通道与 `animation-render` 离线结果一致 |

## 分支与工作目录

`origin` 指向 Graphite 官方仓库，`fork` 指向本项目。`master` 跟踪上游，`develop` 汇集已验收功能。功能、修复、实验和发布准备分别使用 `feature/*`、`fix/*`、`experiment/*` 和 `release/*`。现有 `agent/*` 任务分支也可直接向 `develop` 提交 PR。

各波并行任务从对应 `fork/develop` 提交起步，使用独立 Git worktree 和独立的 `CARGO_TARGET_DIR`（主工作区、运行时、`animation-bevy` 分别隔离缓存），合入后及时清理临时 worktree 缓存目录，避免磁盘膨胀。

```sh
git fetch fork develop
git worktree add --no-track -b feature/rig-gizmos ../Graphite-RigGizmos fork/develop
git worktree add --no-track -b feature/sequence-export ../Graphite-SequenceExport fork/develop
git worktree add --no-track -b feature/design-system ../Graphite-DesignSystem fork/develop
```

日常回归基线（合入 `develop` 前按涉及范围运行）：
- 主工作区编辑器与导出：`cargo test --locked -p document-format -p graphite-editor --lib`、`cargo test --locked -p graphite-animation-export`、`cargo test --locked -p graphite-mcp`
- [桌面端与 egui 面板](desktop/README.md)先运行 `cargo test --locked -p graphite-desktop -p graphite-desktop-ui-egui`，再用 `cargo build --locked -p graphite-desktop -p graphite-mcp` 构建两个程序，运行 `python3 tools/graphite-mcp/tests/e2e_desktop_ipc.py`。
- 交互性能基准按 `python3 -B tools/graphite-mcp/tests/egui_interaction_bench.py --help` 中的命令启用采集，传入 `run-swing.graphite` 工程。
- 独立运行时与零依赖检查：在 `animation-runtime/` 运行 `cargo test --workspace --locked` 并确认 `cargo tree --workspace` 中无 Bevy
- 跨端全量验收：`python3 animation-bevy/acceptance.py`
