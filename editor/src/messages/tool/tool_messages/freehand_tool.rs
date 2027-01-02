use super::tool_prelude::*;
use crate::consts::{DRAG_THRESHOLD, SNAP_POINT_TOLERANCE};
use crate::messages::portfolio::document::node_graph::document_node_definitions::resolve_proto_node_type;
use crate::messages::portfolio::document::overlays::cache_contract::ViewportInvalidation;
use crate::messages::portfolio::document::overlays::document_view::DocumentView;
use crate::messages::portfolio::document::overlays::utility_functions::{end_directions, open_path_endpoint_overlays};
use crate::messages::portfolio::document::overlays::utility_types::OverlayContext;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::InputConnector;
use crate::messages::tool::common_functionality::color_selector::{
	DrawingToolState, apply_fill_color_pick, apply_fill_enabled, apply_stroke_color_pick, apply_stroke_enabled, apply_working_colors, fill_working_color, reset_colors_on_deactivation,
	stroke_working_color, swap_fill_and_stroke, sync_drawing_state,
};
use crate::messages::tool::common_functionality::drag_smoothing::smoothed_line;
use crate::messages::tool::common_functionality::graph_modification_utils;
use crate::messages::tool::common_functionality::path_flows::relative_handles;
use crate::messages::tool::common_functionality::resize::translation_transform_set;
use crate::messages::tool::common_functionality::stroke_options::{StrokeOptionsUpdate, apply_stroke_option, create_stroke_options_popover_widget};
use crate::messages::tool::common_functionality::utility_functions::closest_open_path_endpoint;
use crate::messages::tool::common_functionality::variable_width_contour::{PressureSample, build_variable_width_contour};
use crate::messages::tool::utility_types::DocumentToolData;
use glam::{DAffine2, DVec2};
use graph_craft::document::value::TaggedValue;
use graph_craft::document::{NodeId, NodeInput};
use graphene_std::color::SRGBA8;
use graphene_std::math::quad::Quad;
use graphene_std::vector::misc::{HandleId, point_to_dvec2};
use graphene_std::vector::style::FillChoice;
use graphene_std::vector::{PointId, SegmentId, VectorGeometry, VectorModification, VectorModificationType, path};
use graphene_std::{Color, NodeParameter};
use kurbo::{Affine, BezPath, ParamCurve, PathSeg, Shape};
use std::sync::{Arc, Mutex};

/// How far apart two positions along the path are still the same one, in the layer's space, which allows for rounding.
const SAME_POSITION_TOLERANCE: f64 = 1e-9;
/// The sine of the most that two segments can turn where they meet and still be joined smoothly, which is about half a degree.
const SMOOTH_JOIN_SINE: f64 = 0.01;

/// Default radius (in viewport pixels) for the Vector Eraser mode.
pub const DEFAULT_VECTOR_ERASER_RADIUS: f64 = 12.0;

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FreehandMode {
	#[default]
	Draw,
	VectorEraser,
}

#[derive(Default, ExtractField)]
pub struct FreehandTool {
	fsm_state: FreehandToolFsmState,
	data: FreehandToolData,
	options: FreehandOptions,
}

pub struct FreehandOptions {
	drawing: DrawingToolState,
	/// Active mode: drawing freehand strokes or erasing vector path segments.
	mode: FreehandMode,
	/// Radius (in viewport pixels) of the Vector Eraser brush.
	eraser_radius: f64,
	/// Whether a drawn path is evened out into curves and straight lines once released, rather than kept as the polyline the pointer drew.
	smooth: bool,
	/// Whether pen pressure generates a variable-width closed contour instead of a uniform-width stroked centerline.
	pressure_width: bool,
	/// Whether crossing/self-crossing strokes are automatically split at intersections into shared-boundary regions.
	split_intersections: bool,
}

impl Default for FreehandOptions {
	fn default() -> Self {
		Self {
			drawing: DrawingToolState::new(false),
			mode: FreehandMode::Draw,
			eraser_radius: DEFAULT_VECTOR_ERASER_RADIUS,
			smooth: true,
			pressure_width: true,
			split_intersections: true,
		}
	}
}

#[impl_message(Message, ToolMessage, Freehand)]
#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(PartialEq, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum FreehandToolMessage {
	// Standard messages
	Overlays {
		context: OverlayContext,
	},
	Abort,
	SelectionChanged,
	SwitchedToAnotherTool,
	WorkingColorChanged,

	// Tool-specific messages
	DragStart {
		append_to_selected: Key,
	},
	DragStop,
	PointerMove,
	/// Sent once a drawn path goes on from the end of another to make their anchor smooth, if the segments meeting there go on from each other.
	SmoothJoin {
		layer: LayerNodeIdentifier,
		anchor: PointId,
	},
	UpdateOptions {
		options: FreehandOptionsUpdate,
	},
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(PartialEq, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum FreehandOptionsUpdate {
	Mode(FreehandMode),
	EraserRadius(f64),
	FillColor(FillChoice),
	FillEnabled(bool),
	StrokeOption(StrokeOptionsUpdate),
	StrokeColor(Option<Color>),
	StrokeEnabled(bool),
	Smooth(bool),
	PressureWidth(bool),
	SplitIntersections(bool),
	SwapFillAndStroke,
	WorkingColorsChanged,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FreehandToolFsmState {
	#[default]
	Ready,
	Drawing,
	Erasing,
}

impl ToolMetadata for FreehandTool {
	fn icon_name(&self) -> String {
		"VectorFreehandTool".into()
	}
	fn tooltip_label(&self) -> String {
		"Freehand Tool".into()
	}
	fn tooltip_description(&self) -> String {
		"Draws a path along the route you trace with the pointer.".into()
	}
	fn tool_type(&self) -> crate::messages::tool::utility_types::ToolType {
		ToolType::Freehand
	}
}

impl ToolEditTarget for FreehandTool {
	fn edit_target(&self) -> EditTarget {
		EditTarget::path()
	}
}

impl ToolGuideGrabbing for FreehandTool {}

impl ToolContextMenu for FreehandTool {
	fn context_menu_available(&self) -> bool {
		matches!(self.fsm_state, FreehandToolFsmState::Ready)
	}
}

impl LayoutHolder for FreehandTool {
	fn layout(&self) -> Layout {
		let mut widgets = vec![
			RadioInput::new(vec![
				RadioEntryData::new("draw")
					.label("Draw")
					.tooltip_label("Draw")
					.tooltip_description("Draws a freehand vector stroke along the pointer path.")
					.on_update(|_| {
						FreehandToolMessage::UpdateOptions {
							options: FreehandOptionsUpdate::Mode(FreehandMode::Draw),
						}
						.into()
					}),
				RadioEntryData::new("vector-eraser")
					.label("Vector Eraser")
					.tooltip_label("Vector Eraser")
					.tooltip_description("Drags across vector paths to erase segments inside the radius, splitting curves cleanly into editable Bézier subsegments.")
					.on_update(|_| {
						FreehandToolMessage::UpdateOptions {
							options: FreehandOptionsUpdate::Mode(FreehandMode::VectorEraser),
						}
						.into()
					}),
			])
			.selected_index(Some(match self.options.mode {
				FreehandMode::Draw => 0,
				FreehandMode::VectorEraser => 1,
			}))
			.widget_instance(),
			Separator::new(SeparatorStyle::Section).widget_instance(),
		];

		if self.options.mode == FreehandMode::VectorEraser {
			widgets.push(
				NumberInput::new(Some(self.options.eraser_radius))
					.label("Eraser Radius")
					.tooltip_label("Eraser Radius")
					.tooltip_description("Radius of the vector eraser brush in viewport pixels.")
					.min(1.)
					.max(200.)
					.unit(" px")
					.on_update(|number_input: &NumberInput| {
						FreehandToolMessage::UpdateOptions {
							options: FreehandOptionsUpdate::EraserRadius(number_input.value.unwrap_or(DEFAULT_VECTOR_ERASER_RADIUS).clamp(1., 200.)),
						}
						.into()
					})
					.widget_instance(),
			);
			return Layout(vec![LayoutGroup::row(widgets)]);
		}

		widgets.append(&mut self.options.drawing.fill.create_widgets(
			"Fill:",
			|checkbox: &CheckboxInput| {
				FreehandToolMessage::UpdateOptions {
					options: FreehandOptionsUpdate::FillEnabled(checkbox.checked),
				}
				.into()
			},
			|color: &ColorInput| {
				FreehandToolMessage::UpdateOptions {
					options: FreehandOptionsUpdate::FillColor(FillChoice::from(&color.value)),
				}
				.into()
			},
		));

		widgets.push(Separator::new(SeparatorStyle::Unrelated).widget_instance());
		widgets.push(
			IconButton::new("SwapHorizontal", 16)
				.tooltip_label("Swap Fill/Stroke Colors")
				.tooltip_description(
					"Swaps the fill and stroke colors of the selected layers and of new shapes. A gradient fill leaves the stroke with no color, since strokes only take solid colors.",
				)
				.on_update(|_| {
					FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::SwapFillAndStroke,
					}
					.into()
				})
				.widget_instance(),
		);
		widgets.push(Separator::new(SeparatorStyle::Unrelated).widget_instance());

		widgets.append(&mut self.options.drawing.stroke.create_widgets(
			"Stroke:",
			|checkbox: &CheckboxInput| {
				FreehandToolMessage::UpdateOptions {
					options: FreehandOptionsUpdate::StrokeEnabled(checkbox.checked),
				}
				.into()
			},
			|color: &ColorInput| {
				FreehandToolMessage::UpdateOptions {
					options: FreehandOptionsUpdate::StrokeColor(color.value.as_solid().map(Color::from)),
				}
				.into()
			},
		));
		let weight_disabled = self.options.drawing.stroke.enabled == Some(false);
		widgets.push(create_stroke_options_popover_widget(&self.options.drawing, weight_disabled, |update| {
			FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::StrokeOption(update),
			}
			.into()
		}));

		widgets.push(Separator::new(SeparatorStyle::Section).widget_instance());

		let smooth_label = "Smooth";
		let smooth_description =
			"Evens out the hand's jitter once the path is released, leaving a few curves with sharp corners and straight lines where they were meant. Unticked, the path stays exactly as drawn.";
		let smooth_checkbox = CheckboxId::new();
		widgets.push(
			CheckboxInput::new(self.options.smooth)
				.tooltip_label(smooth_label)
				.tooltip_description(smooth_description)
				.for_label(smooth_checkbox)
				.on_update(|checkbox: &CheckboxInput| {
					FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::Smooth(checkbox.checked),
					}
					.into()
				})
				.widget_instance(),
		);
		widgets.push(
			TextLabel::new(smooth_label)
				.tooltip_label(smooth_label)
				.tooltip_description(smooth_description)
				.for_checkbox(smooth_checkbox)
				.widget_instance(),
		);

		widgets.push(Separator::new(SeparatorStyle::Related).widget_instance());

		let pressure_label = "Pressure";
		let pressure_description =
			"Uses stylus pressure to generate an editable variable-width closed contour. Regular mouse input without pressure falls back to a uniform-width stroke.";
		let pressure_checkbox = CheckboxId::new();
		widgets.push(
			CheckboxInput::new(self.options.pressure_width)
				.tooltip_label(pressure_label)
				.tooltip_description(pressure_description)
				.for_label(pressure_checkbox)
				.on_update(|checkbox: &CheckboxInput| {
					FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::PressureWidth(checkbox.checked),
					}
					.into()
				})
				.widget_instance(),
		);
		widgets.push(
			TextLabel::new(pressure_label)
				.tooltip_label(pressure_label)
				.tooltip_description(pressure_description)
				.for_checkbox(pressure_checkbox)
				.widget_instance(),
		);

		widgets.push(Separator::new(SeparatorStyle::Related).widget_instance());

		let split_label = "Split Intersections";
		let split_description = "Automatically splits crossing strokes at intersection points into shared-boundary planar regions that can be filled independently.";
		let split_checkbox = CheckboxId::new();
		widgets.push(
			CheckboxInput::new(self.options.split_intersections)
				.tooltip_label(split_label)
				.tooltip_description(split_description)
				.for_label(split_checkbox)
				.on_update(|checkbox: &CheckboxInput| {
					FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::SplitIntersections(checkbox.checked),
					}
					.into()
				})
				.widget_instance(),
		);
		widgets.push(
			TextLabel::new(split_label)
				.tooltip_label(split_label)
				.tooltip_description(split_description)
				.for_checkbox(split_checkbox)
				.widget_instance(),
		);

		Layout(vec![LayoutGroup::row(widgets)])
	}
}

#[message_handler_data]
impl<'a> MessageHandler<ToolMessage, &mut ToolActionMessageContext<'a>> for FreehandTool {
	fn process_message(&mut self, message: ToolMessage, responses: &mut VecDeque<Message>, context: &mut ToolActionMessageContext<'a>) {
		// Switching to another tool resets the fill/stroke colors so the next activation starts from the working colors (the swap state persists)
		if matches!(&message, ToolMessage::Freehand(FreehandToolMessage::SwitchedToAnotherTool)) {
			reset_colors_on_deactivation(&mut self.options.drawing, context.global_tool_data);
			return;
		}

		if matches!(&message, ToolMessage::Freehand(FreehandToolMessage::SelectionChanged)) {
			if self.fsm_state != FreehandToolFsmState::Ready {
				return;
			}
			if sync_drawing_state(&mut self.options.drawing, false, true, context.global_tool_data, context.document) {
				self.send_layout(responses, LayoutTarget::ToolOptions);
			}
			return;
		}

		let ToolMessage::Freehand(FreehandToolMessage::UpdateOptions { options }) = message else {
			self.fsm_state.process_event(message, &mut self.data, context, &self.options, responses, true);
			return;
		};
		match options {
			FreehandOptionsUpdate::Mode(mode) => {
				self.options.mode = mode;
				responses.add(OverlaysMessage::Draw);
			}
			FreehandOptionsUpdate::EraserRadius(radius) => {
				self.options.eraser_radius = if radius.is_finite() { radius.clamp(1., 200.) } else { DEFAULT_VECTOR_ERASER_RADIUS };
				responses.add(OverlaysMessage::Draw);
			}
			FreehandOptionsUpdate::FillColor(fill_choice) => {
				apply_fill_color_pick(&mut self.options.drawing, fill_choice, context.document, responses);
			}
			FreehandOptionsUpdate::FillEnabled(enabled) => {
				apply_fill_enabled(&mut self.options.drawing, enabled, context.global_tool_data, context.document, responses);
			}
			FreehandOptionsUpdate::StrokeOption(update) => {
				apply_stroke_option(&mut self.options.drawing, update, context.document, responses);
			}
			FreehandOptionsUpdate::StrokeColor(color) => {
				apply_stroke_color_pick(&mut self.options.drawing, color, context.document, responses);
			}
			FreehandOptionsUpdate::StrokeEnabled(enabled) => {
				apply_stroke_enabled(&mut self.options.drawing, enabled, context.global_tool_data, context.document, responses);
			}
			FreehandOptionsUpdate::Smooth(smooth) => self.options.smooth = smooth,
			FreehandOptionsUpdate::PressureWidth(pressure_width) => self.options.pressure_width = pressure_width,
			FreehandOptionsUpdate::SplitIntersections(split_intersections) => self.options.split_intersections = split_intersections,
			FreehandOptionsUpdate::SwapFillAndStroke => {
				swap_fill_and_stroke(&mut self.options.drawing, context.document, responses);
			}
			FreehandOptionsUpdate::WorkingColorsChanged => {
				apply_working_colors(&mut self.options.drawing, context.global_tool_data, context.document);
			}
		}

		self.send_layout(responses, LayoutTarget::ToolOptions);
	}

	fn actions(&self) -> ActionList {
		match self.fsm_state {
			FreehandToolFsmState::Ready => actions!(FreehandToolMessageDiscriminant;
				DragStart,
				DragStop,
				PointerMove,
			),
			FreehandToolFsmState::Drawing | FreehandToolFsmState::Erasing => actions!(FreehandToolMessageDiscriminant;
				DragStop,
				PointerMove,
				Abort,
			),
		}
	}
}

impl ToolTransition for FreehandTool {
	fn event_to_message_map(&self) -> EventToMessageMap {
		EventToMessageMap {
			overlay_provider: Some(|context: OverlayContext| FreehandToolMessage::Overlays { context }.into()),
			tool_abort: Some(FreehandToolMessage::Abort.into()),
			switched_to_another_tool: Some(FreehandToolMessage::SwitchedToAnotherTool.into()),
			selection_changed: Some(FreehandToolMessage::SelectionChanged.into()),
			graph_changed: Some(FreehandToolMessage::SelectionChanged.into()),
			working_color_changed: Some(FreehandToolMessage::WorkingColorChanged.into()),
			..Default::default()
		}
	}
}

#[derive(Clone, Copy, Debug)]
struct PointerSample {
	position: DVec2,
	pressure: Option<f64>,
}

/// A full overlay draw records one replaceable command for this stroke. Between full
/// draws, pointer moves replace only its path, keeping the other providers' commands.
struct StrokePreview {
	context: OverlayContext,
	ink: Arc<Mutex<Option<PreviewInk>>>,
}

struct PreviewInk {
	path: BezPath,
	transform: DAffine2,
	color: String,
}

impl StrokePreview {
	fn new(mut context: OverlayContext) -> Self {
		let ink = Arc::new(Mutex::new(None::<PreviewInk>));
		let current = ink.clone();
		context.with_rendered_layers(move |context, _| {
			if let Some(ink) = current.lock().unwrap().as_ref() {
				context.fill_path(&ink.path, ink.transform, &ink.color);
			}
		});
		Self { context, ink }
	}
}

#[derive(Default)]
struct FreehandToolData {
	dragged: bool,
	layer: Option<LayerNodeIdentifier>,
	/// What a press begins drawing in once the pointer has gone somewhere, since a click adds nothing.
	pending: Option<PendingLayer>,
	/// Where the pointer has gone that isn't drawn yet, in document space, beginning with the press if there's still nothing drawn.
	undrawn: Vec<PointerSample>,
	/// The anchors drawn so far with their positions in the layer's space, beginning with any endpoint being continued.
	drawn: Vec<(PointId, DVec2)>,
	/// Recorded layer-space positions and optional pressure values for variable-width contour generation.
	samples: Vec<PointerSample>,
	/// Centerline edits held until release in case the pressure contour cannot be committed.
	deferred: Vec<VectorModificationType>,
	preview: Option<StrokePreview>,
	/// Whether any pointer sample in this drag reported stylus pressure.
	has_pressure: bool,
	/// Whether this drag created a brand-new layer (as opposed to continuing or appending to an existing layer).
	created_new_layer: bool,
	/// Whether the first of the anchors drawn is the endpoint of a path being continued.
	continued: bool,
	/// Whether that's where the path sets out, so what's drawn runs toward it and the whole goes on as one path.
	runs_backward: bool,
	/// The heading that the path being continued arrives at its endpoint with, in the layer's space.
	continued_heading: Option<DVec2>,
	/// What the layer's Path node changed about its geometry before the path was drawn.
	modification_before: VectorModification,
	/// Eraser brush trail recorded in document space during a `VectorEraser` drag.
	eraser_stroke_document: Vec<DVec2>,
}

#[derive(Clone)]
enum PendingLayer {
	Continue { layer: LayerNodeIdentifier, endpoint: PointId, position: DVec2 },
	AppendTo(LayerNodeIdentifier),
	NewIn { parent: LayerNodeIdentifier },
}

impl FreehandToolData {
	fn begin(&mut self, layer: Option<LayerNodeIdentifier>, document: &DocumentMessageHandler) {
		let modification = layer.and_then(|layer| document.network_interface.layer_path_node(layer)).and_then(|(_, modification)| modification);
		*self = Self {
			layer,
			modification_before: modification.cloned().unwrap_or_default(),
			..Default::default()
		};
	}

	/// What a segment has at either side as it's drawn, in the order that it's stored.
	fn directed<T>(&self, [from, to]: [T; 2]) -> [T; 2] {
		if self.runs_backward { [to, from] } else { [from, to] }
	}

	/// Replaces the polyline drawn with a smoothed path, going on from any endpoint being continued.
	fn smooth_drawn(&self, document: &DocumentMessageHandler, responses: &mut VecDeque<Message>) {
		let Some(layer) = self.layer else { return };
		// Something else can be wired into what changes the path, which is then left alone
		let Some((path_node, Some(_))) = document.network_interface.layer_path_node(layer) else { return };
		let to_viewport = document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface);
		if to_viewport.matrix2.determinant().abs() < f64::EPSILON {
			return;
		}

		let in_viewport: Vec<DVec2> = self.drawn.iter().map(|&(_, point)| to_viewport.transform_point2(point)).collect();
		let leaving = self.continued_heading.map(|heading| to_viewport.transform_vector2(heading));
		let smoothed = smoothed_line(&in_viewport, [leaving, None]);
		let segments: Vec<PathSeg> = (Affine::new(to_viewport.inverse().to_cols_array()) * smoothed).segments().collect();

		let mut modification = self.modification_before.clone();
		let first_point = self.drawn.first().filter(|_| self.continued).map(|&(anchor, _)| anchor);
		let first_point = first_point.unwrap_or_else(PointId::generate);
		if !self.continued {
			let Some(first) = segments.first() else { return };
			let position = point_to_dvec2(first.start());
			modification.modify(&VectorModificationType::InsertPoint { id: first_point, position });
		}

		// The handle and heading that each segment arrives with, if it's a curve, to tell whether the next goes on smoothly
		let mut arriving = None;
		let mut last_point = first_point;
		for segment in &segments {
			let handles = relative_handles(segment);

			let (id, end) = (SegmentId::generate(), PointId::generate());
			let [leaving_handle, arriving_handle] = self.directed([HandleId::primary(id), HandleId::end(id)]);
			modification.modify(&VectorModificationType::InsertPoint {
				id: end,
				position: point_to_dvec2(segment.end()),
			});
			modification.modify(&VectorModificationType::InsertSegment {
				id,
				points: self.directed([last_point, end]),
				handles: self.directed(handles),
			});

			let leaving = handles[0].map(|handle| (leaving_handle, handle));
			if let Some(handles) = smooth_pair(arriving, leaving) {
				modification.modify(&VectorModificationType::SetSmoothPair { handles, smooth: true });
			}
			arriving = handles[1].map(|handle| (arriving_handle, -handle));
			last_point = end;
		}

		let input_connector = InputConnector::node_at_index(path_node, path::ModificationInput::INDEX);
		let is_exposed = document.network_interface.input_from_connector(&input_connector, &[]).is_some_and(|input| input.is_exposed());
		responses.add(NodeGraphMessage::SetInput {
			input_connector,
			input: NodeInput::value(TaggedValue::VectorModification(Box::new(modification)), is_exposed),
		});
		responses.add(NodeGraphMessage::RunDocumentGraph);
		if self.continued {
			responses.add(FreehandToolMessage::SmoothJoin { layer, anchor: first_point });
		}
	}

	fn contour_paint(options: &FreehandOptions, global_tool_data: &DocumentToolData) -> FillChoice {
		let stroke_fallback = stroke_working_color(global_tool_data, options.drawing.colors_swapped);
		let fill_fallback = fill_working_color(global_tool_data, options.drawing.colors_swapped);
		options
			.drawing
			.stroke
			.new_shape_paint(options.drawing.natural_stroke_enabled, stroke_fallback)
			.filter(|paint| !matches!(paint, FillChoice::None))
			.or_else(|| {
				options
					.drawing
					.fill
					.new_shape_paint(options.drawing.natural_fill_enabled, fill_fallback)
					.filter(|paint| !matches!(paint, FillChoice::None))
			})
			.unwrap_or(FillChoice::Solid(stroke_fallback))
	}

	fn pressure_segments(&self, options: &FreehandOptions, to_viewport: DAffine2) -> Option<Vec<PathSeg>> {
		let det = to_viewport.matrix2.determinant().abs();
		if !det.is_finite() || det < f64::EPSILON {
			return None;

		}
		// Fill any missing pressure values in a mixed stream from the nearest recorded pressure.
		let initial_pressure = self.samples.iter().find_map(|sample| sample.pressure).unwrap_or(1.0);
		let mut last_pressure = initial_pressure;
		let viewport_samples: Vec<PressureSample> = self
			.samples
			.iter()
			.map(|sample| {
				if let Some(p) = sample.pressure {
					last_pressure = p;
				}
				PressureSample {
					position: to_viewport.transform_point2(sample.position),
					pressure: last_pressure,
				}
			})
			.collect();

		let base_width_px = options.drawing.effective_line_weight() * det.sqrt();
		build_variable_width_contour(&viewport_samples, base_width_px, options.smooth)
	}

	fn preview_ink(&self, options: &FreehandOptions, document: &DocumentMessageHandler, global: &DocumentToolData, context: &OverlayContext) -> Option<PreviewInk> {
		let layer = self.layer?;
		let to_viewport = document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface);
		let segments = self.pressure_segments(options, to_viewport)?;
		let to_document = Affine::new(document.metadata().document_to_viewport.inverse().to_cols_array());
		let mut path = BezPath::new();
		path.move_to(to_document * segments.first()?.start());
		for segment in segments {
			path.push((to_document * segment).as_path_el());
		}
		path.close_path();

		let bounds = path.bounding_box();
		let dirty = ViewportInvalidation::for_stroke_preview(layer.to_node(), [point_to_dvec2(bounds.origin()), DVec2::new(bounds.x1, bounds.y1)]);
		let view = DocumentView::of(document, &context.viewport);
		if !view.corners.intersects(Quad::from_box(dirty.dirty_bounds_document?)) {
			return None;
		}
		let color = Self::contour_paint(options, global).as_solid()?;
		Some(PreviewInk {
			path,
			transform: view.document_to_viewport,
			color: SRGBA8::from(color).to_css_hex(),
		})
	}

	fn update_preview(&self, options: &FreehandOptions, document: &DocumentMessageHandler, global: &DocumentToolData) -> Option<OverlayContext> {
		let preview = self.preview.as_ref()?;
		let ink = self.preview_ink(options, document, global, &preview.context);
		*preview.ink.lock().unwrap() = ink;
		Some(preview.context.clone())
	}

	fn flush_centerline(&mut self, responses: &mut VecDeque<Message>) {
		if let Some(layer) = self.layer
			&& !self.deferred.is_empty()
		{
			responses.add(GraphOperationMessage::VectorEdits {
				layer,
				modification_types: std::mem::take(&mut self.deferred),
			});
		}
	}

	/// Replace the preview with a closed, editable variable-width Bezier contour.
	fn finalize_pressure_contour(&self, options: &FreehandOptions, document: &DocumentMessageHandler, global_tool_data: &DocumentToolData, responses: &mut VecDeque<Message>) -> bool {
		let Some(layer) = self.layer else { return false };
		let Some((path_node, Some(_))) = document.network_interface.layer_path_node(layer) else {
			return false;
		};
		let to_viewport = document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface);
		let Some(viewport_segments) = self.pressure_segments(options, to_viewport) else { return false };
		let viewport_to_layer = Affine::new(to_viewport.inverse().to_cols_array());
		let segments: Vec<PathSeg> = viewport_segments.into_iter().map(|seg| viewport_to_layer * seg).collect();
		if segments.len() < 3 {
			return false;
		}

		let mut modification = self.modification_before.clone();
		let point_ids: Vec<PointId> = (0..segments.len()).map(|_| PointId::generate()).collect();
		for (&id, segment) in point_ids.iter().zip(&segments) {
			modification.modify(&VectorModificationType::InsertPoint {
				id,
				position: point_to_dvec2(segment.start()),
			});
		}

		let mut segment_handles: Vec<(Option<(HandleId, DVec2)>, Option<(HandleId, DVec2)>)> = Vec::with_capacity(segments.len());
		for (index, segment) in segments.iter().enumerate() {
			let start = point_ids[index];
			let end = point_ids[(index + 1) % point_ids.len()];
			let id = SegmentId::generate();
			let handles = relative_handles(segment);
			modification.modify(&VectorModificationType::InsertSegment { id, points: [start, end], handles });

			let leaving = handles[0].map(|handle| (HandleId::primary(id), handle));
			let arriving = handles[1].map(|handle| (HandleId::end(id), -handle));
			segment_handles.push((leaving, arriving));
		}

		for index in 0..segment_handles.len() {
			let arriving = segment_handles[index].1;
			let leaving = segment_handles[(index + 1) % segment_handles.len()].0;
			if let Some(handles) = smooth_pair(arriving, leaving) {
				modification.modify(&VectorModificationType::SetSmoothPair { handles, smooth: true });
			}
		}

		let input_connector = InputConnector::node_at_index(path_node, path::ModificationInput::INDEX);
		let is_exposed = document.network_interface.input_from_connector(&input_connector, &[]).is_some_and(|input| input.is_exposed());
		responses.add(NodeGraphMessage::SetInput {
			input_connector,
			input: NodeInput::value(TaggedValue::VectorModification(Box::new(modification)), is_exposed),
		});

		if self.created_new_layer {
			let contour_paint = Self::contour_paint(options, global_tool_data);

			match contour_paint {
				FillChoice::Solid(color) => responses.add(GraphOperationMessage::FillColorSet { layer, color: Some(color) }),
				FillChoice::Gradient(ramp) => responses.add(GraphOperationMessage::FillGradientSet {
					layer,
					gradient: graphene_std::vector::Gradient::from(&ramp),
					gradient_form: None,
					gradient_settings: (&ramp).into(),
					transform: None,
				}),
				FillChoice::None => {}
			}

			if let Some(stroke_node) = graph_modification_utils::get_stroke_id(layer, &document.network_interface) {
				responses.add(NodeGraphMessage::DeleteNodes {
					node_ids: vec![stroke_node],
					delete_children: true,
				});
			}
		}

		responses.add(NodeGraphMessage::RunDocumentGraph);
		true
	}
}

/// The two handles as a smooth pair, if the heading arriving with one goes on in that leaving with the other.
fn smooth_pair(arriving: Option<(HandleId, DVec2)>, leaving: Option<(HandleId, DVec2)>) -> Option<[HandleId; 2]> {
	let ((previous, arriving), (next, leaving)) = arriving.zip(leaving)?;
	let goes_on = arriving.dot(leaving) > 0. && arriving.perp_dot(leaving).abs() <= SMOOTH_JOIN_SINE * arriving.length() * leaving.length();
	goes_on.then_some([previous, next])
}

/// Whether the anchor is the end of an open path that it sets out from rather than arrives at.
fn is_path_start(vector: &VectorGeometry, anchor: PointId) -> bool {
	vector.connected_count(anchor) == 1 && vector.start_connected(anchor).next().is_some()
}

/// The heading that an open path would go on with from its endpoint, in the layer's space.
fn heading_out(vector: &VectorGeometry, endpoint: PointId) -> Option<DVec2> {
	let (_, segment, _, end) = vector.segment_iter().find(|&(_, _, start, end)| start == endpoint || end == endpoint)?;
	let (departure, arrival) = end_directions(segment)?;
	Some(if end == endpoint { arrival } else { -departure })
}

impl Fsm for FreehandToolFsmState {
	type ToolData = FreehandToolData;
	type ToolOptions = FreehandOptions;

	fn transition(
		self,
		event: ToolMessage,
		tool_data: &mut Self::ToolData,
		tool_action_data: &mut ToolActionMessageContext,
		tool_options: &Self::ToolOptions,
		responses: &mut VecDeque<Message>,
	) -> Self {
		let ToolActionMessageContext {
			document,
			global_tool_data,
			input,
			viewport,
			shape_editor,
			..
		} = tool_action_data;

		let ToolMessage::Freehand(event) = event else { return self };
		match (self, event) {
			(_, FreehandToolMessage::Overlays { context: mut overlay_context }) => {
				if tool_options.mode == FreehandMode::VectorEraser {
					let radius = tool_options.eraser_radius.max(1.0);
					let document_to_viewport = document.metadata().document_to_viewport;
					if self == FreehandToolFsmState::Erasing && !tool_data.eraser_stroke_document.is_empty() {
						let viewport_pts: Vec<DVec2> = tool_data
							.eraser_stroke_document
							.iter()
							.map(|&p| document_to_viewport.transform_point2(p))
							.collect();
						for pair in viewport_pts.windows(2) {
							overlay_context.line(pair[0], pair[1], Some("#ef4444aa"), Some((radius * 2.0).max(2.0)));
						}
						if let Some(&first) = viewport_pts.first() {
							overlay_context.circle(first, radius, Some("#ef444433"), Some("#ef4444cc"));
						}
					}
					overlay_context.circle(input.mouse.position, radius, Some("#ef444422"), Some("#ef4444ee"));
					return self;
				}
				if self == FreehandToolFsmState::Drawing && !tool_data.deferred.is_empty() {
					tool_data.preview = Some(StrokePreview::new(overlay_context));
					tool_data.update_preview(tool_options, document, global_tool_data);
					return self;
				}
				// The endpoint of a selected path that a press would continue, which is only marked while anchors are shown
				let selected_nodes = document.network_interface.selected_nodes();
				let continued = (self == FreehandToolFsmState::Ready && overlay_context.visibility_settings.anchors())
					.then(|| {
						closest_open_path_endpoint(
							document,
							input.mouse.position,
							SNAP_POINT_TOLERANCE,
							selected_nodes.selected_visible_layers(&document.network_interface),
						)
					})
					.flatten();
				open_path_endpoint_overlays(document, shape_editor, continued, &mut overlay_context);
				self
			}
			(FreehandToolFsmState::Ready, FreehandToolMessage::PointerMove) => {
				responses.add(OverlaysMessage::Draw);
				self
			}
			(FreehandToolFsmState::Ready, FreehandToolMessage::DragStart { append_to_selected }) => {
				if tool_options.mode == FreehandMode::VectorEraser {
					*tool_data = FreehandToolData::default();
					let doc_pos = document.metadata().document_to_viewport.inverse().transform_point2(input.mouse.position);
					if doc_pos.is_finite() {
						tool_data.eraser_stroke_document.push(doc_pos);
					}
					responses.add(OverlaysMessage::Draw);
					return FreehandToolFsmState::Erasing;
				}

				let selected_nodes = document.network_interface.selected_nodes();
				let mut appendable_layers = selected_nodes
					.selected_visible_layers(&document.network_interface)
					.filter(|layer| !document.network_interface.is_artboard(&layer.to_node(), &[]));
				let lone_layer = appendable_layers.next().filter(|_| appendable_layers.next().is_none());

				tool_data.begin(None, document);
				tool_data.pending = Some(match lone_layer.filter(|_| input.keyboard.key(append_to_selected)) {
					Some(layer) => PendingLayer::AppendTo(layer),
					None => PendingLayer::NewIn {
						parent: document.new_layer_bounding_artboard(input, viewport),
					},
				});

				// Pressing on the endpoint of a selected open path continues that path in place instead, keeping the layer, its selection, and its style
				let selected_visible_layers = selected_nodes.selected_visible_layers(&document.network_interface);
				if let Some((layer, endpoint, position)) = closest_open_path_endpoint(document, input.mouse.position, SNAP_POINT_TOLERANCE, selected_visible_layers) {
					tool_data.pending = Some(PendingLayer::Continue { layer, endpoint, position });
				}

				tool_data.undrawn.push(PointerSample {
					position: document.metadata().document_to_viewport.inverse().transform_point2(input.mouse.position),
					pressure: input.mouse.pressure,
				});
				tool_data.has_pressure |= input.mouse.pressure.is_some();

				FreehandToolFsmState::Drawing
			}
			(FreehandToolFsmState::Drawing, FreehandToolMessage::PointerMove) => {
				let document_to_viewport = document.metadata().document_to_viewport;
				let viewport_to_document = document_to_viewport.inverse();
				let passed = input.take_pointer_path().into_iter().map(|state| PointerSample {
					position: viewport_to_document.transform_point2(state.position),
					pressure: state.pressure,
				});
				tool_data.undrawn.extend(passed);
				tool_data.has_pressure |= tool_data.undrawn.iter().any(|sample| sample.pressure.is_some());

				if let Some(pending) = tool_data.pending.clone() {
					let mut in_viewport = tool_data.undrawn.iter().map(|sample| document_to_viewport.transform_point2(sample.position));
					let Some(press) = in_viewport.next() else { return self };
					if !in_viewport.any(|position| position.distance(press) > DRAG_THRESHOLD) {
						return self;
					}

					responses.add(DocumentMessage::StartTransaction);
					let mut undrawn = std::mem::take(&mut tool_data.undrawn);
					let has_pressure = tool_data.has_pressure;
					match pending {
						PendingLayer::Continue { layer, endpoint, position } => {
							tool_data.begin(Some(layer), document);
							tool_data.drawn.push((endpoint, position));
							tool_data.continued = true;
							if let Some(vector) = document.network_interface.compute_modified_vector(layer) {
								tool_data.runs_backward = is_path_start(&vector, endpoint);
								tool_data.continued_heading = heading_out(&vector, endpoint);
							}

							// The path goes on from its endpoint rather than from the press beside it
							undrawn.remove(0);
						}
						PendingLayer::AppendTo(layer) => tool_data.begin(Some(layer), document),
						PendingLayer::NewIn { parent } => {
							let layer = add_layer(parent, press, tool_options, document, global_tool_data, responses);
							tool_data.begin(None, document);
							tool_data.layer = Some(layer);
							tool_data.created_new_layer = true;
						}
					}
					tool_data.has_pressure = has_pressure;
					tool_data.undrawn = undrawn;

					// The path is drawn once the layer is there
					responses.add(FreehandToolMessage::PointerMove);
					return self;
				}

				if let Some(layer) = tool_data.layer {
					let to_layer = document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface).inverse() * document_to_viewport;

					// A new layer has its origin where the pointer was pressed, which rounding would put the path's start just beside
					let at_origin = |position: DVec2| if position.abs_diff_eq(DVec2::ZERO, SAME_POSITION_TOLERANCE) { DVec2::ZERO } else { position };
					let undrawn = std::mem::take(&mut tool_data.undrawn);
					// A newly drawn pressure contour replaces the entire centerline at release. Keep
					// the intermediate points local so they don't invalidate the document graph.
					let preview = tool_data.created_new_layer
						&& tool_options.pressure_width
						&& tool_data.has_pressure
						&& (tool_data.drawn.is_empty() || !tool_data.deferred.is_empty())
						&& document.overlays_visibility_settings.all()
						&& !document.graph_view_overlay_open
						&& Self::ToolData::contour_paint(tool_options, global_tool_data).as_solid().is_some();
					extend_path(
						tool_data,
						undrawn.into_iter().map(|sample| PointerSample {
							position: at_origin(to_layer.transform_point2(sample.position)),
							pressure: sample.pressure,
						}),
					);
					if !preview {
						tool_data.flush_centerline(responses);
					} else if let Some(context) = tool_data.update_preview(tool_options, document, global_tool_data) {
						responses.add(PortfolioMessage::RenderOverlays { context });
					} else {
						responses.add(OverlaysMessage::Draw);
					}
				}

				FreehandToolFsmState::Drawing
			}
			(FreehandToolFsmState::Drawing, FreehandToolMessage::DragStop) => {
				if tool_data.dragged {
					if tool_options.pressure_width && tool_data.has_pressure && !tool_data.continued {
						if !tool_data.finalize_pressure_contour(tool_options, document, global_tool_data, responses) {
							tool_data.flush_centerline(responses);
						}
					} else {
						tool_data.flush_centerline(responses);
						if tool_options.smooth {
							tool_data.smooth_drawn(document, responses);
						}
					}
					if tool_options.split_intersections
						&& !tool_data.continued
						&& let Some(layer) = tool_data.layer
					{
						responses.add(GraphOperationMessage::SplitVectorIntersections { layer });
					}
					responses.add(DocumentMessage::CommitTransaction);
				} else if tool_data.pending.is_none() {
					responses.add(DocumentMessage::EndTransaction);
				}

				*tool_data = FreehandToolData::default();
				responses.add(OverlaysMessage::Draw);

				FreehandToolFsmState::Ready
			}
			(FreehandToolFsmState::Erasing, FreehandToolMessage::PointerMove) => {
				let viewport_to_document = document.metadata().document_to_viewport.inverse();
				let passed = input.take_pointer_path();
				if passed.is_empty() {
					let doc_pos = viewport_to_document.transform_point2(input.mouse.position);
					if doc_pos.is_finite()
						&& tool_data
							.eraser_stroke_document
							.last()
							.is_none_or(|last| last.distance(doc_pos) > SAME_POSITION_TOLERANCE)
					{
						tool_data.eraser_stroke_document.push(doc_pos);
					}
				} else {
					for state in passed {
						let doc_pos = viewport_to_document.transform_point2(state.position);
						if doc_pos.is_finite()
							&& tool_data
								.eraser_stroke_document
								.last()
								.is_none_or(|last| last.distance(doc_pos) > SAME_POSITION_TOLERANCE)
						{
							tool_data.eraser_stroke_document.push(doc_pos);
						}
					}
				}
				responses.add(OverlaysMessage::Draw);
				FreehandToolFsmState::Erasing
			}
			(FreehandToolFsmState::Erasing, FreehandToolMessage::DragStop) => {
				let stroke_doc = std::mem::take(&mut tool_data.eraser_stroke_document);
				commit_vector_eraser_stroke(&stroke_doc, tool_options.eraser_radius, document, responses);
				*tool_data = FreehandToolData::default();
				responses.add(OverlaysMessage::Draw);
				FreehandToolFsmState::Ready
			}
			(FreehandToolFsmState::Erasing, FreehandToolMessage::Abort) => {
				*tool_data = FreehandToolData::default();
				responses.add(OverlaysMessage::Draw);
				FreehandToolFsmState::Ready
			}
			(FreehandToolFsmState::Drawing, FreehandToolMessage::Abort) => {
				responses.add(DocumentMessage::AbortTransaction);
				*tool_data = FreehandToolData::default();
				responses.add(OverlaysMessage::Draw);

				FreehandToolFsmState::Ready
			}
			(_, FreehandToolMessage::SmoothJoin { layer, anchor }) => {
				let Some(vector) = document.network_interface.compute_modified_vector(layer) else { return self };
				let handles: Vec<HandleId> = vector.all_connected(anchor).collect();
				let heading = |handle: &HandleId| Some((*handle, vector.position_of(handle.to_manipulator_point())? - vector.position_from_id(anchor)?));

				if let [first, second] = handles.as_slice()
					&& let Some(handles) = smooth_pair(heading(first).map(|(handle, toward)| (handle, -toward)), heading(second))
				{
					let modification_type = VectorModificationType::SetSmoothPair { handles, smooth: true };
					responses.add(GraphOperationMessage::Vector { layer, modification_type });
				}
				self
			}
			(_, FreehandToolMessage::WorkingColorChanged) => {
				responses.add(FreehandToolMessage::UpdateOptions {
					options: FreehandOptionsUpdate::WorkingColorsChanged,
				});
				self
			}
			_ => self,
		}
	}

	fn update_hints(&self, responses: &mut VecDeque<Message>) {
		let hint_data = match self {
			FreehandToolFsmState::Ready => HintData(vec![HintGroup(vec![
				HintInfo::mouse(MouseMotion::LmbDrag, "Draw Path"),
				// TODO: Only show this if a single layer is selected and it's of a valid type (e.g. a vector path but not raster or artboard)
				HintInfo::keys([Key::Shift], "Append to Selected Layer").prepend_plus(),
			])]),
			FreehandToolFsmState::Drawing => HintData(vec![HintGroup(vec![HintInfo::mouse(MouseMotion::Rmb, ""), HintInfo::keys([Key::Escape], "Cancel").prepend_slash()])]),
			FreehandToolFsmState::Erasing => HintData(vec![HintGroup(vec![HintInfo::mouse(MouseMotion::Rmb, ""), HintInfo::keys([Key::Escape], "Cancel").prepend_slash()])]),
		};

		hint_data.send_layout(responses);
	}

	fn update_cursor(&self, responses: &mut VecDeque<Message>) {
		responses.add(FrontendMessage::UpdateMouseCursor { cursor: MouseCursorIcon::Default });
	}
}

/// Evaluates which visible, unlocked vector layers with editable `Path` nodes are intersected by the
/// document-space `stroke_doc` of `radius_px` viewport pixels, and dispatches `EraseVectorPaths`
/// inside a single undoable transaction.
fn commit_vector_eraser_stroke(stroke_doc: &[DVec2], radius_px: f64, document: &DocumentMessageHandler, responses: &mut VecDeque<Message>) {
	if stroke_doc.is_empty() || !radius_px.is_finite() || radius_px <= 0.0 {
		return;
	}
	let document_to_viewport = document.metadata().document_to_viewport;

	// If any visible unlocked vector layers with Path nodes are selected, scope erasing to them;
	// otherwise erase across all visible unlocked Path-backed vector layers in the document.
	let selected_targets: Vec<LayerNodeIdentifier> = document
		.network_interface
		.selected_nodes()
		.selected_visible_and_unlocked_layers(&document.network_interface)
		.filter(|&layer| {
			layer != LayerNodeIdentifier::ROOT_PARENT
				&& !document.network_interface.is_artboard(&layer.to_node(), &[])
				&& document.network_interface.layer_path_node(layer).is_some()
		})
		.collect();

	let candidate_layers: Vec<LayerNodeIdentifier> = if !selected_targets.is_empty() {
		selected_targets
	} else {
		document
			.metadata()
			.all_layers()
			.filter(|&layer| {
				layer != LayerNodeIdentifier::ROOT_PARENT
					&& !document.network_interface.is_artboard(&layer.to_node(), &[])
					&& document.network_interface.is_visible(&layer.to_node(), &[])
					&& !document.network_interface.is_locked(&layer.to_node(), &[])
					&& document.network_interface.layer_path_node(layer).is_some()
			})
			.collect()
	};

	let mut erase_ops: Vec<(LayerNodeIdentifier, Vec<DVec2>, f64)> = Vec::new();
	for layer in candidate_layers {
		let Some(vector) = document.network_interface.compute_modified_vector(layer) else { continue };
		if vector.segment_ids().is_empty() {
			continue;
		}
		let to_viewport = document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface);
		let det = to_viewport.matrix2.determinant().abs();
		if !det.is_finite() || det < f64::EPSILON {
			continue;
		}
		let local_radius = radius_px / det.sqrt();
		if !local_radius.is_finite() || local_radius <= 0.0 {
			continue;
		}
		let doc_to_local = to_viewport.inverse() * document_to_viewport;
		let local_stroke: Vec<DVec2> = stroke_doc
			.iter()
			.map(|&p| doc_to_local.transform_point2(p))
			.filter(|p| p.is_finite())
			.collect();
		if local_stroke.is_empty() {
			continue;
		}

		// Pre-check whether this layer is actually modified so we never emit empty transactions or touch unhit layers.
		let mut probe_vec = vector.vector.clone();
		let mut probe_paths = vector.paths.clone();
		let probe = graphene_std::vector::vector::erase_vector_paths(&mut probe_vec, &mut probe_paths, &local_stroke, local_radius);
		if probe.modified {
			erase_ops.push((layer, local_stroke, local_radius));
		}
	}

	if erase_ops.is_empty() {
		return;
	}

	responses.add(DocumentMessage::StartTransaction);
	for (layer, local_stroke, local_radius) in erase_ops {
		responses.add(GraphOperationMessage::EraseVectorPaths {
			layer,
			stroke: local_stroke,
			radius: local_radius,
		});
	}
	responses.add(DocumentMessage::CommitTransaction);
}

/// Adds a styled layer for a path to be drawn in, with its origin at the position in the viewport.
fn add_layer(
	parent: LayerNodeIdentifier,
	origin: DVec2,
	options: &FreehandOptions,
	document: &DocumentMessageHandler,
	global_tool_data: &DocumentToolData,
	responses: &mut VecDeque<Message>,
) -> LayerNodeIdentifier {
	responses.add(DocumentMessage::DeselectAllLayers);

	let node_type = resolve_proto_node_type(graphene_std::vector::path::IDENTIFIER).expect("Path node does not exist");
	let nodes = vec![(NodeId(0), node_type.default_node_template())];
	let layer = graph_modification_utils::new_custom(NodeId::new(), nodes, parent, responses);

	options.drawing.apply_fill_to_new_layer(layer, global_tool_data, responses);
	options.drawing.apply_stroke_to_new_layer(layer, global_tool_data, responses);
	options.drawing.apply_stroke_order_to_new_layer(layer, responses);
	responses.add(translation_transform_set(document, layer, origin));
	layer
}

/// Continues the path through each of the positions in the layer's space, or starts it at the first of them if it has no end yet.
fn extend_path(tool_data: &mut FreehandToolData, samples: impl IntoIterator<Item = PointerSample>) {
	for sample in samples {
		let position = sample.position;
		if !position.is_finite() {
			continue;
		}
		if sample.pressure.is_some() {
			tool_data.has_pressure = true;
		}

		let previous = tool_data.drawn.last().copied();
		let repeated = previous.is_some_and(|(_, end)| position.abs_diff_eq(end, SAME_POSITION_TOLERANCE));
		if repeated {
			if let Some(last_sample) = tool_data.samples.last_mut()
				&& let Some(pressure) = sample.pressure
			{
				last_sample.pressure = Some(last_sample.pressure.map_or(pressure, |prev| prev.max(pressure)));
			}
			continue;
		}

		let id = PointId::generate();
		tool_data.deferred.push(VectorModificationType::InsertPoint { id, position });
		tool_data.drawn.push((id, position));
		tool_data.samples.push(sample);

		if let Some((end, _)) = previous {
			tool_data.deferred.push(VectorModificationType::InsertSegment {
				id: SegmentId::generate(),
				points: tool_data.directed([end, id]),
				handles: [None, None],
			});
		}
	}

	tool_data.dragged |= !tool_data.deferred.is_empty();
}

#[cfg(test)]
mod test_freehand {
	use crate::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys};
	use crate::messages::portfolio::document::graph_operation::utility_types::TransformIn;
	use crate::messages::tool::common_functionality::graph_modification_utils::{NodeGraphLayer, get_stroke_options, get_stroke_width};
	use crate::messages::tool::common_functionality::stroke_options::StrokeOptionsUpdate;
	use crate::messages::tool::tool_messages::freehand_tool::FreehandOptionsUpdate;
	use crate::test_utils::test_prelude::*;
	use glam::{DAffine2, DMat2, DVec2};
	use graphene_std::vector::VectorGeometry;
	use graphene_std::vector::style::StrokeCap;

	async fn get_vector_and_transform_list(editor: &mut EditorTestUtils) -> Vec<(VectorGeometry, DAffine2)> {
		let document = editor.active_document();
		let layers = document.metadata().all_layers();

		layers
			.filter_map(|layer| {
				let graph_layer = NodeGraphLayer::new(layer, &document.network_interface);
				// Only get layers with path nodes
				let _ = graph_layer.upstream_visible_node_id_from_name_in_layer(&DefinitionIdentifier::ProtoNode(graphene_std::vector::path::IDENTIFIER))?;

				let vector = document.network_interface.compute_modified_vector(layer)?;
				let transform = document.metadata().transform_to_viewport(layer);
				Some((vector, transform))
			})
			.collect()
	}

	fn verify_path_points(vector_and_transform_list: &[(VectorGeometry, DAffine2)], expected_captured_points: &[DVec2], tolerance: f64) -> Result<(), String> {
		assert_eq!(vector_and_transform_list.len(), 1, "There should be one item of Vector geometry");

		let (vector, transform) = vector_and_transform_list
			.iter()
			.find(|(data, _)| data.anchor_points().next().is_some())
			.ok_or("Could not find path data")?;

		let point_count = vector.anchor_points().count();
		let segment_count = vector.segment_ids().len();

		let actual_positions: Vec<DVec2> = vector.anchor_positions().iter().map(|&position| transform.transform_point2(position)).collect();

		if segment_count != point_count - 1 {
			return Err(format!("Expected segments to be one less than points, got {segment_count} segments for {point_count} points"));
		}

		if point_count != expected_captured_points.len() {
			return Err(format!("Expected {} points, got {}", expected_captured_points.len(), point_count));
		}

		for (i, (&expected, &actual)) in expected_captured_points.iter().zip(actual_positions.iter()).enumerate() {
			let distance = (expected - actual).length();
			if distance >= tolerance {
				return Err(format!("Point {i} position mismatch: expected {expected:?}, got {actual:?} (distance: {distance})"));
			}
		}

		Ok(())
	}

	#[tokio::test]
	async fn a_path_goes_everywhere_the_pointer_went_between_its_events() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::Smooth(false)).await;

		let points = [DVec2::new(100., 100.), DVec2::new(120., 160.), DVec2::new(150., 170.), DVec2::new(180., 120.)];
		editor.left_mousedown(points[0].x, points[0].y, ModifierKeys::empty()).await;
		editor.move_mouse_through(&points[1..3], points[3], ModifierKeys::empty(), MouseKeys::LEFT).await;
		editor.left_mouseup(points[3].x, points[3].y, ModifierKeys::empty()).await;

		let vector_and_transform_list = get_vector_and_transform_list(&mut editor).await;
		verify_path_points(&vector_and_transform_list, &points, 1e-6).expect("The path should go through every point");
	}

	#[tokio::test]
	async fn test_freehand_transformed_artboard() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		editor.drag_tool(ToolType::Artboard, 0., 0., 500., 500., ModifierKeys::empty()).await;

		let metadata = editor.active_document().metadata();
		let artboard = metadata.all_layers().next().unwrap();

		editor
			.handle_message(GraphOperationMessage::TransformSet {
				layer: artboard,
				transform: DAffine2::from_scale_angle_translation(DVec2::new(1.5, 0.8), 0.3, DVec2::new(10., -5.)),
				transform_in: TransformIn::Local,
				skip_rerender: false,
			})
			.await;

		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::Smooth(false)).await;

		let mouse_points = [DVec2::new(150., 100.), DVec2::new(200., 150.), DVec2::new(250., 130.), DVec2::new(300., 170.)];

		editor.drag_path(&mouse_points, ModifierKeys::empty()).await;

		let vector_and_transform_list = get_vector_and_transform_list(&mut editor).await;
		verify_path_points(&vector_and_transform_list, &mouse_points, 1.).expect("Path points verification failed");
	}

	#[tokio::test]
	async fn test_append_to_selected_layer_with_shift() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::Smooth(false)).await;

		let initial_points = [DVec2::new(100., 100.), DVec2::new(200., 200.), DVec2::new(300., 100.)];

		let first_point = initial_points[0];
		editor.move_mouse(first_point.x, first_point.y, ModifierKeys::empty(), MouseKeys::empty()).await;
		editor.left_mousedown(first_point.x, first_point.y, ModifierKeys::empty()).await;

		for &point in &initial_points[1..] {
			editor.move_mouse(point.x, point.y, ModifierKeys::empty(), MouseKeys::LEFT).await;
		}

		let last_initial_point = initial_points[initial_points.len() - 1];
		editor
			.mouseup(
				EditorPointerState {
					editor_position: last_initial_point,
					mouse_keys: MouseKeys::empty(),
					..Default::default()
				},
				ModifierKeys::empty(),
			)
			.await;

		let initial_vector_and_transform = get_vector_and_transform_list(&mut editor).await;
		assert!(!initial_vector_and_transform.is_empty(), "No vector geometry found after initial drawing");

		let (initial_vector, _) = &initial_vector_and_transform[0];
		let initial_point_count = initial_vector.anchor_points().count();
		let initial_segment_count = initial_vector.segment_ids().len();

		let existing_layer_id = {
			let document = editor.active_document();

			document.metadata().all_layers().next().unwrap()
		};

		editor
			.handle_message(NodeGraphMessage::SelectedNodesSet {
				nodes: vec![existing_layer_id.to_node()],
			})
			.await;

		let second_path_points = [DVec2::new(400., 100.), DVec2::new(500., 200.), DVec2::new(600., 100.)];

		let first_second_point = second_path_points[0];
		editor.move_mouse(first_second_point.x, first_second_point.y, ModifierKeys::SHIFT, MouseKeys::empty()).await;

		editor
			.mousedown(
				EditorPointerState {
					editor_position: first_second_point,
					mouse_keys: MouseKeys::LEFT,
					..Default::default()
				},
				ModifierKeys::SHIFT,
			)
			.await;

		for &point in &second_path_points[1..] {
			editor.move_mouse(point.x, point.y, ModifierKeys::SHIFT, MouseKeys::LEFT).await;
		}

		let last_second_point = second_path_points[second_path_points.len() - 1];
		editor
			.mouseup(
				EditorPointerState {
					editor_position: last_second_point,
					mouse_keys: MouseKeys::empty(),
					..Default::default()
				},
				ModifierKeys::SHIFT,
			)
			.await;

		let final_vector_and_transform = get_vector_and_transform_list(&mut editor).await;
		assert!(!final_vector_and_transform.is_empty(), "No vector geometry found after second drawing");

		// Verify we still have only one layer
		let layer_count = {
			let document = editor.active_document();
			document.metadata().all_layers().count()
		};
		assert_eq!(layer_count, 1, "Expected only one layer after drawing with Shift key");

		let (final_vector, _) = &final_vector_and_transform[0];
		let final_point_count = final_vector.anchor_points().count();
		let final_segment_count = final_vector.segment_ids().len();

		assert!(
			final_point_count > initial_point_count,
			"Expected more points after appending to layer, initial: {initial_point_count}, after append: {final_point_count}"
		);

		let expected_new_points = second_path_points.len();
		let expected_new_segments = expected_new_points - 1;

		assert_eq!(
			final_point_count,
			initial_point_count + expected_new_points,
			"Expected {} total points after append",
			initial_point_count + expected_new_points
		);

		assert_eq!(
			final_segment_count,
			initial_segment_count + expected_new_segments,
			"Expected {} total segments after append",
			initial_segment_count + expected_new_segments
		);
	}

	#[tokio::test]
	async fn test_line_weight_affects_stroke_width() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		editor.select_tool(ToolType::Freehand).await;

		let custom_line_weight = 5.;
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::LineWeight(custom_line_weight)),
			}))
			.await;

		let points = [DVec2::new(100., 100.), DVec2::new(200., 200.), DVec2::new(300., 100.)];

		let first_point = points[0];
		editor.move_mouse(first_point.x, first_point.y, ModifierKeys::empty(), MouseKeys::empty()).await;
		editor.left_mousedown(first_point.x, first_point.y, ModifierKeys::empty()).await;

		for &point in &points[1..] {
			editor.move_mouse(point.x, point.y, ModifierKeys::empty(), MouseKeys::LEFT).await;
		}

		let last_point = points[points.len() - 1];
		editor
			.mouseup(
				EditorPointerState {
					editor_position: last_point,
					mouse_keys: MouseKeys::empty(),
					..Default::default()
				},
				ModifierKeys::empty(),
			)
			.await;

		let document = editor.active_document();
		let layer = document.metadata().all_layers().next().unwrap();

		let stroke_width = get_stroke_width(layer, &document.network_interface);

		assert!(stroke_width.is_some(), "Stroke width should be available on the created path");

		assert_eq!(
			stroke_width.unwrap(),
			custom_line_weight,
			"Stroke width should match the custom line weight (expected {}, got {})",
			custom_line_weight,
			stroke_width.unwrap()
		);
	}

	/// An arch from (100, 300) up over (200, 200) and down to (300, 300), then a straight line back to the left, shaken by up to a pixel.
	fn shaky_arch_and_line() -> Vec<DVec2> {
		let arch = (0..=150).map(|step| DVec2::new(200., 300.) - DVec2::from_angle(f64::from(step) * std::f64::consts::PI / 150.) * 100.);
		let line = (1..=80).map(|step| DVec2::new(300. - 2. * f64::from(step), 300.));
		let shake = |(index, point): (usize, DVec2)| point + DVec2::new([0., 1., -1.][index % 3], [1., -1., 0., 1., 0.][index % 5]);
		arch.chain(line).enumerate().map(shake).collect()
	}

	#[tokio::test]
	async fn a_smoothed_path_has_a_few_curves_and_lines_with_its_corners_kept() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		let drawn = shaky_arch_and_line();
		editor.drag_path(&drawn, ModifierKeys::empty()).await;

		let layer = editor.get_selected_layer().await.unwrap();
		let document = editor.active_document();
		let vector = document.network_interface.compute_modified_vector(layer).unwrap();
		let to_viewport = document.metadata().transform_to_viewport(layer);
		let positions: Vec<DVec2> = vector.anchors().map(|(_, position)| to_viewport.transform_point2(position)).collect();

		assert!((3..=8).contains(&vector.segment_ids().len()), "{} segments", vector.segment_ids().len());
		assert!(positions.iter().any(|position| position.distance(DVec2::new(300., 300.)) < 5.), "the corner is gone: {positions:?}");
		assert!(positions.iter().any(|position| position.distance(drawn[drawn.len() - 1]) < 1e-6), "it ends elsewhere: {positions:?}");
		let lines = vector.segment_iter().filter(|(_, segment, ..)| matches!(segment, kurbo::PathSeg::Line(_))).count();
		assert_eq!(lines, 1, "only the way back is straight");
		assert_eq!(vector.smooth_pairs().len(), vector.segment_ids().len() - 2, "every anchor within the arch is smooth");

		// None of the polyline's points are left behind in the document
		let (_, modification) = document.network_interface.layer_path_node(layer).unwrap();
		let stored = serde_json::to_value(modification.unwrap()).unwrap();
		assert_eq!(stored["points"]["remove"], serde_json::json!([]));

		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(layer_count(&editor), 0, "one undo takes back the whole path");
	}

	#[tokio::test]
	async fn a_smoothed_path_goes_on_from_the_endpoint_it_was_begun_on() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		let drawn = shaky_arch_and_line();
		editor.drag_path(&drawn, ModifierKeys::empty()).await;
		let layer = editor.get_selected_layer().await.unwrap();
		let (points_before, segments_before) = point_and_segment_counts(&editor, layer);

		let end = drawn[drawn.len() - 1];
		let down: Vec<DVec2> = (0..=30).map(|step| end + DVec2::new(0., 5. * f64::from(step))).collect();
		editor.drag_path(&down, ModifierKeys::empty()).await;
		assert_eq!(layer_count(&editor), 1);
		assert_eq!(point_and_segment_counts(&editor, layer), (points_before + 1, segments_before + 1), "a straight line adds one segment");

		let (endpoints, _) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		assert_eq!(endpoints.len(), 2, "it's one open path");
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(point_and_segment_counts(&editor, layer), (points_before, segments_before));
	}

	#[tokio::test]
	async fn a_path_gone_on_with_from_its_start_stays_one_path_running_one_way() {
		for is_smooth in [true, false] {
			let mut editor = EditorTestUtils::create();
			editor.new_document().await;
			editor.select_tool(ToolType::Freehand).await;
			let drawn = shaky_arch_and_line();
			editor.drag_path(&drawn, ModifierKeys::empty()).await;
			let layer = editor.get_selected_layer().await.unwrap();

			set_freehand_option(&mut editor, FreehandOptionsUpdate::Smooth(is_smooth)).await;
			let down: Vec<DVec2> = (0..=30).map(|step| drawn[0] + DVec2::new(0., 5. * f64::from(step))).collect();
			editor.drag_path(&down, ModifierKeys::empty()).await;
			assert_eq!(layer_count(&editor), 1);

			let vector = editor.active_document().network_interface.compute_modified_vector(layer).unwrap();
			let ends = |anchor| (vector.start_connected(anchor).count(), vector.end_connected(anchor).count());
			let all: Vec<_> = vector.anchor_points().map(ends).collect();
			let count = |expected| all.iter().filter(|&&ends| ends == expected).count();
			assert_eq!((count((1, 0)), count((0, 1)), count((1, 1))), (1, 1, all.len() - 2), "smooth: {is_smooth}");
		}
	}

	#[tokio::test]
	async fn a_path_gone_on_with_too_briefly_to_smooth_is_left_as_it_was() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		let drawn = shaky_arch_and_line();
		editor.drag_path(&drawn, ModifierKeys::empty()).await;
		let layer = editor.get_selected_layer().await.unwrap();
		let before = point_and_segment_counts(&editor, layer);

		let end = drawn[drawn.len() - 1];
		editor.drag_path(&[end, end + DVec2::new(0., 2.)], ModifierKeys::empty()).await;
		assert_eq!(point_and_segment_counts(&editor, layer), before);
	}

	/// Draws an unsmoothed Freehand stroke through the given viewport positions and returns the layer it created, which the tool leaves selected.
	async fn draw_freehand_stroke(editor: &mut EditorTestUtils, points: &[DVec2]) -> LayerNodeIdentifier {
		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(editor, FreehandOptionsUpdate::Smooth(false)).await;
		editor.drag_path(points, ModifierKeys::empty()).await;
		editor.get_selected_layer().await.expect("The Freehand stroke should create and select a layer")
	}

	fn layer_count(editor: &EditorTestUtils) -> usize {
		editor.active_document().metadata().all_layers().count()
	}

	fn point_and_segment_counts(editor: &EditorTestUtils, layer: LayerNodeIdentifier) -> (usize, usize) {
		let vector = editor.active_document().network_interface.compute_modified_vector(layer).expect("Layer should have vector geometry");
		(vector.anchor_points().count(), vector.segment_ids().len())
	}

	/// The viewport positions of the layer's anchors, split into the endpoints of its open paths and every other anchor.
	fn endpoint_and_other_anchor_viewport_positions(editor: &EditorTestUtils, layer: LayerNodeIdentifier) -> (Vec<DVec2>, Vec<DVec2>) {
		let document = editor.active_document();
		let vector = document.network_interface.compute_modified_vector(layer).expect("Layer should have vector geometry");
		let transform = document.metadata().transform_to_viewport(layer);

		let endpoints: Vec<_> = vector.anchor_endpoints().collect();
		let viewport_position = |id| vector.position_from_id(id).map(|position| transform.transform_point2(position));

		let endpoint_positions = endpoints.iter().filter_map(|&id| viewport_position(id)).collect();
		let other_positions = vector.anchor_points().filter(|id| !endpoints.contains(id)).filter_map(viewport_position).collect();
		(endpoint_positions, other_positions)
	}

	const INITIAL_STROKE: [DVec2; 3] = [DVec2::new(100., 100.), DVec2::new(200., 150.), DVec2::new(300., 100.)];

	#[tokio::test]
	async fn test_extend_open_path_from_endpoint() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let (initial_point_count, initial_segment_count) = point_and_segment_counts(&editor, layer);
		assert_eq!(initial_segment_count, initial_point_count - 1, "The initial stroke should be a single open path");

		// Press just inside the snapping tolerance of an endpoint, then keep drawing
		let (endpoints, _) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		let endpoint = *endpoints.last().expect("The stroke should have endpoints");
		let continuation = [endpoint + DVec2::new(2., -2.), DVec2::new(400., 150.), DVec2::new(500., 100.)];
		editor.drag_path(&continuation, ModifierKeys::empty()).await;

		assert_eq!(layer_count(&editor), 1, "Continuing from an endpoint should not create a new layer");
		assert_eq!(editor.get_selected_layer().await, Some(layer), "The selection should be left as it was");

		let (point_count, segment_count) = point_and_segment_counts(&editor, layer);
		assert_eq!(point_count, initial_point_count + continuation.len() - 1, "Each pointer move after the press should add a point");
		assert_eq!(segment_count, point_count - 1, "The continued stroke should form a single open path");
	}

	#[tokio::test]
	async fn test_stroke_away_from_endpoint_creates_new_layer() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let initial_counts = point_and_segment_counts(&editor, layer);

		editor.drag_path(&[DVec2::new(100., 300.), DVec2::new(200., 350.), DVec2::new(300., 300.)], ModifierKeys::empty()).await;

		assert_eq!(layer_count(&editor), 2, "A stroke starting away from any endpoint should create a new layer");
		assert_eq!(point_and_segment_counts(&editor, layer), initial_counts, "The existing path should be untouched");
	}

	#[tokio::test]
	async fn test_middle_anchor_does_not_extend() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		// Four pointer positions capture three points, so the path has an anchor that is not an endpoint
		let layer = draw_freehand_stroke(&mut editor, &[DVec2::new(100., 100.), DVec2::new(200., 150.), DVec2::new(300., 100.), DVec2::new(400., 150.)]).await;
		let initial_counts = point_and_segment_counts(&editor, layer);

		let (_, other_anchors) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		let middle_anchor = *other_anchors.first().expect("The stroke should have an anchor between its endpoints");
		editor
			.drag_path(&[middle_anchor, middle_anchor + DVec2::new(0., 100.), middle_anchor + DVec2::new(0., 200.)], ModifierKeys::empty())
			.await;

		assert_eq!(layer_count(&editor), 2, "Only the endpoints of a path should be continued from");
		assert_eq!(point_and_segment_counts(&editor, layer), initial_counts, "The existing path should be untouched");
	}

	#[tokio::test]
	async fn test_closed_path_never_extends() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		editor.draw_rect(100., 100., 300., 300.).await;
		let rectangle = editor.get_selected_layer().await.expect("The rectangle should be selected");
		let (endpoints, corners) = endpoint_and_other_anchor_viewport_positions(&editor, rectangle);
		assert!(endpoints.is_empty(), "A closed path has no endpoints");
		let corner = *corners.first().expect("The rectangle should have corner anchors");

		editor.select_tool(ToolType::Freehand).await;
		editor.drag_path(&[corner, corner + DVec2::new(100., 50.), corner + DVec2::new(200., 0.)], ModifierKeys::empty()).await;

		assert_eq!(layer_count(&editor), 2, "Pressing on a closed path's anchor should start a new layer");
	}

	#[tokio::test]
	async fn test_extend_after_layer_transform() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let (initial_point_count, _) = point_and_segment_counts(&editor, layer);

		editor
			.handle_message(GraphOperationMessage::TransformSet {
				layer,
				transform: DAffine2::from_scale_angle_translation(DVec2::new(1.5, 0.8), 0.3, DVec2::new(40., -25.)),
				transform_in: TransformIn::Local,
				skip_rerender: false,
			})
			.await;

		let transform = editor.active_document().metadata().transform_to_viewport(layer);
		assert!(!transform.matrix2.abs_diff_eq(DMat2::IDENTITY, 1e-6), "The layer should be rotated and scaled");

		// Press within tolerance of where an endpoint now sits in the viewport, then keep drawing
		let (endpoints, _) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		let endpoint = *endpoints.first().expect("The stroke should have endpoints");
		let continuation = [endpoint + DVec2::new(-2., 2.), endpoint + DVec2::new(80., 60.), endpoint + DVec2::new(160., 20.)];
		editor.drag_path(&continuation, ModifierKeys::empty()).await;

		assert_eq!(layer_count(&editor), 1, "Continuing from a transformed layer's endpoint should not create a new layer");

		let (point_count, segment_count) = point_and_segment_counts(&editor, layer);
		assert_eq!(point_count, initial_point_count + continuation.len() - 1, "Each pointer move after the press should add a point");
		assert_eq!(segment_count, point_count - 1, "The continued stroke should form a single open path");

		// The new points are stored in the layer's local space, so they should sit under the pointer once transformed back to the viewport
		let document = editor.active_document();
		let vector = document.network_interface.compute_modified_vector(layer).expect("Layer should have vector geometry");
		let transform = document.metadata().transform_to_viewport(layer);
		for &pointer_position in &continuation[1..] {
			let under_pointer = vector.anchor_positions().iter().any(|&position| transform.transform_point2(position).distance(pointer_position) < 1.);
			assert!(under_pointer, "Expected a point under the pointer at {pointer_position:?}");
		}
	}

	#[tokio::test]
	async fn test_endpoint_takes_priority_over_shift_append() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let (initial_point_count, _) = point_and_segment_counts(&editor, layer);

		let (endpoints, _) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		let endpoint = *endpoints.last().expect("The stroke should have endpoints");
		let continuation = [endpoint + DVec2::new(2., 2.), DVec2::new(400., 150.), DVec2::new(500., 100.)];
		editor.drag_path(&continuation, ModifierKeys::SHIFT).await;

		assert_eq!(layer_count(&editor), 1, "Shift should keep drawing on the selected layer");

		// Appending a disconnected subpath would leave the layer with one fewer segment than a single continued path has
		let (point_count, segment_count) = point_and_segment_counts(&editor, layer);
		assert_eq!(point_count, initial_point_count + continuation.len() - 1, "Each pointer move after the press should add a point");
		assert_eq!(segment_count, point_count - 1, "Shift on an endpoint should continue the path rather than append a new subpath");
	}

	#[tokio::test]
	async fn a_click_adds_nothing_and_leaves_the_selection_and_the_step_to_undo() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let initial_counts = point_and_segment_counts(&editor, layer);

		// Away from the path's ends, with a tremble that's too small to draw with, both on its own and appending to the layer
		let press = DVec2::new(600., 500.);
		for modifier_keys in [ModifierKeys::empty(), ModifierKeys::SHIFT] {
			editor.move_mouse(press.x, press.y, modifier_keys, MouseKeys::empty()).await;
			editor.left_mousedown(press.x, press.y, modifier_keys).await;
			editor.move_mouse(press.x + 0.5, press.y, modifier_keys, MouseKeys::LEFT).await;
			assert_eq!(layer_count(&editor), 1, "Pressing should not create a layer");
			editor.left_mouseup(press.x, press.y, modifier_keys).await;
		}
		assert_eq!(layer_count(&editor), 1, "Clicking should not create a layer");
		assert_eq!(point_and_segment_counts(&editor, layer), initial_counts, "Clicking should not add to the selected layer");
		assert_eq!(editor.get_selected_layer().await, Some(layer), "Clicking should leave the selection");

		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(layer_count(&editor), 0, "The drawn path should be the step to undo");
	}

	#[tokio::test]
	async fn test_press_and_release_on_endpoint_leaves_path_unchanged() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let initial_counts = point_and_segment_counts(&editor, layer);

		let (endpoints, _) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		let endpoint = *endpoints.last().expect("The stroke should have endpoints");
		editor.move_mouse(endpoint.x, endpoint.y, ModifierKeys::empty(), MouseKeys::empty()).await;
		editor.left_mousedown(endpoint.x, endpoint.y, ModifierKeys::empty()).await;
		editor.left_mouseup(endpoint.x, endpoint.y, ModifierKeys::empty()).await;

		assert_eq!(layer_count(&editor), 1, "Releasing without moving should not create a layer");
		assert_eq!(point_and_segment_counts(&editor, layer), initial_counts, "Releasing without moving should leave the path unchanged");
	}

	#[tokio::test]
	async fn test_hidden_layer_endpoint_is_not_extended() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let initial_counts = point_and_segment_counts(&editor, layer);
		let (endpoints, _) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		let endpoint = *endpoints.first().expect("The stroke should have endpoints");

		// Where the hidden layer's endpoint would land without its transform
		let metadata = editor.active_document().metadata();
		let untransformed_endpoint = metadata
			.document_to_viewport
			.transform_point2(metadata.transform_to_viewport(layer).inverse().transform_point2(endpoint));

		editor
			.handle_message(NodeGraphMessage::ToggleVisibility {
				node_id: layer.to_node(),
				network_path: Vec::new(),
			})
			.await;
		assert_eq!(editor.get_selected_layer().await, Some(layer), "Hiding the layer should leave it selected");

		editor
			.drag_path(&[endpoint + DVec2::new(2., -2.), DVec2::new(400., 150.), DVec2::new(500., 100.)], ModifierKeys::empty())
			.await;
		assert_eq!(layer_count(&editor), 2, "A stroke at a hidden layer's endpoint should create a new layer");

		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![layer.to_node()] }).await;
		editor
			.drag_path(
				&[untransformed_endpoint, untransformed_endpoint + DVec2::new(100., 50.), untransformed_endpoint + DVec2::new(200., 0.)],
				ModifierKeys::empty(),
			)
			.await;
		assert_eq!(
			layer_count(&editor),
			3,
			"A stroke where the hidden layer's untransformed endpoint would sit should also create a new layer"
		);

		editor
			.handle_message(NodeGraphMessage::ToggleVisibility {
				node_id: layer.to_node(),
				network_path: Vec::new(),
			})
			.await;
		assert_eq!(point_and_segment_counts(&editor, layer), initial_counts, "The hidden layer should be untouched");
	}

	#[tokio::test]
	async fn test_locked_layer_endpoint_is_extended() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let layer = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let (initial_point_count, _) = point_and_segment_counts(&editor, layer);
		let (endpoints, _) = endpoint_and_other_anchor_viewport_positions(&editor, layer);
		let endpoint = *endpoints.last().expect("The stroke should have endpoints");

		editor
			.handle_message(NodeGraphMessage::ToggleLocked {
				node_id: layer.to_node(),
				network_path: Vec::new(),
			})
			.await;
		assert_eq!(editor.get_selected_layer().await, Some(layer), "Locking the layer should leave it selected");

		let continuation = [endpoint + DVec2::new(2., -2.), DVec2::new(400., 150.), DVec2::new(500., 100.)];
		editor.drag_path(&continuation, ModifierKeys::empty()).await;

		// Locking only blocks viewport picking by the Select tool, so a selected locked layer stays editable
		assert_eq!(layer_count(&editor), 1, "A selected locked layer's endpoint should still be continued from");

		let (point_count, segment_count) = point_and_segment_counts(&editor, layer);
		assert_eq!(point_count, initial_point_count + continuation.len() - 1, "Each pointer move after the press should add a point");
		assert_eq!(segment_count, point_count - 1, "The continued stroke should form a single open path");
	}

	async fn set_freehand_option(editor: &mut EditorTestUtils, options: FreehandOptionsUpdate) {
		editor.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions { options })).await;
	}

	fn stroke_cap(editor: &EditorTestUtils, layer: LayerNodeIdentifier) -> Option<StrokeCap> {
		get_stroke_options(layer, &editor.active_document().network_interface).map(|options| options.cap)
	}

	const SECOND_STROKE: [DVec2; 3] = [DVec2::new(100., 300.), DVec2::new(200., 350.), DVec2::new(300., 300.)];
	const THIRD_STROKE: [DVec2; 3] = [DVec2::new(100., 500.), DVec2::new(200., 550.), DVec2::new(300., 500.)];

	#[tokio::test]
	async fn test_mixed_stroke_selection_gives_new_strokes_the_default_stroke() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		// A stroked and an unstroked path, both selected, leave the Stroke checkbox mixed
		draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		let unstroked = draw_freehand_stroke(&mut editor, &SECOND_STROKE).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::StrokeEnabled(false)).await;
		assert!(
			get_stroke_width(unstroked, &editor.active_document().network_interface).is_none(),
			"Unticking Stroke should remove the selected path's stroke"
		);
		editor.handle_message(DocumentMessage::SelectAllLayers).await;

		let layer = draw_freehand_stroke(&mut editor, &THIRD_STROKE).await;
		let stroke_width = get_stroke_width(layer, &editor.active_document().network_interface);
		assert_eq!(
			stroke_width,
			Some(crate::consts::DEFAULT_STROKE_WIDTH),
			"A path drawn while the selection's strokes are mixed should get the tool's default stroke"
		);
	}

	#[tokio::test]
	async fn test_deselecting_returns_stroke_options_to_their_defaults() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let first = draw_freehand_stroke(&mut editor, &INITIAL_STROKE).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::Cap(StrokeCap::Round))).await;
		assert_eq!(stroke_cap(&editor, first), Some(StrokeCap::Round), "Setting the cap with a path selected should edit its stroke");

		editor.handle_message(DocumentMessage::DeselectAllLayers).await;
		let second = draw_freehand_stroke(&mut editor, &SECOND_STROKE).await;
		assert_eq!(stroke_cap(&editor, second), Some(StrokeCap::default()), "A path drawn after deselecting should get the default cap");

		// A cap set with nothing selected becomes the default, which deselecting returns to
		editor.handle_message(DocumentMessage::DeselectAllLayers).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::Cap(StrokeCap::Square))).await;
		editor.handle_message(DocumentMessage::SelectAllLayers).await;
		editor.handle_message(DocumentMessage::DeselectAllLayers).await;
		let third = draw_freehand_stroke(&mut editor, &THIRD_STROKE).await;
		assert_eq!(
			stroke_cap(&editor, third),
			Some(StrokeCap::Square),
			"A cap set with nothing selected should be the default for new paths"
		);
	}

	async fn draw_pressure_stroke(editor: &mut EditorTestUtils, points: &[(DVec2, Option<f64>)]) -> LayerNodeIdentifier {
		let &(first_pos, first_pressure) = points.first().expect("pressure stroke requires at least one point");
		let &(last_pos, last_pressure) = points.last().unwrap();

		editor
			.handle_message(InputPreprocessorMessage::PointerMove {
				editor_mouse_state: EditorPointerState {
					editor_position: first_pos,
					mouse_keys: MouseKeys::empty(),
					pressure: first_pressure,
					..Default::default()
				},
				modifier_keys: ModifierKeys::empty(),
				earlier: Vec::new(),
			})
			.await;
		editor
			.mousedown(
				EditorPointerState {
					editor_position: first_pos,
					mouse_keys: MouseKeys::LEFT,
					pressure: first_pressure,
					..Default::default()
				},
				ModifierKeys::empty(),
			)
			.await;
		for &(pos, pressure) in &points[1..] {
			editor
				.handle_message(InputPreprocessorMessage::PointerMove {
					editor_mouse_state: EditorPointerState {
						editor_position: pos,
						mouse_keys: MouseKeys::LEFT,
						pressure,
						..Default::default()
					},
					modifier_keys: ModifierKeys::empty(),
					earlier: Vec::new(),
				})
				.await;
		}
		editor
			.mouseup(
				EditorPointerState {
					editor_position: last_pos,
					mouse_keys: MouseKeys::empty(),
					pressure: last_pressure,
					..Default::default()
				},
				ModifierKeys::empty(),
			)
			.await;

		editor.get_selected_layer().await.expect("The pressure stroke should create and select a layer")
	}

	fn sample_layer_viewport_points(editor: &EditorTestUtils, layer: LayerNodeIdentifier) -> Vec<DVec2> {
		use graphene_std::vector::misc::point_to_dvec2;
		use kurbo::ParamCurve;

		let document = editor.active_document();
		let vector = document.network_interface.compute_modified_vector(layer).expect("Layer should have vector geometry");
		let to_viewport = document.metadata().transform_to_viewport(layer);
		let mut pts = Vec::new();
		for (_, segment, _, _) in vector.segment_iter() {
			for step in 0..24 {
				let t = step as f64 / 24.0;
				pts.push(to_viewport.transform_point2(point_to_dvec2(segment.eval(t))));
			}
		}
		pts
	}

	fn vertical_band_thickness(points: &[DVec2], x_min: f64, x_max: f64) -> f64 {
		let mut min_y = <f64>::INFINITY;
		let mut max_y = <f64>::NEG_INFINITY;
		for &p in points {
			if p.x >= x_min && p.x <= x_max {
				min_y = min_y.min(p.y);
				max_y = max_y.max(p.y);
			}
		}
		assert!(min_y.is_finite() && max_y.is_finite(), "No contour samples in x-band [{x_min}, {x_max}]");
		max_y - min_y
	}

	#[tokio::test]
	async fn pressure_moves_leave_the_graph_untouched_until_release_and_abort_clears_the_preview() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		let pen = |x| EditorPointerState {
			editor_position: DVec2::new(x, 100.),
			mouse_keys: MouseKeys::LEFT,
			pressure: Some(0.65),
			..Default::default()
		};
		editor.move_mouse(40., 100., ModifierKeys::empty(), MouseKeys::empty()).await;
		editor.mousedown(pen(40.), ModifierKeys::empty()).await;
		let mut hash = None;
		for x in [80., 120., 160.] {
			editor
				.handle_message(InputPreprocessorMessage::PointerMove {
					editor_mouse_state: pen(x),
					modifier_keys: ModifierKeys::empty(),
					earlier: Vec::new(),
				})
				.await;
			assert_eq!(layer_count(&editor), 1);
			let current = editor.active_document().current_hash();
			assert_eq!(*hash.get_or_insert(current), current);
		}
		editor.handle_message(ToolMessage::Freehand(super::FreehandToolMessage::Abort)).await;
		assert_eq!(layer_count(&editor), 0);
	}

	#[tokio::test]
	async fn pressure_curves_on_same_trajectory_produce_closed_variable_width_contours() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::LineWeight(24.0))).await;

		let make_points = |y: f64, pressure_fn: &dyn Fn(f64) -> Option<f64>| -> Vec<(DVec2, Option<f64>)> {
			(0..=40)
				.map(|i| {
					let t = i as f64 / 40.0;
					(DVec2::new(40.0 + t * 240.0, y), pressure_fn(t))
				})
				.collect()
		};

		let constant_layer = draw_pressure_stroke(&mut editor, &make_points(60.0, &|_| Some(0.5))).await;
		let spindle_layer = draw_pressure_stroke(&mut editor, &make_points(140.0, &|t| Some(0.1 + 0.9 * (t * std::f64::consts::PI).sin()))).await;
		let taper_layer = draw_pressure_stroke(&mut editor, &make_points(220.0, &|t| Some(1.0 - 0.9 * t))).await;

		for layer in [constant_layer, spindle_layer, taper_layer] {
			let document = editor.active_document();
			let vector = document.network_interface.compute_modified_vector(layer).expect("contour vector");
			assert_eq!(vector.anchor_endpoints().count(), 0, "variable-width contour must be strictly closed");
			assert!(vector.anchor_points().count() >= 4, "contour must have at least 4 anchors");
			assert_eq!(vector.segment_ids().len(), vector.anchor_points().count(), "closed loop has equal segments and anchors");
			assert!(vector.anchor_positions().iter().all(|p| p.is_finite()), "all contour anchors must be finite");
			assert!(get_stroke_width(layer, &document.network_interface).is_none(), "pressure contour should be filled without an outer stroke");

			let (_, modification) = document.network_interface.layer_path_node(layer).unwrap();
			let stored = serde_json::to_value(modification.unwrap()).unwrap();
			assert_eq!(stored["points"]["remove"], serde_json::json!([]), "preview polyline points should not be left behind");
		}

		let constant_pts = sample_layer_viewport_points(&editor, constant_layer);
		let c_left = vertical_band_thickness(&constant_pts, 65.0, 95.0);
		let c_mid = vertical_band_thickness(&constant_pts, 145.0, 175.0);
		let c_right = vertical_band_thickness(&constant_pts, 225.0, 255.0);
		assert!((c_left - c_mid).abs() < 1.0 && (c_mid - c_right).abs() < 1.0, "constant widths: {c_left}, {c_mid}, {c_right}");

		let spindle_pts = sample_layer_viewport_points(&editor, spindle_layer);
		let s_left = vertical_band_thickness(&spindle_pts, 50.0, 70.0);
		let s_mid = vertical_band_thickness(&spindle_pts, 145.0, 175.0);
		let s_right = vertical_band_thickness(&spindle_pts, 250.0, 270.0);
		assert!(s_mid > s_left * 1.8 && s_mid > s_right * 1.8, "spindle widths: {s_left}, {s_mid}, {s_right}");

		let taper_pts = sample_layer_viewport_points(&editor, taper_layer);
		let t_left = vertical_band_thickness(&taper_pts, 50.0, 75.0);
		let t_mid = vertical_band_thickness(&taper_pts, 145.0, 175.0);
		let t_right = vertical_band_thickness(&taper_pts, 245.0, 270.0);
		assert!(t_left > t_mid * 1.2 && t_mid > t_right * 1.4, "taper widths: {t_left}, {t_mid}, {t_right}");
	}

	#[tokio::test]
	async fn pressure_contour_supports_anchor_editing_and_single_step_undo_redo() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::LineWeight(20.0))).await;

		let stroke: Vec<(DVec2, Option<f64>)> = (0..=30)
			.map(|i| {
				let t = i as f64 / 30.0;
				(DVec2::new(50.0 + t * 200.0, 150.0), Some(0.2 + 0.8 * (t * std::f64::consts::PI).sin()))
			})
			.collect();
		let layer = draw_pressure_stroke(&mut editor, &stroke).await;
		assert_eq!(layer_count(&editor), 1);

		let (anchor_id, original_pos) = {
			let vector = editor.active_document().network_interface.compute_modified_vector(layer).unwrap();
			vector.anchors().next().expect("contour should have anchors")
		};

		// Move a contour anchor in a single transaction, verify movement, then undo & redo.
		editor.handle_message(DocumentMessage::StartTransaction).await;
		editor
			.handle_message(GraphOperationMessage::Vector {
				layer,
				modification_type: graphene_std::vector::VectorModificationType::ApplyPointDelta {
					point: anchor_id,
					delta: DVec2::new(0.0, -15.0),
				},
			})
			.await;
		editor.handle_message(DocumentMessage::CommitTransaction).await;

		let moved_pos = editor
			.active_document()
			.network_interface
			.compute_modified_vector(layer)
			.unwrap()
			.position_from_id(anchor_id)
			.unwrap();
		assert!(moved_pos.abs_diff_eq(original_pos + DVec2::new(0.0, -15.0), 1e-6));

		editor.handle_message(DocumentMessage::Undo).await;
		let undone_pos = editor
			.active_document()
			.network_interface
			.compute_modified_vector(layer)
			.unwrap()
			.position_from_id(anchor_id)
			.unwrap();
		assert!(undone_pos.abs_diff_eq(original_pos, 1e-6), "one undo should restore the edited contour anchor");

		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(layer_count(&editor), 0, "a second undo should remove the entire pressure contour stroke in one step");

		editor.handle_message(DocumentMessage::Redo).await;
		assert_eq!(layer_count(&editor), 1, "redo should restore the pressure contour stroke");
	}

	#[tokio::test]
	async fn disabling_pressure_width_falls_back_to_uniform_open_stroke() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::PressureWidth(false)).await;

		let stroke: Vec<(DVec2, Option<f64>)> = (0..=20)
			.map(|i| {
				let t = i as f64 / 20.0;
				(DVec2::new(50.0 + t * 180.0, 120.0), Some(0.2 + 0.8 * t))
			})
			.collect();
		let layer = draw_pressure_stroke(&mut editor, &stroke).await;

		let document = editor.active_document();
		let vector = document.network_interface.compute_modified_vector(layer).unwrap();
		assert_eq!(vector.anchor_endpoints().count(), 2, "with pressure_width disabled, stroke should remain an open centerline");
		assert!(get_stroke_width(layer, &document.network_interface).is_some(), "open fallback should keep its uniform stroke");
	}

	#[tokio::test]
	async fn crossing_strokes_split_into_independent_filled_regions_with_seamless_shared_boundary_undo_and_round_trip() {
		use crate::messages::portfolio::document::storage_tests::test_support::round_trip_through_gdd;
		use graphene_std::color::SRGBA8;
		use graphene_std::vector::{HandleId, VectorModificationType, max_shared_boundary_gap, shared_boundary_segments};

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::Smooth(false)).await;
		set_freehand_option(&mut editor, FreehandOptionsUpdate::SplitIntersections(true)).await;

		// 1. Draw a closed square-like stroke (100,100) -> (300,100) -> (300,300) -> (100,300) -> (100,100)
		let loop_points = [
			DVec2::new(100., 100.),
			DVec2::new(300., 100.),
			DVec2::new(300., 300.),
			DVec2::new(100., 300.),
			DVec2::new(100., 100.),
		];
		editor.drag_path(&loop_points, ModifierKeys::empty()).await;
		assert_eq!(layer_count(&editor), 1);

		let layer = editor.active_document().metadata().all_layers().next().unwrap();
		editor
			.handle_message(NodeGraphMessage::SelectedNodesSet {
				nodes: vec![layer.to_node()],
			})
			.await;

		// Snapshot before crossing stroke (for undo check later)
		let before_regions_count = {
			let vector = editor.active_document().network_interface.compute_modified_vector(layer).unwrap();
			vector.construct_face_regions().len()
		};
		assert_eq!(before_regions_count, 1, "closed loop alone should form 1 region");

		// 2. Append a crossing vertical stroke with Shift: x=200 from y=80 to y=320
		let chord_points = [DVec2::new(200., 80.), DVec2::new(200., 320.)];
		editor.drag_path(&chord_points, ModifierKeys::SHIFT).await;
		assert_eq!(layer_count(&editor), 1, "Shift-append keeps everything on one vector layer");

		// Verify automatic intersection splitting created 2 adjacent regions sharing an interior boundary
		let (regions, shared_seg, shared_anchor, to_viewport) = {
			let document = editor.active_document();
			let vector = document.network_interface.compute_modified_vector(layer).unwrap();
			let regions = vector.construct_face_regions();
			assert_eq!(regions.len(), 2, "crossing stroke should split square into 2 adjacent regions");
			let shared = shared_boundary_segments(&regions[0], &regions[1]);
			assert_eq!(shared.len(), 1, "the two regions must share a single interior boundary segment");
			let shared_seg = shared[0];
			let (shared_anchor, _, _) = vector.segment_points_from_id(shared_seg).unwrap();
			assert!(
				max_shared_boundary_gap(&vector.vector, &vector.paths) < 1e-12,
				"initial shared boundary must have zero gap"
			);
			let to_viewport = document.metadata().transform_to_viewport(layer);
			(regions, shared_seg, shared_anchor, to_viewport)
		};

		let face_a = regions[0].id;
		let face_b = regions[1].id;
		let click_a = to_viewport.transform_point2(regions[0].interior_point);
		let click_b = to_viewport.transform_point2(regions[1].interior_point);

		// 3. Fill each adjacent region independently with FillTool
		editor.select_primary_color(Color::RED).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, click_a, ModifierKeys::empty()).await;
		editor.select_primary_color(Color::BLUE).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, click_b, ModifierKeys::empty()).await;

		let check_fills = |ni: &crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface, expected_a: Option<Color>, expected_b: Option<Color>| {
			let (_, modification) = ni.layer_path_node(layer).expect("path node");
			let fills = modification.expect("vector modification").region_fills();
			assert_eq!(fills.get(&face_a).copied().map(SRGBA8::from), expected_a.map(SRGBA8::from), "Face A fill mismatch");
			assert_eq!(fills.get(&face_b).copied().map(SRGBA8::from), expected_b.map(SRGBA8::from), "Face B fill mismatch");
		};
		check_fills(&editor.active_document().network_interface, Some(Color::RED), Some(Color::BLUE));

		// 4. Drag shared boundary anchor AND bend shared handle -> verify 0 gap and stable independent fills
		editor.handle_message(DocumentMessage::StartTransaction).await;
		editor
			.handle_message(GraphOperationMessage::VectorEdits {
				layer,
				modification_types: vec![
					VectorModificationType::ApplyPointDelta {
						point: shared_anchor,
						delta: DVec2::new(20.0, 0.0),
					},
					VectorModificationType::SetHandlePosition {
						handle: HandleId::primary(shared_seg),
						relative_position: DVec2::new(35.0, 40.0),
					},
					VectorModificationType::SetHandlePosition {
						handle: HandleId::end(shared_seg),
						relative_position: DVec2::new(-30.0, -35.0),
					},
				],
			})
			.await;
		editor.handle_message(DocumentMessage::CommitTransaction).await;

		{
			let vector = editor.active_document().network_interface.compute_modified_vector(layer).unwrap();
			let edited_regions = vector.construct_face_regions();
			assert_eq!(edited_regions.len(), 2, "both adjacent regions stay closed after dragging shared boundary");
			assert!(edited_regions.iter().any(|r| r.id == face_a), "Face A ID preserved after drag");
			assert!(edited_regions.iter().any(|r| r.id == face_b), "Face B ID preserved after drag");
			assert!(
				max_shared_boundary_gap(&vector.vector, &vector.paths) < 1e-12,
				"shared curved boundary must remain strictly seamless with zero gap"
			);
		}
		check_fills(&editor.active_document().network_interface, Some(Color::RED), Some(Color::BLUE));

		// Verify graph evaluation succeeds and exposes per-region fills on the evaluated vector item
		editor.eval_graph_until_finished().await.expect("graph evaluation with region fills should succeed");
		{
			let item = editor.active_document().metadata().layer_vector_data.get(&layer).expect("evaluated vector item");
			let region_fills = item
				.attribute::<graphene_std::vector::RegionFills>(graphene_std::list::ATTR_REGION_FILLS)
				.expect("evaluated vector should carry ATTR_REGION_FILLS");
			assert_eq!(region_fills.get(face_a).map(SRGBA8::from), Some(SRGBA8::from(Color::RED)));
			assert_eq!(region_fills.get(face_b).map(SRGBA8::from), Some(SRGBA8::from(Color::BLUE)));
		}

		// 5. Round-trip persistence: both GDD and legacy JSON preserve topology, region fills, and point editability
		let verify_reopened_interface = |ni: &crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface, label: &str| {
			check_fills(ni, Some(Color::RED), Some(Color::BLUE));
			let (_, reopened_mod) = ni.layer_path_node(layer).unwrap_or_else(|| panic!("{label}: path node missing"));
			let mut reopened_mod = reopened_mod.unwrap_or_else(|| panic!("{label}: modification missing")).clone();
			let mut reopened_vec = graphene_std::vector::Vector::default();
			let mut reopened_paths = graphene_std::list::List::new();
			reopened_mod.apply(&mut reopened_vec, &mut reopened_paths);
			let reopened_regions = reopened_vec.construct_face_regions(&reopened_paths);
			assert_eq!(reopened_regions.len(), 2, "{label}: expected 2 preserved face regions");
			assert!(reopened_regions.iter().any(|r| r.id == face_a), "{label}: Face A ID preserved");
			assert!(reopened_regions.iter().any(|r| r.id == face_b), "{label}: Face B ID preserved");
			assert!(max_shared_boundary_gap(&reopened_vec, &reopened_paths) < 1e-12, "{label}: zero gap on reopen");
			assert!(reopened_vec.index_of_point_id(shared_anchor).is_some(), "{label}: shared anchor editable");

			// Confirm point-by-point editing continues to work seamlessly after reopen
			reopened_mod.modify(&VectorModificationType::ApplyPointDelta {
				point: shared_anchor,
				delta: DVec2::new(-5.0, 7.0),
			});
			let mut post_edit_vec = graphene_std::vector::Vector::default();
			let mut post_edit_paths = graphene_std::list::List::new();
			reopened_mod.apply(&mut post_edit_vec, &mut post_edit_paths);
			assert_eq!(post_edit_vec.construct_face_regions(&post_edit_paths).len(), 2, "{label}: post-reopen edit keeps both faces");
			assert!(max_shared_boundary_gap(&post_edit_vec, &post_edit_paths) < 1e-12, "{label}: post-reopen edit keeps zero gap");
		};

		let gdd_reopened = round_trip_through_gdd(editor.active_document()).await.rebuilt;
		verify_reopened_interface(&gdd_reopened, "GDD");

		let legacy_json = editor.active_document().serialize_document();
		let legacy_doc = DocumentMessageHandler::deserialize_document(&legacy_json).expect("deserialize legacy JSON");
		verify_reopened_interface(&legacy_doc.network_interface, "legacy JSON");

		// 6. Single-step Undo & Redo: undo boundary drag, undo Face B fill, undo Face A fill, undo crossing split
		editor.handle_message(DocumentMessage::Undo).await; // undo boundary drag
		check_fills(&editor.active_document().network_interface, Some(Color::RED), Some(Color::BLUE));

		editor.handle_message(DocumentMessage::Undo).await; // undo Face B fill
		check_fills(&editor.active_document().network_interface, Some(Color::RED), None);

		editor.handle_message(DocumentMessage::Undo).await; // undo Face A fill
		check_fills(&editor.active_document().network_interface, None, None);

		editor.handle_message(DocumentMessage::Undo).await; // undo crossing stroke + intersection split in one step
		{
			let vector = editor.active_document().network_interface.compute_modified_vector(layer).unwrap();
			assert_eq!(
				vector.construct_face_regions().len(),
				1,
				"single undo of crossing stroke must restore pre-split single-region contour"
			);
		}

		// Redo back through split, Face A fill, Face B fill, and shared boundary edit
		for _ in 0..4 {
			editor.handle_message(DocumentMessage::Redo).await;
		}
		check_fills(&editor.active_document().network_interface, Some(Color::RED), Some(Color::BLUE));
		{
			let vector = editor.active_document().network_interface.compute_modified_vector(layer).unwrap();
			assert_eq!(vector.construct_face_regions().len(), 2, "redo must restore split regions");
			assert!(max_shared_boundary_gap(&vector.vector, &vector.paths) < 1e-12);
		}
	}

	#[tokio::test]
	async fn vector_eraser_splits_stroke_preserves_style_and_undoes_redoes_and_reopens_editable() {
		use super::{FreehandMode, FreehandOptionsUpdate, FreehandToolMessage};
		use graphene_std::vector::VectorModificationType;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;

		// Configure a distinct stroke width & disable smoothing so original path geometry is exact.
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::Smooth(false),
			}))
			.await;
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::LineWeight(6.5)),
			}))
			.await;

		// Draw two horizontal strokes on separate layers: top at y=100 (will be erased), bottom at y=220 (untouched).
		editor.drag_path(&[DVec2::new(50., 100.), DVec2::new(250., 100.)], ModifierKeys::empty()).await;
		editor.drag_path(&[DVec2::new(50., 220.), DVec2::new(250., 220.)], ModifierKeys::empty()).await;

		// Deselect all so eraser operates across all visible unlocked path layers, verifying selective hit behavior.
		editor.handle_message(DocumentMessage::DeselectAllLayers).await;

		let layers: Vec<LayerNodeIdentifier> = editor.active_document().metadata().all_layers().collect();
		assert_eq!(layers.len(), 2);

		let snapshot_layer_points = |doc: &DocumentMessageHandler, layer: LayerNodeIdentifier| -> Vec<DVec2> {
			let vec = doc.network_interface.compute_modified_vector(layer).unwrap();
			let tf = doc.metadata().transform_to_viewport(layer);
			let mut pts: Vec<DVec2> = vec.anchor_positions().iter().map(|&p| tf.transform_point2(p)).collect();
			pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
			pts
		};

		let (top_layer, bottom_layer) = {
			let doc = editor.active_document();
			let y0 = snapshot_layer_points(doc, layers[0])[0].y;
			if (y0 - 100.0).abs() < 1.0 { (layers[0], layers[1]) } else { (layers[1], layers[0]) }
		};

		let orig_top_points = snapshot_layer_points(editor.active_document(), top_layer);
		let orig_bottom_points = snapshot_layer_points(editor.active_document(), bottom_layer);
		let orig_top_stroke_width = get_stroke_width(top_layer, &editor.active_document().network_interface).expect("top stroke width");
		assert!((orig_top_stroke_width - 6.5).abs() < 1e-6);

		// Switch Freehand into Vector Eraser mode with 15 px radius and swipe vertically across x=150 on the top line only.
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::Mode(FreehandMode::VectorEraser),
			}))
			.await;
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::EraserRadius(15.0),
			}))
			.await;

		editor.drag_path(&[DVec2::new(150., 70.), DVec2::new(150., 130.)], ModifierKeys::empty()).await;

		// Top layer is split into 2 segments with a ~30 px gap centered at x=150, keeping its 6.5 px stroke style.
		{
			let doc = editor.active_document();
			let top_vec = doc.network_interface.compute_modified_vector(top_layer).unwrap();
			assert_eq!(top_vec.segment_ids().len(), 2, "erased line must split into 2 remaining segments");
			let erased_pts = snapshot_layer_points(doc, top_layer);
			assert_eq!(erased_pts.len(), 4);
			assert!((erased_pts[0].x - 50.0).abs() < 1e-3);
			assert!((erased_pts[1].x - 135.0).abs() < 1e-3, "left cut boundary expected at x=135, got {}", erased_pts[1].x);
			assert!((erased_pts[2].x - 165.0).abs() < 1e-3, "right cut boundary expected at x=165, got {}", erased_pts[2].x);
			assert!((erased_pts[3].x - 250.0).abs() < 1e-3);

			let post_stroke_width = get_stroke_width(top_layer, &doc.network_interface).expect("preserved stroke width");
			assert!((post_stroke_width - 6.5).abs() < 1e-6, "vector eraser must preserve layer stroke style");

			// Bottom layer was untouched.
			let bottom_vec = doc.network_interface.compute_modified_vector(bottom_layer).unwrap();
			assert_eq!(bottom_vec.segment_ids().len(), 1);
			assert_eq!(snapshot_layer_points(doc, bottom_layer), orig_bottom_points);
		}

		// Save & reopen preserves the erased split geometry and keeps remaining anchors point-by-point editable.
		let serialized = editor.active_document().serialize_document();
		let reopened = DocumentMessageHandler::deserialize_document(&serialized).expect("deserialize erased document");
		{
			let (_, reopened_mod) = reopened.network_interface.layer_path_node(top_layer).expect("reopened top path node");
			let mut reopened_mod = reopened_mod.expect("reopened top modification").clone();
			let mut vec = graphene_std::vector::Vector::default();
			let mut paths = graphene_std::list::List::new();
			reopened_mod.apply(&mut vec, &mut paths);
			assert_eq!(vec.segment_ids(&paths).len(), 2, "reopened erased layer must retain 2 subsegments");

			let anchor = vec.anchor_points(&paths).next().expect("editable anchor after reopen");
			let before_pos = vec.position(vec.index_of_point_id(anchor).unwrap() as usize).unwrap();
			reopened_mod.modify(&VectorModificationType::ApplyPointDelta {
				point: anchor,
				delta: DVec2::new(4.0, -3.0),
			});
			let mut edited_vec = graphene_std::vector::Vector::default();
			let mut edited_paths = graphene_std::list::List::new();
			reopened_mod.apply(&mut edited_vec, &mut edited_paths);
			let after_pos = edited_vec.position(edited_vec.index_of_point_id(anchor).unwrap() as usize).unwrap();
			assert!((after_pos - (before_pos + DVec2::new(4.0, -3.0))).length() < 1e-9);
		}

		// Single-step Undo restores the exact original path point-for-point!
		editor.handle_message(DocumentMessage::Undo).await;
		{
			let doc = editor.active_document();
			let top_vec = doc.network_interface.compute_modified_vector(top_layer).unwrap();
			assert_eq!(top_vec.segment_ids().len(), 1, "single undo must restore original single segment");
			let restored_pts = snapshot_layer_points(doc, top_layer);
			assert_eq!(restored_pts.len(), orig_top_points.len());
			for (orig, restored) in orig_top_points.iter().zip(&restored_pts) {
				assert!(orig.distance(*restored) < 1e-9, "undo must restore exact original anchor positions");
			}
		}

		// Single-step Redo re-applies the erasure cleanly.
		editor.handle_message(DocumentMessage::Redo).await;
		{
			let doc = editor.active_document();
			let top_vec = doc.network_interface.compute_modified_vector(top_layer).unwrap();
			assert_eq!(top_vec.segment_ids().len(), 2, "single redo must re-split erased segment");
		}
	}
}
