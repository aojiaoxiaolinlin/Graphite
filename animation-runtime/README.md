# Graphite 2D 动画运行时

这个独立 Cargo 工作区实现[资产格式 RFC](../node-graph/rfcs/2d-animation-format.md) 的取样契约。[挥剑资产](samples/swing.json) 可直接加载，公开 API 的最小调用示例随 [animation-player](animation-player/src/lib.rs) 的文档测试运行。

在仓库根目录执行

~~~sh
cd animation-runtime
export CARGO_TARGET_DIR="$HOME/.cache/graphite-anim-target"
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all --check
cargo run --release --locked -p animation-bench -- --codec
~~~

## 从 Graphite 工程导出并预览

仓库根目录执行下列命令。Python 3 脚本分别使用主工作区和动画子工作区的构建缓存。它通过 stdio MCP 从空白画布重建分层工程，运行导出器集成测试，分别从新工程和仓库样例导出资产与两圈画面，比较二进制、每帧 SVG 和 PNG 的全部字节，检查尺寸、可见像素和循环接缝。生成的文件位于指定的输出目录。

~~~sh
python3 -B tools/graphite-animation-export/examples/verify.py target/dagger-preview
~~~

单独使用时，导出器通过 Graphite 的文档加载器和节点执行器读取静态矢量画稿。MCP 重建画稿需要 wgpu 适配器，Linux 无头环境可用 Mesa lavapipe。离线渲染只需要 `animation-runtime` 与已导出的 G2DA 文件，使用关闭默认特性的 `resvg` 在 CPU 上光栅化。

~~~sh
sample=tools/graphite-animation-export/examples
CARGO_TARGET_DIR="$HOME/.cache/graphite-target" CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 \
  cargo run --locked -j 4 -p graphite-animation-export -- "$sample/dagger.graphite" "$sample/swing.json" target/dagger-preview/swing.g2da
CARGO_TARGET_DIR="$HOME/.cache/graphite-anim-target" \
  cargo run --locked --manifest-path animation-runtime/Cargo.toml -p animation-render -- \
  target/dagger-preview/swing.g2da swing target/dagger-preview/debug --fps 24 --start 0 --end 48000 --loop --y=-32 --param wind=2 --debug
~~~

`animation-render ASSET CLIP OUTPUT` 按资产刻度区间 `[start, end)` 输出从 `frame-000000` 起的序列。默认取首圈、24 fps、512 × 512、透明背景。用 `--format svg|png|both` 选择输出，用 `--x`、`--y` 指定左上角世界坐标，用 `--width`、`--height` 指定像素尺寸，每设计单位一个像素。每个实例先画自身插槽，再按广度优先的实例顺序绘制可见子元件。调试图以青色表示骨骼，黄色表示骨架挂点，红色表示表面挂点。不同长度的序列请指定不同目录，重跑会替换同名帧。

### 工程内元件和时间轴

执行 `graphite-animation-export swing.graphite swing.g2da` 直接读取 GDD 或旧版 JSON 工程。导出器按稳定图层 ID 读取隐藏的元件源组，按插槽和组内路径的绘制顺序写入资产。静态元件可用 `static` 片段，未绑定插槽的源组整体作为一张画稿。`stroke.width` 表示统一线宽，变宽笔触使用闭合的填充轮廓。

有场景实例时，用 `scene` 播放全部放置。单独播放使用 `实例ID/片段ID`，例如 `10/101`。定义、实例和原始片段的 ID 使用工程 ID 的十进制字符串。每个角色可从同一份 `Player` 创建独立的 `instance()`，用 `10.wind` 设置该角色的标量参数，用 `set_time("flame", ...)` 指定自己的时钟。具名标记可按单个角色查询，`scene` 对共同引用的同一片段只收录一份。实例覆盖子片段偏移时，导出器只沿覆盖路径生成片段变体，画稿继续共享。

G2DA v1 的实例只有一个空间父级，跨片段切换父关节会报告实例和片段 ID。子参数通道只接受标量。实例组的独立透明度会提示降级，画稿自身的透明度烘焙到颜色中。

### 动作清单

[分层短剑示例](../tools/graphite-animation-export/examples/swing.json) 沿用 B3 的 `root`、`definitions`、`ticksPerSecond` 及关节、挂点、插槽、实例与片段字段。版本由导出器写入。附件的 `layer` 指向工程内唯一的图层或组名，`origin` 是其在文档坐标中的绑定原点，默认 `[0,0]`。工具将组内各项的变换烘焙到共享点池，再减去原点。组内保持求值绘制顺序，组间由插槽顺序决定。缺失、重名或在求值结果中找不到矢量项的映射会报错。布尔运算等产生空矢量时，导出器提示并保留空白附件。

- 清单中的 `surfaceSockets` 和 `morphs` 索引指向预插点前的画稿。每个求值矢量项按原点池顺序追加，路径和轮廓从零编号。可选 `bend` 按 `from` 到 `to` 的局部坐标投影，在指定的两个关节之间线性分配权重。`inverseBind` 按定义内的全部关节排序。烘焙时在过渡区二分曲线，同步插值形变偏移并重映射表面挂点。可选 `mesh` 使用 B3 结构，省略蒙皮网格权重时按同一过渡区计算。导出前后均由播放器编译校验，离线渲染直接使用取样后的世界空间路径。
- G2DA v1 存储纯色填充和基础描边。渐变取色带中点色，混合模式按普通叠加处理，导出时会提示。透明度乘入每条路径的 RGBA，组内重叠区域可能与整组一次合成有差异。非等比缩放以面积缩放率的平方根估算线宽。图像、滤镜和裁切效果超出该矢量格式的范围。
- 示例的 `swing` 每圈 24000 刻度。24 fps 时第 12、13 帧切至 `smear`，第 14 帧恢复蒙皮袖口，第 24 帧回到起点。可重复传入 `--param 名称=值` 绑定根参数。第 12 帧 `wind=0` 和 `wind=2` 的火焰摆角分别为 0 和 −0.75 弧度，剑尖挂点均为 `(282, 84)`。

## 从资产到画面

- `animation-asset` 定义版本 1 的数据模型和 `AssetCodec` 接口。`Json` 与 `Binary` 共用模型，整份资产共享 `ticksPerSecond`。附件中的有序轮廓、控制柄和形变偏移引用同一个点池。旧点池画稿可直接加载。
- `animation-player` 的 `Player::compile` 校验全部定义，解析局部 ID，按依赖排列关节和挂点，按父级在前的顺序展开实例。曲线和点池按定义共享。为限制嵌套复用造成的指数增长，当前编译器最多展开 100 万个实例。
- 每个角色从同一个 `Player` 创建自己的 `Instance`。宿主设置参数和可选时钟，传入片段名与刻度即可取样。`Frame::pose` 按实例路径返回可见元件的姿势，`Pose::transform` 返回关节或挂点的局部及世界变换，`Pose::slots` 按绘制顺序给出选中的附件与世界空间点。坐标 X 向右、Y 向下，正角度为顺时针弧度。
- `animation-bench --codec` 比较原始挥剑与带预插点蒙皮袖口两种场景的整份字节数、解码和解码加编译耗时。省略 `--codec` 运行轨道、双骨骼蒙皮与多实例几何基准。[格式布局与实测数据](../node-graph/rfcs/2d-animation-format.md#g2da-v1-二进制交付) · [几何基准](BENCHMARK.md) · [袖口轮廓对比图](skinning.svg)

## 二进制与矢量输出

~~~rust
use animation_asset::{AssetCodec, Binary, Json};
use animation_player::Player;

fn load(json: &[u8]) -> Result<Player, Box<dyn std::error::Error>> {
    let asset = Json::decode(json)?;
    let bytes = Binary::encode(&asset)?;
    Ok(Player::compile(Binary::decode(&bytes)?)?)
}
~~~

`Binary::encode` 将连续轨道的值和控制柄写为 `f32`。需要保留双精度时使用 `Binary::encode_with_precision(&asset, animation_asset::Precision::F64)`。两种编码都保留整数时间键、曝光与标记。`BinaryError` 区分容器版本、目录范围、必需块、依赖和载荷错误。

`SlotPose.paths` 中每个轮廓的 `start`、段终点和控制柄索引都引用 `SlotPose.points` 世界坐标。`surface_sockets` 给出当前附件路径上的挂点位置。宿主用 `Instance::set_display_scale` 传入每世界单位像素数，默认 1。`MeshPose::Reuse` 提供变形顶点和按路径分组的共享填充索引。`Retessellate` 给出形变、姿势、缩放或三角形失效原因。遇到该信号或 `Uncached` 时，三角形后端按当前路径的填充规则重细分。描边始终从路径生成。[含三种曲线段、孔洞和挂点的示例](animation-player/tests/geometry.rs)

## 取样约定

- 时间键、时长、标记和区间端点用 `u32` 刻度。连续取样使用 `f64`。标量参数可作为曲线输入、直接值或 `scaleBy` 系数。`cubic_bezier` 每段在 `handles` 中给出两个归一化控制点，先反解 X 再求 Y。
- 子实例在父时间的 `[start, end)` 内可见，默认取 `(parent - start) * rate + offset`。`loop` 折回半开区间，`once` 保持曲线终值和末帧可见性，`fixed` 使用 `offset`。采样器或子片段上的 `timeChannel` 接受宿主显式传入的局部刻度。`set_time("flame", Some(t))` 只推进火焰摆角，`set_time("glow", Some(t))` 控制剑光，传入 `None` 恢复默认映射。
- `Instance::blend` 从静止姿势按顺序应用各层权重和可选目标列表。宿主指定的离散层决定曝光与子片段，混合后的子参数参与子片段取样。曝光空档使用插槽默认附件，显式 `null` 隐藏。形变先叠加到所选画稿的局部点，再按逆绑定和关节世界变换蒙皮。刚体画稿直接应用插槽世界变换。
- `Instance::set_rig(&["10"], &inputs)` 设置导出场景内角色 `10` 的皮肤与动作层，根角色使用 `&[]`。Bevy 通过 `AnimationPlayer2d::rig_mut(&["10"])` 访问同一组控制量，编辑器 `sample_timeline` 将它们放在 `rigs["10"]`。例如 `{"skin":"night","layers":{"lower":{"tick":3500,"looping":true},"upper":{"tick":200,"weight":0.75,"parameters":{"wind":1.5}}},"ikWeights":{"wrist":1}}`。独立时钟由宿主逐帧传入，目标点使用既有参数接口，场景中的参数名带实例前缀，如 `10.aimX`。[求值顺序和绑定字段](../node-graph/rfcs/2d-animation-format.md#进阶绑定与实例输入)
- `Player::markers` 单独查询根片段的 `(from, to]`，循环使用 `u64` 累计刻度。跨圈时先报告上一圈终点，再报告下一圈起点。画面取样和标记查询均由输入直接决定。

[一致性测试](animation-player/tests/swing.rs) 逐项核对 RFC 表格、实例隔离和独立时钟。[取样测试](animation-player/tests/semantics.rs) 覆盖混合、挂点、形变、嵌套和循环边界。[校验测试](animation-player/tests/validation.rs) 覆盖错误资产与非法宿主输入。
