use crate::Result;
use crate::procedural_bake::diagnostics::{BakeDiagnostic, BakeStrategy, DiagnosticCode, DiagnosticReport, DiagnosticSeverity};
use animation_asset::{Attachment, Contour, FillRule, Path, Segment, Stroke, Winding};
use animation_player::{DAffine2, DVec2};
use graph_craft::application_io::{PlatformApplicationIo, PlatformEditorApi};
use graph_craft::document::NodeId;
use graph_executor::{GraphExecutor, LegacyGraphExecutor, Wrapping};
use graphene_cli::{OpenedDocument, TokioSpawner, compile_into};
use graphene_std::application_io::RenderConfig;
use graphene_std::blending::BlendMode;
use graphene_std::color::SRGBA8;
use graphene_std::list::{ATTR_APPEARANCE, Item, List, NodeIdPath};
use graphene_std::runtime::AsyncRuntime;
use graphene_std::vector::{GradientSettings, curve_type_at, paths_from_item_attributes};
use graphene_std::vector_types::vector::contours;
use graphene_std::{ATTR_BLEND_MODE, ATTR_EDITOR_LAYER_PATH, ATTR_LOCATION, ATTR_OPACITY, ATTR_OPACITY_FILL, ATTR_TRANSFORM, Appearance, Artboard, Graphic, Poll, Vector};
use kurbo::ParamCurveArea;
use std::collections::HashMap;
use std::sync::Arc;

/// Layer IDs can repeat on wrappers and on every item of a procedural list. Only distinct document layers make a name ambiguous.
#[derive(Default)]
pub struct Artwork {
	layers: HashMap<String, Vec<Vec<NodeId>>>,
	names: HashMap<Vec<NodeId>, String>,
	vectors: Vec<(Placement, Item<Vector>)>,
}

#[derive(Clone)]
struct Placement {
	ancestors: Vec<Vec<NodeId>>,
	transform: DAffine2,
	opacity: f64,
	blends: Vec<Vec<NodeId>>,
}

fn opacity<T>(item: &Item<T>) -> f64 {
	item.attribute_cloned_or::<f64>(ATTR_OPACITY, 1.) * item.attribute_cloned_or::<f64>(ATTR_OPACITY_FILL, 1.)
}

impl Placement {
	fn child<T>(&self, item: &Item<T>) -> Self {
		let mut placement = self.clone();
		if let Some(path) = item.attribute::<NodeIdPath>(ATTR_EDITOR_LAYER_PATH) {
			placement.ancestors.push(path.0.iter_element_values().copied().collect());
		}
		placement.transform *= item.attribute_cloned_or_default::<DAffine2>(ATTR_TRANSFORM);
		placement.opacity *= opacity(item);
		if item.attribute_cloned_or_default::<BlendMode>(ATTR_BLEND_MODE) != BlendMode::Normal {
			placement.blends.push(placement.ancestors.last().cloned().unwrap_or_default());
		}
		placement
	}
}

impl Artwork {
	pub async fn evaluate(doc: OpenedDocument) -> Result<Self> {
		let mut art = Self {
			names: doc.names.ok_or("missing document names")?,
			..Default::default()
		};
		for layer in &doc.layers {
			if let Some(name) = art.names.get(layer) {
				art.layers.entry(name.clone()).or_default().push(layer.clone());
			}
		}
		// Keep the raw output: raster and SVG export both discard editor:layer_path tags.
		// Vector artwork extraction evaluates pure CPU vector nodes and never renders on GPU;
		// avoid spinning up a fresh wgpu device per preview/export snapshot.
		let mut application_io = PlatformApplicationIo::default();
		if let Some(gdd) = doc.gdd.as_ref() {
			application_io.inject_resource_proxy(Box::new(gdd.resource_proxy()));
		}
		let api = Arc::new(PlatformEditorApi {
			application_io: Some(Arc::new(application_io)),
		});
		let runtime = AsyncRuntime::new(Arc::new(TokioSpawner::default()));
		let mut executor = LegacyGraphExecutor::default();
		let graph = executor.register_graph(Wrapping::Raw);
		compile_into(&mut executor, &graph, doc.network, &doc.layers, doc.gdd.as_ref(), api, runtime.handle())?;
		runtime.update_sources(&executor.sources());
		let output = executor.output(&graph).ok_or("uncompiled document")?.node();
		let context = RenderConfig::default().into_context_with_generations(runtime.snapshot());
		let value = match executor.tree().evaluate(output, &context).map_err(|e| format!("{e:?}"))? {
			Poll::Final(value) => value,
			Poll::Error(error) => return Err(error.to_string().into()),
			Poll::Fallback(error) => return Err(error.1.to_string().into()),
			_ => return Err("document evaluation incomplete, expected static vector layers".into()),
		};
		let root = Placement {
			ancestors: Vec::new(),
			transform: DAffine2::IDENTITY,
			opacity: 1.,
			blends: Vec::new(),
		};
		if let Some(graphics) = value.downcast_ref::<List<Graphic>>() {
			art.collect(&root, Graphic::GraphicList(graphics.clone()));
		} else if let Some(boards) = value.downcast_ref::<List<Artboard>>() {
			for board in boards.clone() {
				let mut placement = root.child(&board);
				placement.transform *= DAffine2::from_translation(board.attribute_cloned_or_default(ATTR_LOCATION));
				art.collect(&placement, Graphic::GraphicList(board.into_element().into_graphic_list()));
			}
		} else if let Some(vectors) = value.downcast_ref::<List<Vector>>() {
			art.collect(&root, Graphic::VectorList(vectors.clone()));
		} else {
			return Err("expected a graphic, vector or artboard list".into());
		}
		Ok(art)
	}

	// Follow the renderer's back-to-front list order, including list rows produced by repeat and boolean nodes.
	fn collect(&mut self, parent: &Placement, graphic: Graphic) {
		match graphic {
			Graphic::GraphicList(items) => {
				for item in items {
					self.collect(&parent.child(&item), item.into_element());
				}
			}
			Graphic::Graphic(item) => self.collect(&parent.child(&item), item.into_element()),
			Graphic::VectorList(items) => {
				for item in items {
					self.vectors.push((parent.child(&item), item));
				}
			}
			Graphic::Vector(item) => self.vectors.push((parent.child(&item), *item)),
			_ => (),
		}
	}

	pub fn extract(&self, name: &str, origin: [f64; 2], attachment: &mut Attachment) -> Result<()> {
		self.extract_with_diagnostics(name, origin, attachment, None)
	}

	pub fn extract_with_diagnostics(&self, name: &str, origin: [f64; 2], attachment: &mut Attachment, mut diagnostics: Option<&mut DiagnosticReport>) -> Result<()> {
		let paths = self.layers.get(name).ok_or_else(|| format!("unknown layer '{name}'"))?;
		let [path] = paths.as_slice() else {
			return Err(format!("ambiguous layer '{name}': {paths:?}").into());
		};
		self.extract_path(path, None, origin, attachment, diagnostics.as_deref_mut())
	}

	pub fn extract_id(&self, source: u64, layer: u64, attachment: &mut Attachment) -> Result<()> {
		self.extract_id_with_diagnostics(source, layer, attachment, None)
	}

	pub fn extract_id_with_diagnostics(&self, source: u64, layer: u64, attachment: &mut Attachment, diagnostics: Option<&mut DiagnosticReport>) -> Result<()> {
		self.extract_path(&[NodeId(layer)], Some(NodeId(source)), [0.; 2], attachment, diagnostics)
	}

	fn label(&self, path: &[NodeId]) -> String {
		let name = self.names.get(path).map_or("unnamed", String::as_str);
		format!("layer '{name}' {path:?}")
	}

	fn extract_path(&self, path: &[NodeId], source: Option<NodeId>, origin: [f64; 2], attachment: &mut Attachment, mut diagnostics: Option<&mut DiagnosticReport>) -> Result<()> {
		let mut matched = false;
		for (placement, vector) in &self.vectors {
			if !placement.ancestors.iter().any(|p| p == path) || source.is_some_and(|id| !placement.ancestors.iter().any(|p| p == &[id])) {
				continue;
			}
			matched = true;
			// Inner path nodes also stamp IDs on vectors. Walk back to the layer
			// carrying the display name, even when exporting an entire group.
			let layer = placement.ancestors.iter().rev().find(|p| self.names.contains_key(*p));
			let target_path = layer.map_or(path, Vec::as_slice);
			let label = self.label(target_path);
			for blend in &placement.blends {
				let affected_path = if self.names.contains_key(blend) { blend.as_slice() } else { target_path };
				let affected = self.label(affected_path);
				eprintln!("G2DA v1: {affected}: flattening blend mode to normal");
				if let Some(report) = diagnostics.as_deref_mut() {
					report.push(BakeDiagnostic {
						code: DiagnosticCode::UnsupportedBlendMode,
						severity: DiagnosticSeverity::Warning,
						layer_id: affected_path.last().map(|id| id.0),
						layer_name: self.names.get(affected_path).cloned(),
						node_id: affected_path.last().map(|id| id.0),
						node_reference: None,
						affected_parameters: vec!["blendMode".into()],
						message: format!("G2DA v1: {affected}: flattening non-normal blend mode to normal."),
						suggested_strategies: vec![
							BakeStrategy::FlattenStyleApproximation {
								fallback: "BlendMode::Normal".into(),
								reason: "按 G2DA v1 语义降级为普通混合叠加".into(),
							},
							BakeStrategy::BakeToTextureAtlas {
								reason: "若需完整保留非普通混合效果，离线烘焙为纹理图集/序列帧".into(),
							},
						],
					});
				}
			}
			let target_layer_id = target_path.last().map(|id| id.0);
			let target_layer_name = self.names.get(target_path).cloned();
			append(
				attachment,
				vector,
				placement,
				DVec2::from(origin),
				&label,
				target_layer_id,
				target_layer_name.as_deref(),
				diagnostics.as_deref_mut(),
			)
			.map_err(|e| format!("{label}: {e}"))?;
		}
		if !matched {
			return Err(format!("{} has no evaluated vector items", self.label(path)).into());
		}
		if attachment.paths.is_empty() {
			eprintln!("{} evaluated to empty geometry, exporting a blank attachment", self.label(path));
		}
		Ok(())
	}
}

fn record_gradient_diagnostic(diagnostics: Option<&mut DiagnosticReport>, layer_id: Option<u64>, layer_name: Option<&str>, param: &str, label: &str) {
	if let Some(report) = diagnostics {
		report.push(BakeDiagnostic {
			code: DiagnosticCode::GradientApproximation,
			severity: DiagnosticSeverity::Warning,
			layer_id,
			layer_name: layer_name.map(str::to_owned),
			node_id: layer_id,
			node_reference: None,
			affected_parameters: vec![param.into()],
			message: format!("G2DA v1: {label}: approximating gradient {param} with its midpoint color."),
			suggested_strategies: vec![
				BakeStrategy::FlattenStyleApproximation {
					fallback: "midpoint solid RGBA8 color".into(),
					reason: "按 G2DA v1 语义取渐变中点纯色".into(),
				},
				BakeStrategy::BakeToTextureAtlas {
					reason: "若需保留完整渐变色带，离线烘焙为纹理图集或拆分为多层纯色共享轮廓".into(),
				},
			],
		});
	}
}

fn paint(graphic: &Graphic, alpha: f64, label: &str, layer_id: Option<u64>, layer_name: Option<&str>, param: &str, diagnostics: Option<&mut DiagnosticReport>) -> Result<[u8; 4]> {
	let (color, opacity) = match graphic {
		Graphic::Color(item) => (*item.element(), opacity(item)),
		Graphic::ColorList(list) if list.len() == 1 => (*list.element(0).unwrap(), list.attribute_cloned_or(ATTR_OPACITY, 0, 1.)),
		Graphic::Graphic(item) => return paint(item.element(), alpha * opacity(item), label, layer_id, layer_name, param, diagnostics),
		Graphic::Gradient(item) => {
			eprintln!("G2DA v1: {label}: using the midpoint color of a gradient");
			record_gradient_diagnostic(diagnostics, layer_id, layer_name, param, label);
			(item.element().evaluate(0.5, GradientSettings::from_item_attributes(item)), opacity(item))
		}
		Graphic::GradientList(list) if list.len() == 1 => {
			eprintln!("G2DA v1: {label}: using the midpoint color of a gradient");
			record_gradient_diagnostic(diagnostics, layer_id, layer_name, param, label);
			(
				list.element(0).unwrap().evaluate(0.5, GradientSettings::from_list_row_attributes(list, 0)),
				list.attribute_cloned_or(ATTR_OPACITY, 0, 1.),
			)
		}
		_ => return Err("unsupported paint, expected a color or gradient".into()),
	};
	let SRGBA8 { red, green, blue, alpha: a } = color.into();
	Ok([red, green, blue, (f64::from(a) * alpha * opacity).round() as u8])
}

#[allow(clippy::too_many_arguments)]
fn append(
	attachment: &mut Attachment,
	item: &Item<Vector>,
	placement: &Placement,
	origin: DVec2,
	label: &str,
	layer_id: Option<u64>,
	layer_name: Option<&str>,
	mut diagnostics: Option<&mut DiagnosticReport>,
) -> Result<()> {
	// A Boolean difference may legitimately return a painted item with no remaining contours.
	let pool = &item.element().0;
	if pool.is_empty() {
		return Ok(());
	}
	let paths = paths_from_item_attributes(item).ok_or("missing vector paths")?;
	let outlines = contours(pool.len(), paths);
	if outlines.is_empty() {
		return Ok(());
	}
	let style = item.attribute::<Appearance>(ATTR_APPEARANCE).map(Appearance::fill_and_stroke).unwrap_or_default();
	let fill = style
		.fill_paint
		.map(|p| paint(p, placement.opacity, label, layer_id, layer_name, "fill", diagnostics.as_deref_mut()))
		.transpose()?;
	let determinant = placement.transform.matrix2.determinant();
	let stroke = if let (Some(p), Some(stroke)) = (style.stroke_paint, style.stroke)
		&& stroke.weight() > 0.
	{
		// The stroke is measured in the coordinate system at the Graphite Stroke node.
		let scale = (determinant / stroke.transform.matrix2.determinant()).abs().sqrt();
		Some(Stroke {
			color: paint(p, placement.opacity, label, layer_id, layer_name, "stroke", diagnostics.as_deref_mut())?,
			width: stroke.weight() * scale,
		})
	} else {
		None
	};
	if fill.is_none() && stroke.is_none() {
		return Ok(());
	}
	let base = u32::try_from(attachment.points.len())?;
	base.checked_add(u32::try_from(pool.len())?).ok_or("too many vector points")?;
	attachment
		.points
		.extend(pool.iter_element_values().map(|&p| (placement.transform.transform_point2(p) - origin).to_array()));
	let mut drawing = Path {
		contours: Vec::with_capacity(outlines.len()),
		fill_rule: FillRule::NonZero,
		fill,
		stroke,
	};
	// Graphite splits a mixed line/quad/cubic outline into runs. Reuse its weld traversal and preserve pool indices.
	for contour in outlines {
		let mut segments = Vec::new();
		let mut area = 0.;
		for part in contour.parts {
			let path = paths.element(part as usize).ok_or("missing path run")?;
			let curve = curve_type_at(paths, part as usize);
			let refs: Vec<_> = path.references().map(|i| base + i).collect();
			for (index, span) in refs[1..].chunks_exact(curve.stride()).enumerate() {
				area += path.segment(pool, curve, index).ok_or("invalid segment")?.signed_area();
				segments.push(match *span {
					[to] => Segment::Line { to },
					[control, to] => Segment::Quadratic { control, to },
					[control1, control2, to] => Segment::Cubic { control1, control2, to },
					_ => return Err("unknown curve type".into()),
				});
			}
		}
		let winding = if area * determinant < 0. { Winding::Counterclockwise } else { Winding::Clockwise };
		drawing.contours.push(Contour {
			start: base + contour.entry,
			segments,
			closed: contour.closed,
			winding,
		});
	}
	attachment.paths.push(drawing);
	Ok(())
}
