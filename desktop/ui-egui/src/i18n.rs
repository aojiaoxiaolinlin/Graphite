//! Lightweight runtime i18n lookup contract and desktop UI translation catalog (`en-US` / `zh-CN`).
//!
//! Supports both keyed lookups ([`TextCatalog::translate`]) and English-source UI string
//! translation ([`translate_ui`]) with automatic fallback to `en-US` (or the original string)
//! when a key/phrase is missing.

use egui::{Context, Id};
use serde::{Deserialize, Serialize};

/// Supported UI locales for runtime language switching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Locale {
	/// American English (canonical fallback locale).
	#[default]
	#[serde(rename = "en-US")]
	EnUs,
	/// Simplified Chinese.
	#[serde(rename = "zh-CN")]
	ZhCn,
}

impl Locale {
	/// All supported locales in display order.
	pub const ALL: &'static [Self] = &[Self::EnUs, Self::ZhCn];

	/// BCP 47 language tag (`"en-US"` or `"zh-CN"`).
	pub const fn code(self) -> &'static str {
		match self {
			Self::EnUs => "en-US",
			Self::ZhCn => "zh-CN",
		}
	}

	/// Native display name for language switchers.
	pub const fn display_name(self) -> &'static str {
		match self {
			Self::EnUs => "English (US)",
			Self::ZhCn => "简体中文",
		}
	}

	/// Compact label for toolbar/title-bar language toggle buttons.
	pub const fn short_label(self) -> &'static str {
		match self {
			Self::EnUs => "EN",
			Self::ZhCn => "中文",
		}
	}

	/// Parse a BCP 47 or POSIX locale tag (case-insensitive).
	pub fn from_code(code: &str) -> Option<Self> {
		let normalized = code.trim().replace('_', "-").to_ascii_lowercase();
		match normalized.as_str() {
			"en" | "en-us" => Some(Self::EnUs),
			"zh" | "zh-cn" | "zh-hans" | "zh-hans-cn" => Some(Self::ZhCn),
			_ => None,
		}
	}
}

/// Static key-value entry in a [`StaticCatalog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
	pub key: &'static str,
	pub en_us: &'static str,
	pub zh_cn: Option<&'static str>,
}

/// Trait for looking up localized UI strings by key.
pub trait TextCatalog {
	/// Look up `key` strictly in `locale` without fallback.
	fn lookup(&self, locale: Locale, key: &str) -> Option<&str>;

	/// Resolve `key` for `locale`, falling back to [`Locale::EnUs`] when missing, and finally to
	/// `key` itself if no English entry exists.
	fn translate<'a>(&'a self, locale: Locale, key: &'a str) -> &'a str {
		if let Some(text) = self.lookup(locale, key) {
			return text;
		}
		if locale != Locale::EnUs
			&& let Some(fallback) = self.lookup(Locale::EnUs, key)
		{
			return fallback;
		}
		key
	}
}

/// Slice-backed compile-time catalog implementing [`TextCatalog`].
#[derive(Clone, Copy, Debug)]
pub struct StaticCatalog {
	entries: &'static [CatalogEntry],
}

impl StaticCatalog {
	pub const fn new(entries: &'static [CatalogEntry]) -> Self {
		Self { entries }
	}

	pub const fn entries(&self) -> &'static [CatalogEntry] {
		self.entries
	}

	/// Look up a translation by its English source text, falling back to `english` when missing.
	pub fn translate_english<'a>(&'a self, locale: Locale, english: &'a str) -> &'a str {
		if locale == Locale::EnUs || english.is_empty() {
			return english;
		}
		if let Some(entry) = self.entries.iter().find(|entry| entry.en_us == english)
			&& let Some(localized) = entry.zh_cn
		{
			return localized;
		}
		english
	}
}

impl TextCatalog for StaticCatalog {
	fn lookup(&self, locale: Locale, key: &str) -> Option<&str> {
		let entry = self.entries.iter().find(|entry| entry.key == key)?;
		match locale {
			Locale::EnUs => Some(entry.en_us),
			Locale::ZhCn => entry.zh_cn,
		}
	}
}

macro_rules! entry {
	($key:literal, $en:literal, $zh:literal) => {
		CatalogEntry {
			key: $key,
			en_us: $en,
			zh_cn: Some($zh),
		}
	};
	($key:literal, $en:literal) => {
		CatalogEntry {
			key: $key,
			en_us: $en,
			zh_cn: None,
		}
	};
}

/// Full desktop UI string catalog covering menus, toolbars, panels, timeline, symbols, and export dialogs.
pub const DEFAULT_CATALOG: StaticCatalog = StaticCatalog::new(&[
	// Locale metadata & switcher
	entry!("locale.name", "English (US)", "简体中文"),
	entry!("locale.switch_tooltip", "Switch UI Language (English / 简体中文)", "切换界面语言（简体中文 / English）"),
	// Window controls
	entry!("window.minimize", "Minimize", "最小化"),
	entry!("window.maximize", "Maximize", "最大化"),
	entry!("window.unmaximize", "Unmaximize", "还原"),
	entry!("window.restore_down", "Restore Down", "向下还原"),
	entry!("window.close", "Close", "关闭"),
	entry!("window.enter_fullscreen", "Enter Fullscreen", "进入全屏"),
	entry!("window.exit_fullscreen", "Exit Fullscreen", "退出全屏"),
	entry!("window.close_document", "Close Document", "关闭文档"),
	entry!(
		"window.close_document_desc",
		"If it has unsaved changes, you're asked whether to save them first.",
		"如果有未保存的更改，系统会先询问是否保存。"
	),
	// Workspace presets and symbol navigation
	entry!("workspace.drawing", "Drawing", "绘制"),
	entry!("guide.open", "Show guide", "展开向导"),
	entry!("guide.hide", "Hide guide", "收起向导"),
	entry!("guide.draw", "1 Draw parts", "① 画部件"),
	entry!("guide.build", "2 Click to draw bones", "② 点画布建骨"),
	entry!("guide.bind", "3 Quick Bind to Rig", "③ 一键绑到骨骼"),
	entry!("guide.pose", "4 Scrub and pose", "④ 拖帧摆姿打帧"),
	entry!("guide.done", "4 Edit keys", "④ 调整关键帧"),
	entry!("guide.examples", "Examples", "示例"),
	entry!("guide.demo", "Open Knight Swing Demo", "打开小骑士挥剑示范"),
	entry!("guide.title", "Knight Swing", "小骑士挥剑"),
	entry!("guide.empty", "Draw a filled shape or open the demo.", "先画一个填色部件，或打开示范。"),
	entry!("guide.no_bones", "Click Draw bones, then place joints on the canvas.", "点「连续建骨」，在画布上依次放置关节。"),
	entry!("guide.select", "Select a filled path or group in Layers.", "在图层栏选择填色闭合路径或图层组。"),
	entry!("guide.bound", "Already skinned. Scrub and pose.", "已绑皮，可拖帧摆姿。"),
	entry!(
		"guide.build_hint",
		"Click shoulder → elbow → wrist. Right-click or Esc to finish.",
		"在画布依次点击肩 → 肘 → 腕建骨，右键或 Esc 结束"
	),
	entry!(
		"guide.pose_hint",
		"Drag a joint or blue IK target. Turn on Auto-Key to record this frame.",
		"拖动骨骼圆点或蓝色 IK 靶点摆姿，开启「自动打帧」记录当前帧"
	),
	entry!(
		"guide.record_hint",
		"Drag a joint or blue IK target. Release to key this frame.",
		"拖动骨骼圆点或蓝色 IK 靶点，松手记录当前帧"
	),
	entry!("guide.build_short", "Click joints · Esc ends", "点按建骨 · Esc 结束"),
	entry!("guide.pose_short", "Drag joints or IK", "拖动关节或 IK 摆姿"),
	entry!("guide.auto", "Auto-Key", "自动打帧"),
	entry!("guide.clip", "Motion", "动作"),
	entry!("guide.rig", "Character", "角色"),
	entry!("guide.quick", "Quick Bind to Rig", "一键绑到骨骼"),
	entry!("guide.need_bones", "Draw bones first", "请先建骨"),
	entry!("guide.need_path", "Select an unskinned filled path or group", "请选择尚未绑皮的填色路径或图层组"),
	entry!("guide.ik_name", "The IK controller name is in use", "IK 控制器名称已被占用"),
	entry!("guide.key_error", "Auto-Key Failed", "自动打帧失败"),
	entry!("pose.trial_badge", "Trial Pose", "试摆中"),
	entry!("pose.record_pose", "Record Pose", "记录此姿势"),
	entry!("pose.revert_pose", "Revert", "还原"),
	entry!("pose.play_prompt_title", "Unrecorded Trial Pose", "当前有未记录的试摆姿势"),
	entry!(
		"pose.play_prompt_body",
		"Record this pose to the current frame or revert it before playing.",
		"播放前请选择将当前试摆姿势记录到本帧，或还原后再播放。"
	),
	entry!("pose.record_and_play", "Record & Play", "记录并播放"),
	entry!("pose.revert_and_play", "Revert & Play", "还原并播放"),
	entry!("pose.cancel", "Cancel", "取消"),
	entry!("shelf.navigate", "View / Pan", "浏览视图"),
	entry!("shelf.pose", "Pose Rig", "骨骼摆姿"),
	entry!("shelf.rig_build", "Draw Bones", "连续建骨"),
	entry!("shelf.rig_rest", "Rest Pose", "初始姿势"),
	entry!("shelf.rig_skin", "Skin Weights", "蒙皮权重"),
	entry!("shelf.rig_trial", "Trial Pose", "试摆预览"),
	entry!(
		"rig.trial_only",
		"Trial pose is preview-only in Rigging. Switch to Animation to record keyframes.",
		"绑定工作区试摆仅预览不落盘；请切换到「动画」工作区记录关键帧。"
	),
	entry!("rig.reset_pose", "Reset trial pose", "还原试摆"),
	entry!("workspace.animation", "Animation", "动画"),
	entry!("workspace.rigging", "Rigging", "绑定"),
	entry!("workspace.export", "Export", "导出"),
	entry!("workspace.panels", "Panels", "面板"),
	entry!("workspace.reset", "Reset Workspace", "恢复默认布局"),
	entry!("rig.title", "Rig Inspector", "绑定检查器"),
	entry!("rig.instance", "Instance", "实例"),
	entry!("rig.build", "Draw bones", "连续建骨"),
	entry!("rig.rest", "Rest pose", "初始姿势"),
	entry!("skin.mode", "Skinning", "蒙皮"),
	entry!(
		"skin.help",
		"Select a filled, closed path in Layers. Bind it, then choose bones and auto-skin.",
		"在图层面板选择有填色的闭合路径，绑定后勾选骨骼并自动绑皮。"
	),
	entry!("skin.slot", "Slot", "插槽"),
	entry!("skin.attachment", "Attachment", "附件"),
	entry!("skin.default", "Set as default", "设为默认附件"),
	entry!("skin.bind", "Bind selected layer", "绑定选中图层"),
	entry!("skin.select", "Select one vector layer", "请选择一个矢量图层"),
	entry!("skin.bones", "Bones for auto-skinning", "自动绑皮骨骼"),
	entry!("skin.auto", "Auto-skin", "自动绑皮"),
	entry!("skin.replace", "Regenerate weights", "重新生成权重"),
	entry!("skin.brush", "Weight brush", "权重笔刷"),
	entry!("skin.point", "Control points", "控制点"),
	entry!("skin.vertex", "Mesh vertices", "网格顶点"),
	entry!("skin.target", "Target weight", "目标权重"),
	entry!("skin.radius", "Radius", "半径"),
	entry!(
		"skin.paint",
		"Paint on the canvas. Set radius to 0 for one point. Esc cancels.",
		"在画布上涂抹，半径为 0 时单点微调。按 Esc 取消。"
	),
	entry!(
		"skin.field",
		"Auto-skin to replace the continuous bend with editable weights.",
		"自动绑皮会将连续弯曲场替换为可编辑权重。"
	),
	entry!(
		"skin.cache",
		"Mesh weights affect the fill cache. Edit control points for the vector outline.",
		"网格权重用于填充缓存。要改变矢量轮廓，请编辑控制点。"
	),
	entry!("skin.source", "The first binding groups the path as the rig source.", "首次绑定会将路径编组为骨架源图层。"),
	entry!("rig.pose", "Pose", "摆姿"),
	entry!(
		"rig.build_help",
		"Click to extend. Click a joint to branch. Drag to move.",
		"单击延伸骨链，点选关节可分支，拖动调整位置。"
	),
	entry!("rig.rest_help", "Drag a joint to edit the shared rest pose.", "拖动关节，编辑所有实例共用的初始姿势。"),
	entry!("rig.socket_help", "Click to place the socket. Esc cancels.", "单击放置挂点，按 Esc 取消。"),
	entry!("rig.new_root", "New root", "另起根骨"),
	entry!("rig.name", "Joint name", "关节名"),
	entry!("rig.parent", "Parent", "父关节"),
	entry!("rig.rename", "Rename", "重命名"),
	entry!("rig.connect", "Connect", "连接"),
	entry!("rig.remove", "Delete joint", "删除关节"),
	entry!("rig.set_rest", "Apply rest pose", "应用初始姿势"),
	entry!("rig.add_ik", "Create IK", "创建 IK"),
	entry!("rig.edit_ik", "Update IK", "更新 IK"),
	entry!("rig.remove_ik", "Delete IK", "删除 IK"),
	entry!("rig.tip", "End effector", "末端关节"),
	entry!("rig.ik_hint", "Select a joint with two ancestors.", "请选择有两级父关节的末端关节。"),
	entry!("rig.unique_name", "Use a unique name without surrounding spaces.", "请使用无首尾空格且不重复的名称。"),
	entry!("rig.socket_name", "Socket name", "挂点名"),
	entry!("rig.place", "Place on canvas", "在画布放置"),
	entry!("rig.add_socket", "Create socket", "创建挂点"),
	entry!("rig.edit_socket", "Update socket", "更新挂点"),
	entry!("rig.remove_socket", "Delete socket", "删除挂点"),
	entry!("rig.surface", "Surface", "曲面"),
	entry!("rig.transform", "Joint", "变换"),
	entry!("rig.segment", "Segment", "曲线段"),
	entry!("rig.contour", "Contour", "轮廓"),
	entry!("rig.surface_hint", "Bind a vector drawing to a slot first.", "请先为插槽绑定矢量绘图。"),
	entry!("rig.shared", "Editing a shared definition", "正在编辑共享定义"),
	entry!("rig.hierarchy", "Joint hierarchy", "关节层级"),
	entry!("rig.show", "Show rig", "显示骨骼"),
	entry!("rig.hide", "Hide rig", "隐藏骨骼"),
	entry!("rig.none", "No joints in this definition.", "此定义没有关节。"),
	entry!("rig.socket", "Socket", "挂点"),
	entry!("rig.readonly", "Pause on a placed instance within the clip to edit.", "请选择片段中的实例，并在片段范围内暂停后编辑。"),
	entry!("rig.rotation", "Rotation", "旋转角度"),
	entry!("export.width", "Width", "宽度"),
	entry!("export.height", "Height", "高度"),
	entry!("rig.key", "Key rotation", "记录旋转关键帧"),
	entry!("rig.ik", "Two-bone IK", "双骨骼 IK"),
	entry!("rig.weight", "Blend", "混合权重"),
	entry!("rig.pole", "Bend preview", "极向预览"),
	entry!("rig.cw", "Clockwise", "顺时针"),
	entry!("rig.ccw", "Counterclockwise", "逆时针"),
	entry!(
		"rig.pole_preview",
		"Preview only. Restore the authored bend to apply the target.",
		"仅限预览。恢复原始极向后可写入 IK 目标。"
	),
	entry!("rig.apply", "Apply IK target and blend", "写入 IK 目标和权重"),
	entry!("rig.preview", "Pose preview", "姿势预览"),
	entry!("rig.mesh", "Mesh", "网格"),
	entry!("rig.weights", "Weights", "权重"),
	entry!("rig.vertices", "vertices", "顶点"),
	entry!("rig.triangles", "triangles", "三角形"),
	entry!("rig.points", "control points", "控制点"),
	entry!("rig.peak", "peak sample", "采样最大权重"),
	entry!("rig.slots", "Slots and sockets", "插槽与挂点"),
	entry!("export.title", "Export settings", "导出设置"),
	entry!("export.clip", "Clip", "片段"),
	entry!("scene.loading", "Preparing scene preview…", "正在准备场景预览…"),
	entry!("scene.order", "Visible slots · back to front", "可见插槽 · 从后到前"),
	entry!("scene.loop", "Loop layer", "循环图层"),
	entry!("export.preview", "Runtime preview", "运行时预览"),
	entry!("export.reset", "Reset preview", "重置预览"),
	entry!("export.skin", "Skin", "换装"),
	entry!("export.base", "Original", "原始外观"),
	entry!(
		"export.preview_hint",
		"Preview only. Files use the current project settings.",
		"参数和换装仅用于面板预览。导出采用工程中的设置。"
	),
	entry!("export.start", "Start", "起始帧"),
	entry!("export.end", "End", "结束帧"),
	entry!("export.step", "Step", "步长"),
	entry!("export.local", "Definition space", "定义本地坐标"),
	entry!("export.batch", "Batch export", "批量导出"),
	entry!("export.individual", "Set ranges per clip", "分别设置帧范围"),
	entry!("export.select", "Select at least one clip.", "请至少选择一个片段。"),
	entry!("export.progress", "Sequence export", "序列导出"),
	entry!("export.rendering", "Rendering", "正在渲染"),
	entry!("export.cancelling", "Cancelling and cleaning up…", "正在取消并清理临时文件…"),
	entry!("export.cancelled", "Export cancelled. Output files unchanged.", "导出已取消，原有文件未更改。"),
	entry!("export.publishing", "Saving completed frames…", "正在保存已完成的帧…"),
	entry!("export.complete", "Export complete", "导出完成"),
	entry!("export.failed", "Sequence export failed", "序列导出失败"),
	entry!("export.source", "Source frame", "源帧"),
	entry!("export.elapsed", "Elapsed", "耗时"),
	entry!("export.warnings", "Warnings", "告警"),
	entry!("export.scene", "Include the whole scene", "包含整个场景"),
	entry!("export.frames", "frames", "帧"),
	entry!("export.diagnostics", "Preflight", "导出前检查"),
	entry!("export.no_placement", "A project with several definitions needs a scene placement.", "工程包含多个元件定义，请先在场景中放置实例。"),
	entry!("export.files", "Output numbers", "输出编号"),
	entry!("export.root", "Select a clip assigned to a scene root instance.", "请选用已绑定场景根实例的片段。"),
	entry!("export.asset_scope", "G2DA includes the entire document and all clips.", "G2DA 将包含整个文档和全部片段。"),
	entry!("export.ready", "Settings valid. The exporter will validate the artwork.", "设置有效。导出时将继续校验画稿。"),
	entry!("workspace.edit_definition", "Edit shared definition", "编辑共享定义"),
	entry!("workspace.inherited", "Inherited", "继承默认值"),
	// Panel titles
	entry!("panel.welcome", "Welcome", "欢迎"),
	entry!("panel.document", "Document", "画布文档"),
	entry!("panel.layers", "Layers", "图层"),
	entry!("panel.inspector", "Inspector", "属性"),
	entry!("panel.properties", "Properties", "属性"),
	entry!("panel.data", "Data", "数据"),
	entry!("panel.collaboration", "Collaboration", "协作"),
	entry!("panel.history", "History", "历史记录"),
	entry!("panel.timeline", "Timeline", "时间轴"),
	entry!("panel.symbols", "Symbols", "元件库"),
	// Main menu bar
	entry!("menu.file", "File", "文件"),
	entry!("menu.edit", "Edit", "编辑"),
	entry!("menu.layer", "Layer", "图层"),
	entry!("menu.select", "Select", "选择"),
	entry!("menu.view", "View", "视图"),
	entry!("menu.window", "Window", "窗口"),
	entry!("menu.help", "Help", "帮助"),
	// File menu
	entry!("menu.file.new", "New…", "新建…"),
	entry!("menu.file.new_plain", "New...", "新建…"),
	entry!("menu.file.open", "Open…", "打开…"),
	entry!("menu.file.open_plain", "Open...", "打开…"),
	entry!("menu.file.open_demo", "Open Demo Artwork…", "打开示例作品…"),
	entry!("menu.file.close", "Close", "关闭"),
	entry!("menu.file.close_all", "Close All", "全部关闭"),
	entry!("menu.file.save", "Save", "保存"),
	entry!("menu.file.save_as", "Save As…", "另存为…"),
	entry!("menu.file.import", "Import…", "导入…"),
	entry!("menu.file.export", "Export…", "导出…"),
	entry!("menu.file.export_plain", "Export...", "导出…"),
	entry!("menu.file.preferences", "Preferences…", "偏好设置…"),
	entry!("menu.file.quit", "Quit", "退出"),
	// Edit menu
	entry!("menu.edit.undo", "Undo", "撤销"),
	entry!("menu.edit.redo", "Redo", "重做"),
	entry!("menu.edit.cut", "Cut", "剪切"),
	entry!("menu.edit.copy", "Copy", "复制"),
	entry!("menu.edit.paste", "Paste", "粘贴"),
	entry!("menu.edit.delete", "Delete", "删除"),
	entry!("menu.edit.duplicate", "Duplicate", "创建副本"),
	// Layer & Select menus
	entry!("menu.layer.new", "New Layer", "新建图层"),
	entry!("menu.layer.group", "Group Selected", "编组选中项"),
	entry!("menu.layer.ungroup", "Ungroup Selected", "取消编组"),
	entry!("menu.layer.show_hide", "Show/Hide", "显示/隐藏"),
	entry!("menu.layer.lock_unlock", "Lock/Unlock", "锁定/解锁"),
	entry!("menu.layer.rename", "Rename", "重命名"),
	entry!("menu.select.all", "Select All", "全选"),
	entry!("menu.select.deselect", "Deselect All", "取消全选"),
	entry!("menu.select.invert", "Invert Selection", "反选"),
	// View & Help menus
	entry!("menu.view.zoom_in", "Zoom In", "放大"),
	entry!("menu.view.zoom_out", "Zoom Out", "缩小"),
	entry!("menu.view.zoom_fit", "Zoom to Fit", "缩放至适合画布"),
	entry!("menu.view.zoom_100", "Zoom to 100%", "缩放至 100%"),
	entry!("menu.view.rulers", "Rulers", "标尺"),
	entry!("menu.view.grid", "Grid", "网格"),
	entry!("menu.view.snapping", "Snapping", "吸附"),
	entry!("menu.view.overlays", "Overlays", "辅助覆盖层"),
	entry!("menu.view.node_graph", "Node Graph", "节点图"),
	entry!("menu.help.about", "About Graphite…", "关于 Graphite…"),
	// Toolbar / tools
	entry!("tool.select", "Select Tool", "选择工具"),
	entry!("tool.artboard", "Artboard Tool", "画板工具"),
	entry!("tool.navigate", "Navigate Tool", "导航工具"),
	entry!("tool.eyedropper", "Eyedropper Tool", "吸管工具"),
	entry!("tool.fill", "Fill Tool", "填充工具"),
	entry!("tool.gradient", "Gradient Tool", "渐变工具"),
	entry!("tool.path", "Path Tool", "路径工具"),
	entry!("tool.pen", "Pen Tool", "钢笔工具"),
	entry!("tool.freehand", "Freehand Tool", "手绘笔工具"),
	entry!("tool.spline", "Spline Tool", "样条工具"),
	entry!("tool.line", "Line Tool", "直线工具"),
	entry!("tool.rectangle", "Rectangle Tool", "矩形工具"),
	entry!("tool.ellipse", "Ellipse Tool", "椭圆工具"),
	entry!("tool.shape", "Shape Tool", "形状工具"),
	entry!("tool.text", "Text Tool", "文本工具"),
	entry!("tool.brush", "Brush Tool", "画笔工具"),
	// Layers / Inspector / History panels
	entry!("inspector.transform", "Transform", "变换"),
	entry!("inspector.position", "Position", "位置"),
	entry!("inspector.rotation", "Rotation", "旋转"),
	entry!("inspector.scale", "Scale", "缩放"),
	entry!("inspector.width", "Width", "宽度"),
	entry!("inspector.height", "Height", "高度"),
	entry!("inspector.opacity", "Opacity", "不透明度"),
	entry!("inspector.blend_mode", "Blend Mode", "混合模式"),
	entry!("inspector.fill", "Fill", "填充"),
	entry!("inspector.stroke", "Stroke", "描边"),
	entry!("inspector.color", "Color", "颜色"),
	entry!("inspector.font", "Font", "字体"),
	entry!("inspector.size", "Size", "字号"),
	entry!("canvas.checker", "Dark checker", "暗灰棋盘"),
	entry!("canvas.stage", "Dark stage", "深灰舞台"),
	entry!("canvas.gray", "Mid gray", "中灰"),
	entry!("canvas.paper", "Paper white", "纸白"),
	entry!("canvas.switch", "Change canvas background. Right-click to choose a preset.", "切换画布底色，右键可直接选择预设。"),
	entry!("layers.sources", "Shared symbol sources", "共享元件源稿"),
	entry!("timeline.loop", "Loop", "循环"),
	entry!("timeline.loop_on", "Looping. Click to play once.", "已开启循环，点击切换到单次播放。"),
	entry!("timeline.loop_off", "Play once. Click to loop.", "单次播放，点击开启循环。"),
	entry!("tool.options.dash", "Dash", "虚线"),
	entry!("tool.options.limit", "Limit", "限制"),
	entry!("tool.options.offset", "Offset", "偏移"),
	entry!("tool.options.break_path", "Break Path", "断开路径"),
	entry!("tool.options.delete_and_break_path", "Delete and Break Path", "删除并断开路径"),
	entry!("tool.options.grow_selection", "Grow Selection", "扩大选区"),
	entry!("tool.options.shrink_selection", "Shrink Selection", "缩小选区"),
	entry!("tool.options.join_endpoints", "Join Endpoints", "连接端点"),
	entry!("tool.options.reverse_path_flow", "Reverse Path Flow", "反转路径方向"),
	entry!("tool.options.spread_handles", "Spread Handles", "展开手柄"),
	entry!("tool.options.draw_path", "Draw Path", "绘制路径"),
	entry!("tool.options.add_point", "Add Point", "添加锚点"),
	entry!("tool.options.asymmetric_handles", "Asymmetric Handles", "非对称手柄"),
	entry!("tool.options.symmetric_handles", "Symmetric Handles", "对称手柄"),
	entry!("tool.options.break_handles", "Break Handles", "断开手柄"),
	entry!("tool.options.lock_angle", "Lock Angle", "锁定角度"),
	entry!("tool.options.end_path", "End Path", "结束路径"),
	entry!("tool.options.cancel_segment", "Cancel Segment", "取消当前线段"),
	entry!("tool.options.15_increments", "15° Increments", "以 15° 递增"),
	entry!("tool.options.append_to_selected_layer", "Append to Selected Layer", "追加到选中图层"),
	entry!("tool.options.drag_anchor", "Drag Anchor", "拖动锚点"),
	entry!("tool.options.swap_dragged_handle", "Swap Dragged Handle", "切换拖动的手柄"),
	entry!("tool.options.bend_prev_point", "Bend Prev. Point", "调整上一锚点的弧度"),
	entry!("tool.options.untitled_layer", "Untitled Layer", "未命名图层"),
	entry!("tool.options.shallow_select", "Shallow Select", "浅层选择"),
	entry!("tool.options.deep_select", "Deep Select", "深层选择"),
	entry!("tool.options.selection_mode", "Selection Mode", "选择模式"),
	entry!("tool.options.custom_pivot", "Custom Pivot", "自定义轴心"),
	entry!("tool.options.origin_average_point", "Origin (Average Point)", "原点（平均位置）"),
	entry!("tool.options.origin_active_object", "Origin (Active Object)", "原点（活动对象）"),
	entry!("tool.options.pin_custom_pivot", "Pin Custom Pivot", "固定自定义轴心"),
	entry!("tool.options.unpin_custom_pivot", "Unpin Custom Pivot", "取消固定自定义轴心"),
	entry!("tool.options.swap_fill_stroke_colors", "Swap Fill/Stroke Colors", "交换填充和描边颜色"),
	entry!("tool.options.weight", "Weight", "线宽"),
	entry!("tool.options.diameter", "Diameter", "直径"),
	entry!("tool.options.hardness", "Hardness", "硬度"),
	entry!("tool.options.flow", "Flow", "流量"),
	entry!("tool.options.spacing", "Spacing", "间距"),
	entry!("tool.options.sides", "Sides", "边数"),
	entry!("tool.options.turns", "Turns", "圈数"),
	entry!("tool.options.polygon", "Polygon", "多边形"),
	entry!("tool.options.star", "Star", "星形"),
	entry!("tool.options.heart", "Heart", "心形"),
	entry!("tool.options.circle", "Circle", "圆形"),
	entry!("tool.options.arc", "Arc", "圆弧"),
	entry!("tool.options.spiral", "Spiral", "螺旋线"),
	entry!("tool.options.arrow", "Arrow", "箭头"),
	entry!("tool.options.shaft", "Shaft", "箭杆"),
	entry!("tool.options.head_w", "Head W", "箭头宽度"),
	entry!("tool.options.head_l", "Head L", "箭头长度"),
	entry!("tool.options.archimedean", "Archimedean", "阿基米德螺旋"),
	entry!("tool.options.logarithmic", "Logarithmic", "对数螺旋"),
	entry!("tool.options.make_smooth", "Make Smooth", "设为平滑"),
	entry!("tool.options.make_sharp", "Make Sharp", "设为尖角"),
	entry!("tool.options.retract_handles", "Retract Handles", "收回手柄"),
	entry!("tool.options.smooth_handles", "Smooth Handles", "平滑手柄"),
	entry!("tool.options.pressure", "Pressure", "压感"),
	entry!("tool.options.stabilization", "Stabilization", "防抖"),
	entry!("tool.options.smoothing", "Smoothing", "平滑度"),
	entry!("tool.options.gap_closing", "Gap Closing", "缺口闭合"),
	entry!("tool.options.draw", "Draw", "绘制"),
	entry!("tool.options.vector_eraser", "Vector Eraser", "矢量橡皮擦"),
	entry!("tool.options.eraser_radius", "Eraser Radius", "橡皮半径"),
	entry!("layers.blend.pass_through", "Pass Through", "穿透"),
	entry!("layers.blend.darken", "Darken", "变暗"),
	entry!("layers.blend.color_burn", "Color Burn", "颜色加深"),
	entry!("layers.blend.linear_burn", "Linear Burn", "线性加深"),
	entry!("layers.blend.darker_color", "Darker Color", "深色"),
	entry!("layers.blend.lighten", "Lighten", "变亮"),
	entry!("layers.blend.color_dodge", "Color Dodge", "颜色减淡"),
	entry!("layers.blend.linear_dodge_add", "Linear Dodge (Add)", "线性减淡（添加）"),
	entry!("layers.blend.lighter_color", "Lighter Color", "浅色"),
	entry!("layers.blend.soft_light", "Soft Light", "柔光"),
	entry!("layers.blend.hard_light", "Hard Light", "强光"),
	entry!("layers.blend.vivid_light", "Vivid Light", "亮光"),
	entry!("layers.blend.linear_light", "Linear Light", "线性光"),
	entry!("layers.blend.pin_light", "Pin Light", "点光"),
	entry!("layers.blend.hard_mix", "Hard Mix", "实色混合"),
	entry!("layers.blend.difference", "Difference", "差值"),
	entry!("layers.blend.exclusion", "Exclusion", "排除"),
	entry!("layers.blend.subtract", "Subtract", "减去"),
	entry!("layers.blend.divide", "Divide", "划分"),
	entry!("layers.blend.hue", "Hue", "色相"),
	entry!("layers.blend.saturation", "Saturation", "饱和度"),
	entry!("layers.blend.luminosity", "Luminosity", "明度"),
	entry!("hint.select_object", "Select Object", "选择对象"),
	entry!("hint.extend", "Extend", "追加选择"),
	entry!("hint.deepest", "Deepest", "选择最深层"),
	entry!("hint.deepen", "Deepen", "深入一层"),
	entry!("hint.select_area", "Select Area", "框选"),
	entry!("hint.lasso", "Lasso", "套索"),
	entry!("hint.drag_selected", "Drag Selected", "拖动选中项"),
	entry!("hint.grab_rotate_scale", "Grab/Rotate/Scale", "移动/旋转/缩放"),
	entry!("hint.grab_rotate_scale_selected", "Grab/Rotate/Scale Selected", "移动/旋转/缩放选中项"),
	entry!("hint.grab_rotate_selected", "Grab/Rotate Selected", "移动/旋转选中项"),
	entry!("hint.grab_scale_selected", "Grab/Scale Selected", "移动/缩放选中项"),
	entry!("hint.rotate_scale_selected", "Rotate/Scale Selected", "旋转/缩放选中项"),
	entry!("hint.nudge_selected", "Nudge Selected", "微调选中项"),
	entry!("hint.resize_corner", "Resize Corner", "调整角点"),
	entry!("hint.other_corner", "Other Corner", "另一角点"),
	entry!("hint.move_duplicate", "Move Duplicate", "移动副本"),
	entry!("hint.place_duplicate", "Place Duplicate", "放置副本"),
	entry!("hint.constrain_to_axis", "Constrain to Axis", "沿轴移动"),
	entry!("hint.from_pivot", "From Pivot", "以轴心为基准"),
	entry!("hint.preserve_aspect_ratio", "Preserve Aspect Ratio", "保持宽高比"),
	entry!("hint.snap_angle", "Snap Angle", "吸附角度"),
	entry!("hint.draw_freehand", "Draw Freehand", "徒手绘制"),
	entry!("hint.draw_line", "Draw Line", "绘制直线"),
	entry!("hint.draw_rectangle", "Draw Rectangle", "绘制矩形"),
	entry!("hint.draw_ellipse", "Draw Ellipse", "绘制椭圆"),
	entry!("hint.drag", "Drag", "拖动"),
	entry!("hint.rotate", "Rotate", "旋转"),
	entry!("hint.grab", "Grab", "移动"),
	entry!("layers.type.group", "Group", "组"),
	entry!("layers.type.folder", "Folder", "文件夹"),
	entry!("layers.type.artboard", "Artboard", "画板"),
	entry!("layers.type.merge", "Merge", "合并"),
	entry!("layers.type.path", "Path", "路径"),
	entry!("layers.type.ellipse", "Ellipse", "椭圆"),
	entry!("layers.type.rectangle", "Rectangle", "矩形"),
	entry!("layers.type.line", "Line", "直线"),
	entry!("layers.type.text", "Text", "文本"),
	entry!("layers.type.image", "Image", "图像"),
	entry!("layers.blend.normal", "Normal", "正常"),
	entry!("layers.blend.multiply", "Multiply", "正片叠底"),
	entry!("layers.blend.screen", "Screen", "滤色"),
	entry!("layers.blend.overlay", "Overlay", "叠加"),
	entry!("history.empty", "Nothing in the history yet.", "暂无历史记录。"),
	// Workbench scope and transport. Instance names come from the document.
	entry!("workbench.review", "Animation preview", "动画工作台预览"),
	entry!("workbench.scene", "Scene", "场景"),
	entry!("workbench.shared", "Shared definition", "共享定义"),
	entry!("workbench.override", "Instance override", "实例覆盖"),
	entry!("workbench.inherited", "Inherited", "继承偏移"),
	entry!("workbench.restore", "Reset offset", "恢复继承"),
	entry!("workbench.set_offset", "Set offset to 0", "偏移设为 0"),
	entry!("workbench.affected", "Affects", "影响"),
	entry!("workbench.only", "Only", "仅影响"),
	entry!("workbench.actor", "Actor", "角色"),
	entry!("workbench.onion", "Onion skin", "洋葱皮"),
	entry!("workbench.local", "Local time", "局部时间"),
	// Timeline panel
	entry!("timeline.empty_no_doc", "Open a document to inspect its timeline.", "请打开文档以查看时间轴。"),
	entry!("timeline.waiting", "Waiting for timeline state...", "正在等待时间轴状态…"),
	entry!("timeline.edit", "+ Edit", "＋ 编辑"),
	entry!("timeline.new_clip", "New Clip", "新建片段"),
	entry!("timeline.delete_clip", "Delete Clip", "删除片段"),
	entry!("timeline.new_slot", "New Slot", "新建插槽"),
	entry!("timeline.delete_slot", "Delete Slot", "删除插槽"),
	entry!("timeline.add_exposure", "Add Exposure", "添加曝光"),
	entry!("timeline.new_marker", "Add Marker", "添加标记"),
	entry!("timeline.delete_marker", "Delete Marker", "删除标记"),
	entry!("timeline.name", "Name", "名称"),
	entry!("timeline.duration", "Duration (ticks)", "时长（刻）"),
	entry!("timeline.tick", "Time (ticks)", "时间（刻）"),
	entry!("timeline.joint", "Joint (optional)", "骨骼（可选）"),
	entry!("timeline.range", "Start / end (exclusive) in ticks", "起止时间（刻，不含结束时刻）"),
	entry!("timeline.confirm", "Apply", "应用"),
	entry!("timeline.remove", "Delete", "删除"),
	entry!("timeline.remove_clip_hint", "Deletes the clip and its tracks. Instances using it will lose their clip binding.", "将删除片段及其轨道，并解除使用该片段的实例绑定。"),
	entry!("timeline.remove_slot_hint", "Deletes the slot and its bindings. Remove references such as exposures first. Source layers are kept.", "将删除插槽和绑定，保留源图层。请先移除曝光等引用。"),
	entry!("timeline.slot_hint", "Bind artwork in Rigging to expose a drawing.", "在绑定工作区关联图层后即可选择曝光的画稿。"),
	entry!("timeline.empty_no_clip", "No animation clip in this document.", "当前文档暂无动画片段。"),
	entry!("timeline.play", "Play", "播放"),
	entry!("timeline.pause", "Pause", "暂停"),
	entry!("timeline.restart_tooltip", "Restart Animation (Tick 0)", "重播动画（Tick 0）"),
	entry!("timeline.prev_frame_tooltip", "Previous Frame", "上一帧"),
	entry!("timeline.next_frame_tooltip", "Next Frame", "下一帧"),
	entry!("action.export_g2da", "Export G2DA…", "导出 G2DA…"),
	entry!(
		"timeline.export_g2da_tooltip",
		"Export the current document and all its clips as a G2DA v1 animation",
		"将当前文档及其全部动画片段导出为 G2DA v1 资产"
	),
	entry!("timeline.export_sequence", "Export Sequence…", "导出序列…"),
	entry!(
		"timeline.export_sequence_tooltip",
		"Export an offline PNG or SVG frame sequence for the active clip",
		"为当前动画片段导出离线 PNG 或 SVG 帧序列"
	),
	entry!("timeline.seq_dialog_title", "Export Image Sequence", "导出图像序列"),
	entry!("timeline.seq_format", "Format", "导出格式"),
	entry!("timeline.seq_format_png", "PNG Sequence", "PNG 序列"),
	entry!("timeline.seq_format_svg", "SVG Sequence", "SVG 序列"),
	entry!("timeline.seq_frame_range", "Frame Range", "帧范围"),
	entry!("timeline.seq_scale", "Scale", "分辨率缩放"),
	entry!("timeline.seq_dimensions", "Size", "输出尺寸"),
	entry!("timeline.seq_transparent", "Transparent background", "透明背景"),
	entry!("timeline.seq_cancel", "Cancel", "取消"),
	entry!("timeline.seq_choose_folder", "Choose Folder & Export…", "选择目录并导出…"),
	entry!("timeline.seq_invalid_range", "Start frame must be <= end frame.", "起始帧不能大于结束帧。"),
	entry!("timeline.seq_range_exceeds", "End frame exceeds clip length.", "结束帧超出片段总帧数。"),
	entry!("timeline.seq_invalid_scale", "Scale must be between 0.1 and 16.0.", "缩放倍数必须在 0.1 至 16.0 之间。"),
	entry!("timeline.exit_symbol", "Exit Symbol", "退出元件"),
	entry!("timeline.editing_prefix", "Editing", "正在编辑"),
	entry!("timeline.more", "More", "更多"),
	entry!("timeline.scrub", "Drag to scrub. Hold Shift for individual ticks.", "拖动播放头，按住 Shift 精确到单个 tick。"),
	entry!("timeline.tracks", "Tracks", "轨道"),
	entry!("timeline.markers", "Markers", "标记"),
	entry!("timeline.slot", "Slot", "插槽"),
	entry!("timeline.redraw", "Redraw", "重画"),
	entry!(
		"timeline.redraw_tooltip",
		"Split and replace only the current frame's exposure (single undo step)",
		"拆分并仅替换当前帧曝光（单步可撤销）"
	),
	entry!("timeline.span", "Span F", "跨度 F"),
	entry!("timeline.set_exposure", "Set Exposure", "设置曝光"),
	entry!("timeline.clear_span", "Clear Span", "清除跨度"),
	entry!(
		"timeline.clear_span_tooltip",
		"Remove the explicit exposure span at the playhead",
		"移除播放头处的显式曝光跨度"
	),
	entry!("timeline.undo_tooltip", "Undo last timeline or drawing edit", "撤销上一次时间轴或绘制操作"),
	entry!("timeline.inactive", "inactive", "未激活"),
	entry!("timeline.hidden", "hidden", "隐藏"),
	entry!("timeline.parent_label", "Parent", "父级"),
	entry!("timeline.local_label", "Local", "局部"),
	entry!("timeline.curves", "Curves", "曲线"),
	entry!("timeline.curves_section", "Curves", "曲线通道"),
	entry!("timeline.curve_hold", "Hold", "阶梯"),
	entry!("timeline.curve_linear", "Linear", "线性"),
	entry!("timeline.curve_cubic_bezier", "Cubic Bezier", "贝塞尔"),
	entry!("timeline.curve_bezier_short", "Bezier", "贝塞尔"),
	entry!("timeline.curve_ease", "Ease", "缓动"),
	entry!("timeline.curve_ease_in_out", "Ease In-Out", "缓入缓出"),
	entry!("timeline.curve_add_key", "+ Key", "+ 关键帧"),
	entry!("timeline.curve_del_key", "- Key", "- 关键帧"),
	entry!(
		"timeline.curve_add_key_tooltip",
		"Insert a keyframe at the current playhead tick",
		"在当前播放头刻度插入关键帧"
	),
	entry!(
		"timeline.curve_del_key_tooltip",
		"Delete the selected keyframe",
		"删除当前选中的关键帧"
	),
	entry!("timeline.curve_keys", "keys", "关键帧"),
	entry!("timeline.redo", "Redo", "重做"),
	entry!("timeline.redo_tooltip", "Redo last undone timeline edit", "重做上一次撤销的时间轴操作"),
	// Symbols panel
	entry!("symbols.empty_no_doc", "Open a document to browse symbols.", "请打开文档以浏览元件库。"),
	entry!("symbols.convert", "Convert to Symbol", "转为共享元件"),
	entry!("symbols.select_art", "Select unlocked layers in the same group while paused.", "暂停播放后，选择同组内未锁定的图层。"),
	entry!("symbols.place", "Place Instance", "放置实例"),
	entry!("symbols.place_inside", "Place in Selected Group", "放入选中组"),
	entry!("symbols.duplicate", "Duplicate Instance", "复制实例"),
	entry!("symbols.waiting", "Waiting for symbol library state...", "正在等待元件库状态…"),
	entry!("symbols.empty_no_defs", "No symbol definitions in this document.", "当前文档暂无元件定义。"),
	entry!("symbols.definitions", "Definitions", "元件定义"),
	entry!("symbols.double_click_hint", "double-click to edit", "双击进入编辑"),
	entry!("symbols.instances", "Instances", "实例"),
	entry!("symbols.edit_shared", "Edit shared definition · Affects {count} instances", "编辑共享定义 · 影响 {count} 个实例"),
	entry!("symbols.parent", "Return to parent", "返回父级"),
	entry!("symbols.restore", "Restore inheritance", "恢复实例继承"),
	entry!("symbols.only_instance", "Edit this instance only", "仅编辑当前实例覆盖"),
	entry!("symbols.apply", "Apply override", "应用覆盖"),
	entry!("symbols.locate", "Locate in timeline", "在时间轴中定位"),
	entry!("timeline.split", "Split exposure", "拆分曝光"),
	entry!("timeline.extend", "Extend by one frame", "延展一帧"),
	entry!("timeline.expand", "Expand child tracks", "展开子轨道"),
	entry!("timeline.collapse", "Collapse child tracks", "收起子轨道"),
	entry!("timeline.open_curve", "Show curve", "打开曲线视图"),
	entry!("timeline.close_curve", "Collapse curve", "收起曲线视图"),
	entry!("timeline.insert", "Insert keyframe", "新增关键帧"),
	entry!("timeline.delete", "Delete keyframe", "删除关键帧"),
	entry!("symbols.back_to_scene", "Back to Scene", "返回场景"),
	entry!("symbols.shared", "shared", "共享"),
	entry!("symbols.inst", "inst", "实例"),
	entry!("symbols.clips", "clips", "片段"),
	entry!("symbols.slots", "slots", "插槽"),
	entry!("symbols.symbol_fallback", "Symbol", "元件"),
	entry!("symbols.opacity", "opacity", "不透明度"),
	entry!("symbols.synced", "synced", "同步"),
	entry!("symbols.override_prefix", "Override", "覆写"),
	entry!("symbols.param", "param", "参数"),
	entry!("symbols.offset", "offset", "偏移"),
	entry!("symbols.opacity_short", "op", "不透明"),
	// Export & common dialogs
	entry!("dialog.export", "Export", "导出"),
	entry!("dialog.export_document", "Export Document", "导出文档"),
	entry!("dialog.file_name", "File Name", "文件名"),
	entry!("dialog.file_type", "File Type", "文件类型"),
	entry!("dialog.scale_factor", "Scale Factor", "缩放比例"),
	entry!("dialog.bounds", "Bounds", "导出范围"),
	entry!("dialog.all_artwork", "All Artwork", "全部画稿"),
	entry!("dialog.selection", "Selection", "选中内容"),
	entry!("dialog.artboards", "Artboards", "画板"),
	entry!("dialog.transparent_background", "Transparent Background", "透明背景"),
	entry!("dialog.preferences", "Preferences", "偏好设置"),
	entry!("dialog.interface_scale", "Interface Scale", "界面缩放"),
	entry!("dialog.reset_defaults", "Reset to Defaults", "恢复默认"),
	entry!("dialog.cancel", "Cancel", "取消"),
	entry!("dialog.ok", "OK", "确定"),
	entry!("dialog.dont_save", "Don't Save", "不保存"),
	entry!("dialog.apply", "Apply", "应用"),
	entry!("dialog.confirm", "Confirm", "确认"),
	entry!("dialog.demo_artwork", "Demo Artwork", "示例作品"),
	entry!("dialog.about_graphite", "About Graphite", "关于 Graphite"),
	// Intentionally untranslated contract entry to verify English fallback behavior.
	entry!("contract.english_fallback_probe", "English Fallback Probe"),
	// AI workbench
	entry!("ai.panel_title", "AI Workbench", "AI 协作面板"),
	entry!("ai.toggle_label", "AI", "AI 协作"),
	entry!("ai.toggle_tooltip", "Toggle AI collaboration panel", "展开或收起 AI 协作面板"),
	entry!("ai.collapse", "Collapse", "收起"),
	entry!("ai.status.section", "Connection & Guard", "连接与事务护栏"),
	entry!("ai.status.offline", "IPC Offline", "IPC 未启用"),
	entry!("ai.status.listening", "IPC Listening", "等待 MCP 连接"),
	entry!("ai.status.connected", "MCP Connected", "MCP 已连接"),
	entry!("ai.status.ready", "Ready", "就绪"),
	entry!("ai.status.busy", "Editor Busy", "编辑中 (Busy)"),
	entry!("ai.status.revision", "Revision", "文档版本"),
	entry!("ai.status.no_document", "No active document", "当前无活动文档"),
	entry!("ai.guard.applied", "Applied", "已写入"),
	entry!("ai.guard.replayed", "Replayed", "幂等重放"),
	entry!("ai.guard.busy", "Busy", "忙态拒绝"),
	entry!("ai.guard.stale", "StaleDocument", "版本过期"),
	entry!("ai.guard.rejected", "Rejected", "已拒绝"),
	entry!("ai.guard.error", "Error", "失败"),
	entry!("ai.candidates.section", "Inbetween Candidates", "补间候选预览"),
	entry!("ai.candidates.empty", "No pending inbetween candidates. Run propose_inbetween from MCP to preview here.", "暂无补间候选。通过 MCP 调用 propose_inbetween 后将在此显示预览卡片。"),
	entry!("ai.candidates.pending", "Pending", "待确认"),
	entry!("ai.candidates.accepted", "Accepted", "已接受"),
	entry!("ai.candidates.rejected", "Rejected", "已拒绝"),
	entry!("ai.candidates.stale", "Stale", "版本过期"),
	entry!("ai.candidates.accept", "Accept", "接受"),
	entry!("ai.candidates.reject", "Reject", "拒绝"),
	entry!("ai.candidates.clip_slot", "Clip / Slot", "片段 / 插槽"),
	entry!("ai.candidates.interval", "Interval", "区间"),
	entry!("ai.candidates.attachments", "Start / Orig / Cand / End", "起 / 原 / 候 / 终"),
	entry!("ai.candidates.preview_strip", "Start · Original · Candidate · End", "起帧 · 原帧 · 候选 · 终帧"),
	entry!("ai.scope.section", "AI Modification Scope", "AI 修改范围"),
	entry!("ai.scope.empty", "No AI modifications recorded yet.", "尚无 AI 修改记录。"),
	entry!("ai.scope.layers", "Layers", "图层"),
	entry!("ai.scope.definitions", "Symbols", "元件"),
	entry!("ai.scope.instances", "Instances", "实例"),
	entry!("ai.scope.frames", "Interval", "帧区间"),
	entry!("ai.history.section", "History & Activity", "历史定位与协作日志"),
	entry!("ai.history.undo", "Undo", "撤销"),
	entry!("ai.history.redo", "Redo", "重做"),
	entry!("ai.history.open", "History", "打开历史"),
	entry!("ai.history.locate", "Locate", "定位历史"),
	entry!("ai.history.clear", "Clear", "清空日志"),
	entry!("ai.history.zero_steps", "0 history", "0 条历史"),
	entry!("ai.history.one_step", "+1 history", "+1 条历史"),
	entry!("ai.ipc.start", "Start AI Collaboration", "开启 AI 协作"),
	entry!("ai.ipc.stop", "Stop AI Collaboration", "停止 AI 协作"),
	entry!("ai.ipc.copy_config", "Copy MCP Config", "复制 MCP 配置"),
	entry!("ai.ipc.copied", "MCP config copied to clipboard", "已复制 MCP 客户端配置到剪贴板"),
	entry!("ai.svg.section", "Paste / Import SVG", "粘贴 / 导入 SVG 为分层矢量"),
	entry!("ai.svg.placeholder", "Paste <svg>...</svg> markup here…", "在此粘贴 <svg>...</svg> 代码…"),
	entry!("ai.svg.name_placeholder", "Layer group name (optional)", "图层组名称（可选）"),
	entry!("ai.svg.import", "Import as Vector Layers", "导入为分层矢量"),
	entry!("ai.svg.clear", "Clear", "清空"),
	entry!("ai.svg.candidates_section", "SVG Draft Candidates", "SVG 草案候选预览"),
	entry!("ai.svg.adopt", "Adopt to Canvas", "采纳落地"),
	entry!("ai.svg.layers_suffix", "layers", "个图层"),
	entry!("ai.svg.paths_suffix", "paths", "条路径"),
	entry!("ai.svg.open_warning", "open", "条未闭合"),
	entry!("ai.svg.skinning_ready", "Skinning Ready", "适合绑皮"),
	entry!("ai.svg.convert_symbol", "Convert to Shared Symbol", "转为共享元件"),
	entry!("ai.svg.set_exposure", "Set as Current Exposure", "设为当前曝光画稿"),
	entry!("ai.svg.quick_actions", "Quick Animation Actions", "落地后快捷动作"),
	entry!("ai.svg.need_layer_hint", "Import an SVG or select a layer first", "请先导入 SVG 或在画布中选中图层"),
	entry!("ai.svg.need_slot_hint", "Create a clip and slot in Timeline first", "请先在时间轴中创建片段与插槽"),
]);

const CONTEXT_LOCALE_ID: &str = "graphite_ui_locale";

/// Store the active UI locale in egui context temp data so leaf widgets can translate labels.
pub fn set_context_locale(ctx: &Context, locale: Locale) {
	ctx.data_mut(|data| data.insert_temp(Id::unique(CONTEXT_LOCALE_ID), locale));
}

/// Read the active UI locale from egui context temp data (defaults to [`Locale::EnUs`]).
pub fn context_locale(ctx: &Context) -> Locale {
	ctx.data(|data| data.get_temp::<Locale>(Id::unique(CONTEXT_LOCALE_ID))).unwrap_or_default()
}

/// Convenience lookup against [`DEFAULT_CATALOG`] with automatic fallback to `en-US`.
pub fn translate(locale: Locale, key: &str) -> &str {
	DEFAULT_CATALOG.translate(locale, key)
}

/// Translate a catalog key using the active locale stored in `ctx`.
pub fn tr_key<'a>(ctx: &Context, key: &'a str) -> &'a str {
	DEFAULT_CATALOG.translate(context_locale(ctx), key)
}

/// Translate an English UI label using the active locale stored in `ctx`.
/// Unknown strings (such as user-authored layer/symbol/document names) pass through unchanged.
pub fn tr_ui<'a>(ctx: &Context, english: &'a str) -> &'a str {
	DEFAULT_CATALOG.translate_english(context_locale(ctx), english)
}

/// Runtime locale state held by the desktop UI store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct I18nState {
	locale: Locale,
}

impl I18nState {
	pub const fn new(locale: Locale) -> Self {
		Self { locale }
	}

	pub const fn locale(&self) -> Locale {
		self.locale
	}

	pub fn set_locale(&mut self, locale: Locale) {
		self.locale = locale;
	}

	pub fn toggle(&mut self) -> Locale {
		self.locale = match self.locale {
			Locale::EnUs => Locale::ZhCn,
			Locale::ZhCn => Locale::EnUs,
		};
		self.locale
	}

	pub fn text<'a>(&self, key: &'a str) -> &'a str {
		DEFAULT_CATALOG.translate(self.locale, key)
	}

	pub fn ui_text<'a>(&self, english: &'a str) -> &'a str {
		DEFAULT_CATALOG.translate_english(self.locale, english)
	}

	pub fn text_in<'a>(&self, catalog: &'a impl TextCatalog, key: &'a str) -> &'a str {
		catalog.translate(self.locale, key)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn locale_codes_and_serde_round_trip() {
		assert_eq!(Locale::EnUs.code(), "en-US");
		assert_eq!(Locale::ZhCn.code(), "zh-CN");
		assert_eq!(Locale::from_code("zh_CN"), Some(Locale::ZhCn));
		assert_eq!(Locale::from_code("ZH-HANS"), Some(Locale::ZhCn));
		assert_eq!(Locale::from_code("en-us"), Some(Locale::EnUs));
		assert_eq!(Locale::from_code("fr-FR"), None);

		let encoded = serde_json::to_string(&Locale::ZhCn).unwrap();
		assert_eq!(encoded, "\"zh-CN\"");
		let decoded: Locale = serde_json::from_str(&encoded).unwrap();
		assert_eq!(decoded, Locale::ZhCn);
	}

	#[test]
	fn tool_options_layers_and_status_hints_translate_without_changing_english() {
		let zh = Locale::from_code("zh-Hans").unwrap();
		for label in [
			"Fill",
			"Stroke",
			"Shallow Select",
			"Deep Select",
			"Custom Pivot",
			"Normal",
			"Opacity",
			"Linear Dodge (Add)",
			"Select Object",
			"Extend",
			"Deepest",
			"Deepen",
			"Drag Selected",
			"Grab/Rotate/Scale",
			"Grab/Rotate/Scale Selected",
			"Loop",
			"Shared symbol sources",
			"Dark checker",
			"Dark stage",
			"Mid gray",
			"Paper white",
			"Gap Closing",
			"Draw",
			"Vector Eraser",
			"Eraser Radius",
		] {
			assert_eq!(DEFAULT_CATALOG.translate_english(Locale::EnUs, label), label);
			assert!(DEFAULT_CATALOG.translate_english(zh, label).chars().any(|c| ('一'..='龥').contains(&c)), "{label}");
		}

		for key in [
			"ai.ipc.start",
			"ai.ipc.stop",
			"ai.ipc.copy_config",
			"ai.ipc.copied",
			"ai.svg.section",
			"ai.svg.placeholder",
			"ai.svg.name_placeholder",
			"ai.svg.import",
			"ai.svg.clear",
			"ai.svg.candidates_section",
			"ai.svg.adopt",
			"ai.svg.layers_suffix",
			"ai.svg.paths_suffix",
			"ai.svg.open_warning",
			"ai.svg.skinning_ready",
			"ai.svg.convert_symbol",
			"ai.svg.set_exposure",
			"ai.svg.quick_actions",
			"ai.svg.need_layer_hint",
			"ai.svg.need_slot_hint",
		] {
			let en = translate(Locale::EnUs, key);
			let cn = translate(zh, key);
			assert_ne!(en, key, "missing en-US entry for {key}");
			assert_ne!(cn, key, "missing zh-CN entry for {key}");
			assert!(cn.chars().any(|c| ('一'..='龥').contains(&c)), "expected Chinese text for {key}, got {cn}");
		}
	}

	#[test]
	fn runtime_switching_and_english_fallback() {
		let mut i18n = I18nState::default();
		assert_eq!(i18n.locale(), Locale::EnUs);
		assert_eq!(i18n.text("panel.timeline"), "Timeline");
		assert_eq!(i18n.text("action.export_g2da"), "Export G2DA…");
		assert_eq!(i18n.text("contract.english_fallback_probe"), "English Fallback Probe");

		i18n.set_locale(Locale::ZhCn);
		assert_eq!(i18n.text("panel.timeline"), "时间轴");
		assert_eq!(i18n.text("action.export_g2da"), "导出 G2DA…");
		// Entry missing zh-CN automatically falls back to en-US.
		assert_eq!(i18n.text("contract.english_fallback_probe"), "English Fallback Probe");
		// Unknown key falls back to the key string itself.
		assert_eq!(i18n.text("missing.key"), "missing.key");
		// English UI lookup translates known UI labels and leaves user names untouched.
		assert_eq!(i18n.ui_text("File"), "文件");
		assert_eq!(i18n.ui_text("Export…"), "导出…");
		assert_eq!(i18n.ui_text("Select Tool"), "选择工具");
		assert_eq!(i18n.ui_text("主角_剑"), "主角_剑");

		assert_eq!(i18n.toggle(), Locale::EnUs);
		assert_eq!(i18n.text("panel.timeline"), "Timeline");
		assert_eq!(i18n.ui_text("File"), "File");
	}
}
