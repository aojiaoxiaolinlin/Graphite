# Graphite 近期开发路线

**2027-01-01 · 集成基线 `develop@d2c0fc42f`（PR #47）**。四工作区和默认 egui 构建已通过 WSL2/Linux 实窗与跨端验收。第七阶段已合入嵌套场景预览和有理帧率序列导出。Windows 原生 IPC 和输入法仍待实机验证。

[长期路线](ROADMAP.md) · [桌面工作台设计](DESKTOP-UI-DESIGN.md) · [实施记录与复现命令](PROGRESS.md#第七阶段) · [动画创作](node-graph/rfcs/2d-animation.md) · [G2DA 格式](node-graph/rfcs/2d-animation-format.md)

## 已交付的能力

| 阶段 | 画师与开发者可以做什么 | 验证依据 |
| --- | --- | --- |
| 第五阶段 · PR #29–#35 | 切换中英文界面，在洋葱皮下压感修帧，拖动关节与双骨 IK 目标，调整贝塞尔缓动，输出 PNG / SVG 序列 | CJK 字体与预编辑、视口局部刷新、曲线亚帧采样、单步撤销与序列对照。[设计与上游评估](DESKTOP-UI-DESIGN.md#已发现的上游变化) |
| 第五阶段 · PR #36–#41 | 在绘制和动画工作区识别当前元件、共享实例与覆盖范围，编辑曝光和嵌套时间轴，预览、接受或拒绝 AI 候选 | 桌面 IPC 第 1–8 步、呈现帧同步、Windows RTX 4080 三类负载复测。保留 egui，按实测继续优化。[压感修复](PROGRESS.md#pr-41--几何状态查询修复与三轮复测) |
| 第六阶段 · PR #42 | 多角色共享一份 G2DA v1，独立控制时钟、风力、IK、换装和分层混合 | [播放器](animation-runtime/animation-player/tests/scratch.rs) 复用预热后的 `SampleScratch`，稳态采样 0 次堆分配。[Bevy](animation-bevy/tests/integration.rs) 覆盖 2 / 32 / 100 实体 |
| 第六阶段 · PR #43 | 在绑定工作区检查关节、插槽和权重，在导出工作区选择片段、帧范围、尺寸与透明背景。四套布局独立保存 | [面板交互](desktop/ui-egui/src/components/panels/workbench/tests.rs) 与[工作区切换](desktop/ui-egui/src/components/window/main_window/workspace_bar/tests.rs)覆盖中英、窄窗口、高 DPI 和旧布局恢复 |
| 第六阶段 · PR #44 | 首次准备资源后直接构建默认 egui 桌面。旧 `ui_egui` 命令可用，CEF 保留显式入口 | [桌面构建说明](desktop/README.md)。默认依赖树无 CEF，Web 继续使用 Svelte |
| 第六阶段 · [PR #45](https://github.com/aojiaoxiaolinlin/Graphite/pull/45) | 通过 IPC 切换和读取四个工作区 | [桌面 IPC 第 8 步](PROGRESS.md#第六阶段回归)核对视点、播放头、选区、元件路径与撤销历史 |
| 第七阶段 · [PR #46](https://github.com/aojiaoxiaolinlin/Graphite/pull/46) | 预览嵌套实例、分层混合、换装和遮挡，按任意起始帧、步长和有理帧率导出 PNG / SVG | [逐帧对照](PROGRESS.md#第七阶段)覆盖挂点、可见轮廓和 24000/1001 fps 序列 |

## 第七阶段 · AOJIAO-48 同机复测

[五项交互各三轮](PROGRESS.md#第七阶段)使用 WSL2 的 Vulkan 软件渲染。在静态底图上播放并发 MCP，等待几何的写入从 351/360 降到 0/360，超过 25 ms 的窗口间隔从 25/996 降到 5/1,041，360 个标记全部呈现。四联图展开时拖帧输入 P95 从 81.295 降到 65.437 ms，压感输入 P95 从 99.947 升到 103.737 ms。压感另测三轮，合并六轮 P95 从 99.917 降到 96.539 ms，最大值从 140.255 升到 174.385 ms。需继续关注重负载下的视口更新，Windows 的单次编辑器停顿仍待同机复查。

## 第六阶段待办 · Windows 节点上线后验收

两项均在 `backlog`。从届时最新的 `develop` 分支分别实施，在 Windows 本机记录构建命令、系统环境和测试结果。PR #41 使用临时回环做性能测量，不能据此判定原生通道已交付。WSL2 的中文存取测试也无法验证 Windows 候选窗。

| 专项 | 剩余工作 | 验收条件 |
| --- | --- | --- |
| AOJIAO-44 · `feature/windows-native-ipc` | 为桌面和 `graphite-mcp --connect` 接通 Windows 本地回环、端点发现与重连，保留 Unix 套接字。适配桌面验收和交互压测脚本 | 实机验证连接、发现、重连及 `Busy` / `StaleDocument` 一致性，跑通桌面与 MCP 测试及 IPC 第 1–7 步，复核 Linux 现有路径 |
| AOJIAO-41 · `feature/default-egui-and-ime-polish` | 在 PR #44 已切换的默认构建上，选择性移植上游 [PR #5314](https://github.com/GraphiteEditor/Graphite/pull/5314) 的 IME 与修饰键修复 | Windows 实测默认 egui 启动，在面板和画布输入中文，检查预编辑下划线、提交与取消、焦点切换、修饰键同步、快捷键抑制和不同缩放下的候选窗位置 |

## 共同验收场景

- **同画布协作**。运行[桌面 IPC 验收](tools/graphite-mcp/tests/e2e_desktop_ipc.py)。拖动期间阻止并发写入，旧版本被拒，接受候选只提交一次。重放、撤销和重做与画布呈现一致。
- **四工作区**。在双角色 `swing` 第 12 帧进入嵌套元件，轮换绘制、动画、绑定和导出。检查器和时间轴随布局变化，文档版本、视点、帧、选区、元件路径与撤销历史保持不变。中文图层、元件和标记保存重开后可读。
- **序列与跨端**。指定 `ANIMATION_RENDER_BIN`，将第 11–14 帧 PNG RGBA 逐像素、SVG 逐字节对照。用[同源工程](animation-bevy/acceptance.py)比较编辑器、独立播放器与 Bevy 的 `swing` / `run+swing`，剑尖和轮廓误差均须小于 0.5 px。保持 `animation-runtime` 零 Bevy 依赖。

## 下一阶段候选方向

以下方向待排期，先用同一份双角色工程评估收益。

1. **画师试用**。使用 [AOJIAO-49 的快捷键、右键菜单与共享范围核对步骤](PROGRESS.md#aojiao-49--画师快捷键右键菜单与共享范围)，记录从定位第 12 帧、辨认共享范围到修帧导出的耗时、误改实例和撤销次数，优先改进最易误操作的入口。[试用方案](DESKTOP-UI-DESIGN.md)
2. **硬件呈现与协作**。Windows 原生 IPC 就绪后，使用[五组负载](tools/graphite-mcp/tests/egui_interaction_bench.py)复测 PR #41 的长间隔。区分编辑器执行、等待几何、回填结果和窗口呈现。保留每轮最大值、超过 25 ms 的间隔数和可见标记数。
3. **多实例播放**。用 2 / 32 / 100 实体分别观察播放器采样、Bevy 网格更新和常驻内存。

## 分支与工作目录

`master` 跟踪上游，功能分支从本项目的 `develop` 切出，经 PR 审核合入 `develop`。各任务使用独立工作目录和 Cargo 缓存，分开主工作区与动画工作区，验收交付后只清理本任务缓存。Windows 编译产物放在 `D:\graphite_target` 下。
