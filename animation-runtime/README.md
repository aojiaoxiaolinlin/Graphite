# Graphite 2D 动画运行时

这个独立 Cargo 工作区实现[资产格式 RFC](../node-graph/rfcs/2d-animation-format.md) 的取样契约。[挥剑资产](samples/swing.json) 可直接加载，公开 API 的最小调用示例随 [animation-player](animation-player/src/lib.rs) 的文档测试运行。

在仓库根目录执行

~~~sh
cd animation-runtime
export CARGO_TARGET_DIR="$HOME/.cache/graphite-anim-target"
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all --check
~~~

## 从资产到画面

- `animation-asset` 定义版本 1 的数据模型和 `AssetCodec` 接口。当前编码为 JSON。整份资产共享 `ticksPerSecond`，各元件定义声明参数、关节、挂点、插槽、子实例和具名片段。手绘附件各有独立点池和稀疏形变偏移。
- `animation-player` 的 `Player::compile` 校验全部定义，解析局部 ID，按依赖排列关节和挂点，按父级在前的顺序展开实例。曲线和点池按定义共享。为限制嵌套复用造成的指数增长，当前编译器最多展开 100 万个实例。
- 每个角色从同一个 `Player` 创建自己的 `Instance`。宿主设置参数和可选时钟，传入片段名与刻度即可取样。`Frame::pose` 按实例路径返回可见元件的姿势，`Pose::transform` 返回关节或挂点的局部及世界变换，`Pose::slots` 按绘制顺序给出选中的附件与世界空间点。坐标 X 向右、Y 向下，正角度为顺时针弧度。
- `animation-bench` 用同一份挥剑素材对比轨道编码、双骨骼蒙皮和多实例几何输出。[复现命令与实测报告](BENCHMARK.md) · [袖口轮廓对比图](skinning.svg)

## 取样约定

- 时间键、时长、标记和区间端点用 `u32` 刻度。连续取样使用 `f64`。标量参数可作为曲线输入、直接值或 `scaleBy` 系数。`cubic_bezier` 每段在 `handles` 中给出两个归一化控制点，先反解 X 再求 Y。
- 子实例在父时间的 `[start, end)` 内可见，默认取 `(parent - start) * rate + offset`。`loop` 折回半开区间，`once` 保持曲线终值和末帧可见性，`fixed` 使用 `offset`。采样器或子片段上的 `timeChannel` 接受宿主显式传入的局部刻度。`set_time("flame", Some(t))` 只推进火焰摆角，`set_time("glow", Some(t))` 控制剑光，传入 `None` 恢复默认映射。
- `Instance::blend` 从静止姿势按顺序应用各层权重和可选目标列表。宿主指定的离散层决定曝光与子片段，混合后的子参数参与子片段取样。曝光空档使用插槽默认附件，显式 `null` 隐藏。形变先叠加到所选画稿的局部点，再应用插槽世界变换。
- `Player::markers` 单独查询根片段的 `(from, to]`，循环使用 `u64` 累计刻度。跨圈时先报告上一圈终点，再报告下一圈起点。画面取样和标记查询均由输入直接决定。

[一致性测试](animation-player/tests/swing.rs) 逐项核对 RFC 表格、实例隔离和独立时钟。[取样测试](animation-player/tests/semantics.rs) 覆盖混合、挂点、形变、嵌套和循环边界。[校验测试](animation-player/tests/validation.rs) 覆盖错误资产与非法宿主输入。
