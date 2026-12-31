# Graphite 近期开发路线

**下一个里程碑是把桌面动画工作台打磨成“开箱可日常中文创作”的实用工具：** 画师在中文界面中流畅使用压感手绘、洋葱皮、视口骨骼/IK 操纵杆与时间轴曲线编辑器创作角色，配合 AI 同画布修帧，并一键导出 G2DA 资产或离线图像序列。

2026-12-31 按 `develop@0ec6f23dd` 核对进度。上一阶段（PR #20 ~ #28，AOJIAO-20 ~ AOJIAO-28）已完成 egui 时间轴/元件库面板、视口洋葱皮与绑定覆盖层、MCP 动画协作、2-bone IK/换装/分层混合、矢量交点切割与共享边界，并完成了 egui 交互负载实测与 GPUI 评估决策（结论：**继续深耕 egui**，时间轴面板 P95 `< 1 ms`，瓶颈位于画布求值与共享图形队列）。以下为下一阶段计划，完成一轮集成后追加到实施记录，再滚动更新本页。[长期路线与设计原稿](ROADMAP.md) · [实施记录](PROGRESS.md)

## 从哪里开始

| 已有能力 | 下一步要接通的部分 |
| --- | --- |
| egui 桌面端已具备时间轴、元件库、洋葱皮、骨骼显示与 `Export G2DA…`，且实测证实 egui 布局并非瓶颈 | 补齐 CJK 字体回退、中文输入法（IME）与中/英界面切换，并沉淀统一的设计 Token 与通用组件样式。[主题与字体](desktop/ui-egui/src/theme.rs) · [桌面输入](desktop/src/input.rs) |
| AOJIAO-28 压测脚本已能端到端量化压感落笔、时间轴拖动与并发 MCP 的延迟、帧间隔与队列阻塞 | 针对实测瓶颈优化：落笔局部失效、洋葱皮相邻帧轮廓缓存、合并未呈现播放头刷新、减少共享 wgpu 队列重复提交。[压测脚本](tools/graphite-mcp/tests/egui_interaction_bench.py) · [共享队列](libraries/wgpu-sync/src/lib.rs) |
| 视口覆盖层已能绘制骨骼、挂点与插槽，内核与 Bevy 已支持 2-bone IK、换装与分层混合 | 在画布中提供可拖拽的骨骼/IK 目标操纵杆，让画师直接在视口摆姿势并打关键帧。[绑定覆盖层](editor/src/messages/portfolio/document/overlays/animation_overlays.rs) |
| 时间轴已支持精确 tick 拖动、嵌套子轨道与曝光区间编辑 | 在时间轴内补充曲线/缓动编辑器（可视化拖动贝塞尔控制柄）与一键导出 PNG 序列/雪碧图入口。[时间轴面板](desktop/ui-egui/src/components/panels/timeline.rs) |

## Phase 0 基础契约 PR

**先向 `develop` 合入一个轻量契约 PR，再并行切出各功能分支。** 建议使用 `feature/desktop-polish-contract`，只约定跨模块接口与缓存键，不实现具体面板或优化逻辑。

| 交付 | 合入前验证 |
| --- | --- |
| `desktop` → `egui` 的 IME 预编辑/提交事件桥接接口与轻量级 `i18n` 文案查找接口（支持 `zh-CN` / `en-US` 运行时切换） | `desktop` 与 `desktop/ui-egui` 单测验证 IME 组合态透传与缺失词条回退英文，零破坏现有快捷键 |
| 视口绑定操纵杆（关节旋转、IK 目标拖拽）与曲线编辑器所需的增量消息定义 | 复用既有 `documentId` + `revision` 与单步撤销事务，保持 `editor` 与 `desktop/ui-egui` 编译及既有测试通过 |
| 洋葱皮轮廓缓存键与视口局部失效标记约定（按图层版本、姿势与视图参数判定失效） | 单测覆盖缓存命中、切帧失效与缩放/平移同步 |

## 第一轮并行开发

各分支均可在 Phase 0 合入后并行推进，彼此文件边界清晰。

| 建议分支 | 首个可交付结果 | 验收方式 |
| --- | --- | --- |
| `feature/cjk-ime-i18n` | CJK 系统字体回退链、winit/egui 中文输入法（IME）支持，以及核心界面中文化（菜单栏、工具栏、图层/属性/历史、时间轴、元件库与导出弹窗），支持中/英切换 | 在中文图层名、中文元件名、中文时间轴标记与画布文本中均无方块缺字；在重命名与文本工具中正常使用中文输入法上屏；切换中/英文即时生效且重开保留偏好。[字体与主题](desktop/ui-egui/src/theme.rs) · [输入路由](desktop/src/input.rs) |
| `feature/viewport-perf` | 落地 AOJIAO-28 识别的性能优化：落笔预览局部失效、洋葱皮相邻帧轮廓缓存、合并未呈现播放头刷新、减少共享 wgpu 队列重复提交 | 运行同一套 `egui_interaction_bench.py` 三轮压测，对比 AOJIAO-28 基线：三项交互输入 P95 延迟与 `>25 ms` 帧间隔数显著下降，所有功能断言与 653 项回归全过。[压测脚本](tools/graphite-mcp/tests/egui_interaction_bench.py) · [桌面调度](desktop/src/app.rs) |
| `feature/rig-gizmos` | 视口骨骼/IK 交互操纵杆：在画布直接选中并拖拽关节角度或 2-bone IK 目标点，实时驱动蒙皮变形与洋葱皮预览，松手写入关键帧 | 打开 `run-swing` 工程，在视口拖动 IK 目标点摆出新挥剑姿势并松手，自动写入当前 tick 关键帧；一次撤销恢复原姿势；导出 G2DA 在 Bevy 中与视口一致。[绑定覆盖层](editor/src/messages/portfolio/document/overlays/animation_overlays.rs) |
| `feature/curve-editor` | 时间轴曲线编辑器与 egui 面板样式统一：支持展开连续通道查看/拖拽 `hold` / `linear` / `cubic_bezier` 关键帧与控制柄，同时在 `theme.rs` 沉淀设计 Token 与通用控件封装 | 在时间轴拖动 `arm` 旋转曲线的贝塞尔控制柄，视口与导出 G2DA 的亚刻度采样即时响应；撤销/重做与保存重开一致；`egui_kittest` 覆盖曲线拖拽与面板布局。[时间轴面板](desktop/ui-egui/src/components/panels/timeline.rs) · [元件面板](desktop/ui-egui/src/components/panels/symbols.rs) |
| `feature/sequence-export` | 桌面端一键导出离线 PNG 序列与 SVG 序列（支持帧范围、分辨率缩放与透明背景），与现有 `Export G2DA…` 并列 | 从时间轴导出 `swing` 第 11~14 帧 PNG/SVG 序列，与 `animation-render` 离线渲染逐帧核对尺寸、曝光切换与透明通道，取消或路径非法时给出明确提示。[时间轴面板](desktop/ui-egui/src/components/panels/timeline.rs) |

## 第二轮集成

1. **完整中文桌面动画工作流联调。** 切换至中文界面，新建/打开双角色工程，用中文输入法命名元件与标记，在洋葱皮下压感重画一帧、用视口 IK 操纵杆调整姿势、在曲线编辑器微调缓动，同时经 MCP 协同修改局部样式，最终一键导出 G2DA 与 PNG 序列并在 Bevy 中核对。
2. **软硬件环境性能复测。** 用 `egui_interaction_bench.py` 在当前环境与硬件加速桌面环境分别复测，记录优化前后的输入 P50/P95/P99、视口求值耗时、共享队列等待占比与 RSS，更新到 [PROGRESS.md](PROGRESS.md)。
3. **整理实施记录基线。** 在 [PROGRESS.md](PROGRESS.md) 补齐 PR #20 ~ #28 及本阶段各 PR 的基线索引与验证命令。

## 共同验收场景

在保留既有双角色 `swing` / `run-swing` 跨端验收（[acceptance.py](animation-bevy/acceptance.py)）零退化前提下，新增以下四项验收：

| 场景 | 预期结果 |
| --- | --- |
| 中文显示、输入与界面切换 | 切换为简体中文后，主菜单、工具栏与时间轴/元件库全部中文显示无截断、无方块字；使用 IME 输入中文图层名、元件名与时间标记，保存重开与 MCP 读取完全一致 |
| 压感、洋葱皮与时间轴性能回归 | 运行 `egui_interaction_bench.py`（三类负载各 3 轮），洋葱皮轮廓缓存生效、未呈现播放头合并生效，输入延迟 P95 与掉帧数较 `develop@0ec6f23dd` 基线可量化改善 |
| 视口 IK 摆姿 + 曲线缓动 + 跨端导出 | 在视口拖动 IK 目标并调整贝塞尔缓动曲线后，一次撤销/重做准确复原；点击 `Export G2DA…` 导出后，编辑器、Player 与 Bevy 剑尖及轮廓误差仍严格 `< 0.5 px` |
| 离线序列导出一致性 | 从桌面导出指定帧范围的 PNG 与 SVG 序列，曝光换画、遮挡顺序与 `animation-render` 离线结果一致 |

## 分支与工作目录

`origin` 指向 Graphite 官方仓库，`fork` 指向本项目。`master` 跟踪上游，`develop` 汇集已验收功能。功能、修复、实验和发布准备分别使用 `feature/*`、`fix/*`、`experiment/*` 和 `release/*`。现有 `agent/*` 任务分支也可直接向 `develop` 提交 PR。

Phase 0 契约合入 `fork/develop` 后，各并行任务从同一合入提交起步，使用独立 Git worktree 和独立的 `CARGO_TARGET_DIR`（主工作区、运行时、`animation-bevy` 分别隔离缓存），避免构建锁等待。

```sh
git fetch fork develop
git worktree add --no-track -b feature/cjk-ime-i18n ../Graphite-CjkI18n fork/develop
git worktree add --no-track -b feature/viewport-perf ../Graphite-ViewportPerf fork/develop
```

日常回归基线（合入 `develop` 前按涉及范围运行）：
- 主工作区编辑器与导出：`cargo test --locked -p document-format -p graphite-editor --lib`、`cargo test --locked -p graphite-animation-export`、`cargo test --locked -p graphite-mcp`
- 桌面端与 egui 面板：`cargo test --locked -p graphite-desktop -p graphite-desktop-ui-egui --no-default-features --features graphite-desktop/ui_egui`、`python3 tools/graphite-mcp/tests/e2e_desktop_ipc.py`
- 交互性能基准：`python3 -B tools/graphite-mcp/tests/egui_interaction_bench.py`
- 独立运行时与零依赖检查：在 `animation-runtime/` 运行 `cargo test --workspace --locked` 并确认 `cargo tree --workspace` 中无 Bevy
- 跨端全量验收：`python3 animation-bevy/acceptance.py`
