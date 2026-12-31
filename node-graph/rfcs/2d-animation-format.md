# 原生二维动画资产格式 v1

一段挥剑动作可以同时有三种节奏。手臂沿连续曲线转动，出剑瞬间用一张手绘原画保持两帧，剑上的火焰随游戏风力改变摆幅。画师重画这两帧时，游戏仍能从同一个挂点读到剑尖位置。格式首先要让这些意图在导出、播放和换装后都成立。

本文定义只读交付资产的 JSON 模型、G2DA 二进制布局、取样规则和一致性样例。Graphite 工程保留节点、编辑历史和原始笔触。宿主提供播放时间和输入，播放器求出姿势、挂点与绘制数据。[动画创作设计](2d-animation.md) · [Graphite 工程格式](document-format.md) · [独立 Rust 运行时](../../animation-runtime/README.md)

## 技术参考与取舍

| 参考 | 在本格式中的取舍 |
| --- | --- |
| glTF 将关键帧采样器与属性通道分开，扩展允许定位更多可动画属性 | 复用时间序列和曲线。目标使用局部对象 ID 和有类型的属性，加载时解析成索引。[glTF 2.0](https://github.com/KhronosGroup/glTF/blob/main/specification/2.0/Specification.adoc#animations) · [KHR_animation_pointer](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_animation_pointer) |
| Rive 将外部数据绑定到图形属性，并提供独立的二进制运行时格式 | 公开有名称和类型的输入。游戏持有状态机，资产只描述数据与绑定。[数据绑定](https://rive.app/docs/editor/data-binding/overview) · [运行时格式](https://rive.app/docs/runtimes/advanced-topic/format) |
| Spine 通过插槽、皮肤、附件和绘制顺序组织角色 | 把挂在哪根骨骼上、此时画什么、前后如何遮挡分别表达。手绘原画可占用同一个插槽。[Spine 动画数据](https://esotericsoftware.com/spine-json-format) |
| OpenUSD 的 UsdSkel 分开描述骨架、动画、形变和几何绑定 | 兼容同一套骨架的多个造型可共享动作。按关节标识映射轨道，支持只覆盖上半身的片段。[UsdSkel](https://openusd.org/release/api/_usd_skel__schemas.html) |
| ozz-animation 把离线转换与运行时取样分开。ACL 同时关注解压速度、精度与体积 | 独立评估数据编码和内存布局。压缩质量用最终轮廓与挂点误差衡量。[ozz-animation](https://github.com/guillaumeblanc/ozz-animation) · [ACL](https://github.com/nfrechette/acl) |

## 资产中保存什么

| 数据 | 作用域与关系 |
| --- | --- |
| 画稿 | 同一附件内共享的二维点池、路径、填充、描边和可选填充网格 |
| 元件 | 定义局部坐标系、子实例、插槽、合成顺序与可选骨架。多个实例引用同一份定义 |
| 骨架与绑定 | 骨架保存关节层级和静止姿势，附件保存逆绑定变换、点权重及形变目标。骨架挂点绑定关节，表面挂点绑定路径段 |
| 插槽与附件 | 插槽定义刚体位置和默认画稿。每张画稿拥有独立拓扑和绑定。空附件表示隐藏 |
| 动作片段 | 保存时长、采样器、属性通道、曝光区间、子片段引用和具名时间标记 |
| 公开接口 | 具名片段、参数、挂点和标记。输入声明类型、默认值、适用范围和绑定目标，供游戏加载时核对 |

公开标识在画师重排图层、修改图层名称和重新导出时保持稳定。内部对象 ID 只在所属定义内唯一。每个子实例有独立 ID，父级通过实例 ID 绑定子元件公开的参数。共享定义中的局部轨道在各实例自己的结果区求值。导出器检查引用环、悬空引用、同一片段内重复写入的属性和类型冲突。

游戏资产采用无脚本格式。参数绑定只允许选择采样输入、缩放标量输出或直接提供类型匹配的属性值。采样器只读取时间和宿主传入的参数。对这些规则以外的程序化节点，导出器可烘焙固定结果，或者报告需要画师处理的动态依赖。[程序化动画的烘焙策略](2d-animation.md#程序化动画烘焙到哪一层)

### 同一插槽里的连续变形与手绘换画

Graphite 已把锚点和控制柄放进同一份点池，路径通过索引使用它们。导出时保留共享点和有序轮廓，用明确的方向、闭合标记及填充规则描述孔洞和边界。画稿以局部设计单位表示，X 向右，Y 向下，正角度沿顺时针，单位为弧度。宿主适配器负责坐标转换。[点池实现](../libraries/vector-types/src/vector/vector_types.rs) · [区域构造](../libraries/vector-types/src/vector/vector_attributes.rs)

1. **连续变形**要求控制点已有对应关系，路径分段和连接关系一致。形变目标保存相对基础画稿的稀疏点偏移。先按权重叠加局部偏移，再由骨骼变换驱动点和控制柄。共享边界上的同一个点只计算一次。
2. **手绘换画**在指定曝光区间替换插槽附件。画师可以改变轮廓数量、开孔、线条和比例。替换画稿使用自身绑定，未绑定的画稿直接跟随插槽。区间结束后恢复当下姿势对应的默认附件。
3. **骨架挂点**由关节世界变换乘挂点局部变换得到，可独立加关键帧。**表面挂点**属于当前附件，在变形后的世界路径上求值。切换或隐藏画稿后只返回可见附件的表面挂点，骨架挂点仍可查询。

### 路径、蒙皮与挂点

附件 `Attachment` 的 `points` 为局部坐标对。旧版仅含点池的画稿仍返回世界点，省略的 `paths`、`surfaceSockets` 为空，`skin` 和 `mesh` 默认缺省。所有几何索引从 0 开始。[几何模型](../../animation-runtime/animation-asset/src/geometry.rs) · [含孔洞与三种段的测试资产](../../animation-runtime/animation-player/tests/geometry.rs)

- `paths[]` 按绘制顺序保存路径。每条路径的非空 `contours[]` 共同填充。每个轮廓从 `start` 点开始，非空 `segments[]` 的每段从上段终点出发。段的 `type` 与索引字段分别为 `line(to)`、`quadratic(control, to)`、`cubic(control1, control2, to)`。锚点和控制柄共用点池，`closed` 表示末端到起点的闭合边。
- `winding` 记录静止时的有序方向 `clockwise` 或 `counterclockwise`。导出器按该方向排列段，取样保持段序，填充使用变形后实际轮廓。默认 `fillRule: non_zero` 以反向内圈形成孔洞，`even_odd` 按交点奇偶判定。可选 `fill` 和 `stroke.color` 为非预乘 RGBA8，`stroke.width` 为有限正数，单位为设计单位。
- `skin.inverseBind` 按本定义的关节数组顺序每关节保存一个有限可逆的仿射变换 `[a,b,c,d,tx,ty]`，将点映射到 `(ax+cy+tx, bx+dy+ty)`。变换从附件空间直接进入该关节静止局部空间，已包含插槽静止偏移。`skin.weights` 每个池点一行，每行稀疏存储 `{joint, weight}`。关节索引在行内唯一且有效，权重有限、非负，和与 1 之差至多 `1e-6`。
- 设 `p = points[i] + Σ(形变通道值 × 局部 delta)`。刚体输出 `slot.world × p`，蒙皮输出 `Σ(wⱼ × jointWorldⱼ × inverseBindⱼ × p) / Σwⱼ`。每个池点只计算一次。`SlotPose.paths` 中的索引直接引用同一姿势的世界空间 `points`。
- `surfaceSockets[]` 保存附件内唯一的 `id`、`path`、`contour`、`segment` 及 `t ∈ [0,1]`。按所指显式段的次数，用世界锚点和控制柄逐级线性插值，得到 `SlotPose.surface_sockets` 中的世界位置。若要挂在闭合边上，导出为显式直线段。

导出器在权重变化区预先拆分曲线，重算新增点的权重，同步拆分形变目标并重映射表面挂点。预插点与原有点使用同一种记录。每个资产按动作、输入和显示尺度验证轮廓误差。在 192 px 袖口样例中，将关节区划为 8 段，保留两端刚性段，90° 弯折时轮廓距离从 33.94 px 降至 0.17 px。[AOJIAO-4 实测与误差定义](../../animation-runtime/BENCHMARK.md)

### 填充网格的复用边界

`mesh.vertices` 为附件局部静止顶点。`mesh.triangles` 每条路径一组，每组三元组索引共享顶点。填充路径必须有三角形，纯描边路径对应空组，整个缓存至少包含一个三角形。编译时拒绝无效维度、越界索引、非有限坐标和静止面积为零或非有限的面。蒙皮网格每顶点一行独立的 `mesh.weights`，沿用点池的权重校验和逆绑定矩阵。刚体网格权重为空。

缓存按附件、路径拓扑和填充规则生成。导出器验证适用范围内的轮廓、自交、填充与细分误差，修改拓扑或填充规则时重建对应缓存。每次取样只查当前附件。换画后可用新附件自己的缓存，隐藏或缺省缓存时为 `MeshPose::Uncached`。每帧依次检查以下条件，失败时输出 `Retessellate(原因)`，后端使用当前世界路径与填充规则重细分。[取样实现](../../animation-runtime/animation-player/src/geometry.rs)

1. `Morph` 表示有非空偏移表的局部形变权重非零。v1 网格只保存静止顶点和骨骼权重。
2. `Pose` 表示超出 `poseRanges[]` 的关节局部绝对角度闭区间 `{joint, rotation:[min,max]}`，角度保留圈数。对点池或网格有正权重的关节及其祖先，未声明的角度限定在静止值，局部平移和缩放也限定在静止值。刚体只检查显式声明的角度。
3. `Scale` 表示缩放越出有限正闭区间 `scaleRange:[min,max]`。刚体取插槽世界变换，蒙皮逐一取有正权重的关节世界变换乘逆绑定。每个线性部分的两个奇异值乘以宿主每世界单位像素数都须在区间内。`Instance::set_display_scale` 设置此正数，默认 1。
4. `FlippedOrDegenerate` 表示顶点或有向面积非有限、面积归零或符号与对应静止三角形相反。两种静止绕向都有效。通过检查才返回 `Reuse` 的世界顶点和只读共享索引。

AOJIAO-4 在 500 实例下测得单独复用网格的 CPU 中位数为 0.049 ms，逐帧重细分为 1.642 ms。120° 时轮廓距离只有 0.28 px，仍有两个面翻转。运行时回归将同一袖口的 62 个路径点和 74 个网格顶点经过二进制往返，检查 90° 复用、120° 回退及表面挂点误差。[袖口回归](../../animation-runtime/animation-bench/src/codec.rs)

### 取样与合成

- **时间**使用资产声明的每秒刻度数。片段时长、关键帧和区间边界用整数刻度，连续属性可在刻度之间取样。时间基须能精确表达所用曝光边界。例如每秒 24000 刻度时，24 fps 每帧 1000 刻度，24000/1001 fps 每帧 1001 刻度。
- **嵌套**默认从父级时间减去入场时刻，乘以速率，再加起始偏移。循环映射到 `[0, 时长)`，单次播放保持末姿势，固定帧直接取指定时刻。游戏可显式传入独立时间。嵌套、时间来源和空间父级分别记录。[父子时间实例](2d-animation.md#嵌套时间轴的编辑体验)
- **连续通道**指定采样器和目标属性。采样器的输入为局部时间或具名标量参数，支持保持、线性和贝塞尔插值。键值按输入严格递增排列，范围外保持端点。角度允许多圈旋转。标量参数也可以作为形变权重，例如把风力映射到披风的弯曲程度。
- **离散通道**使用左闭右开的曝光区间 `[开始, 结束)`。同一片段中同一插槽的曝光不能重叠。空档使用默认附件，显式空附件才隐藏。单次播放在片段终点保持最后的可见区间和连续曲线终值。
- **动作混合**由宿主按顺序给出片段、时间、影响范围和权重。从静止姿势开始，按权重混合所覆盖的连续属性。离散属性由宿主指定的片段提供。完成局部姿势混合后，按依赖求解约束和世界变换，再计算形变与挂点。
- **合成**按定义中的插槽顺序和附件中的路径顺序绘制。绘制后端在保持遮挡和填充结果的范围内批处理。
- **标记**由宿主单独查询。首版标记属于宿主播放的具名片段，正向查询 `(上次时间, 本次时间]`。循环按累计时间展开。直接取样只返回画面与挂点，重复取样具有相同结果。

### 进阶绑定与实例输入

定义的可选字段 `rig` 保存三类绑定。每次取样都从基础姿势重新计算，顺序如下。

1. `layers` 按声明顺序叠加。每项的 `clip` 引用本定义的片段，导出器将工程 `clipId` 转为十进制字符串。仅混合 `mask` 明列关节的连续属性，每个属性取 `(1 - weight) * previous + weight * channel`。基础片段决定曝光、子片段和标记。
2. `twoBoneIk` 按声明顺序求解连续的 `root → mid → tip`。目标 `target.x` 和 `target.y` 引用定义坐标系下的两个标量参数。`clockwise` 指定两段骨骼在 Y 向下坐标系中的转向。越界目标沿目标方向钳制到可达半径，链长为零或父变换奇异时保留混合姿势。`weight` 默认 1，沿最短局部转角混合。完成约束后更新世界变换和挂点。
3. `skins` 按皮肤名和槽 ID 选取槽内附件，使用所选附件的绑定与形变数据。未映射槽沿用原曝光或默认附件，显式空曝光始终隐藏。插槽顺序与 ID 由原定义决定。

宿主按实例路径传入 `RigInputs`。其中 `skin` 选择换装表，`ikWeights` 按末端 ID 覆盖 IK 权重，`layers` 按层 ID 提供独立 `tick`、`looping`、`weight` 和 `parameters`。省略刻度时跟随基础片段，默认保持终值。各层的参数覆盖仅在取样该层时生效。所有权重取值范围为 [0, 1]。[跨端验收工程](../../tools/graphite-animation-export/tests/project/advanced.rs)

## 一致性样例

以下片段取自完整的 v1 资产。全资产每秒 24000 刻度，按 24 fps 从第 0 帧计数。根定义声明标量 `wind`，默认 1、范围 [0, 2]，并定义关节 `arm`、默认附件为 `sleeve` 的插槽 `armArt` 和挂在手上的剑 `sword`。`smear` 是独立手绘画稿。剑元件公开控制火焰摆角的标量属性 `flameTilt`，单位为弧度。[可加载的 swing.json](../../animation-runtime/samples/swing.json)

```json
{
  "name": "swing",
  "duration": 24000,
  "samplers": [
    { "input": "time", "keys": [0, 24000], "values": [-1, 1], "interpolation": "linear" },
    { "input": "time", "timeChannel": "flame", "keys": [0, 12000, 24000], "values": [0, 0.25, 0], "interpolation": "linear" }
  ],
  "channels": [
    { "sampler": 0, "target": "arm", "property": "rotation" },
    { "sampler": 1, "target": "sword", "property": "flameTilt", "scaleBy": "wind" }
  ],
  "exposures": [
    { "slot": "armArt", "start": 12000, "end": 14000, "attachment": "smear" }
  ],
  "children": [
    { "instance": "sword", "clip": "glow", "start": 8000, "offset": 1000, "rate": 1, "mode": "loop", "timeChannel": "glow" }
  ],
  "markers": [
    { "time": 12000, "name": "sword_pass" }
  ]
}
```

剑的 `glow` 片段持续 6000 刻度。下表中的每一行都可以独立跳转，用于检查播放器、编辑器预览和离线导出的一致性。

| 父级刻度 | 手臂弧度 | 可见附件 | 剑光局部刻度 |
| ---: | ---: | --- | ---: |
| 11000 | −1/12 | sleeve | 4000 |
| 12000 | 0 | smear | 5000 |
| 13000 | 1/12 | smear | 0 |
| 14000 | 1/6 | sleeve | 1000 |
| 20000 | 2/3 | sleeve | 1000 |

第 12、13 帧使用同一张夸张画，手臂角度持续变化，剑光正好绕回开头。宿主从 11000 推进到 14000 时查到一次 `sword_pass`。在 12000 反复取样可以检查手绘帧，绘制次数对标记查询结果没有影响。

让两个角色都停在 12000。一个沿用默认风力，另一个将 `wind` 设为 2。两把剑的火焰摆角应分别为 0.25 和 0.5 弧度，两名角色的手臂和剑光仍与表中同一行一致。

## G2DA v1 二进制交付

`Binary` 与 `Json` 实现同一 `AssetCodec`。全部标量为小端，字段紧密排列。偏移以文件首字节为 0，长度以字节计。文件依次包含 24 B 文件头、各块载荷和位于文件尾的目录。[容器与错误类型](../../animation-runtime/animation-asset/src/binary.rs) · [字节布局和损坏流测试](../../animation-runtime/animation-asset/tests/binary.rs)

| 记录 | 字段顺序（记录内偏移、类型、含义） |
| --- | --- |
| 文件头，24 B | 0 `[u8;4]` 魔数 `G2DA`，4 `u32` 版本 1，8 `u32` 正整数时间基，12 `u32` 目录项数，16 `u64` 目录起点 |
| 目录项，32 B | 0 `u16` 类型，2 `u16` 块版本 1，4 `u32` 标志（1 必需，0 可选），8 `u64` 载荷起点，16 `u64` 载荷长度，24 `u64` 依赖位图（第 n 位表示依赖类型 n） |

类型唯一。目录长度必须等于项数乘 32。解析器先验证所有载荷都位于头和目录之间，范围不得重叠。未知类型或不支持的块版本按可选标志跳过整个范围，必需时返回 `UnsupportedRequired {kind, version}`。已知块依赖的块必须可解码，缺失时返回 `MissingDependency {kind, dependency}`。校验固定标志和下表的依赖位图，缺少其他必需块返回 `MissingBlock`。已知块必须恰好读完，截断、非法标签、损坏的可选网格或尾随数据均报错。结构解码后再由 `Player::compile` 校验引用、层级、时间和几何语义。

### 块载荷

每个块内的元件、插槽、附件和片段沿用声明顺序，跨块按序对应。表中 `T[]` 表示 Borsh 的 `u32` 个数和连续记录，`T?` 为 `u8` 标签 0（空）或 1（后接 T）。字符串为 UTF-8 字节数组，定长数组直接写元素。枚举标签为从 0 起的 `u8`，记录字段与枚举项按模型声明顺序编码。表中“逐个”遍历使用其他块已给出的数量，省去重复计数。[块读写](../../animation-runtime/animation-asset/src/binary/payload.rs) · [资产记录](../../animation-runtime/animation-asset/src/lib.rs) · [几何记录](../../animation-runtime/animation-asset/src/geometry.rs)

| 类型 | 必需 | 依赖位图 | 记录顺序 |
| --- | --- | --- | --- |
| 0 元件索引与接口 | 是 | `0x00` | `root, definition[]`。每定义为 `id, Parameter[], Socket[], Instance[], (name, duration)[]`，末项为片段索引 |
| 1 画稿 | 是 | `0x01` | 逐定义写 `slot[]`。每槽为 `id, joint?, local, defaultAttachment?, attachment[]`。每附件为 `id, points[], Morph[], Path[], SurfaceSocket[]` |
| 2 骨架与绑定 | 是 | `0x03` | 逐定义写 `Joint[]`，再按该定义的插槽和附件顺序逐附件写 `Skin?` |
| 3 连续轨道 | 是 | `0x05` | 全块一个精度标签，随后逐定义逐片段写 `sampler[], Channel[]` |
| 4 离散事件 | 是 | `0x03` | 逐定义逐片段写 `Exposure[], Child[], Marker[]` |
| 5 填充网格 | 否 | `0x06` | 逐定义逐插槽逐附件写 `MeshCache?`。所有附件都没有缓存时编码器省略此块 |
| 6 进阶绑定 | 使用时必需 | `0x0f` | 逐定义写 `TwoBoneIk[], skins, MotionLayer[]`。`skins` 为按名称排序的 `(皮肤名, (槽 ID, 附件 ID)[])[]`。所有定义都没有进阶绑定时省略此块。旧读取器遇到此块返回 `UnsupportedRequired` |

时间基、时长、时间键、曝光和入场端点、标记刻度均为 `u32`，子片段偏移为 `i32`，速率为 `f64`，循环模式依次为 `once, loop, fixed`。宿主查询标记时以 `u64` 累计跨圈刻度。路径、表面挂点、关节和三角形的索引为 `u32`，已有 `PointOffset.point` 和 `Channel.sampler` 的索引载荷按 Borsh 的 `usize` 规则为 `u64`。坐标、变换、颜色以外的样式标量、参数标量、权重和范围使用 `f64`。

采样器顺序为 `input, timeChannel?, interpolation, keys[], values[], handles[]`。插值标签依次为 `hold, linear, cubic_bezier`。`input = time` 时键为稀疏 `u32`，参数域键一律为 `f64`，保留相邻输入。连续块精度 0 为默认 `f32`，1 为 `f64`，只影响值和每段两对归一化控制柄坐标。解码提升到 `f64` 求值，编码溢出返回 `Track`。默认精度按 IEEE 754 单精度舍入，误差预算按最终轮廓与挂点验证。超出预算时用 `Binary::encode_with_precision(asset, Precision::F64)`。AOJIAO-4 缓动挥剑中稀疏单精度最大轮廓误差约 0.0000034 px，60 Hz 线性重采样为 1.77 px。离散区间、子时钟与标记保持原始精度。[往返测试](../../animation-runtime/animation-player/tests/binary.rs)

### 体积与加载实测

在 `animation-runtime/` 执行 `taskset -c 2 cargo run --release --locked -p animation-bench -- --codec`。Intel Core i7-1355U，WSL2 Linux 6.18.58.1，rustc 1.98.1。每项预热 60 次，测 360 批，每批 16 次取平均，表中为首轮单线程 CPU 时间 p50 / p95，单位 µs。输入字节在内存中，含分配和释放。加载列从解码到 `Player::compile`，计时范围外准备编码和读取文件。[基准代码](../../animation-runtime/animation-bench/src/codec.rs)

| 资产 | 编码 | 整份字节 | 解码 µs | 解码加编译 µs |
| --- | --- | ---: | ---: | ---: |
| 原始挥剑 | 样例 JSON | 3003 | 15.010 / 24.415 | 24.577 / 54.076 |
| 原始挥剑 | 紧凑 JSON | 2748 | 19.126 / 42.217 | 27.592 / 86.541 |
| 原始挥剑 | G2DA f32 | 1659 | 6.083 / 8.818 | 16.505 / 35.784 |
| 原始挥剑 | G2DA f64 | 1679 | 6.213 / 12.628 | 13.426 / 23.297 |
| 缓动挥剑与蒙皮袖口 | 紧凑 JSON | 16890 | 90.639 / 160.934 | 106.213 / 201.537 |
| 缓动挥剑与蒙皮袖口 | G2DA f32 | 8284 | 15.632 / 24.934 | 28.961 / 49.168 |
| 缓动挥剑与蒙皮袖口 | G2DA f64 | 8392 | 16.512 / 27.129 | 29.486 / 54.164 |

紧凑 JSON 使用 `serde_json::to_vec` 序列化完整模型，含默认字段。袖口场景在 AOJIAO-4 的缓动变体上加入两条预插点曲线链、蒙皮、表面挂点和 72 个缓存三角形。第二轮字节数相同，袖口紧凑 JSON 与 G2DA f32 的加载中位数为 119.489 与 31.303 µs，原始挥剑样例 JSON 与 G2DA f32 为 24.684 与 16.619 µs。
