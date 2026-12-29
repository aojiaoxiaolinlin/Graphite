# Graphite 实施记录

计划原稿以提交 `96f216569` 为基线。后续按日期在本页追加完成项、验证结果和待验证事项。设计调整也记录在相应条目，便于和最初的目标对照。[计划原稿](ROADMAP.md)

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
