# Graphite 实施记录

长期路线保留提交 `96f216569` 的计划原稿。近期路线随里程碑调整。本页按日期追加交付、验证结果和设计调整，各条目中的“下一步”反映当时的安排。[长期路线](ROADMAP.md) · [近期路线](ROADMAP-NEXT.md) · [并行开发基线](#并行开发基线)

## 2026-12-29 · 规划与原型准备

本地分支 `docs/animation-ai-roadmap` 基于 `fork/master` 的 `b6437516f` 创建。提交 `96f216569` 收录总计划和两份动画设计草案。[项目仓库](https://github.com/aojiaoxiaolinlin/Graphite)

| 目标 | 本次完成 | 验证与进度 |
| --- | --- | --- |
| AI 操作绘图 | 梳理了现有 Web 驱动、图层标识、坐标变换、图形操作和文档事务。定义了选区改色与分层短剑两个验收场景 | 现有控制协议 5 项、Web 驱动 9 项单元测试通过。按对象 ID 编辑的接口及其端到端验证待开发。[驱动](tools/web-editor-driver/README.md) |
| 手绘与角色动画 | 确定了元件复用、默认跟随父时间、手绘替换、骨骼挂点和无脚本资产的设计 | 完成设计草案。时间轴和绑定功能待实现。[动画创作设计](node-graph/rfcs/2d-animation.md) |
| 原生动画格式 | 编写了挥剑片段的数据样例和预期结果 | 用独立计算复核了 5 个取样时刻、两组风力输入和标记区间边界。二进制编码、播放器及 Bevy 性能测试待实现。[一致性样例](node-graph/rfcs/2d-animation-format.md#一致性样例) |

### 桌面与 Web 架构核查

运行 `cargo run --locked help` 并沿启动器和打包代码核对了三个入口。直接查看 `desktop/Cargo.toml` 时会看到 CEF 默认特性。仓库启动器构建 egui 版本时显式关闭默认特性并启用 `ui_egui`。[启动器](tools/cargo-run/src/lib.rs) · [桌面打包](desktop/bundle/src/common.rs) · [桌面特性](desktop/Cargo.toml)

| 入口 | UI | 编辑与渲染 |
| --- | --- | --- |
| `cargo run` | Svelte 和 TypeScript | 浏览器通过 Wasm 调用 Rust 编辑器。[前端](frontend/README.md) |
| `cargo run desktop` 或 `cargo run desktop-egui` | Rust egui | 桌面宿主持有 Rust 编辑器，egui 使用类型化消息交换状态。[egui 适配](desktop/src/ui/egui.rs) |
| `cargo run desktop-cef` | CEF 嵌入 Chromium，复用 Web 界面 | 桌面宿主持有 Rust 编辑器，界面消息经编解码传递。当前配置关闭了 CEF 界面的加速绘制。[CEF 适配](desktop/src/ui/cef.rs) · [加速选项](desktop/ui-cef/src/platform.rs) |

桌面端通过 `UiBackend` 接收界面事件。画布和 UI 分别提供纹理，wgpu 在窗口中合成。视口启用直接输入时，指针事件可以送到编辑器，弹出菜单、文本编辑或遮挡区域则由 UI 接管。输入层还读取数位笔压感和倾斜数据。[UI 接口](desktop/src/ui.rs) · [桌面编辑器](desktop/wrapper/src/lib.rs) · [输入路由](desktop/src/input.rs) · [合成着色器](desktop/src/render/composite_shader.wgsl)

### 架构建议与待验证事项

建议先用现有 egui 做桌面交互，浏览器沿用 Svelte，开发重点放在共享 Rust 内核。把选区查询、路径与样式修改、撤销事务、动画取样和 AI 对象操作设计成可以脱离窗口测试的接口。界面负责输入交互和显示，按需接收可见轨道、局部属性变化和预览。第一项跨端验收是同一选区改色操作在桌面和浏览器产生一致的图层结果与撤销历史。

**GPUI 评估时机**取决于实际交互负载。当前 egui 0.37.0 与桌面宿主共用 wgpu 设备和队列，直接返回 UI 纹理。GPUI 提供自己的窗口、输入和绘制接口。核查的 GPUI 提交 `65540dc3` 使用 wgpu 31.0.1，Graphite 锁定 30.0.1。若沿用现有纹理合成方案，需要验证版本协调、设备共享、输入法与焦点切换。[egui 渲染器](desktop/ui-egui/src/renderer.rs) · [依赖锁定](Cargo.lock) · [GPUI 平台接口](https://github.com/zed-industries/gpui/blob/65540dc32469966a7504550f8c730b05b355ec56/crates/gpui/src/platform.rs) · [GPUI 依赖](https://github.com/zed-industries/gpui/blob/65540dc32469966a7504550f8c730b05b355ec56/Cargo.toml)

本次完成启动命令和源码核查。待画笔和时间轴可操作后，使用同一份画稿、窗口尺寸和缩放比例，分别测试连续快速落笔、拖动时间轴、播放时更新 AI 面板，记录输入到画面呈现的延迟、帧耗时分布、内存和界面消息量。若性能分析定位到 UI 布局、绘制或事件调度，再用同一份轨道数据做 GPUI 时间轴原型对比。

### 验证命令

```sh
cargo run --locked help
cargo test --locked -p control-protocol -p web-editor-driver
```

## 2026-12-29 · 第一步，读取选区并批量改色

在 `feature/selection-editing` 分支实现了共享 Rust 编辑接口和 Web 端 Wasm 入口。调用方可以从当前选区挑出一个或多个图层，设置同一种纯色。写入复用编辑器的填色操作和文档事务，一次撤销可恢复整批图层。[Rust 接口与测试](editor/src/selection.rs) · [Web 入口](frontend/wrapper/src/selection.rs)

- `readSelection()` 按图层面板顺序返回文档 ID、内容版本、图层与父级 ID、名称、可见性、继承锁定状态、填色类型及可编辑性。ID 和版本使用字符串。`documentBounds` 和 `viewportBounds` 是最近一次求值的几何范围，尚无结果时为 `null`。
- `setSelectionFill()` 接收 `#rrggbb` 或 `#rrggbbaa`，成功后返回更新的选区快照。写入前校验活动文档、版本和全部目标。目标离开选区、继承了锁定、使用外部连线控制填色或与其他图层共用填色节点时，整批请求会被拒绝。画师正在编辑或预览历史时，调用方应等操作结束再读选区。
- 局部预览由调用方在画布渲染完成后截取。将 `viewportBounds` 两个角点加上 `[data-viewport]` 的页面原点，裁剪至视口可见范围。描边和特效可能需要额外留边。

### 在 Web 开发版试用

运行 `cargo run`，在画布中画一个矩形并选中，待画面稳定后在浏览器开发者控制台执行以下代码。可用编辑器的撤销和重做快捷键核对结果。

```js
const { readSelection, setSelectionFill } = await import("/wrapper/pkg/graphite_wasm_wrapper.js");
const { documentId, revision, layers } = readSelection();
console.table(layers);
if (layers.length === 1 && layers[0].canSetFill) {
    setSelectionFill({ documentId, revision, layerIds: [layers[0].id], color: "#d4a639" });
}
```

### 验证结果

- 4 项选区测试与 15 项现有填色工具测试通过。覆盖同名图层、多选撤销与重做、共享填色、父级锁定、版本冲突、切换文档、失效选区、重复 ID、无效颜色和事务占用。
- 编译 WebAssembly 后，在 Chromium 153 中通过鼠标创建矩形并调用上述接口。选区截图中心像素从 `#ffffff` 变为 `#d4a639`。旧版本请求被拒绝。快捷键撤销和重做后，局部截图分别与改色前后逐字节一致。

```sh
cargo test --locked -p graphite-editor --lib -- selection::tests fill_tool::
```

下一步是让同一套接口支持描边与精确移动，验证变换过的父级下如何将文档坐标映射到图层。桌面端调用、MCP 和自然语言助手仍待接入。

## 2026-12-29 · 第二步，描边与文档坐标变换

`editSelection()` 可以在一次操作中给指定图层改填色、调描边、移动、缩放和旋转。一次撤销恢复整批修改。`setSelectionFill()` 继续接受第一步的请求格式。[Rust 接口](editor/src/selection.rs) · [坐标变换](editor/src/selection/transform.rs) · [Web 入口](frontend/wrapper/src/selection.rs)

### 在 Web 开发版试用

选中矩形，待画面稳定后，在开发者控制台运行以下示例。矩形会变成金色、加上深蓝描边，沿文档横轴放大 25%、纵轴缩小 20%，绕中心顺时针旋转 30°，再向右移动 80、向上移动 40 个文档单位。

```js
const api = await import("/wrapper/pkg/graphite_wasm_wrapper.js");
const selection = api.readSelection();
if (selection.layers.length && selection.layers.every(layer => layer.canSetFill && layer.canSetStroke && layer.canTransform)) {
    api.editSelection({
        documentId: selection.documentId,
        revision: selection.revision,
        layerIds: selection.layers.map(layer => layer.id),
        fill: "#ffc24e",
        stroke: { color: "#213d77", width: 15 },
        transform: { scale: [1.25, 0.8], rotationDegrees: 30, translate: [80, -40] },
    });
}
```

- **描边**可单独设置颜色或宽度，已有描边保留端点、拐角和虚线等参数。创建描边时，省略颜色默认用黑色，省略宽度默认用 2 个单位。宽度为零时隐藏描边。`readSelection()` 返回 `stroke.paint` 和 `stroke.width`，缺少描边节点时 `stroke` 为 `null`。
- **定位**默认使用请求中所有目标的几何包围盒中心作为共同支点，`pivot: [x, y]` 可以指定支点。`position: [x, y]` 将支点放到绝对位置，`translate: [dx, dy]` 表示相对位移。两者选其一或同时省略。负缩放表示镜像。父子图层同时入选时，子图层继承父级的几何变换一次。
- **读取结果**时，`geometryPending: true` 表示编辑器正在计算新画面。等下一帧再调用 `readSelection()`，直到该标志为 `false` 后使用边界或提交下一次变换。样式读取与几何求值可以分别进行。
- **写入保护**在开启事务前检查整批参数和目标。线宽为负、缩放为零、输入由节点连线驱动或目标操作会改动共享节点时，接口会报告错误。调用方可以先查看 `canSetFill`、`canSetStroke` 和 `canTransform`。

### 验证结果

- 运行 `cargo test --locked -p graphite-editor --lib`，1,258 项通过，2 项按测试设置跳过。9 项选区测试覆盖父级旋转与非等比缩放、父子同时入选、保留虚线样式、连线和共享节点保护、无效请求及整批撤销。
- 在 Chromium 153 中实测上述组合编辑，核对几何中心位移、旋转后的包围盒、填色和描边。移开鼠标后，撤销和重做的局部截图与操作前后分别逐字节一致。另验证了绝对定位、过期请求和第一步的填色接口。

下一步是从空白画布创建具名的矩形、椭圆与贝塞尔路径。当前可通过 Rust 内核和 Web 开发版接口操作选区。桌面端调用和模型接入仍待开发。

## 2026-12-29 · 第三步，从空白画布创建可编辑图层

Rust 的 `Editor::create_shapes` 和 Web 的 `createShapes()` 可以一次创建多个具名图层。返回的 Web 选区快照包含新图层的 ID，顺序与请求和图层面板从上到下一致。用这些 ID 可以接着调用 `editSelection()` 修改其中的部件。整批创建占一条撤销记录。[创建接口](editor/src/selection/create.rs) · [Web 入口](frontend/wrapper/src/selection.rs) · [测试](editor/src/selection/create/tests.rs)

### 在 Web 开发版创建三层短剑

新建默认的 1920 × 1080 画板，等 `readSelection().geometryPending` 为 `false` 后在开发者控制台执行。按 `A` 切换到路径工具，可以拖动剑尖和护手的控制柄。

```js
const api = await import("/wrapper/pkg/graphite_wasm_wrapper.js");
const { documentId, revision } = api.readSelection();
const stroke = { color: "#1c2846", width: 12 };
const sword = api.createShapes({
    documentId, revision,
    shapes: [
        {
            name: "护手", fill: "#ffbe54", stroke,
            geometry: { type: "path", start: [740, 560], closed: true, segments: [
                { type: "cubic", control1: [850, 660], control2: [1070, 660], to: [1180, 560] },
                { type: "line", to: [1140, 680] },
                { type: "quadratic", control: [960, 750], to: [780, 680] },
            ] },
        },
        {
            name: "剑身", fill: "#b4edf2", stroke,
            geometry: { type: "path", start: [960, 80], closed: true, segments: [
                { type: "line", to: [1040, 230] }, { type: "line", to: [1020, 660] },
                { type: "line", to: [900, 660] }, { type: "line", to: [880, 230] },
            ] },
        },
        {
            name: "剑柄", fill: "#463575", stroke,
            geometry: { type: "rectangle", center: [960, 810], size: [90, 250] },
        },
    ],
});
console.table(sword.layers);
```

- **坐标与画板**。位置均为文档坐标。无限画布插入根层，单画板文档插入该画板，多画板文档需传入 `artboardId`。选中目标画板后可以从选区快照读取它的 `id`。切换选区时文档版本可能相同，显式指定 ID 可以固定插入位置。
- **几何**。矩形使用 `center` 和 `size`，圆使用 `center` 和 `radius`，椭圆使用 `center` 和 `radii`。三者保留原生参数节点。路径从 `start` 开始，依次连接直线、二次或三次贝塞尔曲线。默认开放，`closed: true` 将末端连回起点。
- **样式**。`fill` 和 `stroke` 可以分别指定。两者都省略时，开放路径默认使用宽度为 2 的黑色描边，其他图形默认填黑色。样式的颜色和宽度沿用第二步的写法。
- **整批校验**。文档或版本已变、画板锁定或隐藏、名称为空、尺寸无效、坐标或样式有误时，创建请求会在开启事务前返回错误。重复提交已成功的请求会触发版本检查。创建后等待 `geometryPending` 变为 `false` 再读取几何范围。

### 验证结果

- 运行 `cargo test --locked -p graphite-editor --lib`，1,263 项通过，2 项按测试设置跳过。新增 5 项测试，覆盖多画板定位、非等比缩放和旋转、原生节点类型、整批撤销与重做、无效输入、`.gdd` 保存重开和单点移动。
- 在 Chromium 153 中运行上面的三层示例并验证一次撤销。另用 21 层短剑验证圆、椭圆、开闭路径和同名图层，按 ID 单独修改护手颜色。整批创建撤销和重做的局部截图与对应画面逐字节一致。
- 下载 `.graphite` 并重开后，21 个图层的 ID、名称、顺序和局部截图均一致。另开浏览器会话使用路径工具拖动剑尖，剑身上边界从 60 移至约 18.31，下边界保持 660。撤销后恢复原版本。

下一步是让调用方按 ID 读取和修改路径锚点与控制柄，并将剑尖调整和护手改色放进同一次撤销。分组、桌面端调用和 MCP 接入仍待开发。

## 2026-12-29 · 第四步，按 ID 调整锚点和控制柄

共享 Rust 编辑器新增 `Editor::read_selection_paths` 和 `Editor::edit_selected_layers`。调用方可以一次读取多条选中路径，按图层分别修改锚点、控制柄、填色和描边。整批操作使用同一条撤销记录。[路径接口](editor/src/selection/path.rs) · [Web 入口](frontend/wrapper/src/selection.rs) · [测试](editor/src/selection/path/tests.rs)

### 拉长剑尖并给护手改色

运行第三步的三层短剑示例。用路径工具拖动护手一侧的锚点，选中剑身和护手，等 `geometryPending` 变为 `false`。以下示例读取最新版本，把剑尖上移 37 个文档单位，把两侧刃线改为三次贝塞尔曲线，并把护手填色改为金色。按一次撤销可回到手调护手后的版本。

```js
const api = await import("/wrapper/pkg/graphite_wasm_wrapper.js");
const { documentId, revision, layers } = api.readSelection();
const blade = layers.find(layer => layer.name === "剑身");
const guard = layers.find(layer => layer.name === "护手");
const [path] = api.readSelectionPaths({ documentId, revision, layerIds: [blade.id] });
const tip = path.anchors.reduce((a, b) => a.position[1] < b.position[1] ? a : b);
const left = path.segments.find(segment => segment.endId === tip.id);
const right = path.segments.find(segment => segment.startId === tip.id);
const [x, y] = tip.position;
api.editSelectedLayers({
    documentId, revision,
    edits: [
        {
            layerId: blade.id,
            anchors: [{ id: tip.id, position: [x, y - 37] }],
            segments: [
                { id: left.id, controls: [[x - 78, y + 96], [x - 35, y + 20]] },
                { id: right.id, controls: [[x + 35, y + 20], [x + 78, y + 96]] },
            ],
        },
        { layerId: guard.id, fill: "#f9ad32" },
    ],
});
```

- **按需读取**。`readSelection()` 的 `canEditPath` 表示当前图层的路径是否可写。`readSelectionPaths()` 按 `layerIds` 请求顺序返回路径，锚点和线段 ID 在所属图层内使用。`startId` 和 `endId` 引用锚点，`beginsPath` 标记每条子路径的第一段。例子用名称查找这份示例中特定的图层，同名图层可直接用快照中的 ID 指定。
- **坐标与控制柄**。`position` 和 `controls` 均使用文档绝对坐标。省略一条线段时，控制柄跟随锚点移动。指定线段时，`controls` 依绘制方向列出全部控制点，传入 0、1、2 个点分别生成直线、二次、三次曲线。单独改动平滑点一侧的控制柄会解除平滑联动，对侧保留原位置。
- **编辑范围**。路径读写面向选区内的原生 Path 节点。共享或锁定的路径可读取，写入会被拒绝。参数化图形仍可通过图层接口改色和变换。画师改动文档后，调用方需要重新读取选区版本和目标路径。无效 ID、重复目标、非有限坐标和待求值的路径会使整批请求在写入前失败。

### 验证结果

- 运行 `cargo test --locked -p graphite-editor --lib`，1,270 项通过，2 项按测试设置跳过。新增 7 项路径测试，覆盖旋转、镜像和非等比缩放的父级，锚点与控制柄同时定位，平滑联动、重复 ID、锁定和共享节点、保存重开与整批撤销。
- 在 Chromium 153 运行第三步和第四步的连续示例。再打开 21 层短剑，用路径工具把护手左端从 `[739, 558]` 拖到约 `[712.32, 527.98]`。旧版本请求被拒绝。重新读取后在一次操作中把剑尖从 `[960, 60]` 移到 `[960, 23]`、调整两侧曲率并将护手改成金色。逐项比对护手的锚点、线段和控制柄，与手调后的数据完全一致。
- 一次撤销恢复手调后的画面，重做和重新打开 `.graphite` 文件后的局部截图均与操作后的画面逐字节一致。重开后核对了剑身和护手的图层 ID、锚点 ID、线段 ID 和控制点位置。

下一步是按 ID 对选中的部件分组并命名，验证整组变换和撤销时各图层的相对位置，检查组内路径能否继续逐点编辑。桌面端调用、MCP 和模型接入仍待开发。

## 2026-12-29 · 原生编辑器控制与回归测试

日常绘图和动画内核迭代优先运行涉及的 Rust 测试，再用原生驱动重放操作。修改脚本中的场景、坐标、断言或输入文件后，直接运行脚本。修改编辑器或驱动 Rust 代码后重建原生程序。涉及 Wasm 接口、Svelte 交互或浏览器文件行为时再用 Web 驱动验收。桌面窗口、输入路由和界面合成由桌面端验收。[原生驱动](editor/examples/native-driver/main.rs) · [短剑场景](editor/examples/native-driver/sword.py)

### 从仓库根目录运行

首次构建需要 Rust 工具链，运行时需要 wgpu 可用的图形适配器，支持 Mesa lavapipe 软件 Vulkan。短剑场景只用 Python 3 标准库。默认使用临时目录，传入 `--output` 可保留工程和各步 PNG。

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 cargo build --locked -j 4 -p graphite-editor --example native-driver
python3 editor/examples/native-driver/sword.py --output target/native-sword
```

原生程序可以保持一个会话，标准输入输出各用一行 JSON 传递一条命令和一条结果。脚本等待命令完成后再发下一条。以下例子用矩形工具绘图并导出 PNG。

```sh
target/debug/examples/native-driver <<'JSONL'
{"type":"newDocument","name":"Rectangle"}
{"type":"drag","tool":"rectangle","from":[-70,-60],"to":[20,40]}
{"type":"exportPng","path":"target/native-rectangle.png"}
JSONL
```

- `newDocument` 创建无限画布，`openDocument` 打开本地文件。`saveDocument` 和 `exportPng` 向 `path` 写入工程或当前画稿。驱动使用独立的内存文档存储和 512 × 512 视口，PNG 按画稿范围导出。
- `drag` 根据文档坐标生成原生指针事件，支持 `select`、`path`、`rectangle`、`ellipse` 和 `freehand`。`selectAll` 沿用编辑器的全选规则，`selectLayers` 接受 `layerIds` 数组，`undo` 和 `redo` 操作该会话中的历史记录。
- `readSelection`、`readSelectionPaths`、`createShapes`、`setSelectionFill`、`editSelection` 和 `editSelectedLayers` 直接调用共享 Rust 接口。把前面示例的请求字段和 `type` 放在同一对象内，使用上一次回包里的 `documentId`、`revision` 和对象 ID。
- 成功时 `ok` 为 `true`，`result` 是求值完成后的选区快照或请求的路径数组。输入错误时 `ok` 为 `false`，读取 `error` 后可在当前进程继续。单条命令等待超时会结束会话。

### 原生验证结果

- 同一原生进程连续执行 6 轮三层短剑场景。每轮建图，模拟路径工具拖动护手，拒绝旧版本请求，按 ID 调整剑尖和护手颜色，撤销、重做、保存并重开。每轮导出 5 张 PNG，逐字节比对手调与撤销、组合编辑与重做、组合编辑与重开后的画面，并核对路径数据。
- 本机已有构建产物时，含进程启动的首轮约 1.23 秒，后 5 轮中位数约 0.52 秒。对同一选区连续查询 100 次，含 JSON 往返平均约 0.68 毫秒。构建和全量单元测试另计。
- 原生驱动打开此前 Web 版保存的 21 层短剑并导出 PNG。另验证错误输入、无效选择、保存失败后重试以及打开无效文件后继续操作。编辑器库测试 1,270 项通过，2 项按设置跳过。

## 2026-12-30 · 第五步，按 ID 分组并命名

`feature/selection-editing` 的本地提交 `edb5e1bb6` 包含前四步和原生驱动。图层组织工作从该提交切出 `feature/layer-grouping`，可以单独审阅两个分支之间的改动。

共享 Rust 接口 `Editor::group_selection` 和原生驱动命令 `groupSelection` 接收 `documentId`、`revision`、`layerIds` 和 `name`。目标为选区内同一父级下的一个或多个普通图层或组。新组占据最上方目标的位置，成员沿用图层面板顺序。选择不相邻的成员时，夹在其中的其他图层会排到新组下方。创建组和命名合为一次撤销。[分组实现与测试](editor/src/selection/group.rs) · [原生驱动](editor/examples/native-driver/main.rs)

成功后选区只包含新组。快照的 `childIds` 按面板顺序列出直接子层，可交给 `selectLayers` 继续修改组内路径。画板、跨父级、重复 ID、锁定、空名称和过期版本会在写入前被拒绝。此阶段的命令入口为共享 Rust 内核和原生驱动。

### 原生验证结果

- 在仓库根目录按上一节命令构建驱动，然后运行 `python3 editor/examples/native-driver/sword.py --output target/grouped-sword`。三层短剑按逆序提交 ID，分组前后的 PNG 逐字节一致。一次撤销和重做后整组平移，再调整剑尖。重开 `grouped.graphite` 后核对组名、成员顺序和路径数据。[可重放场景](editor/examples/native-driver/sword.py)
- 另用 21 层短剑将护手、剑身和剑柄分别成组，再嵌入“短剑”组。整组旋转 25°、缩放至 88% 后，撤销恢复原图，重做与保存重开的 PNG 逐字节一致。运行时 ICU4X 提示缺少中日文分词模型，中文组名可保存和读取。
- `cargo test --locked -p graphite-editor --lib` 通过 1,272 项，按设置跳过 2 项。选区相关 23 项均通过。


## 2026-12-30 · 第六步，文档级对象操作协议（无侵入读树、跨选区编辑、图层/路径原语与幂等）

基于 `develop`（`47af8aa9d`）完成 AOJIAO-1，将共享 Rust 编辑内核与原生驱动升级为无侵入的文档级对象操作协议，并同步补齐 Web Wasm 入口。[文档读取与导出](editor/src/selection/document.rs) · [文档对象原语与批处理](editor/src/selection/ops.rs) · [幂等缓存](editor/src/selection/idempotency.rs) · [路径拓扑](editor/src/selection/path.rs) · [Web 入口](frontend/wrapper/src/selection.rs) · [原生驱动](editor/examples/native-driver/main.rs)

- **无侵入文档读取**：新增 `Editor::document_snapshot`（`readDocument`）、`Editor::read_layers`（`readLayers`）与 `Editor::read_paths`（`readPaths`）。在不改动画师当前选区的前提下，返回文档 ID、`revision`、`geometryPending`、`selectedLayerIds` 及完整图层树（含 `kind`、`depth`、`panelIndex`、父子关系、可见性、继承锁定态、文档/视口包围盒、样式摘要与可编辑标志）以及任意图层的原生路径锚点与控制柄。既有 `readSelection` / `readSelectionPaths` 完全向后兼容。
- **按 ID 跨选区编辑与高频原语**：新增 `editLayers`、`groupLayers`、`deleteLayers`、`duplicateLayers` 与 `moveLayers`，全程保持画师选区不被抢占，沿用乐观锁（`documentId` + `revision`）、父级锁定与共享/连线保护及单步撤销：
  - `deleteLayers` 按 ID 批量删除（自动收敛浅层祖先，避免重复删除子节点）。
  - `duplicateLayers` 按 ID 复制图层或组，支持可选新名称、`clientId` 与文档坐标偏移量，返回新图层 ID。
  - `moveLayers` 支持同父级 Z-order 重排及跨父级移动（默认 `preserveVisualTransform: true`，通过新旧父级到文档空间的变换补偿保持视觉位置一致，并校验画板层级规则与防环）。
  - 路径拓扑扩展 `insertAnchors`（`splitSegment` 曲线保形分割或显式文档坐标插点、`appendAnchor` 端点延伸）与 `removeAnchors`（默认 `bridge: true` 桥接相邻节点）。
- **幂等保护与批内引用**：所有写操作支持可选 `requestId`，同一文档会话内重复提交返回缓存的 `WriteOutcome`（`replayed: true`），避免重试导致重复建图或重复偏移。新增 `applyDocumentBatch`，在单一事务/单步撤销内顺序执行建图、分组、改色、复制、删除与重排，支持 `clientId` 与 `$ref` 批内临时引用；任一步失败通过 `AbortTransaction` 整批原子回滚。
- **原生驱动、局部预览与 Web Wasm**：`native-driver` 完整接入上述 JSON Lines 命令，`exportPng` 支持全画稿、指定画板（`artboardId`）、指定图层包围盒（`layerIds` + `padding`）及显式文档矩形（`bounds` + `scaleFactor`）导出。`frontend/wrapper/src/selection.rs` 同步补齐 `groupSelection` 及新增文档级读写与批处理入口。

### 验证结果

- `cargo test --locked -p graphite-editor --lib` 通过 1,276 项，按设置跳过 2 项（其中 `selection::` 共 27 项全部通过，新增跨选区保选区编辑、删/复制/跨父级视觉补偿移动、路径增删锚点、`requestId` 幂等、`clientId`/`$ref` 批处理与失败原子回滚单测）。
- 构建 `native-driver` 后运行既有 `sword.py`（1.26 s）与新增 `document_ops.py`（1.37 s）全部通过，覆盖无选区读树、跨选区编辑、删/复制/跨父级重排、增删锚点、局部/全局 PNG 导出、`requestId` 幂等、单步撤销/重做及 `.graphite` 保存重开逐字节一致。[文档协议回归脚本](editor/examples/native-driver/document_ops.py)
- `cargo check --locked -p graphite-wasm-wrapper` 检查通过，无编译错误或警告。

## 2026-12-30 · 第七步，标准 MCP Server 封装与 AI 矢量绘图端到端闭环（AOJIAO-3）

基于 `develop` 完成 AOJIAO-3，在独立可执行 crate `tools/graphite-mcp/` 中封装标准 stdio JSON-RPC 2.0 MCP Server（零侵入 `editor/` 核心代码），跑通“空白画布起稿 → PNG 预览与文档树检视 → 画师手调 → 版本冲突保护 → AI 跨选区单步精修与幂等重试 → 单步撤销/重做 → `.graphite` 保存重开一致”的完整端到端闭环。[MCP Server](tools/graphite-mcp/src/mcp.rs) · [无头引擎封装](tools/graphite-mcp/src/engine.rs) · [工具 Schema](tools/graphite-mcp/src/schema.rs) · [接入文档与桌面 IPC 方案](tools/graphite-mcp/README.md) · [端到端测试](tools/graphite-mcp/tests/e2e_mcp.py)

- **标准 MCP 协议与会话管理**：实现 `initialize`（协议版本协商 `2025-03-26` / `2024-11-05`）、`notifications/initialized`、`ping`、`tools/list` 与 `tools/call`，严格区分协议错误（JSON-RPC error codes）与工具业务错误（`isError: true`），所有诊断输出至 `stderr` 保持 `stdout` 纯净。支持 `new_document`、`open_document`、`save_document`（原子写入并自动创建父目录）与持久化会话撤销栈。
- **完整工具集（18 个 MCP Tools）**：
  - 无侵入读：`read_document`、`read_layers`、`read_paths`；
  - 跨选区写与批处理：`create_shapes`、`edit_layers`、`group_layers`、`delete_layers`、`duplicate_layers`、`move_layers`、`apply_document_batch`（支持 `clientId`/`$ref` 与 `requestId` 幂等及 `documentId`+`revision` 乐观锁）；
  - 历史与预览：`undo`、`redo`、`export_png`（支持全画稿、画板、`layerIds`+`padding` 局部裁剪或显式 `bounds`+`scaleFactor`，可写本地文件并支持内联返回 MCP `image/png` Base64 内容块供多模态视觉模型自检）；
  - 交互辅助：`select_layers`、`pointer_drag`。
- **接入文档与桌面 IPC 规划**：在 `tools/graphite-mcp/README.md` 提供 Codex / Claude Code / Antigravity 即用配置、完整工具表，并给出下一步对接运行中 `desktop`（egui）同画布实时协作的 `EngineBackend` 抽象与本地 Unix Socket / Named Pipe IPC 接口方案。

### 验证结果

- `cargo test --locked -j 4 -p graphite-mcp` 通过 3 项单元测试（PNG IHDR 尺寸解析、MCP 协议版本协商、工具名称唯一性与 Schema 校验），无编译警告。
- 构建 `graphite-mcp` 后运行 `python3 tools/graphite-mcp/tests/e2e_mcp.py` 全部通过，实测整套端到端闭环耗时 **1.80 s**（含进程启动、握手、5 层 2 组短剑原子起稿、全画稿 233×471 与护手局部 252×87 PNG 导出及 MCP inline image 逐字节核对、画师路径拖动与旧版本拒绝、AI 单步多图层精修与 `requestId` 幂等重放、单步撤销/重做及 10,398 字节 `.graphite` 保存重开像素与路径逐字节一致）。
- 人工目视核查 `01_initial_draft.png`、`01b_guard_crop.png`、`02_artist_dragged.png` 与 `03_ai_refined.png`，分层遮挡、贝塞尔曲线、描边与局部裁剪渲染清晰无缺陷。

## 2026-12-30 · 第八步，程序化绘图与公开参数协议 + AI 绘图高频画质原语（AOJIAO-5）

基于 `develop`（`c40e8425d`）完成 AOJIAO-5，在共享 Rust 内核（`editor/src/selection/`）、`native-driver`、`graphite-mcp` 与 `graphite-wasm-wrapper` 全链路落地程序化节点参数读写、程序化重复修饰挂载以及线性/径向渐变、图层透明度/混合模式与矢量布尔组合原语。[程序化参数模块](editor/src/selection/procedural.rs) · [选区与样式原语](editor/src/selection.rs) · [文档批处理与布尔组合](editor/src/selection/ops.rs) · [单测](editor/src/selection/procedural_tests.rs) · [原生回归脚本](editor/examples/native-driver/procedural_sword.py) · [MCP E2E](tools/graphite-mcp/tests/e2e_mcp.py)

- **程序化节点与公开参数协议**：
  - 在 `readDocument` / `readLayers` 返回的 `DocumentLayer` 中新增 `canEditParameters`、`canAddModifier` 与 `proceduralNodes` 摘要（节点 ID、名称、引用、可编辑性及参数计数）。
  - 新增 `readLayerParameters`：按图层 ID 返回图层水平链路上各节点的结构化参数（`index`、`name`、`valueType`、`value`、`editable`、`reason`），支持 `Number`、`Integer`、`Bool`、`Vec2`、`Color`、`String`、`Enum`，对外部连线/暴露端口或复杂类型标注 `connected` / `unsupported` 并跳过写入。
  - 新增 `editLayerParameters`（并接入 `applyDocumentBatch`）：支持按图层 ID 与节点名/节点 ID 修改参数化图形尺寸及程序化修饰节点参数，单事务单步撤销，沿用 `documentId` + `revision` 乐观锁、锁定/共享节点保护与 `requestId` 幂等。
  - 新增 `addProceduralModifier`（并接入 `applyDocumentBatch`）：支持为图层挂载原生 `Repeat Array`（支持 `direction` 或步距 `spacing` + `angle` + `count`）与 `Repeat Radial`（`startAngle` + `radius` + `count`）程序化重复节点，保存为 `.graphite` 重开后参数继续保持实时可编辑。
- **AI 绘图高频画质原语**：
  - **线性/径向渐变填充**：扩展 `FillSpec` 与 `LayerFill` 支持线性（`linear`）与径向（`radial`）渐变（文档坐标 `start`/`end` 与多色标 `stops`），保留纯色 `#rrggbb` / `#rrggbbaa` 完全向后兼容。
  - **透明度与混合模式**：在 `DocumentLayer` / `SelectedLayer`、建图（`Shape`）及编辑（`editLayers` / `editSelection`）中新增 `opacity`（`0.0..=1.0`）与 `blendMode`（覆盖 `Normal`、`Multiply`、`Screen`、`Overlay`、`Add` 等全部 Graphite 原生混合模式）。
  - **矢量布尔组合**：新增 `booleanLayers`（并接入 `applyDocumentBatch`），支持按 ID 对两个及以上同父级矢量图层执行 `union`、`subtract` / `subtractFront`、`subtractBack`、`intersect`、`difference` 布尔组合并命名结果图层，单事务单步撤销，且生成的 `Boolean Operation` 节点可通过 `editLayerParameters` 动态切换运算类型。
- **全链路同步**：同步接入 `editor/examples/native-driver/main.rs`、`tools/graphite-mcp`（MCP 工具扩充至 22 个，保持 stdio JSON-RPC 2.0 兼容）及 `frontend/wrapper/src/selection.rs`。

### 验证结果

- `cargo test --locked -p graphite-editor --lib -- selection::`：30 项全部通过（新增程序化 `RepeatArray` 挂载/参数读写/单步撤销重做/`.graphite` 保存重开后继续编辑、线性/径向渐变与透明度/混合模式、矢量布尔组合与单步撤销单测）。
- `cargo test --locked -p graphite-mcp`：3 项全部通过。
- `cargo check --locked -p graphite-wasm-wrapper`：通过，无编译错误或警告。
- 端到端回归：
  - `python3 editor/examples/native-driver/document_ops.py` 通过（2.02 s）；
  - `python3 editor/examples/native-driver/procedural_sword.py` 通过（1.16 s），验证渐变剑身、径向高光（`Screen` + `opacity: 0.65`）、布尔月牙剑首及沿剑柄 `RepeatArray` 缠带（`Count` 5→7→9 与间距动态调整）、单步撤销/重做及 `.graphite` 保存重开 PNG 逐字节一致；
  - `python3 tools/graphite-mcp/tests/e2e_mcp.py` 通过（1.83 s），完整覆盖 MCP 22 个工具发现、标准短剑精修闭环以及程序化缠带/渐变/混合模式/布尔运算的 MCP 端到端闭环与 PNG 逐字节校验。

## 并行开发基线

2026-12-30，`feature/selection-editing` 的 `edb5e1bb6` 和 `feature/layer-grouping` 的 `47af8aa9d` 已推送至 fork。分组提交直接接在选区分支之后，`develop` 从 `fork/master@b6437516f` 快进到 `47af8aa9d`，收录最初的路线、前五步和原生驱动。[首个集成基线](https://github.com/aojiaoxiaolinlin/Graphite/commit/47af8aa9d4b4b50d55a54e562e396be8bcb8fb43)

截至 `fdec20afb`，`develop` 在首个基线上合入 6 个 PR。下表按合入顺序列出编辑器与独立运行时两条线的交付。第六至八步记录了编辑器侧的详细验证，运行时的回归和基准随独立工作区维护。[本轮提交范围](https://github.com/aojiaoxiaolinlin/Graphite/compare/47af8aa9d...fdec20afb)

| 合入提交 | 任务与交付 | 核对入口 |
| --- | --- | --- |
| `4fdf4f050` | AOJIAO-1 · 文档树查询、跨选区编辑、幂等重试与批量事务 | [文档操作回归](editor/examples/native-driver/document_ops.py) · [PR #2](https://github.com/aojiaoxiaolinlin/Graphite/pull/2) |
| `306b8b71e` | AOJIAO-2 · 独立 Rust 资产模型、引用校验、嵌套时间映射与确定性取样 | [挥剑回归](animation-runtime/animation-player/tests/swing.rs) · [PR #1](https://github.com/aojiaoxiaolinlin/Graphite/pull/1) |
| `b731f8d4b` | AOJIAO-3 · 独立 stdio MCP 服务，支持原生工程读写、预览和撤销 | [MCP 端到端测试](tools/graphite-mcp/tests/e2e_mcp.py) · [PR #3](https://github.com/aojiaoxiaolinlin/Graphite/pull/3) |
| `c40e8425d` | AOJIAO-4 · 量化挥剑轨道误差、双骨骼弯折失真和多实例细分的 CPU 成本 | [几何基准与复现条件](animation-runtime/BENCHMARK.md) · [PR #4](https://github.com/aojiaoxiaolinlin/Graphite/pull/4) |
| `f4e8aae80` | AOJIAO-6 · G2DA v1 二进制编解码、矢量蒙皮、表面挂点和网格回退判定 | [格式与加载实测](node-graph/rfcs/2d-animation-format.md#体积与加载实测) · [PR #5](https://github.com/aojiaoxiaolinlin/Graphite/pull/5) |
| `fdec20afb` | AOJIAO-5 · 程序化参数、阵列、渐变、透明度、混合模式与布尔运算，MCP 扩展至 22 个工具 | [程序化短剑回归](editor/examples/native-driver/procedural_sword.py) · [PR #6](https://github.com/aojiaoxiaolinlin/Graphite/pull/6) |

下一轮以共享元件、时间轴创作和 Bevy 接入为主线。已合入的独立播放器提供取样对照，编辑器导出与游戏画面的一致性留给下一轮验证。[近期路线与并行分工](ROADMAP-NEXT.md) · [动画创作设计](node-graph/rfcs/2d-animation.md) · [运行时使用说明](animation-runtime/README.md)

## 2026-12-30 · 第九步，AI 角色/道具分层出图闭环测试与动画友好 `.graphite` 样例（AOJIAO-7）

基于 `develop`（`fdec20af`）完成 AOJIAO-7，通过标准 stdio JSON-RPC 2.0 驱动 `graphite-mcp` 跑通面向动画管线的 AI 角色/道具分层出图与质量验收闭环，并沉淀可复现出图剧本、标准图层命名约定文档与 `.graphite` 样例夹具供轨道 B4 直接消费。[动画分层命名约定](tools/graphite-mcp/examples/ANIMATION_LAYER_CONVENTIONS.md) · [MCP 自动出图与验收脚本](tools/graphite-mcp/examples/generate_animation_sample.py) · [标准样例工程](tools/graphite-mcp/examples/animation_sword_sample.graphite) · [MCP 文档](tools/graphite-mcp/README.md)

- **标准动画友好分层 `.graphite` 样例（18 层、3 大语义分组）**：
  - `glow` 组：`flame`（四色标线性渐变 + `Screen` 混合 + `opacity: 0.88`）与 `glow_aura`（径向渐变 + `Screen` 混合）；
  - `sword` 组：`guard`（`Boolean Operation` 布尔减法镂空菱形护手 + 金色线性渐变）、`blade_fuller`、`blade`（三色标金属线性渐变 + 贝塞尔剑尖精修）、`hilt_wrap`（原生 `Repeat Array` 程序化缠带）、`hilt_core` 与 `pommel`（径向渐变剑首）；
  - `arm` 组：`smear`（独立手绘夸张挥剑替换帧，半透明 `Screen` 渐变弧）与 `sleeve` 子组（`sleeve_cuff`、`sleeve_cloth`、`forearm`）。
- **多轮增量修改与协议安全闭环**：
  - 单事务 `apply_document_batch`（`clientId` / `$ref`）原子起稿并校验 `requestId` 幂等重放；
  - 第一轮增量精修通过 `edit_layer_parameters` 动态调整 `hilt_wrap` 的 `Repeat Array` 参数（`Count: 5 → 7`，`Direction: [0, 96] → [0, 108]`），并验证旧 `revision` 写冲突保护与画师选区保持；
  - 第二轮增量精修通过 `edit_layers` 拉长 `blade` 剑尖并调整两侧三次贝塞尔刃线，同时调优 `flame` 渐变色标与透明度，随后验证单步 `undo`/`redo` 像素逐字节一致；
  - 导出全局图（`435×494`）与 6 组局部裁剪预览（`arm`、`sleeve`、`smear`、`sword`、`glow`、`hilt_wrap`），内置纯标准库 PNG 解码器自动校验尺寸、非空 Alpha 覆盖率与色阶丰富度，并验证 `.graphite` 保存重开后全部 18 层树形结构、程序化参数、渐变/透明度/混合模式、路径锚点与渲染 PNG 逐字节一致。

### 验证结果

- `cargo test --locked -j 4 -p graphite-mcp`：3 项单元测试全部通过。
- `python3 tools/graphite-mcp/tests/e2e_mcp.py`：通过（2.54 s）。
- `python3 tools/graphite-mcp/examples/generate_animation_sample.py --output ../aojiao7-output`：通过（5.32 s），产出 `animation_sword_sample.graphite`（18,495 字节）、全局与 6 组部件 PNG 预览及 `manifest.json`；人工目视核查 `01_initial_draft.png`、`03_refined_final.png`、`part_sword.png`、`part_arm.png`、`part_glow.png` 与 `part_hilt_wrap.png`，护手布尔镂空、程序化缠带、渐变剑身、半透明剑光与袖口手臂层次清晰无裁切或花屏。

## 2026-12-30 · 第十步，桌面端 egui 本地 IPC 与 `graphite-mcp` 实时同画布协作（AOJIAO-10）

基于 `develop`（`d486fe04b`）完成 AOJIAO-10，打通 `graphite-mcp` 与运行中 `desktop`（`egui`）编辑器的本地 Unix Domain Socket IPC 实时协作，全程对 `editor/` 与 `document/format/` 零侵入。[MCP 后端抽象](tools/graphite-mcp/src/backend.rs) · [桌面 IPC 监听](desktop/src/mcp_ipc.rs) · [桌面 Wrapper 调度](desktop/wrapper/src/mcp_ipc.rs) · [桌面事件循环接入](desktop/src/app.rs) · [4 步集成验收测试](tools/graphite-mcp/tests/e2e_desktop_ipc.py) · [MCP 文档](tools/graphite-mcp/README.md)

- **`graphite-mcp` 异步后端抽象与双模式接入**：
  - 抽离覆盖全部 22 个 MCP 工具的异步 `EngineBackend` trait，提供默认进程内 `HeadlessBackend` 与基于 Unix Domain Socket 的 `DesktopIpcBackend`（通过 `--connect <socket-or-discovery-json>` 与可选 `--token` 切换）。
  - 结构化 `EngineError` 端到端透传 `SelectionError::Busy` 与 `SelectionError::StaleDocument` 错误码，客户端可清晰区分“画师正在拖动”与“拖动已提交导致版本过期”。
- **`desktop/`（`egui`）薄 IPC 监听与主线程调度**：
  - 新增 `--mcp-ipc [SOCKET_PATH]`、`--mcp-ipc-discovery <JSON_PATH>`、`--mcp-ipc-token <TOKEN>` 与 `--no-single-instance` 启动参数；socket 与发现文件 `{ pid, socketPath, token }` 均以 `0600` 权限创建并在退出时自动清理，支持 bearer token 校验与换行分隔 JSON 帧协议。
  - tokio 监听协程收到请求后经 `AppEventScheduler`（`mpsc` + `EventLoopProxy::wake_up()`）唤醒 winit 主事件循环，在桌面主线程串行执行所有 `Editor` 读写与状态机等待（打开文档、`geometryPending` 结算、原子保存、PNG 导出与帧呈现），立即触发正常 `egui`/`wgpu` 重绘，并保持视口逻辑偏移换算准确。
  - 在桌面呈现路径新增呈现计数与基于 `wgpu_executor.download_region` 的视口纹理 GPU 像素回读，用于真实校验桌面窗口已呈现的画布画面。

### 验证结果

- `cargo test --locked -j 4 -p graphite-mcp`：4 项单元测试全部通过（含新增 `desktop_ipc_client_preserves_busy_and_stale_document_errors`）。
- `cargo test --locked -j 4 -p graphite-desktop --no-default-features --features ui_egui --lib`：30 项桌面单元测试全部通过。
- `python3 tools/graphite-mcp/tests/e2e_mcp.py`：通过（3.87 s，无头 22 工具端到端零回归）。
- `python3 tools/graphite-mcp/tests/e2e_desktop_ipc.py`：通过（2.48 s），以 18 层 `animation_sword_sample.graphite` 完整跑通 4 步桌面 egui 实时同画布验收：
  1. 在桌面窗口打开短剑、选中 `blade`，确认 `hilt_core` 初始填色 `#3c2e68` 与桌面呈现视口像素一致；使用路径工具拖动剑尖并保持指针按下（`txStatus=Modified`）。
  2. 拖动中经 IPC 修改 `hilt_core` 返回 `Busy`；释放指针提交拖动后用旧 `revision` + 新 `requestId` 发送修改返回 `StaleDocument`；两次拒绝均未改色且新增 0 条撤销记录（`historyLen=93` 不变）。
  3. 读新版本并等待 `geometryPending` 清除、记录移动后剑尖坐标 `[28.0, -276.0]`；用新版本与新 `requestId` 改色为 `#ff3366`，等待桌面呈现后 GPU 像素回读确认 `hilt_core` 未遮挡内部像素变为 `#ff3366`，且剑尖坐标与 `selectedLayerIds` 保持不变。
  4. 用原始 `requestId` 重放返回 `replayed: true`；桌面执行 1 次撤销恢复拖动后版本与 `#3c2e68` 呈现像素；再经 MCP `redo` 确认 `#ff3366` 在同一桌面窗口重新出现。

## 2026-12-30 · 嵌套时间轴与曝光换画（AOJIAO-13）

工程沿用动画契约 v1。定义的可选 `rig` 保存标量或布尔参数、关节和有序插槽。插槽把附件名映射到定义内的原画图层 ID，纯元数据样例可将图层 ID 留为 `null`。片段新增 `samplers`、`channels`、`exposures`、`children`、`markers`。实例的 `overrides` 记录参数与相对根实例的子路径偏移。空扩展在保存时省略，旧工程沿用原有修订哈希。[数据结构](document/format/src/animation/timeline.rs) · [双角色样例](editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite)

- `readTimeline` 返回 `documentId`、`revision` 和 `animation`。`editTimeline` 用同一版本提交 `operations` 数组，可组合 `setRig`、`putClip`、`bindInstance`、`setOverrides` 和 `redrawFrame`。`putClip` 按调用方提供的数值 ID 写入完整片段。`setOverrides` 仅替换传入的参数表或偏移列表。批次整体校验，一次撤销，支持 `requestId` 重放。[编辑接口](editor/src/selection/timeline.rs)
- `redrawFrame` 接收 `clipId`、`slot`、局部 `tick` 和新 `attachment`。只替换该曝光与当前创作帧交集内的图层引用。曝光使用 `[start,end)`，空档显示默认附件，显式 `attachment: null` 隐藏。
- `sampleTimeline` 以根 `instanceId` 和可选 `tick`、`looping`、`parameters`、`clocks` 取样。省略时间时读取当前文档播放头。按父级优先顺序返回局部帧、关节、世界矩阵、附件和图层 ID。宿主时钟仅对本次调用生效。`timelineMarkers` 用 `clipId` 和累计 `(from,to]` 独立查询标记，跨圈时先报终点，再报起点。[姿势求值](editor/src/selection/timeline/sample.rs)

在仓库根目录构建 `native-driver` 后运行 `python3 editor/examples/native-driver/timeline.py`。脚本把样例绑定到短剑原画，核对第 11、12、13、14、20 帧的袖口与剑光、双角色风力及独立时钟、共享剑身改色、单实例偏移、换画撤销和 GDD / JSON 重开。Rust 测试另覆盖播放头逐帧推进、亚刻度取样和 24000/1001 fps 帧边界。[原生回归](editor/examples/native-driver/timeline.py) · [编辑器测试](editor/src/messages/portfolio/document/storage_tests/round_trip_tests/timeline.rs)

## 2026-12-31 · 双角色共享挥剑工程跨端验收（AOJIAO-19）

基于 `develop@107d9050d6`。编辑器通过文档操作创建两名角色共用的剑，平移剑身一个设计单位并改为 `#ff9933`，只将左侧实例的剑光偏移从 1000 改为 0。保存、重开后，用同一工程输出编辑器 f64 姿势和 G2DA v1。袖口含双骨骼权重和 74 顶点、72 三角形缓存，`smear` 用手绘工具的变宽轮廓算法从五个压感样本生成。五条缠带由阵列烘焙，护手由两个矩形相减得到。两名角色共用剑的定义和几何。[工程构造](tools/graphite-animation-export/tests/project/acceptance.rs) · [跨端断言](animation-bevy/examples/acceptance/main.rs)

### 同源姿势与屏幕误差

24,000 tick/s、24 fps。`11000 / 12000 / 13000 / 14000 / 20000` × 两实例 × `wind = 0 / 1 / 2` 共 **30 组姿势、312 条可见轮廓**。定义和实例路径、片段局部时间、附件及其前后顺序与 Bevy 表面 Z 顺序一致。

- 袖口为 `sleeve / smear / smear / sleeve / sleeve`。左侧剑光为 `3000 / 4000 / 5000 / 0 / 0`，右侧为 `4000 / 5000 / 0 / 1000 / 1000`。
- 12000 时左右风力分别为 1、2，火焰转角为 0.25、0.5 rad。单独将左侧火焰时钟推至 18000 后，左侧转为 0.125 rad，两把剑尖与右侧姿势保持原值。`(11000, 14000]` 场景查询命中一次 `sword_pass@12000`，Bevy 每个独立播放实体各收到一次，反复预览 12000 追加 0 次。
- 编辑器输出变形曲线，测试按重开后的逆绑定、权重和 f64 关节矩阵独立计算缓存三角形有向面积。90° 的 12 组无翻转，Player 与 Bevy 全部复用。120° 的 6 组每组翻转 2 个三角形，各触发一次 `FlippedOrDegenerate`，Bevy 经 Lyon 重细分。另 12 组是压感换画。

| 两端对比 | 剑尖最大误差 px | 可见轮廓最大误差 px |
| --- | ---: | ---: |
| 编辑器 ↔ G2DA Player | 0.000000405312 | 0.000005410455 |
| 编辑器 ↔ Bevy | 0.000030219539 | 0.231487991149 |
| G2DA Player ↔ Bevy | 0.000030250457 | 0.231491667976 |

固定 9.6 px/设计单位，剑尖比较编辑器关节、Player 挂点和 Bevy 追踪器的世界坐标。袖口取编辑器变形后的控制点，刚性附件取原画几何和重开后的插槽矩阵。每段 864 等分，取采样点到另一侧最近线段距离的双向最大值，两项均严格小于 0.5 px。Bevy 使用实际 f32 网格中仅属于一个三角形的边。120° 袖口有一次自交，先校验编辑器与 Player 的完整路径，再独立求交并验证内环包含关系及同向绕行。按非零填充规则，绕数从 1 变到 2 的内环两侧均有填充，取外边界比较三端。[距离计算](tools/graphite-animation-export/tests/project/metric.rs) · [网格边界与自交处理](animation-bevy/examples/acceptance/outline.rs)

### 性能与资源

WSL2 Linux 6.18.58.1、i7-1355U、rustc 1.98.1、Bevy 0.20.1、RTX 2050、Mesa 25.2.8 D3D12 / OpenGL 4.6。两个探针均使用 release 构建。同一份 G2DA v1 为 **14,136 B**。从内存字节解码并编译，Player 为 **27.978 / 51.740 µs**，Bevy 的 `CompiledAnimation::from_binary_bytes` 为 **23.904 / 38.457 µs**。耗时依次为 p50 / p95，每项预热 60 次、计时 360 次。

| 项目 | 单实例 | 双实例合计 |
| --- | ---: | ---: |
| Player 实例和入口名 B | 192 | 384 |
| Player 含保留一帧 B | 7,152 | 14,368 |
| Bevy 生成实体及追踪器 B | 6,222 | 7,004 |
| Bevy 含姿势和网格 B | 46,790 | 84,997 |
| Player 取样与释放 µs | 1.643 / 1.936 | 3.205 / 3.449 |
| Bevy 插槽建网格 µs | 14.657 / 19.049 | 29.097 / 39.062 |
| Bevy 设定时刻与整帧更新 µs | 31.581 / 50.816 | 57.993 / 98.981 |
| GPU 离屏帧 µs | 6.144 / 7.168 | 7.168 / 9.216 |
| 顶点和索引上传 B/帧（按五个时刻顺序） | 6000 / 4208 / 4208 / 4740 / 6000 | 12132 / 8416 / 8284 / 9480 / 12000 |

- 性能采样按上列五个时刻循环，单实例使用左侧风力 1，双实例增加右侧风力 2。`Instant` 统计 CPU 侧墙钟时间，插槽建网格用预取样帧独立测量，含缓存路径和 Lyon 细分。整帧更新已包含取样、网格、ECS 和挂点同步。
- 内存按 11000 时 Rust 分配器净存活字节计算，含容器容量，基线排除已加载的共享资产和空应用。Bevy 增量含 ECS 存储、追踪器和网格资源。两行分别为创建时和保留输出后的总增量。重新生成的 ID 长度会影响文件与分配大小。[运行时探针](animation-runtime/animation-bench/examples/swing.rs) · [内存与计时](animation-runtime/animation-bench/examples/support/mod.rs)
- GPU 用 EGL 离屏回放 Bevy 的真实打包缓冲区，逐插槽全量上传，每顶点 40 B、每索引 4 B。`GL_TIME_ELAPSED` 覆盖 1536 × 576 清屏、缓冲区上传命令和索引绘制，计时后回读检查角色区域。采集范围截至离屏绘制，窗口呈现与 Bevy 渲染调度在测量范围外。[网格采集](animation-bevy/examples/acceptance/perf.rs) · [硬件计时](animation-bevy/examples/acceptance/gpu.cpp)

### 复现与测试

从仓库根目录执行。需要 Python 3、仓库 Rust 工具链、C++17 编译器、EGL 和桌面 OpenGL 开发库，GPU 驱动需支持兼容上下文和计时查询。脚本在 WSL2 选择 D3D12，按主工作区、运行时、Bevy 分别使用 `~/.cache/graphite-target`、`~/.cache/graphite-anim-target`、`~/.cache/graphite-bevy-target`，在临时目录传递工程导出结果与网格。[验收入口](animation-bevy/acceptance.py)

```sh
MESA_D3D12_DEFAULT_ADAPTER_NAME=NVIDIA python3 animation-bevy/acceptance.py
```

主工作区 `document-format`、`graphite-editor`、`graphite-animation-export` 共 1,421 项通过，原有 2 项单测和 5 项文档测试标为忽略。`animation-runtime` 42 项、`animation-bevy` 6 项通过，合计 **1,469 项通过，0 项失败**。`cargo tree` 核对运行时工作区的 Bevy 依赖数为 0。

## 2026-12-31 · 第四阶段 egui 交互负载实测与 GPUI 评估决策（AOJIAO-28）

### 统一场景与测量边界

基线 `75c95f79b`，含桌面同画布联调和 Bevy 联调。按第二轮第 3 项，每项从同一份 AOJIAO-27 保存重开的双角色工程启动独立桌面进程。两人共享手、剑和剑光，保留双骨骼 IK、蒙皮、换装及上下身分层。原样例的主片段没有换画，压测时按 24,000 tick/s、24 fps 延长到 12 秒，每秒的第 12、13 帧切到 `night` 袖口。固定窗口 1200 × 800、UI 比例 1、画布 500%，展开 101 → 102 → 103 → 104，洋葱皮前后各两帧，透明度 0.45。初始 16 层，第 12 帧取得 42 条洋葱皮轮廓。[评估条件](https://github.com/aojiaoxiaolinlin/Graphite/blob/75c95f79b/ROADMAP-NEXT.md#第二轮集成) · [原画生成](tools/graphite-animation-export/tests/project/advanced.rs) · [压测脚本](tools/graphite-mcp/tests/egui_interaction_bench.py)

- ① 每秒 120 个桌面指针事件，24 个一笔，压力按正弦从 0.2 升至接近 1 后回落，开启平滑与变宽轮廓。校验两名角色的四个洋葱皮偏移、新增图层数及末笔闭合轮廓。悬停只计入负载。每个有效笔样本取编辑器处理完成后开始求值、生成视口纹理、绑定并呈现的首帧，同一帧可以包含多个采样点。
- ② 按住 Shift 往返拖动标尺，每秒发出 60 次移动，位置由实际标尺矩形换算，经 egui 指针事件和 `SetTick` 回到面板。用往返互异的 tick 匹配播放头，校验子轨道展开、曝光区间及增量消息。
- ③ 桌面实时播放，独立 `graphite-mcp --connect` 进程以每秒 20 次为目标通过 stdio 和本地 Unix socket 提交 `edit_timeline`，按上一次返回的版本更新风力参数、关键帧和标记。以播放中的面板绘出本次唯一标记位置为准。

延迟从 Python 发起输入到对应纹理经窗口合成、wgpu `present()` 返回。按视口和 UI 两条队列各自的先进先出顺序匹配提交、主线程绑定与实际呈现。被后续 tick 或标记覆盖的输入单独计数，延迟分位数只取呈现过的状态。测量覆盖应用侧管线，外设采集、合成器排队和屏幕扫描在边界之外。[桌面调度](desktop/src/app.rs) · [窗口合成](desktop/src/render/state.rs) · [egui 采样](desktop/ui-egui/src/instance.rs)

### 实测数据

WSL2 Linux 6.18.58.1，i7-1355U，12 个逻辑处理器，15 GiB 内存，rustc 1.98.1，仓库 `fast-bench` 优化构建，egui 0.37.0、wgpu 30.0.1。WSLg 的默认 Vulkan 适配器为 **Mesa 25.2.8 llvmpipe 软件渲染**（LLVM 20.1.2），Mailbox，目标周期 16.667 ms。记录 CPU 侧墙钟和渲染管线耗时，包含等待驱动的时间。硬件 GPU 的执行耗时仍需在可呈现的原生后端测量。

顺序执行三轮，每项预热一秒的输入量，随后发送六秒的输入量。客户端等回包再发下一条，落后时保留全部请求，按实际时长算吞吐。分位数采用最近秩法。每项取输入延迟 P95 居中的一轮展示整组指标，① 取第 1 轮，②③ 取第 3 轮。

| 交互 | 三轮输入 P95，ms | 代表轮输入 P50 / P95 / P99，ms | 时长 s | 可匹配输入 / 有效输入 | 对应呈现帧 |
| --- | --- | --- | ---: | ---: | ---: |
| ① 洋葱皮压感笔 | 133.553 / 112.016 / 186.956 | 91.775 / 133.553 / 150.847 | 6.001 | 690 / 690 | 105 |
| ② 嵌套轨道拖动 | 90.239 / 77.974 / 89.362 | 69.400 / 89.362 / 97.361 | 6.001 | 221 / 360 | 221 |
| ③ 播放并发 MCP | 97.135 / 103.451 / 97.288 | 64.945 / 97.288 / 103.200 | 6.924 | 88 / 120 | 88 |

下表各列为**均值 / P95 / P99，单位 ms**。编辑器处理含 IPC 文档操作，节点运行时取产生新视口纹理的更新。各线程并行，子项已计入父项，逐行相加会重复计时。

| 测量段 | ① 压感笔 | ② 拖动 | ③ 播放 + MCP |
| --- | --- | --- | --- |
| 相邻窗口呈现间隔 | 22.069 / 34.434 / 38.855 | 23.902 / 32.990 / 35.262 | 32.732 / 48.709 / 56.465 |
| 主线程编辑器处理（每个呈现间隔累计） | 3.749 / 11.934 / 18.779 | 1.718 / 2.907 / 3.204 | 2.928 / 6.702 / 9.447 |
| 节点运行时求值、矢量与覆盖层渲染 | 45.104 / 58.128 / 66.484 | 22.538 / 31.720 / 34.903 | 26.748 / 37.948 / 43.632 |
| egui 全工作台布局与绘制指令生成 | 1.877 / 2.774 / 3.533 | 2.029 / 3.340 / 4.750 | 2.271 / 3.319 / 4.129 |
| 其中时间轴面板 | 0.184 / 0.297 / 0.381 | 0.475 / 0.894 / 1.353 | 0.560 / 0.988 / 1.570 |
| egui 网格化、上传和渲染提交 | 7.838 / 17.723 / 21.410 | 12.044 / 22.802 / 24.921 | 16.404 / 25.019 / 28.945 |
| 其中结束编码和向共享 wgpu 队列提交 | 5.658 / 14.636 / 18.002 | 9.007 / 20.100 / 21.265 | 11.023 / 20.030 / 23.043 |
| 获取表面、合成与呈现 | 7.494 / 14.678 / 18.671 | 12.470 / 20.552 / 24.963 | 18.042 / 26.274 / 29.299 |
| 其中获取表面 | 1.638 / 5.596 / 7.355 | 2.591 / 8.050 / 13.991 | 3.836 / 9.533 / 12.174 |
| 客户端发起到桌面主线程受理 | 1.997 / 8.714 / 12.432 | 4.921 / 15.465 / 19.850 | 7.911 / 17.378 / 24.178 |
| 前端消息批次从发送到 UI 线程接收 | 2.087 / 11.086 / 17.852 | 6.184 / 22.589 / 25.572 | 9.901 / 24.723 / 29.145 |
| 帧时钟目标时间到主线程开始处理 | 3.452 / 10.553 / 14.068 | 4.322 / 13.464 / 15.534 | 6.380 / 14.968 / 16.084 |

| 交互 | RSS 均值 / 峰值 MB | UI 消息/s | 排队峰值 / 结束 | 播放头增量 | 视口 / UI / 窗口帧 | 无呈现时隙 / 总时隙 | 间隔 >25 ms |
| --- | --- | ---: | --- | ---: | --- | --- | ---: |
| ① | 410.2 / 416.6 | 638.4 | 39 / 0 | 0 | 104 / 357 / 272 | 87 / 357 | 81 |
| ② | 394.1 / 394.3 | 132.1 | 4 / 0 | 343 | 151 / 345 / 251 | 97 / 347 | 129 |
| ③ | 400.0 / 409.2 | 178.8 | 9 / 0 | 347 | 248 / 324 / 212 | 136 / 346 | 182 |

每次回包后读取桌面进程 `/proc/<pid>/status`，1 MB = 10⁶ B，三项采样峰值均与当时的 VmHWM 一致。按 UI 线程实际取出的 `FrontendMessage` 条目计数，发送减接收得到待处理量。时隙指两次相邻主线程帧时钟回调之间，统计其中没有窗口呈现的次数。帧数取采集窗口内的事件，输入匹配另含末尾 400 ms 排空期。

### 瓶颈与决策

**继续深耕 egui，优先优化画布求值和共享图形队列。** 这台机器上三项平均呈现间隔都超过 60 Hz 预算。时间轴面板本身的 P95 均低于 1 ms，当前数据未触发 GPUI 时间轴原型条件。

- ① 30 笔的 690 个有效输入合入 105 帧。视口更新平均 45.104 ms，P95 为 58.128 ms，明显超过工作台布局 P95 的 2.774 ms。先对落笔预览做局部失效，按图层版本、姿势和视图参数缓存相邻帧轮廓，再拆测节点求值与矢量栅格化各自的收益。
- ② 360 次移动中 139 个中间位置被合并或覆盖。③ 120 次 MCP 写入均成功，实际 17.33 次/s，32 个标记被后续更新覆盖。③ 的 P99 对应 88 个可见样本中的最大值。两项都存在排队长尾。分别有 88.2%、46.7% 的客户端到受理等待时间与主线程合成呈现重叠，67.6%、75.4% 的 UI 消息等待时间与 UI 线程结束编码和提交重叠。比例按每次等待与同线程渲染调用的交集时长求和，再除以总等待时长。
- ①②③ 结束编码和提交分别占 UI 渲染段均值的 72%、75%、67%。按 Linux `schedstat`，UI 线程每秒实际运行 187.9、192.0、174.4 ms，整进程各线程合计 5740.9、6235.6、6346.3 ms。优先在共享 wgpu 队列上减少重复提交，合并未呈现的播放头刷新并保留每次文档写入。用同一脚本在硬件加速桌面复测，若移除渲染等待后卡顿主因转为面板布局、绘制或事件调度，再用同一组轨道做 GPUI 对比。[架构评估条件](#架构建议与待验证事项) · [共享队列](libraries/wgpu-sync/src/lib.rs)

### 复现与回归

在仓库根目录使用 Python 3.10+、Linux `/proc`、缩放为 1 的图形会话和支持 wgpu 的窗口表面。关闭其他编译任务，保持窗口可见。首次构建按 CI 的桌面字体及图标步骤校验并解压 `desktop/ui-egui/.assets` 和 `.branding` 列出的归档。本次采用 CI 的空许可文件占位，仅用于本地测量。已通过桌面启动器准备资源的工作区可直接执行以下命令。[CI 资源准备](.github/workflows/check.yml#L181) · [启动器](tools/cargo-run/src/main.rs)

```sh
export CARGO_TARGET_DIR="$HOME/.cache/graphite-target-bench"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0
mkdir -p "$CARGO_TARGET_DIR/scene"
touch desktop/third-party-licenses.txt.xz
cargo build --locked --profile fast-bench -j 6 -p graphite-desktop -p graphite-mcp \
  --no-default-features --features graphite-desktop/interaction-bench
GRAPHITE_SWING_DIR="$CARGO_TARGET_DIR/scene" cargo test --locked --profile fast-bench -j 5 \
  -p graphite-desktop -p graphite-desktop-ui-egui -p graphite-animation-export -p graphite-mcp \
  --no-default-features --features graphite-desktop/interaction-bench
for trial in 1 2 3
do
  python3 -B tools/graphite-mcp/tests/egui_interaction_bench.py \
    "$CARGO_TARGET_DIR/scene/run-swing.graphite" --output "$CARGO_TARGET_DIR/trace-$trial"
done
```

脚本输出逐项 JSON 汇总，`--output` 保存带纳秒时间戳的输入、前端消息、纹理提交和呈现事件，另存内存与 CPU 样本。只有编译 `interaction-bench` 且由脚本给子进程设置 `GRAPHITE_INTERACTION_BENCH` 才启用采集和驱动命令。将测试命令中的特性换成 `graphite-desktop/ui_egui` 可核对普通构建。两种配置各通过 653 项（桌面 30、egui 603、导出 14、MCP 6），0 失败。

## 第四、五阶段合入索引（PR #20–#41）

按 `develop` 第一父链列出合并提交。验收列摘录各任务在交付版本上的结果，测试范围随任务而变。第四阶段收口于 `0ec6f23dd`，第五阶段收口于 `78bb19c20`。

### 第四阶段 · 双角色边跑边挥剑

| PR | 合并提交 | AOJIAO | 交付 | 验收记录 |
| --- | --- | --- | --- | --- |
| [#20](https://github.com/aojiaoxiaolinlin/Graphite/pull/20) | `8afd03d9b` | AOJIAO-20 | 动画面板增量订阅、7 项 MCP 契约、IK / 换装 / 分层字段 | 4 读 3 写共用校验，未烘焙绑定有导出诊断，三个工作区 1,473 项通过 |
| [#21](https://github.com/aojiaoxiaolinlin/Graphite/pull/21) | `508b7c73b` | AOJIAO-23 | 双骨 IK、换装与上下身分层，G2DA 和 Bevy 同步求值 | 跑挥 12 姿势、72 条轮廓，最大误差 0.117750 px，运行时 0 个 Bevy 依赖 |
| [#22](https://github.com/aojiaoxiaolinlin/Graphite/pull/22) | `ac0516425` | AOJIAO-22 | 接通动画 MCP、补间预览、采纳、单帧重画与导出 | 桌面前六步通过，预览零历史，同拓扑曲线 8 点一致，写入校验 Busy 和 StaleDocument |
| [#23](https://github.com/aojiaoxiaolinlin/Graphite/pull/23) | `c295285c7` | AOJIAO-21 | 矢量交叉切割、独立填色与共享边界编辑 | 分支网格与交叉线拖边无缝，撤销、重做、GDD 和旧 JSON 重开通过 |
| [#24](https://github.com/aojiaoxiaolinlin/Graphite/pull/24) | `062b46bd1` | AOJIAO-25 | egui 时间轴、播放头增量和元件库 | F12 单帧撤销保留 F13，改共享剑同步两实例，面板库 601 项通过 |
| [#25](https://github.com/aojiaoxiaolinlin/Graphite/pull/25) | `e7ecdc554` | AOJIAO-24 | 洋葱皮和骨骼、挂点、插槽覆盖层 | 缩放、倾斜和翻转下对齐，关闭无残留，压感重画撤销重做后保存重开字节一致 |
| [#26](https://github.com/aojiaoxiaolinlin/Graphite/pull/26) | `2e9939398` | AOJIAO-27 | 桌面导出 G2DA，Bevy 双角色错相跑挥 | 换装 6/6、剑击标记 4/4，暂停与跳帧零重复，挥剑 / 跑挥最大轮廓误差 0.231492 / 0.117750 px |
| [#27](https://github.com/aojiaoxiaolinlin/Graphite/pull/27) | `75c95f79b` | AOJIAO-26 | 串联时间轴、同画布 AI 和拓扑操作 | 桌面 IPC 第 1–7 步通过，编辑器 1,304 项、MCP 6 项通过 |
| [#28](https://github.com/aojiaoxiaolinlin/Graphite/pull/28) | `0ec6f23dd` | AOJIAO-28 | 三负载窗口实测和 GPUI 选型 | llvmpipe 九次采集，时间轴 P95 均低于 1 ms，继续优化 egui 视口与图形提交 |

### 第五阶段 · 工作台与中文创作

| PR | 合并提交 | AOJIAO | 交付 | 验收记录 |
| --- | --- | --- | --- | --- |
| [#29](https://github.com/aojiaoxiaolinlin/Graphite/pull/29) | `bedce531f` | AOJIAO-29 | IME / i18n 桥接、操纵杆和曲线消息、洋葱皮缓存键 | 组合输入与快捷键互斥、语言回退、缓存失效测试通过，桌面与 egui 共 638 项通过 |
| [#30](https://github.com/aojiaoxiaolinlin/Graphite/pull/30) | `6b05143eb` | AOJIAO-31 | 6 族 UI 字体与 Parley 画布 CJK 回退，中文 IME、中英切换持久化 | 文本节点与桌面共 663 项通过，桌面 IPC 七步通过 |
| [#31](https://github.com/aojiaoxiaolinlin/Graphite/pull/31) | `314f350d6` | AOJIAO-30 | 压感预览局部失效、邻帧轮廓缓存、播放头合并与共享提交 | llvmpipe 三项输入 P95 较 #28 降 28.5% / 28.3% / 43.1%，MCP 三轮全部呈现 |
| [#32](https://github.com/aojiaoxiaolinlin/Graphite/pull/32) | `407a03f3f` | AOJIAO-33 | 时间轴插值切换、贝塞尔控制柄与初版主题 | 预览至单次提交通过，3.25、6.5、12.75、18.5 帧与 G2DA 采样误差均 < 1e-6 |
| [#33](https://github.com/aojiaoxiaolinlin/Graphite/pull/33) | `e5867a903` | AOJIAO-32 | 视口关节旋转和双骨 IK 操纵杆 | 跑挥工程拖拽写关键帧、撤销重做通过，跨端最大轮廓误差 < 0.12 px |
| [#34](https://github.com/aojiaoxiaolinlin/Graphite/pull/34) | `3f464117b` | AOJIAO-35 | 语义色、等宽数字、10 枚 SVG 图标、基础控件及上游移植评估 | 320–916 点宽、四档缩放，原型交互和数字进位通过，记录上游 #5340 / #5314 移植条件 |
| [#35](https://github.com/aojiaoxiaolinlin/Graphite/pull/35) | `63e402f56` | AOJIAO-34 | 时间轴离线 PNG / SVG 序列导出 | 挥剑 F11–14 与 animation-render 的 SVG 字节、PNG RGBA 均一致，取消与非法范围通过 |
| [#36](https://github.com/aojiaoxiaolinlin/Graphite/pull/36) | `84797110f` | AOJIAO-36 | 绘制与动画布局、元件路径、共享数及覆盖面包屑 | 两种语言 × 4 宽度 × 4 缩放共 32 组通过，覆盖标题栏拖动和文字边界 |
| [#37](https://github.com/aojiaoxiaolinlin/Graphite/pull/37) | `8d71b38fa` | AOJIAO-36 | 修正时间轴 IPC 的 ikTargets 序列化 | F11–13 均返回双手腕目标，未绑定工程返回空数组，wrapper 与桌面共 662 项通过 |
| [#38](https://github.com/aojiaoxiaolinlin/Graphite/pull/38) | `79e3ee79b` | AOJIAO-37 | 统一播放栏、时间轴和元件库，接入曲线与序列导出 | 专项 15 项通过，曝光、子片段、曲线撤销重做与 GDD 重开一致，共 1,998 项通过 |
| [#39](https://github.com/aojiaoxiaolinlin/Graphite/pull/39) | `23056cc42` | AOJIAO-38 | AI 协作面板、范围、四联预览、采纳 / 拒绝与历史定位 | 桌面 IPC 第 5e 步验证采纳仅一次、幂等重放、拒绝零历史，日志级别 error 下七步通过 |
| [#40](https://github.com/aojiaoxiaolinlin/Graphite/pull/40) | `2fa76b522` | AOJIAO-39 | 中文工作台联调、按视口更新序号等待呈现帧、修复序列导出的片段名解析 | 默认日志下 IPC 第 1–8 步通过，覆盖中文保存重开、IK、曲线和 F11–14 离线对照 |
| [#41](https://github.com/aojiaoxiaolinlin/Graphite/pull/41) | `78bb19c20` | AOJIAO-40 | Windows RTX 4080 负载复测，IPC 直接读取 `document_geometry_pending` | 720 次压感请求进入编辑器前的累计耗时减少 92.36%，压感 / 拖动 / 播放并发 MCP 输入 P95 为 16.985 / 14.032 / 11.019 ms。1,999 项通过，2 项忽略 |

### 分阶段回归命令

在相应合并提交的仓库根目录执行。沿用上节的字体、图标和测试许可准备。以下整组命令用于 Linux 图形会话，前三条覆盖编辑器、导出、文本、面板和桌面宿主。IPC 需要 Unix 套接字，跨端脚本另需 C++、EGL / OpenGL，脚本自行为三个工作区选择缓存。

```sh
export CARGO_TARGET_DIR="$HOME/.cache/graphite-target-p5-w3-perf"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0
cargo test --locked -p document-format -p graphite-editor --lib
cargo test --locked -p graphite-animation-export -p graphite-mcp -p graphite-desktop-wrapper -p text-nodes
cargo test --locked -p graphite-desktop -p graphite-desktop-ui-egui --no-default-features --features graphite-desktop/ui_egui
cargo build --locked -p graphite-desktop -p graphite-mcp --no-default-features --features graphite-desktop/ui_egui
python3 -B tools/graphite-mcp/tests/e2e_desktop_ipc.py
python3 -B animation-bevy/acceptance.py
```

#35、#36 曾在桌面 IPC 第 7 步等待新帧时超时。复查 #36、#39 的历史结果时可用 `RUST_LOG=error python3 -B tools/graphite-mcp/tests/e2e_desktop_ipc.py`。三负载软件复测沿用 AOJIAO-28 的 `fast-bench` 命令，分别在 #28、#31、#39 合并提交上运行，每次使用独立的输出目录。

## 2027-01-01 · 第五阶段新版工作台性能复测对比（AOJIAO-40）

### 可比范围与输入

- **历史软件渲染**取自 AOJIAO-28 的 `AOJIAO-28-traces.zip` 和 AOJIAO-30 的 `AOJIAO-30-bench.json`。#28 指 `0ec6f23dd` 收录的基线，#31 指 `314f350d6` 合入的优化（历史采样提交 `ad6fff05`）。两组均为 WSL2、i7-1355U、Mesa 25.2.8 llvmpipe、Vulkan Mailbox、60 Hz。用当前脚本回放 #28 九份原始轨迹，各项汇总与存档一致。
- **同机硬件复测**在 Windows 11 10.0.26300、i5-13600KF、64 GiB、NVIDIA GeForce RTX 4080（系统驱动 32.0.16.2101）、rustc 1.99.0 下，按 #39 `23056cc42` → #31 → #28 顺序分别构建 `fast-bench`。每个版本各三轮，27 次采集均由 `bench_info` 核对 DX12、Mailbox 和适配器。DWM 帧时钟中位周期 5.882 ms（170 Hz）。系统缩放 125%，独立配置 `ui_scale = 0.8`，有效比例 1。用同机数据判断改版影响，跨机数据还包含 CPU、GPU、后端、刷新率及 IPC 传输的差异。
- **固定输入**为 AOJIAO-27 交付的 `run-swing.graphite`。每次新进程打开 16 层双角色工程，窗口 1200 × 800，画布 500%，曝光与 101 → 104 嵌套轨道同上，前后各 2 帧洋葱皮共 42 条轮廓。压感 120 Hz、拖动 60 Hz、播放并发 MCP 20 Hz，预热 1 秒后各发送 6 秒输入。压感 720 次中扣除 30 次悬停。拖动与播放仅计匹配到对应 tick 或标记的呈现。统计到窗口 `present()` 返回，含末尾 400 ms 排空期的输入匹配。

### 三阶段对照

表中 Win #41 为在 #39 上修复几何状态查询后的提交 `d8c1a2ad9`。

每种负载按**输入 P95 居中的整轮**取数。`>25 ms` 为采集窗口内相邻呈现的长间隔次数。UI 等待指前端批次发出到 UI 线程接收，重叠比为这些等待与 `ui_submit`（结束编码及向共享 wgpu 队列提交）交集的总时长除以总等待时长。该比例包含 CPU 编码和驱动等待。RSS 取每次应答后采样的进程驻留集峰值，Windows 取工作集，1 MB = 10⁶ B。

| 负载 | 平台及版本 | 轮 | 输入 P50 / P95 / P99 (ms) | >25 ms | 呈现 / 有效 | 时间轴 P95 (ms) | UI 等待 P95 (ms) | 等待与提交重叠 | RSS 峰值 (MB) |
| --- | --- | ---: | --- | ---: | --- | ---: | ---: | ---: | ---: |
| 压感 | WSL #28 | 1 | 91.775 / 133.553 / 150.847 | 81 | 690/690 (100%) | 0.297 | 11.086 | 73.1% | 416.6 |
| 压感 | WSL #31 | 1 | 47.287 / 95.511 / 112.583 | 39 | 690/690 (100%) | 0.457 | 12.407 | 72.1% | 402.3 |
| 压感 | Win #28 | 1 | 11.547 / 19.687 / 24.239 | 0 | 690/690 (100%) | 0.130 | 1.091 | 21.6% | 419.0 |
| 压感 | Win #31 | 1 | 1.825 / 17.075 / 27.114 | 3 | 690/690 (100%) | 0.152 | 1.494 | 21.8% | 422.7 |
| 压感 | Win #39 | 2 | 2.859 / 20.994 / 29.622 | 8 | 690/690 (100%) | 0.182 | 1.540 | 22.7% | 417.8 |
| 压感 | Win #41 | 2 | 1.907 / 16.985 / 23.365 | 2 | 690/690 (100%) | 0.154 | 1.540 | 22.1% | 418.7 |
| 拖动 | WSL #28 | 3 | 69.400 / 89.362 / 97.361 | 129 | 221/360 (61.4%) | 0.894 | 22.589 | 67.6% | 394.3 |
| 拖动 | WSL #31 | 3 | 47.584 / 64.069 / 66.805 | 1 | 287/360 (79.7%) | 0.675 | 11.394 | 56.7% | 379.6 |
| 拖动 | Win #28 | 3 | 10.187 / 14.633 / 16.433 | 0 | 360/360 (100%) | 0.248 | 0.682 | 36.2% | 385.4 |
| 拖动 | Win #31 | 3 | 10.477 / 14.470 / 15.968 | 0 | 358/360 (99.4%) | 0.250 | 0.618 | 56.2% | 405.5 |
| 拖动 | Win #39 | 2 | 11.036 / 14.162 / 14.634 | 0 | 355/360 (98.6%) | 0.219 | 0.489 | 54.2% | 413.9 |
| 拖动 | Win #41 | 1 | 11.113 / 14.032 / 14.545 | 0 | 356/360 (98.9%) | 0.211 | 0.588 | 54.8% | 403.6 |
| 播放 + MCP | WSL #28 | 3 | 64.945 / 97.288 / 103.200 | 182 | 88/120 (73.3%) | 0.988 | 24.723 | 75.4% | 409.2 |
| 播放 + MCP | WSL #31 | 2 | 41.614 / 55.393 / 63.479 | 21 | 120/120 (100%) | 0.926 | 13.073 | 69.5% | 396.6 |
| 播放 + MCP | Win #28 | 2 | 8.026 / 10.919 / 11.739 | 0 | 120/120 (100%) | 0.360 | 0.592 | 64.1% | 406.4 |
| 播放 + MCP | Win #31 | 1 | 8.129 / 11.271 / 14.208 | 1 | 120/120 (100%) | 0.249 | 0.582 | 56.4% | 423.1 |
| 播放 + MCP | Win #39 | 2 | 8.355 / 11.116 / 12.387 | 0 | 120/120 (100%) | 0.306 | 0.491 | 51.0% | 419.1 |
| 播放 + MCP | Win #41 | 1 | 7.456 / 11.019 / 11.445 | 0 | 120/120 (100%) | 0.248 | 0.581 | 53.1% | 417.9 |

下表按采集顺序列出 Windows 每轮结果。最后三列取上述代表轮，分别为工作台布局、视口求值与渲染、UI 结束编码及队列提交。

| 负载 | 版本 | 三轮输入 P95 (ms) | 三轮 >25 ms | 三轮呈现数 | 布局 P95 (ms) | 视口 P95 (ms) | 提交 P95 (ms) |
| --- | --- | --- | --- | --- | ---: | ---: | ---: |
| 压感 | Win #28 | 19.687 / 19.233 / 20.826 | 0 / 0 / 1 | 690 / 690 / 690 | 1.179 | 8.796 | 0.353 |
| 压感 | Win #31 | 17.075 / 16.549 / 18.420 | 3 / 6 / 5 | 690 / 690 / 690 | 1.224 | 6.023 | 0.322 |
| 压感 | Win #39 | 22.242 / 20.994 / 20.857 | 13 / 8 / 12 | 690 / 690 / 690 | 1.379 | 6.240 | 0.367 |
| 压感 | Win #41 | 17.516 / 16.985 / 16.754 | 5 / 2 / 2 | 690 / 690 / 690 | 1.262 | 5.946 | 0.345 |
| 拖动 | Win #28 | 13.956 / 14.724 / 14.633 | 0 / 0 / 0 | 359 / 359 / 360 | 0.982 | 0.858 | 0.370 |
| 拖动 | Win #31 | 14.127 / 14.662 / 14.470 | 0 / 0 / 0 | 356 / 359 / 358 | 0.983 | 0.978 | 0.425 |
| 拖动 | Win #39 | 14.278 / 14.162 / 14.116 | 0 / 0 / 0 | 355 / 355 / 356 | 1.071 | 1.026 | 0.315 |
| 拖动 | Win #41 | 14.032 / 14.015 / 14.039 | 0 / 0 / 0 | 356 / 355 / 357 | 1.002 | 0.962 | 0.386 |
| 播放 + MCP | Win #28 | 10.712 / 10.919 / 12.228 | 0 / 0 / 1 | 120 / 120 / 120 | 1.571 | 1.564 | 0.423 |
| 播放 + MCP | Win #31 | 11.271 / 11.421 / 11.226 | 1 / 2 / 0 | 120 / 120 / 120 | 0.983 | 0.997 | 0.405 |
| 播放 + MCP | Win #39 | 11.279 / 11.116 / 11.027 | 0 / 0 / 0 | 120 / 120 / 120 | 1.298 | 1.215 | 0.308 |
| 播放 + MCP | Win #41 | 11.019 / 11.489 / 10.948 | 0 / 0 / 2 | 120 / 120 / 119 | 1.116 | 1.054 | 0.395 |

### 修复前的压感长尾

- #28 → #31 的 WSL2 软件渲染输入 P95 分别降 28.5%、28.3%、43.1%，长间隔数从 81 / 129 / 182 降到 39 / 1 / 21。#39 在 Windows 上的三个代表轮均低于这两组历史值。当前没有 #39 的同机 WSL2 数据。
- Windows #31 → #39 的拖动和播放并发 MCP 输入 P95 分别下降 0.308、0.155 ms。拖动 360 次中呈现 355 个位置，比 #31 少 3 个。播放并发 MCP 的 120 次写入全部呈现。与 #28 比，#39 拖动 P95 降 0.471 ms，播放并发 MCP 升 0.197 ms。三个场景的时间轴 P95 均低于 0.31 ms，整窗布局 P95 至多 1.379 ms。
- **压感有回退。** Windows #28 → #31 → #39 的输入 P50 为 11.547 → 1.825 → 2.859 ms，P95 为 19.687 → 17.075 → 20.994 ms。#39 相对 #31 增加 3.919 ms（22.95%），三个 P95 均超过 #31 的三轮最大值。代表轮长间隔数 0 → 3 → 8。#39 最慢的 35 个有效输入里，22 个是抬笔、6 个是按下。完整的 690 个有效输入合入 643 次呈现。单看面板耗时或跨机加速会漏掉这项回退。

在 `pen.json` 的采集区间内，依次配对 `dispatch` 与 `ipc_editor`。后者的时间戳减去其记录的持续时间，再减去 `dispatch` 时间戳，即桌面主线程受理到进入 IPC 编辑器处理的时间。#31 代表轮 720 次共 0.247 ms，#39 三轮分别累计 308.789 / 292.365 / 300.548 ms。#39 代表轮每次均值 0.406 ms，P95 为 0.564 ms，首末各 120 次均值从 0.292 升至 0.501 ms。

#39 在判定 `is_tracked_method` 前为每条请求同步 AI 面板状态，包括 `desktop_pointer_step`。`active_document_state` 为取一个 `geometry_pending` 标记调用 `document_snapshot()`，后者按面板顺序构造所有图层。最慢 35 个输入中，从开始视口更新到呈现的平均耗时也由 10.445 增至 12.967 ms，完整尾延迟包含多个环节。此次测量覆盖默认收起的 AI 面板及其宿主同步，展开候选图的绘制成本需另测。[主线程请求](https://github.com/aojiaoxiaolinlin/Graphite/blob/23056cc42/desktop/src/app.rs#L936) · [修复前的状态查询](https://github.com/aojiaoxiaolinlin/Graphite/blob/23056cc42/desktop/wrapper/src/mcp_ipc.rs#L124) · [文档快照](editor/src/selection/document.rs#L185)

### 清理缓存后复核

为核对首轮差异，在两个历史版本之后清理本任务的 UI 类型、文本、wgpu 同步及编辑器编译缓存，重新构建 #39，再完整采集三轮。压感 P95 为 **19.011 / 17.697 / 18.182 ms**，长间隔为 5 / 1 / 5 次。代表轮 P50 / P95 / P99 为 2.862 / 18.182 / 26.321 ms。拖动和播放并发 MCP 代表轮 P95 为 14.183、11.345 ms，长间隔均为 0。保留两批结果，复核数据在附件中标为 `23056cc42-repeat`。

两批压感 P95 相对 #31 的增幅为 22.95% 和 6.48%，复核批次已与 #31 的单轮范围重叠。受理至进入编辑器前的单次均值仍有 0.392–0.408 ms。可重复观察到额外的文档状态读取开销，端到端增幅受批次波动影响。

Windows 的原生桌面测试在检出目录运行，`graphite-desktop` 46 项、`graphite-desktop-ui-egui` 631 项通过，合计 677 项，0 失败。`run_and_swing_on_shared_rig` 首次本地生成超时，单独重跑 1 项通过。#31 初测曾出现发现超时以及标尺位置早于对应输入的异常，重建后以三轮完整采样为准。驱动仅在 Windows 启动发现超时时用新进程重试一次，复核期间触发一次。36 份有效轨迹全部通过原有断言，逐份重算与汇总一致。

### PR #41 · 几何状态查询修复与三轮复测

在 #39 上应用修复 `d8c1a2ad9`。桌面 IPC 的 `active_document_state` 和 `desktop_history_status` 改用 `Editor::document_geometry_pending()`，经 `selection_document()` 校验后直接读执行器标记，省去图层树、面板索引和选区的构造。回归覆盖无文档、根网络空闲、嵌套网络和事务中等待渲染结果的状态。[状态读取](desktop/wrapper/src/mcp_ipc.rs#L124) · [编辑器查询](editor/src/selection/document.rs#L190) · [回归测试](editor/src/selection/document.rs#L355)

- **压感**三轮 720 次请求从主线程受理到进入编辑器前分别累计 21.120 / 22.333 / 21.690 ms。代表轮比 #39 的 292.365 ms 减少 92.36%，每次均值 31.018 µs，P95 为 49.4 µs。端到端输入 P95 从 #39 首批 20.994 ms、重建复核 18.182 ms 降至 **16.985 ms**，处于 #31 三轮范围内。代表轮 690 个有效输入合入 656 次呈现，长间隔从首批 8 次降至 2 次。
- **三类负载**按压感、拖动、播放并发 MCP 顺序，修复后的代表轮输入 P95 比 #31 分别低 0.090 / 0.438 / 0.252 ms。相对 #28，压感和拖动下降 13.72% 和 4.11%，播放并发 MCP 高 0.100 ms，处于 #28 的轮间波动范围。拖动代表轮呈现 356/360，比 #31 少 2 个位置。三类时间轴 P95 均低于 0.25 ms。
- **播放长尾**第三轮在采样前遇到一次 Windows 发现超时，驱动自动重启。该轮 120 个标记呈现 119 个，输入 P99 为 33.779 ms，两个长间隔为 36.195 / 277.423 ms，对应的 `ipc_editor` 用时为 28.718 / 267.916 ms。原始数据保留在上表。额外调用同一驱动的 `capture("mcp", ...)` 三次，P95 为 10.252 / 11.574 / 11.080 ms，均呈现 120/120，长间隔均为 0。此次停顿的原因未确定，复核数据单列在附件 `mcp_tail_check` 中。
- **原生回归**桌面 46 项、egui 631 项、wrapper 4 项、编辑器 1,318 项通过，共 1,999 项，0 失败，编辑器 2 项按测试定义忽略。修复后 9 次窗口采样和 3 次专项复核均通过原有断言。AOJIAO-40 附件 `AOJIAO-40-fixed.zip` 含 48 份逐项重算的 Windows 轨迹、汇总、原工程、驱动和构建夹具。

### #31 与 #39 的无键鼠输入复测

在同一台 RTX 4080 机器上重新构建 #31 和 #39，按 #31 → #39、#39 → #31、#31 → #39 的顺序配对运行。沿用上面的工程、窗口、驱动和统计口径。每轮启动前至少空闲 5 秒，独立进程每 100 ms 检查一次 Windows 会话的 `GetLastInputInfo`。启动窗口时最后输入时间会变化，最初按整轮检查的 6 次 #31 试跑仅作诊断。正式复测逐项覆盖 1 秒预热、6 秒采样和 400 ms 排空，18 个区间内最后输入时间均未变化。3 次启动发现超时均在采样前重启成功。

| 负载 | 版本 | 三轮输入 P95（ms） | 代表轮 P50 / P95 / P99（ms） | 三轮 >25 ms 间隔数 | 三轮呈现 / 有效 |
| --- | --- | --- | --- | ---: | ---: |
| 压感 | #31 | 16.785 / 15.809 / 15.918 | 1.902 / 15.918 / 22.851 | 11 | 2070/2070 |
| 压感 | #39 | 17.284 / 17.883 / 17.698 | 2.791 / 17.698 / 25.017 | 13 | 2070/2070 |
| 拖动 | #31 | 14.848 / 13.783 / 14.175 | 9.967 / 14.175 / 16.022 | 0 | 1074/1080 |
| 拖动 | #39 | 14.272 / 14.090 / 14.188 | 11.205 / 14.188 / 15.196 | 0 | 1055/1080 |
| 播放 + MCP | #31 | 11.114 / 11.175 / 10.928 | 8.492 / 11.114 / 11.517 | 0 | 360/360 |
| 播放 + MCP | #39 | 10.797 / 11.077 / 10.814 | 7.233 / 10.814 / 11.255 | 0 | 360/360 |

#39 的压感 P95 三组分别高 0.499 / 2.074 / 1.780 ms。代表轮差距为 **1.780 ms（11.18%）**，小于首批的 3.919 ms。每轮 720 次请求从主线程受理到进入编辑器前累计耗时，#31 为 0.242 / 0.246 / 0.356 ms，#39 为 285.999 / 291.248 / 294.697 ms。无键鼠输入时仍能复现这项额外开销。首批缺少输入活动记录，无法量化当时操作电脑的影响。拖动 P95 相差 0.013 ms，#39 三轮少呈现 19 个位置。播放并发 MCP 两版均完整呈现。

复现时按下节分别构建两版，每次构建后将 `fast-bench` 中的 `graphite.exe` 和 `graphite-mcp.exe` 复制到 `$env:CARGO_TARGET_DIR/idle-comparison/<九位提交号>/fast-bench/`。将 AOJIAO-40 附件 `AOJIAO-40-idle.zip` 中的 `retest_windows.py` 放在仓库上一级。在新的结果目录中采集时，保持下节设置的环境变量，从仓库根目录执行 `python -B ../retest_windows.py`。

### Windows 复现

使用带图形会话的 Windows、MSVC、PowerShell 7、Python 3.12 和已按上节 CI 清单准备字体与图标的检出目录。将 AOJIAO-40 压测包中的 `stage_windows_bench.py` 和 `run-swing.graphite` 放在仓库上一级。也可从 [PR #41](https://github.com/aojiaoxiaolinlin/Graphite/pull/41) 取得构建脚本。它用 `git archive` 在 D 盘新建一次性源码副本，生成仅供压测的桌面与 MCP 构建。各版本的原生桌面监听器和 `graphite-mcp --connect` 都依赖 Unix socket。夹具保留独立 stdio 进程、会话令牌和 JSON 请求分派，改用本机 `127.0.0.1` 随机端口，把窗口配置和自动保存隔离到每次运行的临时目录。保持前台窗口可见，测量时让鼠标离开测试窗口，停止其他构建。

```powershell
$ErrorActionPreference = 'Stop'
$env:CARGO_TARGET_DIR = 'D:\graphite_target\p5-w3-perf'
$env:CARGO_HOME = "$env:CARGO_TARGET_DIR\cargo-home"
$env:TEMP = "$env:CARGO_TARGET_DIR\tmp"
$env:TMP = $env:TEMP
$env:TMPDIR = $env:TEMP
$env:GRAPHITE_SWING_DIR = "$env:CARGO_TARGET_DIR\scene"
$env:PYTHONPATH = "$env:CARGO_TARGET_DIR\python"
$env:CARGO_BUILD_JOBS = '12'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_DEV_OPT_LEVEL = '0'
New-Item -ItemType Directory -Force -Path $env:TEMP,$env:GRAPHITE_SWING_DIR | Out-Null
python -B -m pip install --no-cache-dir --target $env:PYTHONPATH psutil==7.2.2
if ($LASTEXITCODE) { throw 'Install psutil' }
cargo test --locked -p graphite-desktop -p graphite-desktop-ui-egui --no-default-features --features graphite-desktop/ui_egui
if ($LASTEXITCODE) { throw 'Desktop regression' }
cargo test --locked -p graphite-editor --lib
if ($LASTEXITCODE) { throw 'Editor regression' }
cargo test --locked -p graphite-desktop-wrapper
if ($LASTEXITCODE) { throw 'Wrapper regression' }
if ((Get-FileHash ..\run-swing.graphite).Hash -ne '4E3D7CD2CACB4CAA0671282CD47EE76232DC18B919710C280765CD8CFC72AA7F') { throw 'Scene mismatch' }
Copy-Item ..\run-swing.graphite $env:GRAPHITE_SWING_DIR

foreach ($rev in '23056cc42','314f350d6','0ec6f23dd','d8c1a2ad9') {
    $copy = "$env:CARGO_TARGET_DIR\bench-$rev"
    if (!(Test-Path $copy)) {
        python -B ..\stage_windows_bench.py $rev
        if ($LASTEXITCODE) { throw "Stage $rev" }
    }
    $env:GRAPHITE_GIT_COMMIT_HASH = $rev
    Push-Location $copy
    try {
        # 预先展开多个归档时，文件时间可能早于上一次构建。强制重建有差异的底层依赖。
        cargo clean --profile fast-bench -p graphite-desktop-ui-types -p wgpu-sync -p text-nodes -p graphite-editor
        if ($LASTEXITCODE) { throw "Refresh $rev" }
        cargo build --locked --profile fast-bench -p graphite-desktop -p graphite-mcp --no-default-features --features graphite-desktop/interaction-bench
        if ($LASTEXITCODE) { throw "Build $rev" }
    } finally {
        Pop-Location
    }
    $env:RUST_LOG = 'error'
    foreach ($trial in 1..3) {
        $out = "$env:CARGO_TARGET_DIR\$rev-$trial"
        New-Item -ItemType Directory -Force -Path $out | Out-Null
        python -B tools/graphite-mcp/tests/egui_interaction_bench.py "$env:GRAPHITE_SWING_DIR\run-swing.graphite" --output $out > "$out\summary.jsonl"
        if ($LASTEXITCODE) { throw "Benchmark $rev / $trial" }
    }
}
```

若只能从源码生成场景，跳过上方原文件的校验与复制，在 #39 的隔离副本构建完成后、第一轮采集前执行下列命令。各版本共用此次生成的文件，保存的修订信息和文件哈希可能不同。

```powershell
cargo test --locked --profile fast-bench -p graphite-desktop -p graphite-mcp -p graphite-animation-export --no-default-features --features graphite-desktop/interaction-bench --test project run_and_swing_on_shared_rig
```

## 2027-01-01 · 第六阶段合入索引（PR #42–#44）

以下是各 PR 交付时的记录。AOJIAO-42 在合并后的同一基线上重新生成工程、测量误差并核验四工作区。

| PR | 合并提交 | AOJIAO | 交付 | 验收记录 |
| --- | --- | --- | --- | --- |
| [#42](https://github.com/aojiaoxiaolinlin/Graphite/pull/42) | `954fa12c1` | AOJIAO-45 | 播放器复用 `SampleScratch`，Bevy 共享资产与多实体基准 | Release 100 实例 `sample_into` 稳态 0 次分配 / 0 B，P50 67.28 µs，加速 1.32 倍。100 实体无头 `App::update()` P50 915.41 µs，每实体 25.5 KiB。运行时 49 项、Bevy 8 项通过 |
| [#43](https://github.com/aojiaoxiaolinlin/Graphite/pull/43) | `5730144ab` | AOJIAO-43 | 绑定与导出工作区、双语检查器、四套独立布局 | 1,974 项通过，2 项忽略。4 工作区 × 2 种语言 × 4 档缩放 × 4 种宽度共 128 组切换通过。F11–14 PNG RGBA 和 SVG 与独立渲染器一致 |
| [#44](https://github.com/aojiaoxiaolinlin/Graphite/pull/44) | `843d1347c` | AOJIAO-46 | 桌面默认启用 `ui_egui`，保留旧命令与显式 `cef_bundle` | 桌面 37 项、egui 641 项通过。15 组特性解析覆盖默认无 CEF 和显式 CEF 入口。WSL2 实窗 IPC 第 1–8 步 11.46 s 通过 |

### 第六阶段回归

[PR #45](https://github.com/aojiaoxiaolinlin/Graphite/pull/45)（AOJIAO-42）从 `develop@843d1347c` 切出 `feature/phase6-acceptance`，在 `0a1319cf8` 修复 IPC 后复验。环境为 WSL2 Linux x86_64、Core i7-1355U、12 个逻辑 CPU、Rust / Cargo 1.98.1。

**四工作区 IPC 修复**。新增第 8 步断言后，在基线默认构建上切到 `Rigging` 即返回 `InvalidParams`。原适配器只解析两项 `WorkspacePreset`，直接读取 `layout.preset` 也会将绑定和导出报告为绘制。现在[桌面 IPC](desktop/wrapper/src/mcp_ipc.rs) 复用工作区栏的 `DesktopWorkspace` 与 `SwitchDesktopWorkspace`，切换响应和后续查询都用 `desktop_workspace()` 识别当前布局，保留旧存档格式。

**默认 egui 实窗**。[第 1–8 步](tools/graphite-mcp/tests/e2e_desktop_ipc.py) 在默认日志下用时 **12.41 s**。第 7 步独立填色与画布像素一致，拖动共享边、保存重开再编辑的间隙均为 0。第 8 步在 F12（12000 tick）进入元件路径 `10 → 20 → 30 → 40`，依次切换动画、绑定、导出、绘制，逐次核对可见面板、文档 ID 与版本、视点、播放头、选区、编辑路径和历史长度。随后在绑定工作区拖动双骨 IK，在动画工作区修改曲线，在导出工作区经 IPC 导出序列。中文命名经 GDD 重开保留，重启保留 `zh-CN`。

**独立渲染对照**。指定本轮构建的 `ANIMATION_RENDER_BIN`，显式路径失效时测试报错。双角色 `swing` 的 F11–14 与同一份 G2DA v1 的 `scene` 输出按帧对应，24 fps、512 × 512、透明背景。四帧共 1,048,576 个像素的 RGBA 全部相同，PNG 压缩文件字节有差异。四份 SVG 分别为 604 / 298 / 592 / 598 B，逐字节相同。原生文件选择器和 Windows 键盘输入不在本轮实窗覆盖内。

**全量测试**。三个工作区合计 **2,196 项通过，0 失败，0 编译警告**。编辑器沿用 2 项单测和 5 项文档测试的忽略标记。默认桌面依赖树含 `graphite-desktop-ui-egui`，无 CEF。独立 `animation-runtime` 工作区的锁定依赖树中 Bevy 包数为 0。

| 范围 | 通过 | 重点核验 |
| --- | ---: | --- |
| `graphite-desktop` / `graphite-desktop-ui-egui --lib` | 37 / 641 | 四工作区 128 组切换、曲线选区与 AI 协作、绑定和导出检查器 |
| `graphite-editor` / `document-format` | 1,319 / 114 | 旧布局恢复、视点与选区、动画事务、存储与迁移 |
| `graphite-animation-export` / `graphite-desktop-wrapper` / `graphite-mcp` | 18 / 4 / 6 | 工程直出、程序化烘焙、独立渲染对照和导出错误处理 |
| `animation-runtime` / `animation-bevy` | 49 / 8 | 采样一致性、缓存回退、2 / 32 / 100 实体共享 G2DA v1、时钟与换装隔离、剑尖与袖口挂点误差小于 0.5 px |

#### 同源工程与几何误差

通过 `GRAPHITE_SWING_DIR` 同时保存编辑器参考姿势和 G2DA v1，独立播放器与 Bevy 读取相同的导出资产。按[既有距离算法](tools/graphite-animation-export/tests/project/metric.rs)对编辑器、播放器和 Bevy 两两比较。表内取三组中的最大值，单位为 px，均严格小于 0.5。

| 场景 | G2DA 字节 | 姿势 / 轮廓 | 剑尖最大误差 | 轮廓最大误差 | 验证结果 |
| --- | ---: | ---: | ---: | ---: | --- |
| `swing` | 14,106 | 30 / 312 | 0.0000302505 | 0.231492 | 网格复用 12 次，翻转回退 6 次 |
| `run+swing` | 5,835 | 12 / 72 | 0.0000350712 | 0.117750 | 6/6 次换装保持 ID、顺序与剑尖稳定，4/4 次标记命中，暂停或定位没有重复事件 |

WSL2 上用 Mesa 25.2.8 D3D12（Intel Iris Xe）离屏回放 Bevy 网格。双角色 `swing` 与 `run+swing` 的 GPU P50 / P95 分别为 36.927 / 48.385 µs 和 32.968 / 41.875 µs，计时不含窗口呈现。

#### 多实例采样

两个 Release 示例各自构造一份共享资产。[播放器](animation-runtime/animation-bench/examples/multi_instance.rs) 用线程 CPU 时间，预热 60 轮后测 360 轮，逐实例核对两种采样输出。[Bevy](animation-bevy/examples/multi_instance_bench.rs) 测设置时刻和无头更新的墙钟时间，预热 30 轮后测 180 轮。耗时均为整批 P50 / P95，单位 µs。零分配仅指预热后的 `sample_into`。

| 实例数 | `sample` | `sample_into` | 复用后堆分配次数 / 字节 | Bevy 更新 | 含姿势与网格的每实体增量 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 1.79 / 2.35 | 1.29 / 1.34 | 0 / 0 | 18.39 / 20.05 | 26.3 KiB |
| 32 | 23.30 / 25.61 | 17.93 / 19.43 | 0 / 0 | 182.53 / 365.46 | 22.8 KiB |
| 100 | 71.68 / 118.16 | 53.58 / 90.51 | 0 / 0 | 575.07 / 947.23 | 24.7 KiB |

100 实例原接口每批分配 1,465 次、267,840 B，复用后 P50 加速 1.34 倍。此处比较同轮两种接口，历史 PR #42 的运行环境和调度可能不同。

**Windows 待办**。待 Windows 节点上线后，AOJIAO-44 补齐原生桌面 MCP IPC、发现与重连、跨平台自动化。AOJIAO-41 在 PR #44 的默认 egui 构建上验证 Windows 启动，并选择性移植上游 [PR #5314](https://github.com/GraphiteEditor/Graphite/pull/5314) 的 IME、候选窗和修饰键修复。[验收范围与下一阶段候选](ROADMAP-NEXT.md)

#### 复现本轮验收

在 Linux 图形会话的仓库根目录执行。首次构建按[桌面说明](desktop/README.md)准备资源。本轮按 [CI](.github/workflows/check.yml) 校验并解压字体、图标归档，第三方许可文件用测试占位。为限定在两个缓存目录内，分步运行 [acceptance.py](animation-bevy/acceptance.py) 的测试和示例，两个独立工作区串行共用动画缓存。

```sh
set -e
export CARGO_TARGET_DIR="$HOME/.cache/graphite-target-p6-w2-accept"
export CARGO_BUILD_JOBS=8
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0
anim="$HOME/.cache/graphite-anim-target-p6-w2-accept"
export GRAPHITE_SWING_DIR="$CARGO_TARGET_DIR/scene"
export ANIMATION_RENDER_BIN="$anim/debug/animation-render"
mkdir -p "$GRAPHITE_SWING_DIR"

cargo build --locked -p graphite-desktop -p graphite-mcp
cargo tree --locked -p graphite-desktop --prefix none > "$CARGO_TARGET_DIR/desktop.tree"
grep '^graphite-desktop-ui-egui ' "$CARGO_TARGET_DIR/desktop.tree"
if grep -Ei '^(graphite-desktop-ui-cef|cef[-_ ]|libcef)' "$CARGO_TARGET_DIR/desktop.tree"; then exit 1; fi
(
    cd animation-runtime
    export CARGO_TARGET_DIR="$anim"
    cargo test --workspace --locked
    cargo build --locked -p animation-render
    cargo tree --workspace --locked --prefix none > "$anim/runtime.tree"
    if grep -i '^bevy' "$anim/runtime.tree"; then exit 1; fi
)
python3 -B tools/graphite-mcp/tests/e2e_desktop_ipc.py
cargo test --locked -p graphite-desktop -p graphite-editor -p graphite-animation-export \
    -p graphite-desktop-wrapper -p graphite-mcp -p document-format
cargo test --locked -p graphite-desktop-ui-egui --lib
(
    export CARGO_TARGET_DIR="$anim"
    cd animation-bevy
    cargo test --workspace --locked
    cd ../animation-runtime
    cargo run --release --locked -p animation-bench --example multi_instance
    cargo run --release --locked -p animation-bench --example swing -- "$GRAPHITE_SWING_DIR/swing.g2da"
    cd ../animation-bevy
    cargo run --release --locked --example multi_instance_bench
    cargo run --release --locked --example acceptance -- "$GRAPHITE_SWING_DIR"
)
```

同一图形环境下继续运行离屏检查，需 C++17、EGL 和 OpenGL 开发库。

```sh
c++ -std=c++17 -O2 animation-bevy/examples/acceptance/gpu.cpp -lEGL -lGL -o "$GRAPHITE_SWING_DIR/gpu"
EGL_PLATFORM=surfaceless GALLIUM_DRIVER=d3d12 "$GRAPHITE_SWING_DIR/gpu" \
    "$GRAPHITE_SWING_DIR/mesh-1.bin" "$GRAPHITE_SWING_DIR/mesh-2.bin" "$GRAPHITE_SWING_DIR/run-swing.bin"
```

## 第七阶段

### 嵌套场景预览与序列导出（AOJIAO-47）

[PR #46](https://github.com/aojiaoxiaolinlin/Graphite/pull/46) 已合入 `develop@23a498061`。绑定与导出检查器按播放头采样嵌套场景，可核对分层混合、换装、挂点世界坐标和插槽遮挡顺序。预览参数仅影响所选实例。序列保留源帧编号，取 `start + n × step ≤ end`，各帧从绝对帧号换算 tick。

按 PR #46 的验收记录，`swing` 和 `run-swing` 各检查 24 帧，72 个剑尖和 22 个可见袖口相对导出的最大偏差均为 0.000000 px，另外两帧换画时袖口隐藏。F11–14 的 PNG RGBA 逐像素、SVG 逐字节一致。在 24000/1001 fps 下从 F3 每隔 5 帧输出，四份 SVG 分别与独立渲染器在 3003、8008、13013、18018 tick 的输出一致。主工作区 2,031 项、独立运行时 50 项通过，桌面 IPC 第 1–8 步用时 12.41 s。

### 播放并发写入和 AI 四联图（AOJIAO-48）

**同机对照方法**。基线 `49f4c79bc` 在 `develop@23a498061` 上只增加驱动和计时，修复版为 `25901b76b`。使用 WSL2、i7-1355U、12 个逻辑 CPU、15 GiB、Rust 1.98.1、Vulkan Mailbox、Mesa 25.2.8 llvmpipe、60 Hz。两版都使用 `fast-bench`。每个进程独立配置，打开同一份 16 层 `run-swing.graphite`，1200 × 800、缩放 500%、展开 101–104、前后各两帧共 42 条洋葱皮轮廓。按修复前→后、后→前、前→后配对，各跑三轮。预热 1 秒，计时 6 秒，末尾留 400 ms 匹配在途输入。两次试采检测到系统时钟倒退约 473 和 410 ms，停止采集，表中两版均改用 Linux `CLOCK_MONOTONIC` 重新测量。旧驱动和 Windows 继续使用原计时路径。

**输入和呈现**。压感每秒 120 次，排除每笔的一次悬停，统计编辑器返回后开始更新并呈现的首张视口纹理。拖帧每秒 60 次，只统计对应 tick。播放中每秒 20 次通过 MCP 修改风力、采样值和标记，只统计对应标记。AI 两项用相同输入，展开 320 px 面板，先通过 `propose_inbetween` 生成袖口 F11 / F12 / F13 补间，检查每次呈现绑定的 UI 已绘制完整的起始、原画、候选和结束四联图。落笔改变文档版本后，候选保留可见并遵循过期保护。包含面板占用空间引起的视口变化，未计入首次生成和解码。

下表按版本和负载合并三轮样本，分位数取向上取整的秩，Max 覆盖三轮全部样本。间隔只在每轮计时区间内按相邻窗口呈现计算。输入分母保留被合并或覆盖的位置。最后一列按该版本的采集顺序列出每轮超过 25 ms 的次数。

| 负载 | 修复 | 输入 P50 / P95 / Max（ms） | 可见输入 | 帧间隔 P50 / P95 / Max（ms） | >25 ms / 总间隔 | 三轮 >25 ms |
| --- | --- | --- | ---: | --- | ---: | --- |
| 压感 | 前 | 48.422 / 104.223 / 143.262 | 2070/2070 | 17.861 / 35.076 / 51.240 | 159/894 | 62 / 37 / 60 |
| 压感 | 后 | 38.028 / 86.827 / 129.896 | 2070/2070 | 17.443 / 31.711 / 45.433 | 112/941 | 30 / 35 / 47 |
| 拖帧 | 前 | 58.687 / 84.216 / 94.943 | 829/1080 | 17.338 / 23.938 / 30.753 | 34/1006 | 1 / 30 / 3 |
| 拖帧 | 后 | 52.011 / 60.160 / 74.338 | 878/1080 | 17.154 / 22.294 / 31.894 | 5/1041 | 2 / 3 / 0 |
| 播放 + MCP | 前 | 36.897 / 50.877 / 62.866 | 360/360 | 17.566 / 24.088 / 33.877 | 25/996 | 1 / 7 / 17 |
| 播放 + MCP | 后 | 36.015 / 50.314 / 69.171 | 360/360 | 17.116 / 22.267 / 28.513 | 5/1041 | 1 / 4 / 0 |
| AI + 压感 | 前 | 46.889 / 99.947 / 132.095 | 2070/2070 | 17.697 / 33.880 / 53.334 | 159/912 | 46 / 61 / 52 |
| AI + 压感 | 后 | 44.720 / 103.737 / 174.385 | 2070/2070 | 17.882 / 34.322 / 59.202 | 156/900 | 58 / 43 / 55 |
| AI + 拖帧 | 前 | 58.147 / 81.295 / 114.865 | 798/1080 | 17.800 / 27.911 / 38.024 | 104/948 | 28 / 8 / 68 |
| AI + 拖帧 | 后 | 51.367 / 65.437 / 85.604 | 823/1080 | 17.052 / 22.335 / 31.329 | 13/1040 | 5 / 5 / 3 |

#### 播放写入为什么会等

1. [播放头推进和跳帧](editor/src/messages/animation/animation_message_handler.rs)原来每次都会提交底图求值。该工程的两名角色由动画覆盖层采样，底图没有时间输入。多余的求值会置位 `geometry_pending`。[桌面端](desktop/src/app.rs)按顺序处理写入，`WaitOutcome` 等待几何时会合并后续播放时钟。写完还要重建图层树来取文档 ID、版本号和几何状态。
2. [执行器](editor/src/node_graph_executor.rs)在首次需要时复用导出已有的依赖检查，将结果缓存在当前图上。只在同文档、上次成功、图和资源哈希未变、无待处理几何且未展开节点图时复用静态底图。时间、动画曲线或指针输入仍触发求值。播放头和覆盖层继续更新。[写入回填](desktop/wrapper/src/mcp_ipc.rs)沿用本次轮询的文档和版本，再检查选区网络与几何状态。只在需要等待时主动请求运行时更新。
3. [AI 面板](desktop/ui-egui/src/components/panels/ai_workbench.rs)逐帧借用候选、PNG 和历史记录。中间版 `93c61328f` 已消除这组播放写入的几何等待，但 AI 压感输入 P95 从 96.587 增至 113.144 ms。加入完全相同的 UI 帧复用后，`3dee186d5` 在另一组三轮中将 AI 压感 P95 控制在 98.375 ms（同期基线 96.547 ms）。播放头持续移动，1,055 个播放 UI 帧没有一次完全相同，播放输入 P95 从 59.866 增至 70.895 ms，长间隔从 85/941 增至 93/928。其中 85 次窗口合成呈现耗时超过 10 ms，最长间隔中视口更新和呈现分别耗时 22.33 和 20.86 ms。
4. [最终渲染路径](desktop/ui-egui/src/renderer.rs)继续执行布局与事件处理。窗口尺寸与 DPI 相同、没有纹理增量、仅有托管网格时，比较前后两帧几何与裁剪。相同则复用，否则取变化前后覆盖范围的并集。小于半屏时，在透明临时纹理上按原顺序重绘相交区域并复制回去。大面积变化、图元数改变、外部纹理和回调走整帧。代价是保留上一帧网格和一张按需分配的 BGRA8 窗口纹理（1200 × 800 时约 3.66 MiB）。GPU 回读在 1、1.25、2 倍缩放下核对半透明播放头移动、裁剪、停留与整帧结果逐字节一致。

#### 同机对照结果

- **播放与写入**。基线 360 次写入中有 351 次等待过几何，共轮询 619 次。25 个长间隔里有 19 个伴随等待。最长的 33.877 ms 间隔里，编辑器执行 1.43 ms，随后多出一次运行时更新，视口更新 16.00 ms 与合成呈现 21.85 ms 重叠。修复后 360 次均无需等待，编辑器返回到结果回填结束的 P50 / P95 / Max 从 9.160 / 22.124 / 36.449 降至 0.218 / 0.477 / 2.989 ms，其中单独回填 P95 从 0.584 降至 0.003 ms。播放中的 1,068 个 UI 帧有 622 个局部重绘，平均覆盖 11.29% 窗口。UI 提交 P95 从 9.809 降至 7.661 ms，合成呈现 P95 从 13.265 降至 10.083 ms。
- **仍有长间隔**。三轮播放超过 25 ms 的次数减少 80%，占比从 2.51% 降至 0.48%。剩下 5 次中，4 次合成呈现超过 10 ms，3 次视口更新超过 10 ms。最长间隔 28.513 ms 内编辑器耗时 2.84 ms，合成呈现耗时 12.71 ms。各线程耗时有重叠。标记呈现延迟 Max 仍从 62.866 升至 69.171 ms，最慢的标记写入在发起后 4.1 ms 已完成回填，之后等到对应 UI 纹理绑定和窗口呈现。此次两版 `ipc_editor` 最大值分别为 3.100 和 4.503 ms，未重现 PR #41 的 Windows 267.916 ms 编辑器停顿，不能将两端停顿归为同一原因。
- **AI 四联图**。修复后展开面板与收起相比，拖帧 P95 为 65.437 / 60.160 ms，压感为 103.737 / 86.827 ms。与同样展开的基线相比，拖帧长间隔从 104 次降到 13 次，压感 P95 上升 3.790 ms。压感三轮 P95 分别由 94.697 / 103.112 / 101.503 变为 119.351 / 86.531 / 103.064 ms。第一轮最大输入延迟 174.385 ms，前一次视口更新在输入后 4.27 ms 启动，早于编辑器返回的 5.08 ms，耗时 84.476 ms。按同一因果条件，下一次有效更新在 114.63 ms 启动，147.47 ms 完成，174.38 ms 呈现。该样本计入上表。

**AI 压感专项复核**。停止编译，使用同一工程、二进制和时钟，仅传 `--cases ai_pen`，按后前、前后、后前再各测三轮。输入 P50 / P95 / Max 从 44.477 / 99.792 / 140.255 变为 38.719 / 89.194 / 130.416 ms，间隔从 17.753 / 34.448 / 54.927 变为 17.598 / 31.753 / 47.608 ms，长间隔从 163/901 降到 136/938。合并正式组与复核组后，两版各有 4,140 个有效输入，P95 从 99.917 降至 96.539 ms，长间隔从 322/1,813 降至 292/1,838，最大输入延迟从 140.255 升至 174.385 ms。不同轮次波动明显，未观察到稳定的 P95 退化，极端慢帧仍需跟踪。

AOJIAO-48 附件 `AOJIAO-48-traces.zip` 含正式组 30 份、中间版两组各 30 份和专项复核 6 份原始轨迹、逐轮汇总与同源工程。解压后在修复版仓库根目录执行 `python3 -B <解压目录>/replay.py`，逐一验证汇总并从原始事件计算合并分位数。

#### 回归与复现

默认 egui 下，`graphite-desktop` 37、`graphite-desktop-ui-egui --lib` 645、`graphite-desktop-wrapper` 4、`graphite-mcp` 6、`graphite-editor` 1,320、`graphite-animation-export` 22，合计 **2,034 项通过，0 失败，0 编译警告**。编辑器按原定义忽略 2 项测试、5 个文档示例。桌面 IPC 第 1–8 步用时 12.00 s，覆盖 `Busy`、`StaleDocument`、幂等重放、单步撤销、四工作区与独立渲染器序列对照。独立 `animation-runtime` 依赖树含 0 个 Bevy 包。

在已按 CI 准备桌面资源的 WSLg 图形会话中，使用同一个缓存目录。先在 `49f4c79bc` 构建并保留两份可执行文件，再在 `25901b76b` 重复构建，所有采样都使用修复版脚本。指定本机的 Vulkan ICD 路径，保持窗口可见，采样期间停止其他构建。脚本不传 `--cases` 时仍只跑原三项。

```sh
export CARGO_TARGET_DIR="$HOME/.cache/graphite-target-p7-w2-perf"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0
export WGPU_BACKEND=vulkan VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json
export GRAPHITE_SWING_DIR="$CARGO_TARGET_DIR/scene"
mkdir -p "$GRAPHITE_SWING_DIR" "$CARGO_TARGET_DIR/base/fast-bench"

# 在两个版本各执行一次，基线额外保存二进制
cargo build --locked --profile fast-bench -p graphite-desktop -p graphite-mcp \
  --features graphite-desktop/interaction-bench
if [ "$(git rev-parse --short=9 HEAD)" = 49f4c79bc ]; then
  cp "$CARGO_TARGET_DIR/fast-bench/graphite" "$CARGO_TARGET_DIR/fast-bench/graphite-mcp" \
    "$CARGO_TARGET_DIR/base/fast-bench/"
fi

# 在修复版生成一次工程，交替运行
cargo test --locked -p graphite-animation-export --test project run_and_swing_on_shared_rig
for trial in base-1 fixed-1 fixed-2 base-2 base-3 fixed-3; do
  binaries="$CARGO_TARGET_DIR"
  case "$trial" in base-*) binaries="$CARGO_TARGET_DIR/base" ;; esac
  out="$CARGO_TARGET_DIR/$trial"
  mkdir -p "$out"
  CARGO_TARGET_DIR="$binaries" python3 -B tools/graphite-mcp/tests/egui_interaction_bench.py \
    "$GRAPHITE_SWING_DIR/run-swing.graphite" --cases pen scrub mcp ai_pen ai_scrub \
    --output "$out" > "$out/summary.jsonl" || exit 1
done
```

### AOJIAO-49 · 画师快捷键、右键菜单与共享范围

在 `develop@d2c0fc42f` 的默认 egui 工作台上，右键工作区按钮或播放按钮可查看对应的快捷键。保留 F2 图层重命名和空格平移。文本框、画布文字、IME 预编辑与提交、弹窗及指针拖动期间暂停工作台快捷键。

| 按键 | 操作 |
| --- | --- |
| F5 | 播放或暂停 |
| F6 / F7 | 按文档时间基后退或前进一帧 |
| F8 | 开关洋葱皮，保留前后帧数和透明度 |
| F9 | 返回父级。恢复进入前的视点、选区和片段 |
| Shift + F5 / F6 / F7 / F8 | 依次切换绘制、动画、绑定、导出工作区 |

**试用步骤**。打开双角色 `swing.graphite`，将播放头移到 F12。右键 `armArt` 可重画当前帧。右键 `smear` 块的 F13 可拆成两段，延展一帧时不会越过片段末尾或覆盖相邻曝光。右键子片段展开嵌套轨道，在曲线行或关键帧菱形上右键选择插值、增删关键帧或切换曲线视图。每次编辑后撤销一次，核对原曝光区间和曲线。

**范围核对**。右键元件库或面包屑中的元件。共享编辑显示场景中的实际实例数，包括父元件复用带来的重复放置。选择“仅编辑当前实例覆盖”打开独立窗口，根实例可设置不透明度，嵌套实例可设置局部时间偏移。对 `10 / 20 / 30 / 40` 将偏移设为 0，F12 左右剑光的局部 tick 应分别为 4000 和 5000。恢复继承后均为 5000。根实例恢复自身不透明度和参数，子级恢复指定路径的偏移，两者互不清除。“在时间轴中定位”从对应角色展开到目标轨道。

**自动化复现**。按[桌面构建说明](desktop/README.md)准备资源后运行以下命令。界面测试覆盖中英文、窄窗口和 100% / 125% / 150% / 200% 缩放。编辑器测试验证实际取样、共享图层、不透明度、父级导航和单步撤销。真人寻找入口的耗时、误改次数及 Windows 原生 IME 仍需单独试用。

```sh
cargo test --locked -p graphite-desktop-ui-egui --lib artist_workflow
cargo test --locked -p graphite-editor artist_workflow
cargo test --locked -p graphite-editor timeline_panel_scrub_redraw_undo_and_shared_symbol_sync
```

**WSL2 回归**。默认 egui 构建通过 2,044 项测试，其中 `graphite-desktop` 37、`graphite-desktop-ui-egui --lib` 653、`graphite-editor` 1,322、`graphite-desktop-wrapper` 4、`graphite-mcp` 6、`graphite-animation-export` 22。零失败、零编译警告，编辑器原有 2 项单元测试和 5 项文档测试按仓库配置忽略。桌面 IPC 第 1–8 步用时 12.34 秒。F11–14 的 PNG RGBA 与 SVG 字节均与独立 `animation-render` 一致，24000/1001 fps、步长 5 的四个采样点也一致。

## 第八阶段

### 2027-01-01 · 合入记录

| PR | 合并提交 | 交付 |
| --- | --- | --- |
| [#49](https://github.com/aojiaoxiaolinlin/Graphite/pull/49) · AOJIAO-51 | `e1c28ed0f` | Bevy 实体用 `AnimationSocketFollower` 跟随剑尖或袖口，按实例路径和插槽消歧。用 `AnimationTrack` 混合上下身动作，跨循环按顺序派发 `AnimationMarkerEvent`。复用 `AnimationPoseState` 和 `Mesh` 缓冲 |
| [#50](https://github.com/aojiaoxiaolinlin/Graphite/pull/50) · AOJIAO-50 | `bf461089d` | 时间轴与导出工作区共用[双语进度窗口](desktop/ui-egui/src/components/window/main_window/sequence.rs)。按片段批选和设置帧范围，显示当前片段、源帧、完成数与耗时。[桌面与无头 MCP](tools/graphite-mcp/README.md#batch-export) 支持 `export_sequence`、`sequence_status` 和 `cancel_sequence` |

**PR #49 性能记录**。合入时的 [Release 同机对照](animation-bevy/examples/multi_instance_bench.rs)中，100 个角色共享一份 G2DA，每个角色带两个跟随实体。关闭和开启 `reuse_buffers` 各预热 30 帧、测量 180 帧。整批定位与无头 `App::update()` 的 P50 从 855.98 降到 334.75 µs（**−60.9%**），P95 从 1,962.78 降到 976.66 µs。每帧堆分配从 9,480.0 次降到 1,021.2 次，分配字节数从 4,005,951 降到 337,729 B（**−91.6%**）。该指标统计每帧累计分配量，常驻内存由示例单独报告。

**PR #50 取消与重试**。同一批次共用一次工程快照，按绝对源帧取样。等待或渲染期间可请求取消，状态变为 `cancelled` 后可复用目录。全部帧暂存成功后进入不可取消的[发布阶段](tools/graphite-animation-export/src/sequence/publish.rs)，最后写入 `manifest.json`。发布失败时回滚已替换的文件。单片段保留原有扁平路径，批量导出按片段分目录。

### AOJIAO-52 · 三工作区验收

从 `develop@bf461089d` 切出 `feature/phase8-acceptance`。环境为 WSL2 Linux x86_64、Core i7-1355U、12 个逻辑 CPU、Rust / Cargo 1.98.1。

**首帧回归与修复**。初验时原有 12 项 Bevy 测试通过，但 [`run+swing` 的第一次更新](animation-bevy/examples/acceptance/main.rs#L100) 中，插槽绑定已可见，`AnimationSlotSurface.visible` 仍为 `false`。PR #49 的缓冲复用路径先创建空表面，再试图在同一系统内查询并填充它。Bevy 延迟执行 `Commands`，此时查询不到新实体。[修复 `da18c9527`](animation-bevy/src/plugin.rs) 将创建移到网格求值之后，直接写入当帧的可见性、网格模式、填充与描边颜色。已存在的表面仍原地更新。[新增回归测试](animation-bevy/tests/integration.rs)分别从缓存网格、替换附件、空曝光起播，只执行一次 `app.update()`。修复前复现失败，修复后通过。

**测试计数**。主工作区六包 **2,051** 项，两个独立工作区 **63** 项，指定范围合计 **2,114** 项。跨端脚本另有 `document-format` 114 项，去重后共 **2,228 项通过，0 失败，0 编译警告**。编辑器原有 2 项单测、5 项文档测试保持忽略。Python 端到端脚本与性能示例单独记录。

| 范围 | 通过 | 核对结果 |
| --- | ---: | --- |
| `graphite-desktop` / `graphite-desktop-ui-egui --lib` / `graphite-desktop-wrapper` | 37 / 655 / 4 | 默认构建、双语批选与取消、四工作区 |
| `graphite-editor` / `graphite-animation-export` / `graphite-mcp` | 1,322 / 26 / 7 | 编辑历史与时间轴、分层导出、批次与协议 |
| `animation-runtime` / `animation-bevy` | 50 / 13 | 两者均以 `-D warnings` 运行。运行时锁定依赖树中 Bevy 包数为 0，100 实例预热后 `sample_into` 零堆分配 |
| `document-format` | 114 | 存储、迁移与重开。脚本重复运行的编辑器、导出和动画测试只计一次 |

**桌面与 MCP**。默认桌面依赖树包含 egui，无 CEF。编译结束后，[实窗 IPC 第 1–8 步](tools/graphite-mcp/tests/e2e_desktop_ipc.py)用时 **13.96 s**，[无头 MCP](tools/graphite-mcp/tests/e2e_mcp.py)用时 **2.12 s**。有并行编译的首轮也通过，分别为 24.41 s 和 4.25 s。实窗核对了拖动期间的 `Busy`、旧版本的 `StaleDocument`、AI 候选与单步撤销、四工作区切换、中文保存重开、双骨 IK 和曲线。拖动共享边和重开后再编辑的间隙均为 0。

**序列与批量导出**。第 8 步显式指定本轮构建的 `ANIMATION_RENDER_BIN`。24 fps 下 F11–14 的 4 张 512 × 512 PNG 共 1,048,576 个像素，解码后 RGBA 完全一致，4 份 SVG 逐字节相同。

- 通过同一 MCP 连接查询双片段 PNG 任务，完成数和耗时单调不减。第 1/48 帧后取消，状态到达 `cancelled` 时输出目录为空。
- 在原目录按 24000/1001 fps 重试 SVG，返回结果与 `manifest.json` 的片段记录一致。脚本核对了 `scene` 的 F3、8、13、18（步长 5），本轮另用同一份 `workbench_seq.g2da` 核对了 `11/101` 的 F11、13（步长 2，11011、13013 tick）。**6/6 份 SVG** 均与独立渲染器逐字节相同。
- [分层工程测试](tools/graphite-animation-export/tests/project/advanced.rs)另验 `run` 和 `swing` 共 8 帧 SVG 与定义空间取样一致。[导出测试](tools/graphite-animation-export/tests/sequence.rs)验证了发布失败时原文件保留。

**Bevy 行为**。剑尖变换挂点和袖口曲面挂点在自动查找与显式路径下均匹配，关闭跟随后保持原位，恢复后重新对齐。上身挥剑权重在 0.4 s 内从 0 经 0.5 到 1，下身保持跑步姿势，静音轨道不发标记。跨越或正好落在循环边界时，先发结束再发开始。一次从 49000 推进到 97000 tick，按序收到 6 条事件。开关缓冲复用后逐帧姿势和换装结果一致。

**跨端几何**。修复后完整复跑 `animation-bevy/acceptance.py`。编辑器、播放器与 Bevy 读取同源姿势和 G2DA v1，表中误差取三者两两比较的最大值，均严格小于 0.5 px。[可见轮廓距离算法](animation-bevy/examples/acceptance/outline.rs)

| 场景 | 姿势 / 轮廓 | 剑尖最大误差（px） | 轮廓最大误差（px） | 其他断言 |
| --- | ---: | ---: | ---: | --- |
| `swing` | 30 / 312 | 0.0000302505 | 0.231492 | 网格复用 12 次，翻转回退 6 次 |
| `run+swing` | 12 / 72 | 0.0000350712 | 0.117750 | 6/6 次换装保持 ID、顺序与剑尖稳定。4/4 次 `sword_pass` 命中，暂停和定位无重复 |

Mesa 25.2.8 D3D12（Intel Iris Xe）离屏回放两名角色的网格，`swing` 和 `run+swing` 的 GPU P50 / P95 分别为 37.187 / 49.062 µs 和 33.125 / 42.656 µs，均不含窗口呈现。

**修复后百实例复测**。在其他编译与测试结束后，按 PR #49 的方法连续运行三轮。100 实体各轮 P50（关闭 → 开启复用，µs）为 744.80 → 287.53、694.82 → 287.51、689.31 → 291.96，分别降低 61.4%、58.6%、57.6%。三轮每帧分配均从 4,004,245 降到 337,729 B（−91.6%）。每轮只比较同一进程内的两种模式。

#### 第八阶段复现

在 Linux 图形会话中，从仓库根目录运行。先按[桌面说明](desktop/README.md)准备资源。本轮按 [CI](.github/workflows/check.yml) 校验字体与图标归档，第三方许可清单使用测试占位文件。离屏回放需要 C++17、EGL 和 OpenGL 开发库。

```sh
set -e
export CARGO_TARGET_DIR="$HOME/.cache/graphite-target-p8-accept"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0
export ANIM_TARGET="$HOME/.cache/graphite-anim-target-p8-accept"
export ANIMATION_RENDER_BIN="$ANIM_TARGET/debug/animation-render"
(
    unset CARGO_PROFILE_DEV_DEBUG CARGO_PROFILE_DEV_OPT_LEVEL
    export CARGO_TARGET_DIR="$ANIM_TARGET" RUSTFLAGS="-D warnings"
    cd animation-runtime
    cargo test --workspace --locked
    cargo build --locked -p animation-render
    cd ../animation-bevy
    cargo test --workspace --locked
    for run in 1 2 3; do
        cargo run --release --locked --example multi_instance_bench
    done
)
cargo build --locked -p graphite-desktop -p graphite-mcp
cargo tree --locked -p graphite-desktop --prefix none > "$CARGO_TARGET_DIR/desktop.tree"
grep '^graphite-desktop-ui-egui ' "$CARGO_TARGET_DIR/desktop.tree"
if grep -Ei '^(graphite-desktop-ui-cef|cef[-_ ]|libcef)' "$CARGO_TARGET_DIR/desktop.tree"; then exit 1; fi
cargo test --locked -p graphite-desktop -p graphite-desktop-wrapper -p graphite-editor \
    -p graphite-animation-export -p graphite-mcp
cargo test --locked -p graphite-desktop-ui-egui --lib
python3 -B tools/graphite-mcp/tests/e2e_desktop_ipc.py --output "$CARGO_TARGET_DIR/desktop-e2e"
python3 -B tools/graphite-mcp/tests/e2e_mcp.py --output "$CARGO_TARGET_DIR/headless-e2e"
(
    cd "$CARGO_TARGET_DIR/desktop-e2e"
    for frame in 11 13; do
        tick=$((frame * 1001))
        "$ANIMATION_RENDER_BIN" workbench_seq.g2da 11/101 "actor-$tick" --start "$tick" --end "$((tick + 1))" --format svg
        cmp "seq_batch/11%2F101/frame-0000$frame.svg" "actor-$tick/frame-000000.svg"
    done
)
```

[跨端脚本](animation-bevy/acceptance.py)会自行设置三个编译目录。接着在同一终端执行以下命令，只对这次调用重定向 Cargo 缓存，保留原脚本生成工程、检查依赖、运行测试和回放网格的步骤。

```sh
export ROOT="$PWD" REAL_CARGO="$(command -v cargo)" EDITOR_TARGET="$CARGO_TARGET_DIR"
mkdir -p "$EDITOR_TARGET/accept-bin"
cat > "$EDITOR_TARGET/accept-bin/cargo" <<'SH'
#!/bin/sh
set -eu
case "$PWD" in
  "$ROOT") export CARGO_TARGET_DIR="$EDITOR_TARGET" ;;
  "$ROOT"/animation-runtime|"$ROOT"/animation-bevy)
    export CARGO_TARGET_DIR="$ANIM_TARGET" RUSTFLAGS="-D warnings"
    unset CARGO_PROFILE_DEV_DEBUG CARGO_PROFILE_DEV_OPT_LEVEL ;;
  *) exit 1 ;;
esac
exec "$REAL_CARGO" "$@"
SH
chmod +x "$EDITOR_TARGET/accept-bin/cargo"
PATH="$EDITOR_TARGET/accept-bin:$PATH" python3 -B animation-bevy/acceptance.py
```

## 2027-01-01 · 第九阶段 · AOJIAO-55 上游交点切割与封闭平面区域评估与融合（PR #5315）

在 `feature/upstream-topology-eval`（基于 `develop@c85575c25`）对照上游 [GraphiteEditor/Graphite PR #5315](https://github.com/GraphiteEditor/Graphite/pull/5315) 的 `Intersection Points` / `Planar Cells`（`linesweeper` 扫描线平面划分）与本地矢量拓扑切割实现（[topology.rs](node-graph/libraries/vector-types/src/vector/topology.rs) + [vector_attributes.rs](node-graph/libraries/vector-types/src/vector/vector_attributes.rs)），完成统一基准对照并按需融合高价值算法改进。

### 算法对照与基准结果

两套实现均在同构单元测试（[planar_cells.rs](node-graph/nodes/path-bool/src/planar_cells.rs)）下对照 8 类几何场景：

| 场景 | 上游 PR #5315（`linesweeper`）交点 / 面数 | 本地 `topology.rs` 交点 / 面数 | 关键差异与结论 |
| --- | --- | --- | --- |
| 重叠矩形 `[0,100]^2` + `[50,150]×[0,100]` | 4 / 3 | 4 / 3 | 完全一致；本地共享边界间隙 `< 1e-12` |
| 共边矩形 `[0,100]^2` + `[50,150]×[100,200]` | 2 / 2 | 2 / 2 | 完全一致；本地共享 1 条内部边，间隙 `< 1e-12` |
| 八字自交曲线（折线 + 三次贝塞尔） | 1 / 2（折线），1 / 2（三次） | 1 / 2（折线），1 / 2（三次） | 完全一致；本地自动拆分自环并保持零间隙 |
| 三线共点交汇 + 四边 T 形交点 | 7 / 6 | 7 / 6 | 完全一致，交点误差 `< 1e-4` |
| 悬垂线（进入正方形内部但未贯穿） | 1 / 1（`Mesh` 保留 7 顶点、总长 500） | 1 / 1 | 两者封闭面一致，均剔除悬垂边不产生伪面 |
| 3×3 曲线贝塞尔网格 + 双圆维恩图 | 21 / 16（网格），2 / 3（双圆） | 21 / 16（网格），2 / 3（双圆） | 交点集合与封闭面数完全一致，本地共享边界 `< 1e-12` |
| 同心圆环（外框 + 反向内孔） | 0 / 2（内孔与外框各成独立单元） | 0 / 1（反向孤立内环判为负空间，挖空外框） | 语义差异属预期：上游面向程序化切块，本地面向画师孔洞填色 |
| 远离原点 `(1e6, 1e6)` 10×10 切割 + 拖动共享边 | 2 单元（拖动单单元会撕裂邻边） | 2 面（面积精确 `50.0`，拖动共享锚点/手柄间隙 `< 1e-12` 且 `FaceId` 稳定） | 吸收局部原点面积与量级自适应容差后，本地兼具远原点精度与零间隙共享编辑 |

### 采用与放弃结论

- **已采用并融合**：
  - **`vector-types` 数值鲁棒性与交点查询补强**：在 [vector_attributes.rs](node-graph/libraries/vector-types/src/vector/vector_attributes.rs) 吸收上游局部原点有符号面积（`local_signed_area`）与极小狭缝面过滤（`-1e-12` 阈值），避免远原点面面积因浮点抵消失真；在 [topology.rs](node-graph/libraries/vector-types/src/vector/topology.rs) 吸收坐标量级自适应容差（`effective_tolerance`）、`±0.0` 归零、精细弧长退化检查，并新增不修改几何、排除普通平滑角点的 `find_intersection_points` 接口（同步在 [vector/mod.rs](node-graph/libraries/vector-types/src/vector/mod.rs) 与 [gstd/src/lib.rs](node-graph/nodes/gstd/src/lib.rs) 重导出），完整保留既有 `TopologySplitResult` 与共享边界契约。
  - **`path-bool-nodes` 上游几何模块融合**：在 [arrangement.rs](node-graph/nodes/path-bool/src/arrangement.rs) 融合 `local_area`、`encloses_area`、`meet_exactly`（`weld_anchors` + `split_at_nearby_anchors`），新增纯 Rust 几何模块 [intersection_points.rs](node-graph/nodes/path-bool/src/intersection_points.rs) 与 [planar_cells.rs](node-graph/nodes/path-bool/src/planar_cells.rs)，供后续节点图复用并承载上述同构对照测试。
- **放弃 / 本波不引入**：
  - **不以 `Planar Cells` 替代本地 `topology.rs` 交互编辑内核**：上游 `Cells` 模式输出彼此独立的闭合路径（移动共享边会与邻面开缝），`Mesh` 模式会量化坐标并重建 ID，丢失 `PointId`/`SegmentId`/`smooth_pairs`/`FaceId` 稳定性与 `region_fills` 独立填色映射。
  - **本波不接入节点图 UI / 图标 / 注册表改动**（`PlanarCellsMode` 在 `graph-craft`、`interpreted-executor`、`editor`、`frontend`、`.branding` 的接线），严守 Phase 9 第一波与 `AOJIAO-53` 的零冲突文件边界；后续若在节点图暴露 `Intersection Points` / `Planar Cells` 节点，可直接复用 `path-bool-nodes` 中已落地的核心实现。

### 验证命令与结果

```sh
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target-p9-topo \
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 \
cargo test --locked -p vector-types -p path-bool-nodes && \
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target-p9-topo \
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 \
cargo test --locked -p graphene-std --lib
```

- `vector-types`：**332 通过 / 0 失败 / 0 警告**（含 `topology` 原有 6 项 + 新增 `find_intersection_points` 与远原点局部面积 2 项）。
- `path-bool-nodes`：**29 通过 / 0 失败 / 0 警告**（含原有 9 项 + 上游 `intersection_points` 10 项 + `planar_cells` 4 项 + 同构基准对照 6 项）。
- `graphene-std`（`--lib`）：**27 通过 / 0 失败 / 0 警告**。

## 第九阶段

### AOJIAO-59 · Windows 空白画布跨端验收

2027-01-01，在 `develop@351be76eb` 上用默认 egui 构建。三工作区 **2,633 项通过，0 失败，0 编译警告**。空白工程按 24 fps 回放 12 帧，两实例共 24 组姿势、64 条可见轮廓。最大轮廓误差 **0.00003662 px**，剑尖挂点最大误差 **0.00003662 px**。

| 合入 develop | 交付与验收范围 |
| --- | --- |
| PR #52 · `f0d2f3574` | 对照上游 #5315，融合交点查询、自适应容差和局部原点面积计算，保留共边与独立填色。上文记录了 8 类几何对照。 |
| PR #53 · `297796d20` | 创作消息、文档版本锁、单步撤销事务与面板增量快照。 |
| PR #54 · `643016ac1` | 视口连续建骨、静止姿势、双骨 IK、命名和曲面挂点。 |
| PR #55 · `7e9c571a7` | 距离权重、自动网格、控制点与网格权重微调、图层和插槽绑定。 |
| PR #56 · `95757d568` | Windows 回环 IPC、动态端口发现、主线程栈预留。 |
| PR #57 · `ab8fc2ab2` | 结合上游 #5314 修复 Windows 输入法组合取消、修饰键、合成键与小键盘事件。 |
| PR #58 · `d7d00b517` | 选中图层转元件、放置与复制实例、新建片段、插槽曝光与标记编辑。 |
| PR #59 · `351be76eb` | 评估上游 #5333，修复画布中文预编辑、取消保选区、跨层撤销、面板焦点与快捷键抑制，补齐 CEF 消息兼容。 |

#### 从空白工程到逐帧回放

[空白工程用例](tools/graphite-animation-export/tests/project/blank.rs)新建空文档，在闭合袖形上画穿越线，核对两个交点、两个面和一条共享边界。按面 ID 分别填红、蓝两色，取切割结果的路径和填色创建两个可选图层，选中后转为共享元件，复制第二个实例并沿 X 平移 48 个设计单位。实窗 IPC 第 7 步另在同一图层检查共享锚点拖动、独立填色及重开后的可编辑性，两次共边间隙均为 0。

[视口测试](desktop/ui-egui/src/components/panels/workbench/authoring/viewport.rs)通过 egui 建骨工具的按下与释放生成四个关节和剑尖放置操作。`--desktop` 将本轮生成的操作传入空白工程，每次以当前文档版本派发给编辑器。根骨 → 上臂 → 前臂 → 手腕依次连接，双骨 IK 目标为 (10, 2)。给两个面自动绑皮，从权重画布取肘部共边的控制点和网格顶点，两侧权重均调为 0.4 / 0.6。每个姿势检查共边两端距离小于 1e-12 个设计单位。

创建 12,000 tick 的挥剑片段，选中剑身绑定手腕插槽，曝光为 [2000, 10000)，在 6000 tick 写入 `sword_pass`。记录根骨旋转关键帧，调整三次贝塞尔手柄。共享剑身平移后两实例右边界从 14 / 62 变为 16 / 64。检查每次创作事务的单步撤销和重做、两实例边界联动，以及 GDD、JSON 重开后的动画数据与逐帧姿势。由重开工程直出 G2DA v1。12 张 512 × 512 PNG 解码后共 3,145,728 个像素的 RGBA 和 12 份 SVG 字节均与独立 `animation-render` 相同。

按 9.6 px / 设计单位，比较编辑器采样、独立播放器和无头 Bevy 实际网格。沿每段曲线分 864 步，取三端两两双向轮廓距离的最大值。剑尖用编辑器关节、播放器世界坐标和 Bevy 跟随实体的位置两两核对，每项严格小于 0.5 px。[轮廓算法](animation-bevy/examples/acceptance/outline.rs) · [挂点与回放](animation-bevy/examples/acceptance/main.rs)

| 场景 | 姿势 / 可见轮廓 | 轮廓最大误差（px） | 剑尖最大误差（px） | 行为检查 |
| --- | ---: | ---: | ---: | --- |
| 空白工程 | 24 / 64 | 0.00003662 | 0.00003662 | 两实例的曝光切换、IK 变形触发静止网格重细分，同片段标记只发一次 |
| `swing` | 30 / 312 | 0.231492 | 0.00003025 | 网格复用 12 次，翻转回退 6 次 |
| `run+swing` | 12 / 72 | 0.117750 | 0.00003507 | 换装 6/6，跨圈标记 4/4，暂停和定位零重复 |

#### 回归与复现

| 工作区 | 通过数 | 去重口径 |
| --- | ---: | --- |
| 主工作区 | 2,570 | `graphite-desktop` 55、`graphite-desktop-wrapper` 4、`graphite-editor` 1,342、`graphite-animation-export` 27、`graphite-mcp` 9、`graphite-desktop-ui-egui --lib` 685、`graphite-desktop-ui-types` 2、`document-format` 114、`vector-types` 332 |
| `animation-runtime` | 50 | 锁定依赖树中 0 个 Bevy 包。100 实例预热后 `SampleScratch` / `sample_into` 稳态分配 0 次、0 B，数值与独立采样相同 |
| `animation-bevy` | 13 | 挂点跟随、分层混合与过渡、跨圈标记、网格与姿势复用 |

按工作区、测试目标和用例各计一次。编辑器原有 2 个单测及 5 个文档示例标记为忽略。集成脚本的重复测试、Python 端到端脚本和示例回放均另计。自由绘制测试改用浮点类型的关联常量，消除测试预导入模块导致的两条弃用警告。

Windows 11 家庭版 10.0.26300，i5-13600KF，RTX 4080，NVIDIA 621.01，OpenGL 4.6，Rust / Cargo 1.99.0（x86_64-pc-windows-msvc），Python 3.12.4，MinGW g++ 15.2.0。默认桌面依赖树包含 egui，CEF 包数为 0。离屏探针在 Windows 用隐藏 WGL 窗口回放单角色、双角色与换装网格，检查角色区域像素及换装变化。其他平台沿用 EGL。并发复跑时部分独立导出进程和工程测试曾停滞，脚本在 Windows 默认串行运行编辑器与导出测试，保留 Cargo 并行构建。

无头 MCP 通过，用时 2.24 s。Windows 实窗 IPC 第 1–8 步用时 25.19 s，重启时端点发现超时一次，脚本自动重试成功。核对并发写入保护、中文工作区、IK 拖拽和曲线撤销。第 1/48 帧后取消，清理后在原目录以 24000/1001 fps 重试。批次清单和两片段 6/6 份 SVG 一致，包含 `scene` 的 F3/8/13/18 和 `11/101` 的 F11/13。另核对 F11–14 的 PNG RGBA 与 SVG，均逐帧一致。

从仓库根目录在 PowerShell 执行。先按 [CI 的桌面资源步骤](.github/workflows/check.yml)核对 SHA-256 并解压字体与图标，本轮使用 CI 的第三方许可测试占位文件。将 g++ 放在 PATH，或用 `CXX` 指定编译器。三个 Cargo 输出目录和 TEMP、TMP、TMPDIR 均在本任务 D 盘目录内。

```powershell
$cache = 'D:\graphite_target\p9-win-accept'
New-Item -ItemType Directory -Force -Path "$cache\tmp" | Out-Null
$env:TEMP = $env:TMP = $env:TMPDIR = "$cache\tmp"
$env:CARGO_PROFILE_DEV_DEBUG = $env:CARGO_PROFILE_DEV_OPT_LEVEL = '0'
$env:PYTHONUTF8 = '1'
$env:ANIMATION_RUNTIME_TARGET = "$cache\runtime"
$env:ANIMATION_BEVY_TARGET = "$cache\bevy"
$env:ANIMATION_RENDER_BIN = "$cache\runtime\debug\animation-render.exe"
$env:CARGO_TARGET_DIR = $env:ANIMATION_RUNTIME_TARGET
Push-Location animation-runtime
cargo test --locked --workspace
cargo build --locked -p animation-render
Pop-Location
$env:CARGO_TARGET_DIR = $env:ANIMATION_BEVY_TARGET
Push-Location animation-bevy
cargo test --locked --workspace
Pop-Location
$env:CARGO_TARGET_DIR = "$cache\main"
cargo build --locked -p graphite-desktop -p graphite-mcp
cargo tree --locked -p graphite-desktop --prefix none | Select-String '^(graphite-desktop-ui-|cef|libcef)'
cargo test --locked -p graphite-desktop -p graphite-desktop-wrapper -p graphite-editor -p graphite-mcp -p graphite-desktop-ui-types -p document-format -p vector-types -p graphite-animation-export
cargo test --locked -p graphite-desktop-ui-egui --lib
python -B tools/graphite-mcp/tests/e2e_mcp.py --output "$cache\e2e_mcp"
python -B tools/graphite-mcp/tests/e2e_desktop_ipc.py --output "$cache\e2e_desktop_ipc"
python -B animation-bevy/acceptance.py --desktop
```

实窗脚本在批次中自动对照 `scene` 的四帧。用同一资产补核 `11/101` 的两帧。

```powershell
$ipc = "$cache\e2e_desktop_ipc"
foreach ($frame in 11,13) {
 $tick = $frame * 1001
 $end = $tick + 1
 $out = Join-Path $ipc "actor-$tick"
 & $env:ANIMATION_RENDER_BIN "$ipc/workbench_seq.g2da" '11/101' $out --start $tick --end $end --format svg
 if ($LASTEXITCODE) {exit $LASTEXITCODE}
 $expected = (Get-FileHash -LiteralPath "$out/frame-000000.svg").Hash
 $actual = (Get-FileHash -LiteralPath "$ipc/seq_batch/11%2F101/frame-0000$frame.svg").Hash
 if ($expected -ne $actual) {throw "Mismatch at $tick"}
 Write-Output "F$frame $tick $expected"
}
```

### AOJIAO-60 · Windows RTX 4080 三轮复测

2027-01-01 至 02，基于 `develop@7dbdcb562`（AOJIAO-59）。先用仓库原版采集 r1–r3，再用合并热日志写入的 `39311abe4` 采集 c1–c3。每轮依次运行压感 `pen`、时间轴拖帧 `scrub`、播放并发写入 `mcp`、展开 AI 四联图的 `ai_pen` 和 `ai_scrub`。每项启动独立桌面进程。两版均以默认 egui 加 `interaction-bench` 采样，使用 `fast-bench`、Windows 原生回环 IPC 和独立的 stdio MCP。

#### 与 PR #41 同机对照

沿用 [PR #41 口径](#pr-41--几何状态查询修复与三轮复测)，取各组三轮输入 P95 居中的整轮。用当前驱动重算 AOJIAO-40 附件中 `d8c1a2ad9` 的 9 份原始轨迹，输入 P95、长间隔和呈现数均与存档一致。#41 当时使用 Windows 临时回环夹具，只覆盖前三项。后两项从本轮开始记录 Windows 硬件基线。

| 负载 | 输入 P95，#41 → r → c（ms） | 三轮 >25 ms 次数，#41 → r → c | 可见数，#41 → r → c | c 时间轴 P95（ms） | c 工作集峰值（MB） |
| --- | --- | --- | --- | ---: | ---: |
| pen | 16.985 → 25.303 → 17.834 | 9 → 73 → 8 | 2070 → 2070 → 2070 | 0.224 | 426.0 |
| scrub | 14.032 → 14.111 → 14.020 | 0 → 0 → 0 | 1068 → 1069 → 1062 | 0.234 | 415.6 |
| mcp | 11.019 → 11.452 → 15.457 | 2 → 2 → 2 | 359 → 360 → 360 | 0.241 | 426.7 |
| ai_pen | — → 24.490 → 17.666 | — → 73 → 17 | — → 2070 → 2070 | 0.172 | 427.2 |
| ai_scrub | — → 14.083 → 13.928 | — → 0 → 0 | — → 1068 → 1062 | 0.209 | 421.4 |

普通和 AI 压感的代表轮 P95 分别下降 29.5% 和 27.9%，两组长间隔合计由 146 降到 25。普通压感较 #41 高 0.849 ms，拖帧低 0.012 ms。修复后两种拖帧各呈现 1062/1080 个目标位置，较修复前分别少 7 和 6 个。播放写入全部可见，P95 较 #41 高 4.438 ms，另做同一时段交替复核，见下文。

#### 采样条件

Windows 11 家庭版 10.0.26300，i5-13600KF（20 逻辑处理器），64 GiB，GeForce RTX 4080，驱动 621.01（32.0.16.2101），2560 × 1440、170 Hz，系统缩放 125%，窗口独立配置 `ui_scale = 0.8`。Rust 1.99.0 MSVC、Python 3.12.4、psutil 7.2.2。30 次 `bench_info` 均为 RTX 4080 / DX12 / Mailbox，DWM 周期中位数 5.882 ms，1200 × 800 窗口、有效比例 1、画布 500%。

- 复用 #41 的 `run-swing.graphite` 原文件，16 层、42 条洋葱皮轮廓。预热 1 秒，输入 6 秒，排空 400 ms。压感 120 Hz，720 次请求扣除 30 次悬停，以编辑器返回后启动的新视口更新匹配呈现。拖帧 60 Hz 按目标 tick、播放 20 Hz 按标记首现匹配。AI 逐帧检查四联图。计时终点为窗口呈现调用返回。
- 启动前要求键鼠至少空闲 5 秒，GPU 视频编解码占用为 0，GPU 占用至多 10%。修复后也接受 P8、核心 ≤300 MHz、功耗 <30 W 且占用 ≤35% 的低频空闲状态，命中两次，均为 210 MHz、约 25 W。 每约 100 ms 监测 `GetLastInputInfo` 和前台进程，每五次检查编译与链接进程。30 份有效样本从预热到排空均为 Graphite 前台，键鼠输入时间变化、并发编译和链接检出次数均为 0。启动发现超时沿用脚本在预热前重试。
- 排除两次压感试采（一次前台监测越过排空边界，一次末笔缺少新视口帧）、三次拖帧试采（外部输入、目标提前出现或缺少拖帧事件）以及各一次有键鼠输入的 AI 拖帧和 MCP。第一批修复版复用了带文件追加计时的构建缓存，整批剔除。强制重编受影响的依赖并核对桌面和 MCP 二进制后重新采集 c1–c3。

#### 逐轮输入和呈现

下表用 ms。长间隔按采样期间相邻呈现相差严格超过 25 ms 统计。可见数表示有效笔尖、目标位置或标记匹配到的输入数，末列按承载这些输入的窗口帧去重。

| 负载 | 轮 | 输入 P50 / P95 / P99 / 最大 | 呈现间隔 P50 / P95 / 最大 | 长间隔 / 总间隔 | 可见 / 有效 | 去重帧 |
| --- | --- | --- | --- | ---: | ---: | ---: |
| pen | r1 | 1.961 / 24.192 / 52.486 / 161.870 | 4.436 / 19.261 / 83.456 | 28/822 | 690/690 | 613 |
| pen | r2 | 1.674 / 25.303 / 45.636 / 87.454 | 4.637 / 18.354 / 84.325 | 18/811 | 690/690 | 623 |
| pen | r3 | 1.943 / 26.612 / 38.410 / 113.777 | 5.209 / 17.794 / 115.042 | 27/812 | 690/690 | 608 |
| pen | c1 | 1.956 / 17.860 / 27.916 / 36.326 | 4.610 / 17.184 / 35.157 | 1/930 | 690/690 | 644 |
| pen | c2 | 1.917 / 17.834 / 33.483 / 56.569 | 5.066 / 16.809 / 51.387 | 4/920 | 690/690 | 642 |
| pen | c3 | 1.915 / 16.886 / 26.922 / 67.138 | 4.537 / 17.102 / 42.406 | 3/926 | 690/690 | 644 |
| scrub | r1 | 11.511 / 14.111 / 14.433 / 16.764 | 4.841 / 6.225 / 8.225 | 0/1836 | 355/360 | 355 |
| scrub | r2 | 11.013 / 14.007 / 14.417 / 27.635 | 4.827 / 6.153 / 13.871 | 0/1847 | 355/360 | 355 |
| scrub | r3 | 10.483 / 15.040 / 16.527 / 17.073 | 3.182 / 8.134 / 17.709 | 0/1752 | 359/360 | 359 |
| scrub | c1 | 11.002 / 14.020 / 14.671 / 18.041 | 4.799 / 6.164 / 17.628 | 0/1840 | 354/360 | 354 |
| scrub | c2 | 11.382 / 14.214 / 14.996 / 18.441 | 4.837 / 6.198 / 8.006 | 0/1813 | 354/360 | 354 |
| scrub | c3 | 11.064 / 13.835 / 14.440 / 15.226 | 4.809 / 6.170 / 9.317 | 0/1855 | 354/360 | 354 |
| mcp | r1 | 6.694 / 11.231 / 21.318 / 24.252 | 1.173 / 6.636 / 25.067 | 1/1991 | 120/120 | 120 |
| mcp | r2 | 6.668 / 11.452 / 15.677 / 23.477 | 1.339 / 6.138 / 38.067 | 1/2000 | 120/120 | 120 |
| mcp | r3 | 9.511 / 14.816 / 19.987 / 21.440 | 3.066 / 5.684 / 20.727 | 0/1970 | 120/120 | 120 |
| mcp | c1 | 9.163 / 15.457 / 19.037 / 21.506 | 3.284 / 5.663 / 21.947 | 0/1976 | 120/120 | 120 |
| mcp | c2 | 9.835 / 15.694 / 27.340 / 28.307 | 2.964 / 5.677 / 27.048 | 1/1955 | 120/120 | 120 |
| mcp | c3 | 9.913 / 14.444 / 21.673 / 33.084 | 3.035 / 5.677 / 35.839 | 1/1960 | 120/120 | 120 |
| ai_pen | r1 | 1.669 / 29.547 / 58.108 / 88.801 | 5.030 / 19.378 / 91.348 | 26/797 | 690/690 | 605 |
| ai_pen | r2 | 1.946 / 24.490 / 35.688 / 115.893 | 4.611 / 19.082 / 137.844 | 25/808 | 690/690 | 616 |
| ai_pen | r3 | 1.965 / 24.346 / 56.066 / 93.612 | 4.836 / 18.576 / 104.388 | 22/817 | 690/690 | 609 |
| ai_pen | c1 | 1.991 / 17.666 / 27.436 / 59.040 | 4.878 / 17.181 / 49.276 | 10/904 | 690/690 | 626 |
| ai_pen | c2 | 1.798 / 18.596 / 29.626 / 65.325 | 4.659 / 16.957 / 48.887 | 6/918 | 690/690 | 634 |
| ai_pen | c3 | 1.814 / 17.219 / 25.141 / 36.041 | 4.556 / 17.005 / 27.829 | 1/928 | 690/690 | 646 |
| ai_scrub | r1 | 11.125 / 14.012 / 14.560 / 15.058 | 4.789 / 6.137 / 7.832 | 0/1857 | 356/360 | 356 |
| ai_scrub | r2 | 11.800 / 14.083 / 15.383 / 16.610 | 4.449 / 6.264 / 16.878 | 0/1884 | 356/360 | 356 |
| ai_scrub | r3 | 11.318 / 14.114 / 15.376 / 18.917 | 4.616 / 6.263 / 8.966 | 0/1862 | 356/360 | 356 |
| ai_scrub | c1 | 11.259 / 13.918 / 14.438 / 14.579 | 4.791 / 6.102 / 7.051 | 0/1869 | 355/360 | 355 |
| ai_scrub | c2 | 11.478 / 14.189 / 14.815 / 17.233 | 4.760 / 6.140 / 9.268 | 0/1875 | 353/360 | 353 |
| ai_scrub | c3 | 11.239 / 13.928 / 15.669 / 16.849 | 4.714 / 6.143 / 10.397 | 0/1848 | 354/360 | 354 |

#### 逐轮分段

各耗时列均为 P50 / P95 / 最大值（ms）。编辑器列累计相邻呈现之间完成的 `editor` 和 `ipc_editor`，IPC 列单列每次 `ipc_editor`，拖帧由 UI 接收标尺事件。等几何列统计 `write_wait` 轮询次数，回填为 `write_result`。窗口列为 `present`，包含取得表面纹理、合成、提交和呈现。各线程有重叠，破折号表示该路径无样本。[驱动及统计](tools/graphite-mcp/tests/egui_interaction_bench.py) · [写入分段](desktop/src/app.rs) · [窗口呈现](desktop/src/render/state.rs)

| 负载 | 轮 | 编辑器 / 间隔 | IPC 编辑器 / 请求 | 等几何次数 | 写入回填 | 视口 | 窗口 |
| --- | --- | --- | --- | ---: | --- | --- | --- |
| pen | r1 | 0.197 / 5.862 / 75.337 | 0.104 / 6.151 / 72.375 | 0 | — | 0.905 / 6.238 / 11.286 | 0.281 / 0.456 / 2.220 |
| pen | r2 | 0.202 / 5.308 / 72.945 | 0.114 / 5.918 / 68.739 | 0 | — | 0.639 / 5.435 / 9.360 | 0.287 / 0.525 / 2.284 |
| pen | r3 | 0.210 / 6.755 / 92.885 | 0.106 / 6.072 / 80.727 | 0 | — | 0.902 / 6.075 / 10.369 | 0.301 / 3.007 / 4.965 |
| pen | c1 | 0.215 / 5.078 / 19.705 | 0.120 / 4.566 / 13.078 | 0 | — | 0.913 / 5.889 / 11.341 | 0.319 / 3.540 / 4.990 |
| pen | c2 | 0.215 / 5.228 / 40.718 | 0.110 / 4.790 / 12.212 | 0 | — | 0.917 / 6.031 / 10.126 | 0.319 / 3.079 / 5.016 |
| pen | c3 | 0.202 / 5.303 / 38.961 | 0.112 / 4.871 / 11.711 | 0 | — | 0.890 / 5.982 / 11.573 | 0.317 / 3.422 / 5.252 |
| scrub | r1 | 0.050 / 0.581 / 3.486 | — | 0 | — | 0.851 / 1.032 / 1.736 | 0.251 / 0.410 / 0.647 |
| scrub | r2 | 0.052 / 0.579 / 10.035 | — | 0 | — | 0.810 / 0.969 / 1.711 | 0.261 / 0.425 / 1.684 |
| scrub | r3 | 0.121 / 0.607 / 3.511 | — | 0 | — | 0.841 / 1.011 / 2.368 | 0.321 / 3.469 / 4.099 |
| scrub | c1 | 0.066 / 0.603 / 13.457 | — | 0 | — | 0.856 / 1.031 / 1.280 | 0.289 / 0.482 / 4.088 |
| scrub | c2 | 0.080 / 0.602 / 3.924 | — | 0 | — | 0.875 / 1.097 / 2.289 | 0.308 / 0.503 / 4.130 |
| scrub | c3 | 0.046 / 0.566 / 3.615 | — | 0 | — | 0.842 / 1.011 / 1.454 | 0.247 / 0.400 / 4.509 |
| mcp | r1 | 0.014 / 2.414 / 15.723 | 2.028 / 4.200 / 6.367 | 0 | 0.001 / 0.001 / 0.002 | 0.844 / 0.987 / 1.838 | 0.236 / 0.428 / 2.439 |
| mcp | r2 | 0.362 / 2.365 / 29.460 | 2.029 / 4.630 / 4.965 | 0 | 0.001 / 0.001 / 0.006 | 0.530 / 0.671 / 2.107 | 0.240 / 0.353 / 1.587 |
| mcp | r3 | 0.390 / 2.382 / 15.504 | 2.054 / 4.543 / 5.504 | 0 | 0.001 / 0.001 / 0.002 | 0.753 / 0.887 / 1.840 | 0.376 / 3.988 / 6.131 |
| mcp | c1 | 0.032 / 2.518 / 17.161 | 2.171 / 5.119 / 5.835 | 0 | 0.001 / 0.001 / 0.005 | 0.504 / 0.646 / 1.704 | 0.431 / 4.246 / 6.029 |
| mcp | c2 | 0.413 / 2.513 / 17.080 | 2.162 / 4.895 / 6.152 | 0 | 0.001 / 0.001 / 0.002 | 0.804 / 1.071 / 3.211 | 0.498 / 3.896 / 5.834 |
| mcp | c3 | 0.030 / 2.518 / 28.792 | 2.159 / 4.973 / 6.281 | 0 | 0.001 / 0.001 / 0.002 | 0.736 / 0.905 / 1.601 | 0.423 / 4.054 / 6.703 |
| ai_pen | r1 | 0.205 / 6.246 / 78.450 | 0.116 / 5.820 / 71.614 | 0 | — | 0.636 / 5.861 / 12.097 | 0.275 / 0.515 / 3.650 |
| ai_pen | r2 | 0.197 / 6.328 / 116.694 | 0.114 / 5.578 / 67.523 | 0 | — | 0.919 / 6.208 / 11.177 | 0.272 / 0.473 / 2.265 |
| ai_pen | r3 | 0.203 / 6.328 / 89.126 | 0.114 / 5.801 / 78.349 | 0 | — | 0.802 / 5.915 / 9.267 | 0.288 / 3.497 / 5.165 |
| ai_pen | c1 | 0.218 / 5.499 / 42.597 | 0.120 / 4.936 / 11.786 | 0 | — | 0.925 / 6.108 / 10.992 | 0.318 / 3.254 / 4.956 |
| ai_pen | c2 | 0.207 / 5.355 / 43.740 | 0.110 / 4.928 / 10.322 | 0 | — | 0.776 / 5.857 / 10.699 | 0.314 / 3.372 / 5.064 |
| ai_pen | c3 | 0.200 / 5.207 / 18.057 | 0.115 / 4.727 / 11.217 | 0 | — | 0.787 / 5.858 / 10.031 | 0.309 / 3.400 / 5.198 |
| ai_scrub | r1 | 0.049 / 0.590 / 3.071 | — | 0 | — | 0.856 / 1.043 / 2.045 | 0.255 / 0.421 / 2.340 |
| ai_scrub | r2 | 0.049 / 0.560 / 7.960 | — | 0 | — | 0.838 / 0.996 / 1.399 | 0.248 / 0.407 / 4.632 |
| ai_scrub | r3 | 0.052 / 0.578 / 3.674 | — | 0 | — | 0.828 / 0.987 / 1.317 | 0.293 / 0.477 / 4.155 |
| ai_scrub | c1 | 0.057 / 0.590 / 3.660 | — | 0 | — | 0.880 / 1.028 / 1.557 | 0.293 / 0.475 / 3.412 |
| ai_scrub | c2 | 0.056 / 0.615 / 3.655 | — | 0 | — | 0.851 / 0.991 / 1.244 | 0.292 / 0.484 / 4.132 |
| ai_scrub | c3 | 0.046 / 0.562 / 3.240 | — | 0 | — | 0.885 / 1.094 / 1.910 | 0.252 / 0.419 / 3.830 |

#### 长间隔定位和修复

改动前，普通和 AI 压感各有 73 个长间隔，各有 71 个间隔内编辑器占用超过一半，分别有 62 和 61 个覆盖抬笔返回。普通压感最长的 115.042 ms 内，IPC 编辑器占 80.783 ms，其他编辑器消息占 12.103 ms，窗口合成呈现占 0.612 ms。720 次压感请求从主线程收到到进入编辑器前累计 20.771 / 21.608 / 21.187 ms，与 #41 的 21.120 / 22.333 / 21.690 ms 接近。

在基线临时副本另加探针，分别观察消息、快照和文件追加。以下为单独诊断轮，包含探针成本。

1. [抬笔](editor/src/messages/tool/tool_messages/freehand_tool.rs)提交事务时同步调用 [`commit_storage_snapshot`](editor/src/messages/portfolio/document/document_message_handler.rs)。普通压感最慢一次 `CommitTransaction` 为 80.949 ms，其中 `stage_snapshot` 为 80.668 ms。AI 压感相应为 80.679 / 80.005 ms。自动保存也调用这一路径，AI 压感一次 `AutoSaveDocument` 达到 59.022 ms。
2. 在[快照路径](editor/src/messages/portfolio/document/document_history.rs)分段，普通压感的 `stage_ops` 合计 649.956 ms，36 次快照合计 774.408 ms。继续核对 30 批笔触增量，25 批各 35 条热日志记录、5 批各 34 条，追加循环合计 728.049 ms，单批最大 79.466 ms。[目录后端](document/container/src/backends/folder.rs)对每条记录单独检查目录、打开文件、写入和关闭。这里的批次时间含编码及文件操作。
3. [GDD 写入](document/format/src/persist.rs)对同批操作逐帧调用原有 codec，按序放入一个缓冲区，一次追加后再广播或转入历史。上述 30 批从 1,045 次容器追加降为 30 次，代价是编码时暂存一批的字节。新增[回归](document/format/tests/open_create.rs)先写一项编辑，再写 35 项和空批次，核对逐条编码的原始字节、重开后的注册表状态和含 `RegisterPeer` 在内的 37 条热日志。

合并三轮各 90 次抬笔的 `ipc_editor`，普通压感 P50 / P95 / 最大值从 18.814 / 64.569 / 80.727 降至 4.720 / 11.711 / 13.078 ms，AI 压感从 18.363 / 67.523 / 78.349 降至 4.827 / 9.903 / 11.786 ms。超过 15 ms 的抬笔分别从 75、74 次降至 0。修复后仍有停顿，普通 / AI 压感最长间隔为 51.387 / 49.276 ms，其中非 IPC 编辑器消息累计 34.593 / 34.138 ms。正式轨迹只记录该段总耗时，无法从这两次量测确定具体消息。

**播放并发 MCP。** 修复前后各 360 次写入全部可见，几何等待 0 次，回填 P95 各轮均为 0.001 ms。#41 第三轮 277.423 ms 间隔中出现的 267.916 ms 单次 `ipc_editor` 在本次两版均未重现。修复后的两个长间隔为 27.048、35.839 ms，分别有 11.675、24.797 ms 花在其他编辑器消息上，窗口呈现各为 0.683、0.290 ms。

首次三轮与修复后三轮的取帧等待不同。r1 / r2 的 `acquire` P95 为 0.007 ms，到 r3 增至 3.703 ms，输入 P95 同时升至 14.816 ms。为控制时段差异，用重建的 `7dbdcb562` 按原版先、修复版先、原版先的顺序，与 c1–c3 的 MCP 配对。表中重叠为客户端发出至主线程分派的总等待中，落在呈现调用内的比例。

| 播放写入 | 各轮输入 P95（ms） | 各轮 acquire P95（ms） | 各轮分派等待 P95（ms） | 呈现重叠（%） | 长间隔 | 可见标记 |
| --- | --- | --- | --- | --- | --- | --- |
| 原版同段复核 | 16.401 / 15.187 / 16.698 | 3.666 / 3.705 / 3.692 | 3.566 / 3.682 / 3.555 | 76.3 / 71.5 / 76.1 | 2 / 1 / 1 | 360/360 |
| 修复版 c1–c3 | 15.457 / 15.694 / 14.444 | 3.965 / 3.584 / 3.768 | 4.097 / 3.942 / 3.831 | 92.0 / 67.3 / 73.7 | 0 / 1 / 1 | 360/360 |

同段输入 P95 差值为 −0.944 / +0.507 / −2.254 ms。两版都存在取帧期间延后分派的现象，三对数据中差值方向不一致。表面取帧等待发生变化的系统原因仍待核实。

#### 画师任务的自动化耗时

按[画师验收任务](DESKTOP-UI-DESIGN.md#画师验收任务)，在独立中文窗口用 `perf_counter_ns` 计时。每段包含 IPC、结果读回及校验，编辑操作另等 `desktop_wait_presented(requireFreshFrame=true)`。耗时从脚本发起操作算起，真人寻找入口、辨认耗时和误操作次数需由试用者记录。一次修复后试跑遇到外部输入，整组重测。每轮先测 `swing`，再新建空白文档。空白文档通过计时副本专用的 `bench_commit` 转发 `AnimationMessage::CommitAuthoring`，走编辑器的文档版本校验和事务路径。两组交互压测和 IPC 验收均在加入该转发前完成。

| 分段与读回结果 | 修复前三轮（ms） | 修复后三轮（ms） | 修复后中位（ms） |
| --- | --- | --- | ---: |
| F11 → F12，12000 tick、前后各两帧洋葱皮 | 10.761 / 5.944 / 5.829 | 10.618 / 5.846 / 2.069 | 5.846 |
| 进入 10 → 20 → 30 → 40，读回共享数量和两侧覆盖 | 5.846 / 5.824 / 9.024 | 5.727 / 5.898 / 3.514 | 5.727 |
| 改共享剑身静止位置，两角色剑尖横坐标各增 2 | 12.982 / 6.601 / 8.990 | 6.605 / 6.914 / 10.258 | 6.914 |
| 仅左侧剑光偏移改为 0，F12 读回 4000 / 5000 | 4.490 / 5.368 / 5.189 | 6.113 / 5.809 / 11.211 | 6.113 |
| 21 点变压笔触、闭合轮廓、绑定并重画 F12，检查 F13 | 179.095 / 180.018 / 178.419 | 147.430 / 146.176 / 170.189 | 147.430 |
| 批量导出两个片段，核对清单与 6 份 SVG 路径 | 644.448 / 657.107 / 628.825 | 640.432 / 612.052 / 682.156 | 640.432 |
| 将空白工程中已选的两个着色面和剑身转为共享元件 | 69.080 / 59.045 / 76.414 | 22.405 / 22.208 / 22.046 | 22.208 |
| 复制实例并横移 48，检查两实例引用同一份定义 | 28.957 / 37.278 / 28.453 | 11.798 / 12.790 / 11.029 | 11.798 |
| 顺序建立根骨、上臂、前臂和手腕，逐个提交 | 24.984 / 21.673 / 29.507 | 29.620 / 30.093 / 22.859 | 29.620 |
| 两个面分别自动绑皮，读回网格和归一化权重 | 17.410 / 13.030 / 17.674 | 17.968 / 16.701 / 12.389 | 16.701 |
| 共享剑身平移 2，两实例右边界从 14 / 62 到 16 / 64 | 10.798 / 11.381 / 10.107 | 11.431 / 10.165 / 10.480 | 10.480 |

左右剑光在 F11、12、13、14、20 的局部 tick 分别为 3000 / 4000 / 5000 / 0 / 0 和 4000 / 5000 / 0 / 1000 / 1000。两侧修帧前的曝光均为 sleeve / smear / smear / sleeve / sleeve。批量导出使用 24000/1001 fps，检查 `scene` 的 F3/8/13/18 和 `11/101` 的 F11/13。

`document-format --all-features` 115 项通过，包含新回归。两版 `e2e_desktop_ipc.py` 第 1–8 步均通过，分别用时 12.79 / 11.79 s。均在 3/48 帧取消后清空输出并原目录重试。F11–14 PNG 的 RGBA 逐像素、SVG 逐字节匹配 `animation-render`。按上节命令另核对 `11/101` 两帧，合计核对批次的 6/6 帧。F12 压感重画生成 7 锚点闭合轮廓，单步撤销、重做与重开后再保存的字节一致性均通过。

#### PowerShell 复现

从仓库根目录执行，分别检出 `7dbdcb562` 和 `39311abe4` 后运行。使用带图形会话的 Windows、MSVC、PowerShell 7 和 Python 3.12。把 AOJIAO-60 附件 `AOJIAO-60.zip` 解压到 D 盘任务目录下的 `evidence` 子目录，脚本和场景位于压缩包根目录。基线与修复各用一份干净的源码副本。按 [CI 清单](.github/workflows/check.yml)在 D 盘的 `src` 副本校验并解压字体与图标，创建空的 `desktop/third-party-licenses.txt.xz` 测试占位。两次构建之间要刷新修改过的源码时间戳或清理对应包，避免归档时间戳导致缓存复用。也可以只运行仓库驱动，场景来自 AOJIAO-40 的 `AOJIAO-40-fixed.zip`。

```powershell
$ErrorActionPreference = 'Stop'
$bench = 'D:\graphite_target\p9-win-bench'
$env:CARGO_TARGET_DIR = $bench
$env:CARGO_HOME = "$bench\cargo-home"
$env:TEMP = $env:TMP = $env:TMPDIR = "$bench\tmp"
$env:PYTHONPATH = "$bench\python"
$env:PYTHONUTF8 = '1'
$env:CARGO_BUILD_JOBS = '12'
$env:GRAPHITE_GIT_COMMIT_HASH = '7dbdcb562'  # 两版固定工程版本字段
$env:GRAPHITE_SWING_DIR = "$bench\evidence"
$env:ANIMATION_RENDER_BIN = "$bench\runtime\debug\animation-render.exe"
$env:RUST_LOG = 'error'
New-Item -ItemType Directory -Force -Path $env:TEMP,"$bench\src" | Out-Null
git archive --format=tar -o "$bench\tmp\src.tar" HEAD
if ($LASTEXITCODE) { throw 'Archive' }
tar -xf "$bench\tmp\src.tar" -C "$bench\src"
if ($LASTEXITCODE) { throw 'Extract' }
Set-Location "$bench\src"
# 在此按 CI 清单准备桌面资源，也可执行附件的 assets.ps1。
python -B -m pip install --no-cache-dir --target $env:PYTHONPATH psutil==7.2.2
$scene = "$env:GRAPHITE_SWING_DIR\run-swing.graphite"
if ((Get-FileHash $scene).Hash -ne '4E3D7CD2CACB4CAA0671282CD47EE76232DC18B919710C280765CD8CFC72AA7F') { throw 'Scene mismatch' }
$build = 'build','--locked','--profile','fast-bench','-p','graphite-desktop','-p','graphite-mcp','--features','graphite-desktop/interaction-bench'
cargo @build
if ($LASTEXITCODE) { throw 'Desktop' }
$env:CARGO_PROFILE_DEV_DEBUG = '0'
cargo build --locked --manifest-path animation-runtime/Cargo.toml -p animation-render --target-dir "$bench\runtime"
if ($LASTEXITCODE) { throw 'Renderer' }
python -B tools/graphite-mcp/tests/e2e_desktop_ipc.py --desktop-bin "$bench\fast-bench\graphite.exe" --mcp-bin "$bench\fast-bench\graphite-mcp.exe" --output "$bench\ipc"
if ($LASTEXITCODE) { throw 'Desktop IPC' }
$rounds = 'c1','c2','c3'  # 基线用 'r1','r2','r3'
$driver = 'probe_driver.py'  # 基线用 winbench.py
python -B "$env:GRAPHITE_SWING_DIR\$driver" @rounds
if ($LASTEXITCODE) { throw 'Benchmark' }
python -B "$env:GRAPHITE_SWING_DIR\analyze.py" $bench @rounds
if ($LASTEXITCODE) { throw 'Trace replay' }
# 在交互采集结束后，才向一次性源码副本加入创作事务驱动。
python -B "$env:GRAPHITE_SWING_DIR\stage_artist.py"
if ($LASTEXITCODE) { throw 'Artist driver' }
cargo @build
if ($LASTEXITCODE) { throw 'Artist build' }
python -B "$env:GRAPHITE_SWING_DIR\artist.py" 3
if ($LASTEXITCODE) { throw 'Artist checks' }
cargo test --locked --profile fast-bench -p document-format --all-features
```

`probe_driver.py` 是带 P8 检查的采样监测脚本。要复现交替对照，在两版桌面构建后分别将 `fast-bench` 的 `graphite.exe`、`graphite-mcp.exe` 复制到 `$bench\base-bin`、`$bench\clean-bin`。在修复版用 `python -B "$env:GRAPHITE_SWING_DIR\paired.py"` 替换上面的驱动调用。监测脚本按负载单独调用仓库驱动。手工跑一轮的等价命令为 `python -B tools/graphite-mcp/tests/egui_interaction_bench.py $scene --output "$bench\manual" --cases pen scrub mcp ai_pen ai_scrub`。附件中的 `stage_probe.py`、`stage_deep.py` 和 `stage_io.py` 只用于基线诊断，按顺序应用于完成画师计时的临时副本，每步重建并单独采集。

仅复算附件中的两版数据时，在原始仓库根目录安装 psutil 后运行 `python -B "$env:GRAPHITE_SWING_DIR\analyze.py" $env:GRAPHITE_SWING_DIR r1 r2 r3`，将末尾参数改为 `c1 c2 c3` 可复算修复版。

## 第十阶段

### 2027-01-02 · 合入索引（PR #61–#65 · 护眼零门槛工作台 + 路线 A AI 画 SVG + 手绘补齐）

第十阶段全部在 Windows 11 / RTX 4080 默认 `egui` 环境下推进，采用方案 A 常驻共享缓存与精准瘦身规范，全程严守 `animation-runtime/`、`animation-bevy/`、G2DA v1 格式与底层稳定 ID 边界。

| PR | 合并提交 | AOJIAO | 交付 | 验收摘要 |
| --- | --- | --- | --- | --- |
| [#61](https://github.com/aojiaoxiaolinlin/Graphite/pull/61) | `dfa7fe141` | AOJIAO-64 | 路线 A AI 画 SVG 内核与 MCP 闭环：保留中文 `<g id>` / `<path id>` / `data-name` / `inkscape:label`，禁用外部 `image_href` 本地文件解析，落地 `Editor::import_svg` 与 `DocumentOp::ImportSvg`（乐观锁、幂等、`targetBounds` 对齐、单步撤销与动画绑皮诊断） | `graphite-editor` 1,345 项、`graphite-mcp` 9 项与 `e2e_mcp.py`（1.39 s）全绿零警告 |
| [#62](https://github.com/aojiaoxiaolinlin/Graphite/pull/62) | `808ab1bd4` | AOJIAO-62 | 护眼暗灰棋盘默认画布与顶栏四档底色切换（导出透明零影响）、时间轴默认循环与全区点击拖帧/红线抓手、去 19 位内部 ID 与 `tick`、图层面板默认折叠「共享元件源稿」及全中文界面收口 | 默认 `egui` 六包 2,128 项全绿零警告，实窗 IPC 第 1–8 步与四档 GPU 回读通过 |
| [#63](https://github.com/aojiaoxiaolinlin/Graphite/pull/63) | `0cbd06ba2` | AOJIAO-65 | 矢量手绘补齐：`vector-types` 小缺口自动闭合桥接与纯 Rust 胶囊轨迹矢量橡皮擦、`FillTool` 缺口闭合容差填色与 `FreehandTool` 矢量橡皮擦实时预览及单步撤销/重开编辑 | `vector-types` 342 项、`graphite-editor --lib` 1,347 项全绿零警告 |
| [#64](https://github.com/aojiaoxiaolinlin/Graphite/pull/64) | `e20511f7d` | AOJIAO-63 | 可收起 4 步动画向导与画布中英文提示、「一键绑到骨骼」单步撤销事务、暗底高对比骨骼/IK 与动画区直拖 + Auto-Key 自动打帧（含无 Clip 自动建 24 帧片段）、38 部件内置「小骑士挥剑」示范工程与顶栏一键打开入口 | 默认 `egui` 2,137 项全绿零警告，小骑士 24 帧 876 轮廓对比 G2DA 最大误差 `0.00008551 px`、24 帧 SVG 逐字节一致，实窗 IPC 第 1–8 步 11.54 s |
| [#65](https://github.com/aojiaoxiaolinlin/Graphite/pull/65) | `4fbe29302` | AOJIAO-67 | 桌面 AI 协作面板免命令行化（动态一键启停 MCP IPC、复制客户端 JSON 配置、粘贴导入 SVG）、`desktop/wrapper/src/mcp_ipc.rs` 接入实时 `import_svg`、SVG 候选卡片缩略图/诊断与一键转共享元件/设为当前曝光帧、补齐 10-B2 4 项中文词条 | 实窗 IPC 扩展至第 1–9 步通过，默认 `egui` 全量测试零警告 |

### AOJIAO-66 · 第十阶段跨端集成验收与 Windows 绿色试玩包

2027-01-02，从 `develop@4fbe29302` 切出 `feature/phase10-acceptance`。先补齐 `AOJIAO-67` 审出的安全微加固：在 [ai_workbench.rs](desktop/ui-egui/src/stores/ai_workbench.rs) 的 `rasterize_svg_thumbnail` 中替换 `&usvg::Resolvers::default()` 为显式禁用外部 `image_href` 字符串解析的 `usvg::Resolvers`（与 `editor` 的 `parse_imported_svg_raw` 保持一致），并新增单元测试 `rasterize_svg_thumbnail_ignores_external_image_href` 核验含不存在路径与真实本地 PNG 路径的 `<image href=...>` 均不会被读取或光栅化，矢量路径正常出图。

#### 三工作区全量测试（Windows 11 · RTX 4080 · 默认 `egui`）

按工作区、测试目标和用例去重统计，三工作区合计 **2,667 项通过，0 失败，0 编译警告**（`graphite-editor --lib` 保留既有 2 项忽略标记）。默认 `graphite-desktop` 依赖树含 `graphite-desktop-ui-egui`，CEF 包数为 **0**。

| 工作区 / Crate | 通过数 | 重点核验 |
| --- | ---: | --- |
| `vector-types` | 342 | 拓扑切割、共享边界、小缺口自动闭合桥接、胶囊轨迹矢量橡皮擦 |
| `document-format --all-features` | 115 | GDD 热日志合批写入、迁移与存储重开 |
| `graphite-editor --lib` | 1,348 | `import_svg`、护眼底色、一键绑骨、Auto-Key、矢量手绘与动画事务（2 ignored） |
| `graphite-animation-export` | 29 | 工程直出 G2DA v1、小骑士 24 帧、空白工程、序列导出与程序化烘焙 |
| `graphite-mcp` | 9 | `import_svg`、动画协作协议与工作流 |
| `graphite-desktop-wrapper` | 5 | 桌面 IPC 实时 `import_svg`、四工作区与消息转发 |
| `graphite-desktop` | 57 | Windows 回环 IPC、动态启停监听、默认 egui 特性与主窗口 |
| `graphite-desktop-ui-egui --lib` | 696 | 四步向导、AI SVG 面板、缩略图 `image_href` 安全单测、护眼底色与中英文 UI |
| `graphite-desktop-ui-types` | 2 | AI 协作与桌面 UI 契约类型 |
| `animation-runtime`（独立工作区） | 51 | `-D warnings` 全绿；锁定依赖树 **0 个 Bevy 包**；`steady_state_sample_into_performs_zero_heap_allocations_across_100_instances` 稳态 **0 堆分配 / 0 B**（含 1 项 doctest） |
| `animation-bevy`（独立工作区） | 13 | `-D warnings` 全绿；挂点跟随、分层混合、跨圈事件、网格与姿势复用 |
| **三工作区去重合计** | **2,667** | **0 失败，0 编译警告** |

#### 跨端端到端与几何精度

- **无头 MCP（`e2e_mcp.py`）**：全绿通过，耗时 **1.66 s**。
- **Windows 实窗 IPC 第 1–9 步（`e2e_desktop_ipc.py`）**：全绿通过，耗时 **21.76 s**（含第 1–8 步并发保护、四工作区、中文持久化、IK/曲线与序列对照，以及第 9 步实窗 `import_svg` 幂等/版本锁/诊断/单步撤销与 SVG 候选采纳；显式指定本轮构建的 `ANIMATION_RENDER_BIN`）。
- **跨端几何精度（`animation-bevy/acceptance.py` + `knight_swing`）**：所有场景误差均严格 `< 0.5 px`，RTX 4080 OpenGL 4.6 离屏回放通过。

| 场景 | 姿势 / 轮廓 | 剑尖最大误差（px） | 轮廓最大误差（px） | 关键验证 |
| --- | ---: | ---: | ---: | --- |
| 小骑士挥剑（`knight_swing`） | 24 帧 / 876 轮廓 | — | **0.00008551** | 24 帧 G2DA 对照与 Auto-Key 腕部 IK 定位误差 `< 0.5 px` |
| 空白工程（`--blank`） | 24 / 64 | **0.00003662** | **0.00003662** | 12 帧双实例曝光、重细分与单次标记 |
| `swing` | 30 / 312 | **0.00003025** | **0.231492** | 网格复用 12 次，翻转回退 6 次；RTX 4080 GPU x2 P50/P95 `11.264 / 17.408 µs` |
| `run+swing` | 12 / 72 | **0.00003507** | **0.117750** | 6/6 换装 ID/顺序/剑尖稳定，4/4 `sword_pass` 命中；GPU x2 P50/P95 `15.360 / 16.384 µs` |

#### 新版 Windows 免编译绿色试玩包

基于本分支最终提交构建 `--profile fast-bench`（默认 `egui`、0 CEF、内嵌中文字形回退与 38 部件内置小骑士示范工程），独立落盘至 `D:\Graphite-Preview\graphite-win-<short-sha>\` 及同级 `.zip`（保留既有 `graphite-win-6ed8a8aa7\`）。成品包含 `graphite.exe`、`graphite-mcp.exe`、`README-试用指南.md` 与 `samples\` 下的 `knight-swing.graphite`、`run-swing.graphite`、`sword.graphite`、`knight-shield-sample.svg`，并在脱离源码目录的成品目录内完成 `graphite.exe --mcp-ipc` + `graphite-mcp.exe --connect` 的 `new_document` → `import_svg` → `read_document` → `undo` 实窗独立冒烟验证（精确 SHA 与字节清单见 AOJIAO-66 验收评论）。

