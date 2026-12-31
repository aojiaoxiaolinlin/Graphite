use crate::theme::data_colors;
use crate::utility_functions::rasterization::rasterize;
use egui::Color32;
use egui::ecolor::HexColor;
use graphite_editor::messages::portfolio::document::node_graph::utility_types::FrontendGraphDataType;
use resvg::tiny_skia::Pixmap;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Write;

macro_rules! svg {
	($view_box:literal, $($body:literal),+) => {
		concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox=""#, $view_box, r#"">"#, $($body,)+ "</svg>").as_bytes()
	};
}
pub(crate) use svg;

pub(crate) static ICON_DRAG_GRIP: &[u8] = svg!(
	"0 0 8 24",
	r##"<g fill="#eee">"##,
	r#"<circle cx="0.5" cy="1.5" r="0.5" /><circle cx="3.5" cy="1.5" r="0.5" />"#,
	r#"<circle cx="0.5" cy="4.5" r="0.5" /><circle cx="3.5" cy="4.5" r="0.5" />"#,
	r#"<circle cx="0.5" cy="7.5" r="0.5" /><circle cx="3.5" cy="7.5" r="0.5" />"#,
	"</g>"
);
pub(crate) static ICON_DRAG_GRIP_HOVER: &[u8] = svg!(
	"0 0 8 24",
	r##"<g fill="#fff">"##,
	r#"<circle cx="0.5" cy="1.5" r="0.5" /><circle cx="3.5" cy="1.5" r="0.5" />"#,
	r#"<circle cx="0.5" cy="4.5" r="0.5" /><circle cx="3.5" cy="4.5" r="0.5" />"#,
	r#"<circle cx="0.5" cy="7.5" r="0.5" /><circle cx="3.5" cy="7.5" r="0.5" />"#,
	"</g>"
);
pub(crate) static ICON_EXPAND_COLLAPSE_ARROW: &[u8] = svg!("0 0 8 8", r##"<polygon fill="#eee" points="3,0 1,0 5,4 1,8 3,8 7,4" />"##);
pub(crate) static ICON_EXPAND_COLLAPSE_ARROW_HOVER: &[u8] = svg!("0 0 8 8", r##"<polygon fill="#fff" points="3,0 1,0 5,4 1,8 3,8 7,4" />"##);
pub(crate) static ICON_EXPAND_COLLAPSE_ARROW_DISABLED: &[u8] = svg!("0 0 8 8", r##"<polygon fill="#888" points="3,0 1,0 5,4 1,8 3,8 7,4" />"##);

/// Optical 16 pt grid. Only the mask is cached, so state changes never rasterize a second copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkbenchIcon {
	Start,
	Previous,
	Play,
	Pause,
	Next,
	Keyframe,
	Onion,
	Symbol,
	Rig,
	Override,
}

impl WorkbenchIcon {
	fn svg(self) -> &'static [u8] {
		match self {
			Self::Start => svg!("0 0 16 16", r#"<path d="M2 2h2v12H2zM13 2v12L5 8z"/>"#),
			Self::Previous => svg!("0 0 16 16", r#"<path d="M10 2l1.5 1.5L7 8l4.5 4.5L10 14 4 8z"/>"#),
			Self::Play => svg!("0 0 16 16", r#"<path d="M3 2.5Q3 1 4.5 1.8L14 7.3Q15 8 14 8.7L4.5 14.2Q3 15 3 13.5Z"/>"#),
			Self::Pause => svg!("0 0 16 16", r#"<path d="M3 2h3v12H3zM10 2h3v12h-3z"/>"#),
			Self::Next => svg!("0 0 16 16", r#"<path d="M6 2L4.5 3.5 9 8l-4.5 4.5L6 14l6-6z"/>"#),
			Self::Keyframe => svg!("0 0 16 16", r#"<path fill-rule="evenodd" d="M8 1l6 7-6 7-6-7zM8 4L4.5 8 8 12l3.5-4z"/>"#),
			Self::Onion => svg!(
				"0 0 16 16",
				r#"<g stroke="white" stroke-width="1.5" fill="none"><circle cx="10" cy="8" r="5"/><path d="M7 3a5.1 5.1 0 1 0 0 10"/></g>"#
			),
			Self::Symbol => svg!(
				"0 0 16 16",
				r#"<path d="M8 0l3.5 3.5L8 7 4.5 3.5zM3.5 4.5L7 8l-3.5 3.5L0 8zM12.5 4.5L16 8l-3.5 3.5L9 8zM8 9l3.5 3.5L8 16l-3.5-3.5z"/>"#
			),
			Self::Rig => svg!(
				"0 0 16 16",
				r#"<path fill-rule="evenodd" d="M6 14a3 3 0 1 1-4-4l9-8a2 2 0 1 1 3 3zM4 10.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3"/>"#
			),
			Self::Override => svg!("0 0 16 16", r#"<path d="M2 11l8-8 3 3-8 8-4 1zM11 2l1-1q1-1 2 0l1 1q1 1 0 2l-1 1zM8 13h7v2H8z"/>"#),
		}
	}

	pub(crate) fn paint(self, ui: &egui::Ui, center: egui::Pos2, tint: Color32) {
		let scale = ui.ctx().pixels_per_point();
		let pixels = (crate::theme::tokens::ICON_SIZE * scale).round().max(1.) as u32;
		let size = egui::Vec2::splat(pixels as f32 / scale);
		let origin = ((center - size * 0.5).to_vec2() * scale).round() / scale;
		let rect = egui::Rect::from_min_size(origin.to_pos2(), size);
		let icons = ui.ctx().plugin_or_default::<UiIcons>();
		let texture = icons.lock().texture(ui.ctx(), self.svg(), pixels, pixels, IconFill::Tintable);
		if let Some(id) = texture {
			ui.painter().image(id, rect, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)), tint);
		}
	}
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum IconFill {
	Tintable,
	Classes(Color32),
	Dim { fill: Color32, dim: Color32 },
	Own,
}

impl IconFill {
	fn stylesheet(self, svg: &[u8]) -> Option<String> {
		match self {
			Self::Tintable => Some("svg { fill: #ffffff; }".to_string()),
			Self::Classes(color) => {
				let mut stylesheet = format!("svg {{ fill: {}; }}", HexColor::Hex6(color));
				let svg = String::from_utf8_lossy(svg);
				for (class, _) in svg.split("class=\"").skip(1).filter_map(|rest| rest.split_once('"')) {
					if let Some(color) = class_color(class) {
						write!(stylesheet, "\n.{class} {{ fill: {}; }}", HexColor::Hex6(color)).unwrap();
					}
				}
				Some(stylesheet)
			}
			Self::Dim { fill, dim } => Some(format!("svg {{ fill: {}; }}\n.dim {{ fill: {}; }}", HexColor::Hex6(fill), HexColor::Hex6(dim))),
			Self::Own => None,
		}
	}
}

fn class_color(class: &str) -> Option<Color32> {
	let token = class.strip_prefix("color-")?;
	let Some(mix) = token.strip_prefix("mix-") else { return token_color(token) };
	let (pair, percent) = mix.rsplit_once('-')?;
	let percent = percent.parse::<f32>().ok()? / 100.;
	let (first, second) = pair.match_indices('-').find_map(|(index, _)| Some((token_color(&pair[..index])?, token_color(&pair[index + 1..])?)))?;
	let mix = |first: u8, second: u8| (f32::from(first) * (1. - percent) + f32::from(second) * percent).round() as u8;
	Some(Color32::from_rgb(mix(first.r(), second.r()), mix(first.g(), second.g()), mix(first.b(), second.b())))
}

fn token_color(token: &str) -> Option<Color32> {
	if let Some((digit, _)) = token.split_once('-').filter(|(digit, _)| digit.len() == 1) {
		return Some(Color32::from_gray(u8::from_str_radix(digit, 16).ok()? * 0x11));
	}
	let (name, dim) = token.strip_suffix("-dim").map_or((token, false), |name| (name, true));
	let data_type = match name {
		"general" => FrontendGraphDataType::General,
		"number" => FrontendGraphDataType::Number,
		"artboard" => FrontendGraphDataType::Artboard,
		"graphic" => FrontendGraphDataType::Graphic,
		"vector" => FrontendGraphDataType::Vector,
		"sampler" => FrontendGraphDataType::Sampler,
		"typography" => FrontendGraphDataType::Typography,
		"invalid" => FrontendGraphDataType::Invalid,
		_ => return None,
	};
	let (color, color_dim) = data_colors(data_type);
	Some(if dim { color_dim } else { color })
}

#[derive(Clone, Copy)]
pub(crate) struct IconData {
	pub svg: &'static [u8],
	pub size: u32,
	pub fully_classed: bool,
	pub own_fill: bool,
}

pub(crate) fn icon(name: &str) -> Option<IconData> {
	let icon = graph_ui_icons::icon(name)?;
	Some(IconData {
		svg: icon.svg.as_bytes(),
		size: icon.size.unwrap_or(0),
		fully_classed: fully_classed(icon.svg),
		own_fill: icon.svg.contains("fill=\"#"),
	})
}

fn fully_classed(svg: &str) -> bool {
	svg.split('<').filter(|tag| tag.starts_with(char::is_alphabetic)).skip(1).all(|shape| shape.contains("class=\"color-"))
}

fn address(svg: &'static [u8]) -> (usize, usize) {
	(svg.as_ptr() as usize, svg.len())
}

#[derive(Default)]
struct SvgTrees(HashMap<((usize, usize), IconFill), usvg::Tree>);

impl SvgTrees {
	fn pixmap(&mut self, svg: &'static [u8], width: u32, height: u32, fill: IconFill) -> Option<Pixmap> {
		let tree = match self.0.entry((address(svg), fill)) {
			Entry::Occupied(entry) => entry.into_mut(),
			Entry::Vacant(entry) => {
				let options = usvg::Options {
					style_sheet: fill.stylesheet(svg),
					..Default::default()
				};
				entry.insert(
					usvg::Tree::from_data(svg, &options, &usvg::Resolvers::default())
						.inspect_err(|error| tracing::error!("Failed to parse an icon: {error}"))
						.ok()?,
				)
			}
		};
		rasterize(tree, width, height)
	}
}

#[derive(Default)]
pub(crate) struct UiIcons {
	trees: SvgTrees,
	textures: HashMap<((usize, usize), u32, u32, IconFill), egui::TextureHandle>,
	pixels_per_point: f32,
}

impl egui::Plugin for UiIcons {
	fn debug_name(&self) -> &'static str {
		"icons"
	}
}

impl UiIcons {
	pub(crate) fn texture(&mut self, ctx: &egui::Context, svg: &'static [u8], width: u32, height: u32, fill: IconFill) -> Option<egui::TextureId> {
		if ctx.pixels_per_point() != self.pixels_per_point {
			self.pixels_per_point = ctx.pixels_per_point();
			self.textures.clear();
		}
		let key = (address(svg), width, height, fill);
		if let Some(texture) = self.textures.get(&key) {
			return Some(texture.id());
		}

		let pixmap = self.trees.pixmap(svg, width, height, fill)?;
		let image = egui::ColorImage::from_rgba_premultiplied([width as usize, height as usize], pixmap.data());
		let texture = ctx.load_texture("icon", image, egui::TextureOptions::LINEAR);
		let id = texture.id();
		self.textures.insert(key, texture);
		Some(id)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn workbench_masks_render_at_physical_resolution_with_clear_silhouettes() {
		use WorkbenchIcon::*;
		let mut trees = SvgTrees::default();
		for icon in [Start, Previous, Play, Pause, Next, Keyframe, Onion, Symbol, Rig, Override] {
			for side in [16, 20, 24, 32] {
				let mask = trees.pixmap(icon.svg(), side, side, IconFill::Tintable).unwrap();
				let pixels = mask.pixels();
				assert!(pixels.iter().any(|p| p.alpha() == 255), "empty mask {icon:?} at {side}");
				assert!(pixels.iter().any(|p| p.alpha() == 0));
				assert!(pixels.iter().all(|p| p.red() == p.alpha() && p.green() == p.alpha() && p.blue() == p.alpha()));
			}
		}
		assert_eq!(trees.0.len(), 10);
	}

	#[test]
	fn the_textures_are_dropped_when_the_ui_scale_changes() {
		let ctx = egui::Context::default();
		let texture = |pixels_per_point: f32| {
			let mut input = egui::RawInput::default();
			input.viewports.insert(
				egui::ViewportId::ROOT,
				egui::ViewportInfo {
					native_pixels_per_point: Some(pixels_per_point),
					..Default::default()
				},
			);
			let mut texture = None;
			ctx.run_ui(input, |ui| {
				texture = ui.ctx().plugin_or_default::<UiIcons>().lock().texture(ui.ctx(), ICON_DRAG_GRIP, 8, 24, IconFill::Own)
			})
			.textures_delta
			.clear();
			texture
		};
		let (first, again, scaled) = (texture(1.), texture(1.), texture(2.));
		assert_eq!(first, again);
		assert_ne!(first, scaled);
		assert_eq!(ctx.plugin_or_default::<UiIcons>().lock().textures.len(), 1);
	}

	#[test]
	fn a_color_class_takes_its_palette_color() {
		assert_eq!(class_color("color-7-middlegray"), Some(Color32::from_gray(0x77)));
		assert_eq!(class_color("color-graphic-dim"), Some(Color32::from_rgb(0x9a, 0x7b, 0x43)));
	}

	#[test]
	fn a_mix_class_takes_its_two_colors_mixed_by_its_percentage() {
		assert_eq!(class_color("color-mix-sampler-dim-8-uppergray-35"), Some(Color32::from_rgb(0x76, 0x5e, 0x94)));
		assert_eq!(class_color("color-mix-general-general-dim-60"), Some(Color32::from_gray(0xa6)));
	}

	#[test]
	fn an_icon_is_fully_classed_when_every_shape_has_a_color_class() {
		assert!(fully_classed(r#"<svg><path class="color-raster" /><path class="color-raster-dim" /></svg>"#));
		assert!(!fully_classed(r#"<svg><path class="color-vector" /><path /></svg>"#));
	}

	#[test]
	fn the_node_category_icons_fade_when_disabled_like_node_icons() {
		let categories = ["Color", "Compositing", "Gradient", "Image", "List", "Numeric", "Raster", "Text", "Transform", "Value", "Vector"];
		for name in categories.iter().flat_map(|category| [format!("NodeCategory{category}"), format!("NodeCategory{category}24px")]) {
			assert!(icon(&name).is_some_and(|icon| icon.fully_classed && !icon.own_fill), "{name}");
		}
	}
}
