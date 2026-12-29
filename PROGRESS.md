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
