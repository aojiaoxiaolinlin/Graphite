# Graphite 近期开发路线

**下一个里程碑是让两名角色共用一把能挥动的剑。** 画师在 Graphite 里修改剑身、手绘两帧出剑动作，导出一份 G2DA 资产。游戏在 Bevy 中分别控制两名角色的动作和火焰，能读出剑尖位置和挥剑标记。

2026-12-30 按 `develop@fdec20afb` 核对进度。以下是后续工作的建议顺序，分支名用于规划。完成一轮集成后，把结果追加到实施记录，再更新本页的优先级和验收场景。[长期路线与设计原稿](ROADMAP.md) · [已合入的工作](PROGRESS.md#并行开发基线)

## 从哪里开始

| 已有能力 | 下一步要接通的部分 |
| --- | --- |
| 原生编辑器和 MCP 能创建分层短剑、调整缠带数量、修改锚点、预览和撤销 | 让画师在桌面打开的文档与 AI 操作共享同一份画稿和历史。[MCP 接入设计](tools/graphite-mcp/README.md) |
| 播放器已支持共享定义、嵌套时间、曝光换画和动作混合 | 在 `.graphite` 工程中创作这些数据，让编辑器和播放器取到相同的姿势。[运行时取样约定](animation-runtime/README.md#取样约定) |
| G2DA v1 已能编码矢量路径、蒙皮和挂点，已有独立 CPU 基准 | 从工程导出真实画稿，用 Bevy 验证绘制、挂点和多实例开销。[格式与取样](node-graph/rfcs/2d-animation-format.md) · [几何基准](animation-runtime/BENCHMARK.md) |

## 第一轮并行开发

**优先启动元件、时间轴和 Bevy 三条线。** 第一项共同交付是一个最小工程和对应的取样表。元件和时间轴先约定定义 ID、实例 ID、局部坐标、片段引用和时间单位。Bevy 可以直接加载现有样例。桌面协作和手绘可独立推进。

| 建议分支 | 首个可交付结果 | 验收方式 |
| --- | --- | --- |
| `feature/symbols` | 把短剑组转成元件定义，放置两个实例，区分编辑定义和编辑实例 | 修改剑身后两个实例同步更新。移动其中一把只改变该实例。保存重开后引用和覆盖仍有效，循环引用能定位到引用链 |
| `feature/animation-core` | 给元件添加局部片段、曝光区间、连续轨道与子片段时间映射，复用编辑器播放和跳帧入口 | 第 12、13 帧换成手绘画稿，第 14 帧恢复。直接跳到第 20 帧、从头播放和倒序定位得到相同的局部帧与挂点。[播放入口](editor/src/messages/animation/animation_message.rs) |
| `feature/animation-runtime` | 在独立播放器上接 Bevy。两个实体共享编译结果，各自持有时间和参数。先用挥剑样例核对姿势，再用带路径的附件验证绘制 | 冻结挥剑仍能推进火焰。核对两个实例的风力、剑尖挂点和标记次数。网格失效时按当前路径重细分。[挥剑样例](animation-runtime/samples/swing.json) · [路径样例](animation-runtime/animation-player/tests/geometry.rs) |
| `feature/ai-control` | 通过本地 IPC 让 MCP 调用正在运行的 egui 编辑器，沿用文档版本、请求 ID 和批量事务 | 画师拖动护手期间返回忙碌，提交后拒绝旧版本。AI 重读后只修改剑尖和护手颜色，保留选区，桌面一次撤销恢复手调稿。[协作场景](tools/graphite-mcp/tests/e2e_mcp.py) |
| `feature/freehand` | 在静态画稿中用压感变宽笔触画剑光，切割交点并对相邻区域独立上色 | 拖动共享边界后两侧填色仍贴合。撤销后轮廓和填色复原。保存重开后仍可逐点修线。[手绘工具](editor/src/messages/tool/tool_messages/freehand_tool.rs) |

## 第二轮集成

1. **把元件放上时间轴。** 在“角色 → 手 → 剑 → 剑光”工程中展开子轨道，显示父帧对应的局部帧。子片段默认跟随父时间，支持偏移、速率、循环、播一次和固定帧。独立时钟由宿主显式提供，子画面仍继承空间变换和可见性。画师可重画其中一帧并撤销，其他曝光区间沿用原画。[嵌套时间轴](node-graph/rfcs/2d-animation.md#嵌套时间轴的编辑体验)
2. **从画稿导出游戏资产。** 在 `feature/procedural-drawing` 验证现有缠带和曲线的导出。静态图案共享几何，周期运动烘焙成稀疏曲线，风力保留为实时参数。先覆盖纯色填充与描边，对渐变、混合等超出 v1 表达范围的效果，给出具体图层、受影响参数和可选烘焙方式。游戏持有状态机与交互逻辑，资产只保存数据。[烘焙策略](node-graph/rfcs/2d-animation.md#程序化动画烘焙到哪一层) · [v1 路径与样式](animation-runtime/animation-asset/src/geometry.rs)
3. **接入角色绑定。** 在 `feature/skeletal-animation` 把手臂和手的关节、权重、插槽与剑尖挂点接入创作端。先验证双骨骼弯折和手绘换画，再扩展 IK、换装和分层动作。对比 90° 与 120° 袖口，检查轮廓误差、三角形翻转和重细分回退。[蒙皮回归](animation-runtime/animation-bench/src/codec.rs)
4. **用真实工程替换样例。** 将编辑器预览、导出的 G2DA 和 Bevy 结果放在相同时间与参数下比较。记录加载时间、实例内存、CPU 与 GPU 帧耗时、上传量和轮廓误差。桌面先用 egui，Web 沿用 Svelte。待画笔和时间轴有实测负载，再评估 GPUI。[架构与测试记录](PROGRESS.md#架构建议与待验证事项)

## 共同验收场景

以 `swing` 为对照，按每秒 24,000 刻度、24 fps、从第 0 帧计数。下列数值已用于播放器测试，下一轮用同一组输入核对创作端、导出器和游戏端。[一致性样例](node-graph/rfcs/2d-animation-format.md#一致性样例) · [播放器测试](animation-runtime/animation-player/tests/swing.rs)

| 操作 | 预期结果 |
| --- | --- |
| 依次取第 11、12、13、14、20 帧，再任意跳转 | 袖口依次为 `sleeve / smear / smear / sleeve / sleeve`。剑光局部刻度依次为 `4000 / 5000 / 0 / 1000 / 1000` |
| 两名角色停在第 12 帧，风力分别设为 1 和 2 | 火焰摆角分别为 0.25 和 0.5 弧度。单独推进一人的火焰时钟，两人的剑尖都停在原位，另一人的姿势与火焰保持原样 |
| 从第 11 帧推进到第 14 帧，再反复预览第 12 帧 | 宿主查询 `(11000, 14000]` 得到一次 `sword_pass`。反复取画面只更新姿势 |
| 修改共享剑身，覆盖单个实例的剑光偏移，再保存重开 | 两名角色共享新剑身，仅目标实例改变剑光节奏。核对公开标识、画面遮挡与剑尖世界坐标 |

## 分支与工作目录

`origin` 指向 Graphite 官方仓库，`fork` 指向本项目。`master` 跟踪上游，`develop` 汇集已验收功能。功能、修复、实验和发布准备分别使用 `feature/*`、`fix/*`、`experiment/*` 和 `release/*`。现有 `agent/*` 任务分支也可直接向 `develop` 提交 PR。

每条并行任务从同一轮核对过的 `fork/develop` 提交起步，用独立的 Git worktree、构建目录和测试输出目录。下面以元件和时间轴为例，在仓库根目录按需运行。使用共享的 `CARGO_TARGET_DIR` 时，可为每个工作目录指定各自的缓存路径，减少 Cargo 构建锁等待。

```sh
git fetch fork develop
git worktree add --no-track -b feature/symbols ../Graphite-Symbols fork/develop
git worktree add --no-track -b feature/animation-core ../Graphite-Animation fork/develop
```

同一轮涉及共享数据结构时，先合入双方约定的接口和样例，再分别集成实现。每项 PR 说明基于哪个提交、改动哪些接口、怎样复现验收。合入 `develop` 后用最新基线验证相关场景，下一轮从该基线分出。

日常迭代优先用 Rust 测试和原生驱动。绘图侧复用短剑、文档操作、程序化绘图与 MCP 脚本。播放器在 `animation-runtime/` 独立工作区运行 `cargo test --workspace --locked`。涉及 Wasm 桥接或浏览器交互时再做 Web 验收。[原生驱动用法](PROGRESS.md#从仓库根目录运行) · [文档操作](editor/examples/native-driver/document_ops.py) · [程序化绘图](editor/examples/native-driver/procedural_sword.py) · [运行时验证](animation-runtime/README.md)
