# Graphite 近期开发路线

**2027-01-02 · 第十阶段收口基线（`develop@4fbe29302` + AOJIAO-66）**。第十阶段（PR #61–#65 + AOJIAO-66）已全部完成并验收收口：三工作区去重 **2,667 项通过、0 失败、0 编译警告**，Windows 实窗 IPC 第 1–9 步通过，小骑士 24 帧 876 轮廓最大误差 `0.00008551 px`，跨端 `swing` / `run+swing` 轮廓误差保持 `0.231492 / 0.117750 px`（`< 0.5 px`），`animation-runtime` 维持 0 Bevy 依赖与稳态 0 堆分配。新版 Windows 免编译绿色试玩包已独立交付至 `D:\Graphite-Preview\`。

[长期路线](ROADMAP.md) · [桌面工作台设计](DESKTOP-UI-DESIGN.md) · [三工作区验收与复现命令](PROGRESS.md#第十阶段) · [动画创作](node-graph/rfcs/2d-animation.md) · [G2DA 格式](node-graph/rfcs/2d-animation-format.md)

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
| 第七阶段 · [PR #47](https://github.com/aojiaoxiaolinlin/Graphite/pull/47) | 播放时并发写入 MCP 修改，展开 AI 四联图拖帧 | 同机三轮复测，播放并发写入时超过 25 ms 的窗口间隔从 25 次降至 5 次 |
| 第七阶段 · [PR #48](https://github.com/aojiaoxiaolinlin/Graphite/pull/48) | 用 F5–F9 和 Shift + F5–F8 控制播放、逐帧和工作区，右键区分共享编辑与实例覆盖 | [共享范围核对](PROGRESS.md#aojiao-49--画师快捷键右键菜单与共享范围)覆盖嵌套实例、单步撤销和输入焦点保护 |
| 第八阶段 · [PR #49](https://github.com/aojiaoxiaolinlin/Graphite/pull/49) | 在 Bevy 中跟随剑尖与袖口，混合跑步和挥剑，跨循环接收标记 | [集成测试](animation-bevy/tests/integration.rs)覆盖挂点、权重过渡和跨圈事件。合入时 100 实体复用姿势与网格后更新 P50 降 60.9%，每帧堆分配字节数降 91.6% |
| 第八阶段 · [PR #50](https://github.com/aojiaoxiaolinlin/Graphite/pull/50) | 在桌面和 MCP 按片段设置帧范围，查看进度、取消渲染并在原目录重试 | [桌面 IPC 第 8 步](tools/graphite-mcp/tests/e2e_desktop_ipc.py)检查取消清理、双片段清单和独立渲染对照。[导出测试](tools/graphite-animation-export/tests/sequence.rs)覆盖发布失败回滚 |
| 第八阶段 · PR #51 | 首帧呈现正确的插槽可见性、网格模式与颜色 | [三工作区回归](PROGRESS.md#第八阶段) |
| 第九阶段 · PR #52–#53 | 切割相交路径并独立填色，按文档版本提交创作事务 | 8 类拓扑对照、共享边界与单步撤销。[创作契约](editor/src/messages/animation/contract/authoring.rs) |
| 第九阶段 · PR #54–#55 | 从画布连续建骨、改静止姿势、设置双骨 IK 和挂点，自动绑皮、调权重、绑定图层与插槽 | [视口点击](desktop/ui-egui/src/components/panels/workbench/authoring/viewport.rs)与[绑定、权重和重开测试](editor/src/selection/timeline/rig/tests.rs) |
| Windows 原生桌面 · PR #56–#57 | 通过回环 IPC 连接 MCP，使用中文输入法、修饰键和数字键盘 | 实窗端点发现、重连、预编辑取消和快捷键保护。[桌面回归](PROGRESS.md#第九阶段) |
| 第九阶段 · PR #58–#59 | 选中图层转共享元件、复制实例，创建片段、插槽、曝光和标记，在画布输入中文 | [元件与时间轴](editor/src/selection/timeline/symbol_tests.rs)及[画布文字与 IME](DESKTOP-UI-DESIGN.md) |
| 第九阶段 · AOJIAO-59 | 从空白工程搭建双实例挥剑动画，重开后导出 G2DA v1 和 PNG / SVG 序列 | 12 帧、24 组姿势、64 条可见轮廓，独立渲染与 Bevy 核对通过。[实测记录和命令](PROGRESS.md#第九阶段) |
| 第十阶段 · PR #61–#65 + AOJIAO-66 | 护眼暗灰棋盘与四档底色切换、默认循环与全区拖帧、4 步向导与一键绑骨、Auto-Key 自动打帧与 38 部件小骑士示范、小缺口填色与矢量橡皮擦、AI 画 SVG（保留中文语义命名 + 禁外部 `image_href`）与免命令行一键 MCP 协作面板 | 三工作区 2,667 项零警告通过、Windows 实窗 IPC 第 1–9 步通过、小骑士 24 帧最大误差 0.00008551 px、新版 Windows 绿色试玩包独立冒烟通过。[第十阶段验收记录](PROGRESS.md#第十阶段) |

## 第十阶段 · 全部收口与下一阶段可选方向

第十阶段（10-A 护眼零门槛工作台与示范工程、10-B 路线 A AI 画 SVG 与矢量手绘补齐、10-C 跨端验收与新版绿色包）已全部收口。下一阶段（第十一阶段）候选方向：

1. **AI 多轮协同与动画草图直出**：基于 `import_svg` 语义图层树，支持 AI 针对指定角色/插槽增量补全替换部件（如不同表情、手型或武器皮肤）与分镜草图多帧批量生成。
2. **手绘与动画细节打磨**：补齐笔刷稳定器/压感曲线配置、洋葱皮自定义色彩与局部锁帧、时间轴多选关键帧整体缩放与错帧偏移。
3. **跨平台发布与包体治理**：补齐正式签名/许可清单自动化打包与 macOS / Linux 便携包，并持续跟踪 Windows 取帧等待与自动保存后台化。

## 第八阶段 · AOJIAO-52 集成验收

在 `bf461089d` 上发现 Bevy 新建渲染实体首帧可见性与插槽不一致，已在验收分支 `da18c9527` 修复。三工作区去重后 2,228 项通过，WSL2 实窗 IPC 第 1–8 步通过。取消后原目录重试的 6 份 SVG 均与独立渲染器一致。`swing` / `run+swing` 最大轮廓误差为 0.231492 / 0.117750 px，运行时保持零 Bevy 依赖。[回归记录与复现](PROGRESS.md#第八阶段)

## 第七阶段 · AOJIAO-48 同机复测

[五项交互各三轮](PROGRESS.md#第七阶段)使用 WSL2 的 Vulkan 软件渲染。在静态底图上播放并发 MCP，等待几何的写入从 351/360 降到 0/360，超过 25 ms 的窗口间隔从 25/996 降到 5/1,041，360 个标记全部呈现。四联图展开时拖帧输入 P95 从 81.295 降到 65.437 ms，压感输入 P95 从 99.947 升到 103.737 ms。压感另测三轮，合并六轮 P95 从 99.917 降到 96.539 ms，最大值从 140.255 升到 174.385 ms。Windows 的同机复查见下方 AOJIAO-60。

## 第九阶段 · Windows 集成验收

[空白工程用例](tools/graphite-animation-export/tests/project/blank.rs)把拓扑切割得到的两个着色面转为共享元件。两实例共用一条骨链、双骨 IK、剑尖挂点与带曝光的剑身插槽。修改共享定义后，检查两实例联动、单次撤销和重做、GDD 与 JSON 重开，以及每帧的共边、轮廓、挂点和图像。运行 `python -B animation-bevy/acceptance.py --desktop` 可接入 egui 视口点击产生的建骨与挂点操作。Windows 实窗 IPC 第 1–8 步另覆盖同画布并发编辑、取消重试和有理帧率批量导出。[复现环境与命令](PROGRESS.md#第九阶段)

## 第九阶段 · AOJIAO-60 Windows RTX 4080 实测

在 `7dbdcb562` 上定位到压感收笔的 GDD 热日志逐帧文件追加。合并同批写入后，普通 / AI 四联图压感输入 P95 从 25.303 / 24.490 降至 17.834 / 17.666 ms，三轮超过 25 ms 的间隔由 73 / 73 降至 8 / 17。两种拖帧均为 0 次长间隔，各呈现 1062/1080 个目标位置。普通压感比 #41 高 0.849 ms，拖帧低 0.012 ms。

播放并发写入 360/360 个标记可见，0 次几何等待。#41 的 267.916 ms 单次编辑器停顿未重现。修复版 P95 为 15.457 ms，高于 #41 的 11.019 ms，同一时段交替复测的原版为 16.401 ms。继续关注窗口取帧等待与编辑器周期性消息。实窗 IPC 第 1–8 步和 115 项文档格式测试通过。中文画师自动化覆盖 F12 定位、共享与局部改动、压感修帧、批量导出，以及从空白文档转元件、建骨和自动绑皮。[逐轮数据、分段诊断与 PowerShell 复现](PROGRESS.md#aojiao-60--windows-rtx-4080-三轮复测)

## 共同验收场景

- **同画布协作**。运行[桌面 IPC 验收](tools/graphite-mcp/tests/e2e_desktop_ipc.py)。拖动期间阻止并发写入，旧版本被拒，接受候选只提交一次。重放、撤销和重做与画布呈现一致。
- **四工作区**。在双角色 `swing` 第 12 帧进入嵌套元件，轮换绘制、动画、绑定和导出。检查器和时间轴随布局变化，文档版本、视点、帧、选区、元件路径与撤销历史保持不变。中文图层、元件和标记保存重开后可读。
- **序列导出**。指定 `ANIMATION_RENDER_BIN`，将第 11–14 帧 PNG RGBA 逐像素、SVG 逐字节对照。取消渲染中的 48 帧 PNG 批次，确认无残留，在原目录按 24000/1001 fps 重试，核对两段共 6 帧的文件名和清单。
- **跨端播放**。用[同源工程](animation-bevy/acceptance.py)比较编辑器、独立播放器与 Bevy 的 `swing` / `run+swing`，剑尖和轮廓误差均须小于 0.5 px。另测挂点偏移、上下身混合和跨两圈的标记顺序，保持 `animation-runtime` 零 Bevy 依赖。
- **从零搭建闭环**。空白文档切割填色、转共享元件、点击建骨、设置 IK、自动绑皮、调权重、打帧及导出。撤销、重做和两种格式重开后，两实例同步，逐帧轮廓和剑尖误差 `< 0.5 px`。

## 分支与工作目录

`master` 跟踪上游，功能分支从本项目的 `develop` 切出，经 PR 审核合入 `develop`。各任务使用独立工作目录和 Cargo 缓存，分开主工作区与动画工作区，验收交付后只清理本任务缓存。Windows 编译产物放在 `D:\graphite_target` 下。
