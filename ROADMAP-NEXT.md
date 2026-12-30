# Graphite 近期开发路线

**下一个里程碑是让两名角色共用一把能挥动的剑。** 画师在 Graphite 里修改剑身、手绘两帧出剑动作，导出一份 G2DA 资产。游戏在 Bevy 中分别控制两名角色的动作和火焰，能读出剑尖位置和挥剑标记。

2026-12-30 按 `develop@a623e8c26` 核对进度。以下分支和新增验收门槛属于后续计划。每轮集成后把结果追加到实施记录，再更新本页的优先级和验收场景。[长期路线与设计原稿](ROADMAP.md) · [实施记录](PROGRESS.md)

## 从哪里开始

| 已有能力 | 下一步要接通的部分 |
| --- | --- |
| 原生编辑器和 22 个 MCP 工具已覆盖分层绘图、程序化修改、预览和撤销。AOJIAO-7 提供 18 层短剑工程 | 让画师和 MCP 共享桌面画布与撤销历史，用分层短剑验证协作。[分层样例](tools/graphite-mcp/examples/animation_sword_sample.graphite) · [MCP 接入设计](tools/graphite-mcp/README.md) |
| 播放器已支持共享定义、嵌套时间、曝光换画和动作混合 | 在 `.graphite` 工程中创作这些数据，让编辑器和播放器取到相同的姿势。[运行时取样约定](animation-runtime/README.md#取样约定) |
| AOJIAO-8 的 `graphite-animation-export` 已能从 `.graphite` 画稿和外部 JSON 动作清单导出 G2DA v1，`animation-render` 可离线输出 SVG 和 PNG | 让导出器直接读取工程内的元件和时间轴，保留外部清单入口。[导出与预览](animation-runtime/README.md#从-graphite-工程导出并预览) |
| G2DA v1 已能编码矢量路径、蒙皮和挂点，已有独立 CPU 基准 | 用 Bevy 验证绘制、挂点和多实例开销。[格式与取样](node-graph/rfcs/2d-animation-format.md) · [几何基准](animation-runtime/BENCHMARK.md) |

## Phase 0 共享契约 PR

**先向 `develop` 合入一个小型契约 PR，再从同一合入提交切出 `feature/symbols` 和 `feature/animation-core`。** 建议使用 `feature/animation-contract`，范围限于共享类型、持久化兼容入口和最小测试样例。元件操作、播放求值和界面分别在后续分支实现。

| 交付 | 合入前验证 |
| --- | --- |
| 共享的定义、实例和片段 ID 类型。最小元数据包含定义的局部坐标系、实例到定义及片段的引用、局部变换、片段归属和时长 | 一份最小工程包含一把剑的定义、两个实例和一个片段。保存重开后 ID 一致、引用能解析。局部坐标 X 向右、Y 向下，正角度为顺时针弧度 |
| 文档级 `ticksPerSecond`（非零 `u32`）和有理帧率 `fps = p/q`，明确帧号、时间键与曝光边界的换算 | 同一份换算表供元件、时间轴和导出器使用。24 fps 与 24000/1001 fps 都有精确帧边界用例，零值、无法整除和越界有诊断 |
| `.graphite` 工程中动画元数据的版本、缺省值和迁移入口。工程版本与 G2DA 交付版本分别管理 | 对 GDD 容器与旧版 JSON 各保留一个无动画样本。打开后缺省为空元件库和空片段集，建议默认 24 fps、24,000 ticks/s。保存重开核对原图层、路径和样式。新工程再核对元件引用与时间基 |

工程兼容覆盖两条加载路径。GDD 的持久化布局变化由格式迁移处理，旧版 JSON 由编辑器的迁移入口补齐缺省值。遇到无法读取的新版动画数据时报告版本并保留源文件。[工程加载](editor/src/messages/portfolio/document_storage_io.rs) · [GDD 迁移](document/format/src/migrate.rs) · [旧版工程迁移](editor/src/messages/portfolio/document_migration.rs) · [存储往返测试](editor/src/messages/portfolio/document/storage_tests/round_trip_tests.rs)

## 第一轮并行开发

元件和时间轴依赖 Phase 0。Bevy 适配可先用现有播放器和样例启动。桌面协作和压感笔触可以独立推进，手绘替换帧先使用现有可编辑路径。

| 建议分支 | 首个可交付结果 | 验收方式 |
| --- | --- | --- |
| `feature/symbols` | 把短剑组转成元件定义，放置两个实例，区分编辑定义和编辑实例 | 修改剑身后两个实例同步更新。移动其中一把只改变该实例。重命名、调整图层顺序并保存重开后，公开 ID、引用和覆盖仍有效。循环引用能定位到引用链 |
| `feature/animation-core` | 首个 PR 重构编辑器时间模型，接入文档帧率、每秒刻度数和精确跳帧。随后实现曝光、连续轨道和子片段映射 | 用 Phase 0 工程验证不同帧率、暂停、拖动、切换文档和保存重开。连续播放、直接跳转和倒序定位命中同一曝光。[时间验收](#编辑器时间模型) |
| `feature/animation-runtime` | 在独立工作区 `animation-bevy/` 实现 Bevy 适配。两个实体共享编译结果，各自控制时间和参数 | 用挥剑样例验证时钟、挂点和标记，用带路径的附件验证绘制和网格失效回退。核心工作区可独立测试。[挥剑样例](animation-runtime/samples/swing.json) · [路径样例](animation-runtime/animation-player/tests/geometry.rs) |
| `feature/ai-control` | 让 MCP 通过本地 IPC 操作正在运行的 egui 编辑器，沿用文档版本、请求 ID 和批量事务 | 新增桌面 IPC 集成测试，覆盖拖动期间的 `Busy`、提交后的 `StaleDocument`、画布刷新、选区和共享撤销历史。[桌面验收](tools/graphite-mcp/README.md#desktop-ipc-acceptance-tests) |
| `feature/freehand` | 采集压感，生成可逐点编辑的变宽笔触闭合轮廓 | 对同一轨迹输入不同压力，检查粗细变化、端点闭合、轮廓编辑、撤销与重开。[手绘工具](editor/src/messages/tool/tool_messages/freehand_tool.rs) |

**手绘后续。** `feature/vector-topology` 单独处理交点切割、共享边界和区域填色。验收时分别给两个相邻区域上色，拖动共享边界后两侧仍贴合，撤销和重开后保留拓扑。这项工作可在挥剑里程碑之后独立交付。

### 编辑器时间模型

现有 `AnimationMessageHandler.fps` 默认是 `0.0`，消息集缺少帧率与时间基设置。`FrameBased` 在默认值下会做浮点除零，即使设置有效帧率也会截到整秒。`TimeBased` 使用整数毫秒，无法精确表示 24 fps 的一帧（41⅔ ms）。播放、暂停和跳帧可沿用现有交互，时间来源和求值逻辑需要重构。[播放消息](editor/src/messages/animation/animation_message.rs) · [播放处理](editor/src/messages/animation/animation_message_handler.rs) · [时间输入](editor/src/messages/input_preprocessor/input_preprocessor_message_handler.rs)

1. **文档持有时间基。** 增加设置时间基、帧率及按 tick 定位的消息。为使每个创作帧边界都能写入整数时间键，对正整数 `p`、`q`，用带溢出检查的宽整数求 `ticksPerFrame = ticksPerSecond × q / p`。若无法整除，提示选择兼容时间基。帧号从零开始，`tick = frame × ticksPerFrame`。时长、时间键、曝光端点与标记写入 G2DA 前检查 `u32` 范围。[资产类型](animation-runtime/animation-asset/src/lib.rs)
2. **分开时钟和定位。** 精确跳帧和资产导出直接使用整数 tick。实时播放从单调时钟与起播位置换算，保留亚刻度余量，暂停和恢复时重设起算点。连续曲线允许 `f64` 亚刻度取样，曝光按 `[start, end)` 判断，跨圈标记查询使用 `u64` 累计刻度。仅在传给现有渲染接口时派生 `TimingInformation.animation_time`，曝光和标记判断始终使用原始刻度。[渲染时间接口](node-graph/libraries/application-io/src/lib.rs) · [播放器取样](animation-runtime/animation-player/src/sample.rs) · [标记查询](animation-runtime/animation-player/src/markers.rs)
3. **首个 PR 的断言。** 在 24,000 ticks/s 下，24 fps 每帧 1,000 tick，第 12 帧为 12,000，第 20 帧为 20,000。24000/1001 fps 每帧 1,001 tick，第 20 帧为 20,020。交替切换这两份文档，检查各自的帧率和播放位置。用整数区间测试第 12 帧到第 14 帧的曝光边界，分别取边界前一个 tick 与边界本身。

### Bevy 依赖边界

计划给 `animation-bevy/` 建独立的 Cargo 工作区和锁文件，通过路径依赖引用 `animation-asset` 和 `animation-player`。这两个库保持零引擎依赖。Bevy、窗口和平台图形依赖由适配层持有，CI 分开运行核心回归和 Bevy 示例。

在 `animation-runtime/` 运行 `cargo test --workspace --locked`，验证 `animation-asset`、`animation-player`、`animation-bench` 和 `animation-render` 四个成员，并核对依赖树中没有 Bevy。`--workspace` 会构建全部成员，`default-members` 无法隔离这条命令。[运行时工作区](animation-runtime/Cargo.toml)

## 第二轮集成

**元件与时间轴。** 在“角色 → 手 → 剑 → 剑光”工程中展开子轨道，显示父帧对应的局部帧。子片段默认跟随父时间，支持偏移、速率、循环、播一次和固定帧。独立时钟由宿主显式提供，子画面仍继承空间变换和可见性。画师可重画其中一帧并撤销，其他曝光区间沿用原画。[嵌套时间轴](node-graph/rfcs/2d-animation.md#嵌套时间轴的编辑体验)

### 独立导出器

`feature/g2da-exporter` 扩展现有 `graphite-animation-export`，让一份 `.graphite` 工程能直接导出 G2DA v1。工程内动画与外部清单共用路径提取、资产校验和二进制编码。游戏负责状态机与交互，导出资产只保存数据。[现有导出入口](tools/graphite-animation-export/src/main.rs) · [画稿提取](tools/graphite-animation-export/src/artwork.rs)

1. **静态元件和路径。** 按 Phase 0 的稳定 ID 读取定义、实例与局部变换，核对点池、轮廓、绘制顺序和样式。外部清单沿用唯一图层名映射。重名、悬空引用和引用环应定位到出错的引用。渐变取中点色、混合模式降级为普通叠加时列出受影响图层。`stroke.width` 只表示统一线宽，压感笔触接入后按闭合填充路径导出并比对轮廓。[图层约定](tools/graphite-mcp/examples/ANIMATION_LAYER_CONVENTIONS.md) · [v1 路径与样式](animation-runtime/animation-asset/src/geometry.rs)
2. **基础动画。** 元件和时间轴合入后，从工程读取片段、曝光、基本曲线、子片段、参数和标记，映射刚性关节、插槽与剑尖挂点。导出二进制，经 `Binary::decode` 和 `Player::compile` 后通过下方 `swing` 取样断言，再与 Bevy 联调。保留外部清单的回归测试。[格式与校验](node-graph/rfcs/2d-animation-format.md) · [二进制往返](animation-runtime/animation-player/tests/binary.rs)

### 程序化与绑定扩展

现有导出器可提取求值后的阵列，并按清单的 `bend` 对双骨骼弯折区域预插点。基础动画验收后，两条线分别将烘焙和蒙皮接入创作端。[绑定与插点](tools/graphite-animation-export/src/skin.rs)

| 后续分支 | 范围与验收 |
| --- | --- |
| `feature/procedural-drawing` | 将缠带阵列和布尔护手烘焙为共享几何，周期运动拟合为稀疏曲线，保留风力等实时参数。对超出 v1 表达范围的效果列出受影响参数与可选烘焙方案。[烘焙策略](node-graph/rfcs/2d-animation.md#程序化动画烘焙到哪一层) |
| `feature/skeletal-animation` | 接入关节权重、逆绑定和形变目标，核对双骨骼弯折与手绘换画。用袖口样例验证 90° 网格复用、120° 翻转时重细分，再扩展 IK、换装和动作分层。[蒙皮回归](animation-runtime/animation-bench/src/codec.rs) |

**整体验收。** 将编辑器预览、导出的 G2DA 和 Bevy 结果放在相同时间与参数下比较。记录加载时间、实例内存、CPU 与 GPU 帧耗时、上传量和轮廓误差。桌面先用 egui，Web 沿用 Svelte。待画笔和时间轴有实测负载，再评估 GPUI。[架构与测试记录](PROGRESS.md#架构建议与待验证事项)

## 共同验收场景

**嵌套元件样例。** 以播放器的 `swing` 为对照，按每秒 24,000 刻度、24 fps、从第 0 帧计数。前三行沿用已有取样测试，第四行是工程内动画导出后新增的跨端验收。[播放器样例](animation-runtime/samples/swing.json) · [一致性约定](node-graph/rfcs/2d-animation-format.md#一致性样例) · [播放器测试](animation-runtime/animation-player/tests/swing.rs)

| 操作 | 预期结果 |
| --- | --- |
| 依次取第 11、12、13、14、20 帧，再任意跳转 | 袖口依次为 `sleeve / smear / smear / sleeve / sleeve`。剑光局部刻度依次为 `4000 / 5000 / 0 / 1000 / 1000` |
| 两名角色停在第 12 帧，风力分别设为 1 和 2 | 火焰摆角分别为 0.25 和 0.5 弧度。单独推进一人的火焰时钟，两人的剑尖都停在原位，另一人的姿势与火焰保持原样 |
| 从第 11 帧推进到第 14 帧，再反复预览第 12 帧 | 宿主查询 `(11000, 14000]` 得到一次 `sword_pass`。反复取画面只更新姿势 |
| 修改共享剑身，覆盖单个实例的剑光偏移，再保存重开和导出 | 两名角色共享新剑身，仅目标实例改变剑光节奏。公开 ID、可见附件和前后遮挡顺序逐项相等。剑尖世界位置与可见轮廓的最大屏幕误差分别小于 0.5 px |

**新增几何门槛。** 第四行使用带路径的工程，以同一版工程的 `f64` 参考姿势为准。固定相机，按每设计单位 9.6 px 投影。遍历表中五个时刻、两个实例以及 `wind` 取 0、1、2 的所有组合。剑尖取世界坐标投影后的欧氏距离。对每条可见轮廓，将各段 864 等分后连成折线，取采样点到另一侧最近线段距离的双向最大值。两项分别取所有样本的最大值，等于 0.5 px 即失败。曝光、标记、遮挡和网格翻转另作精确断言。[误差定义与基准](animation-runtime/BENCHMARK.md)

**外部清单回归。** 导出器的 `dagger.graphite` 配套另一份 `swing.json`。第 12 帧 `wind` 取 0 和 2 时，火焰摆角分别为 0 和 −0.75 弧度，剑尖均在 `(282, 84)`。`smear` 曝光为 `[12000, 14000)`。离线预览按每设计单位 1 px 渲染，验证脚本逐字节比较两次导出的 G2DA 和两圈 SVG、PNG 序列。[画稿](tools/graphite-animation-export/examples/dagger.graphite) · [动作清单](tools/graphite-animation-export/examples/swing.json) · [导出测试](tools/graphite-animation-export/tests/swing.rs) · [离线验证](tools/graphite-animation-export/examples/verify.py)

## 分支与工作目录

`origin` 指向 Graphite 官方仓库，`fork` 指向本项目。`master` 跟踪上游，`develop` 汇集已验收功能。功能、修复、实验和发布准备分别使用 `feature/*`、`fix/*`、`experiment/*` 和 `release/*`。现有 `agent/*` 任务分支也可直接向 `develop` 提交 PR。

元件和时间轴在 Phase 0 合入后，从包含契约的同一个 `fork/develop` 提交起步。下面的命令在仓库根目录按需运行。各任务使用独立的 Git worktree、构建目录和测试输出目录，可分别设置 `CARGO_TARGET_DIR` 减少构建锁等待。

```sh
git fetch fork develop
git worktree add --no-track -b feature/symbols ../Graphite-Symbols fork/develop
git worktree add --no-track -b feature/animation-core ../Graphite-Animation fork/develop
```

同一轮涉及共享数据结构时，先合入双方约定的接口和样例，再分别集成实现。每项 PR 说明基于哪个提交、改动哪些接口、怎样复现验收。合入 `develop` 后用最新基线验证相关场景，下一轮从该基线分出。

日常迭代优先用 Rust 测试和原生驱动。绘图侧复用短剑、文档操作、程序化绘图与 MCP 脚本。播放器在 `animation-runtime/` 独立工作区运行 `cargo test --workspace --locked`。涉及 Wasm 桥接或浏览器交互时再做 Web 验收。[原生驱动用法](PROGRESS.md#从仓库根目录运行) · [文档操作](editor/examples/native-driver/document_ops.py) · [程序化绘图](editor/examples/native-driver/procedural_sword.py) · [运行时验证](animation-runtime/README.md)
