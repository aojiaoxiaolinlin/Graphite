use super::tool_prelude::*;
use crate::messages::portfolio::document::overlays::utility_types::OverlayContext;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{InputConnector, NodeNetworkInterface};
use crate::messages::tool::common_functionality::color_selector::solid;
use crate::messages::tool::common_functionality::graph_modification_utils::{
	NodeGraphLayer, get_upstream_color_value_node_id, gradient_chain_target_input, paint_target_layer, replaceable_paint_chain,
};
use graphene_std::color::SRGBA8;
use graphene_std::raster::color::Color;
use graphene_std::vector::misc::dvec2_to_point;
use graphene_std::vector::style::FillChoice;
use graphene_std::vector::vector::{DEFAULT_GAP_CLOSING_TOLERANCE, face_region_at_point_with_gap_closing};
use graphene_std::vector::{DEFAULT_TOPOLOGY_TOLERANCE, FaceRegion, VectorModificationType};
use kurbo::{BezPath, DEFAULT_ACCURACY, Rect, Shape};

#[derive(ExtractField)]
pub struct FillTool {
	fsm_state: FillToolFsmState,
	primary_color: Color,
	options: FillOptions,
}

impl Default for FillTool {
	fn default() -> Self {
		Self {
			fsm_state: FillToolFsmState::default(),
			primary_color: Color::default(),
			options: FillOptions::default(),
		}
	}
}

#[derive(Clone, Copy, Debug)]
pub struct FillOptions {
	/// Maximum gap width (in viewport pixels) automatically bridged between open linework endpoints
	/// when clicking inside a nearly closed contour. Set to `0.0` to disable gap closing.
	gap_closing: f64,
}

impl Default for FillOptions {
	fn default() -> Self {
		Self {
			gap_closing: DEFAULT_GAP_CLOSING_TOLERANCE,
		}
	}
}

#[impl_message(Message, ToolMessage, Fill)]
#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(PartialEq, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum FillToolMessage {
	// Standard messages
	Abort,
	WorkingColorChanged,
	Overlays { context: OverlayContext },

	// Tool-specific messages
	PointerMove,
	PointerUp,
	FillPrimaryColor,
	FillSecondaryColor,
	SetColor { color: Option<Color> },
	UpdateOptions { options: FillOptionsUpdate },
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(PartialEq, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum FillOptionsUpdate {
	GapClosing(f64),
}

impl ToolMetadata for FillTool {
	fn icon_name(&self) -> String {
		"GeneralFillTool".into()
	}
	fn tooltip_label(&self) -> String {
		"Fill Tool".into()
	}
	fn tooltip_description(&self) -> String {
		"Fills the vector layer under the pointer, or a selected blank layer, with the primary working color, or the secondary with Shift. Image layers are left alone.".into()
	}
	fn tool_type(&self) -> crate::messages::tool::utility_types::ToolType {
		ToolType::Fill
	}
}

impl ToolEditTarget for FillTool {
	fn edit_target(&self) -> EditTarget {
		// Exact for a selected layer painted whole, which a click reaches through the selection, while geometry is filled on whichever layer is clicked
		EditTarget::FirstApplicable(vec![EditTarget::proto_node(graphene_std::math_nodes::color::IDENTIFIER, Insertion::Never), EditTarget::fill()])
	}
}

impl ToolGuideGrabbing for FillTool {}

impl ToolContextMenu for FillTool {
	fn context_menu_available(&self) -> bool {
		matches!(self.fsm_state, FillToolFsmState::Ready)
	}
}

impl LayoutHolder for FillTool {
	fn layout(&self) -> Layout {
		let widgets = vec![
			ColorInput::new(FillChoice::<SRGBA8>::from(&solid(self.primary_color)))
				.allow_none(false)
				.narrow(true)
				.tooltip_label("Fill Color")
				.tooltip_description("The primary working color, which clicking fills with. Shift-clicking fills with the secondary working color instead.")
				.on_update(|color: &ColorInput| {
					FillToolMessage::SetColor {
						color: color.value.as_solid().map(Color::from),
					}
					.into()
				})
				.widget_instance(),
			Separator::new(SeparatorStyle::Unrelated).widget_instance(),
			NumberInput::new(Some(self.options.gap_closing))
				.label("Gap Closing")
				.tooltip_label("Gap Closing")
				.tooltip_description("Automatically closes small gaps between hand-drawn line endpoints up to this distance before filling. Set to 0 px to require strictly closed paths.")
				.min(0.)
				.max(100.)
				.unit(" px")
				.on_update(|number_input: &NumberInput| {
					FillToolMessage::UpdateOptions {
						options: FillOptionsUpdate::GapClosing(number_input.value.unwrap_or(0.).clamp(0., 100.)),
					}
					.into()
				})
				.widget_instance(),
		];
		Layout(vec![LayoutGroup::row(widgets)])
	}
}

#[message_handler_data]
impl<'a> MessageHandler<ToolMessage, &mut ToolActionMessageContext<'a>> for FillTool {
	fn process_message(&mut self, message: ToolMessage, responses: &mut VecDeque<Message>, context: &mut ToolActionMessageContext<'a>) {
		// User picked a color in the control bar: push it to the global primary working color (no tool-local customization)
		if let ToolMessage::Fill(FillToolMessage::SetColor { color: Some(color) }) = &message {
			responses.add(ToolMessage::SelectWorkingColor { color: *color, primary: true });
			return;
		}

		if let ToolMessage::Fill(FillToolMessage::UpdateOptions { options }) = message {
			match options {
				FillOptionsUpdate::GapClosing(tolerance) => {
					self.options.gap_closing = if tolerance.is_finite() { tolerance.clamp(0., 100.) } else { 0. };
				}
			}
			self.send_layout(responses, LayoutTarget::ToolOptions);
			responses.add(OverlaysMessage::Draw);
			return;
		}

		// Mirror the global primary working color into the control bar's color swatch
		if matches!(message, ToolMessage::Fill(FillToolMessage::WorkingColorChanged)) {
			let new_color = context.global_tool_data.primary_color;
			if self.primary_color != new_color {
				self.primary_color = new_color;
				self.send_layout(responses, LayoutTarget::ToolOptions);
			}
		}

		self.fsm_state.process_event(message, &mut (), context, &self.options, responses, true);
	}
	fn actions(&self) -> ActionList {
		match self.fsm_state {
			FillToolFsmState::Ready => actions!(FillToolMessageDiscriminant;
				FillPrimaryColor,
				FillSecondaryColor,
				PointerMove,
			),
			FillToolFsmState::Filling => actions!(FillToolMessageDiscriminant;
				PointerMove,
				PointerUp,
				Abort,
			),
		}
	}
}

impl ToolTransition for FillTool {
	fn event_to_message_map(&self) -> EventToMessageMap {
		EventToMessageMap {
			tool_abort: Some(FillToolMessage::Abort.into()),
			working_color_changed: Some(FillToolMessage::WorkingColorChanged.into()),
			overlay_provider: Some(|context| FillToolMessage::Overlays { context }.into()),
			..Default::default()
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FillToolFsmState {
	#[default]
	Ready,
	// Implemented as a fake dragging state that can be used to abort unwanted fills
	Filling,
}

impl Fsm for FillToolFsmState {
	type ToolData = ();
	type ToolOptions = FillOptions;

	fn transition(
		self,
		event: ToolMessage,
		_tool_data: &mut Self::ToolData,
		handler_data: &mut ToolActionMessageContext,
		tool_options: &Self::ToolOptions,
		responses: &mut VecDeque<Message>,
	) -> Self {
		let ToolActionMessageContext {
			document,
			global_tool_data,
			input,
			viewport,
			..
		} = handler_data;

		let ToolMessage::Fill(event) = event else { return self };
		match (self, event) {
			(_, FillToolMessage::Overlays { context: mut overlay_context }) => {
				// Choose the color to preview
				let use_secondary = input.keyboard.get(Key::Shift as usize);
				let preview_color = if use_secondary { global_tool_data.secondary_color } else { global_tool_data.primary_color };

				// Pattern the layer (or the specific planar face under the pointer on a branching/gap-closed mesh) that the fill would land on, except a raster layer a click skips
				if let Some((layer, hovered_face)) = fill_target_layer_or_face(document, input, viewport, tool_options.gap_closing)
					&& !NodeGraphLayer::is_raster_layer(layer, &mut document.network_interface)
				{
					let color_hex = SRGBA8::from(preview_color).to_css_hex();

					if let Some(target) = hovered_face {
						overlay_context.fill_path_pattern(&target.face.path, document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface), &color_hex);
					} else if paints_whole_expanse(layer, &document.network_interface) {
						let expanse = whole_expanse_rect(layer, document, overlay_context.viewport.size().into_dvec2());
						overlay_context.fill_path_pattern(&expanse, DAffine2::IDENTITY, &color_hex);
					} else {
						let mut outline = BezPath::new();
						for path in document.metadata().layer_outline(layer) {
							outline.extend(path.elements().iter().copied());
						}
						overlay_context.fill_path_pattern(&outline, document.metadata().transform_to_viewport(layer), &color_hex);
					}
				}

				self
			}
			(_, FillToolMessage::PointerMove | FillToolMessage::WorkingColorChanged) => {
				// Generate the hover outline
				responses.add(OverlaysMessage::Draw);
				self
			}
			(FillToolFsmState::Ready, color_event) => {
				let Some((layer_identifier, target_face)) = fill_target_layer_or_face(document, input, viewport, tool_options.gap_closing) else { return self };

				// A whole-expanse color chain (existing, or newly started on a blank layer) routes to its 'Color' node; geometry gets its Fill set
				let route_to_color_chain = routes_to_color_chain(layer_identifier, &document.network_interface);

				// If the layer is a raster layer, don't fill it, wait till the flood fill tool is implemented
				if NodeGraphLayer::is_raster_layer(layer_identifier, &mut document.network_interface) {
					return self;
				}
				let color = match color_event {
					FillToolMessage::FillPrimaryColor => global_tool_data.primary_color,
					FillToolMessage::FillSecondaryColor => global_tool_data.secondary_color,
					_ => return self,
				};

				// Left open until the release, so Esc or right-click while the button is held can still roll the fill back
				responses.add(DocumentMessage::StartTransaction);
				if let Some(target) = target_face {
					if let Some(local_gap_tol) = target.gap_closing_local_tolerance {
						responses.add(GraphOperationMessage::CloseVectorGapsAndFillRegion {
							layer: layer_identifier,
							gap_tolerance: local_gap_tol,
							local_point: target.local_point,
							color,
						});
					} else {
						responses.add(GraphOperationMessage::Vector {
							layer: layer_identifier,
							modification_type: VectorModificationType::SetRegionFill {
								region: target.face.id,
								color: Some(color),
							},
						});
					}
				} else if route_to_color_chain {
					responses.add(GraphOperationMessage::ColorValueSet { layer: layer_identifier, color });
				} else {
					responses.add(GraphOperationMessage::FillColorSet {
						layer: layer_identifier,
						color: Some(color),
					});
				}

				FillToolFsmState::Filling
			}
			(FillToolFsmState::Filling, FillToolMessage::PointerUp) => {
				responses.add(DocumentMessage::EndTransaction);

				FillToolFsmState::Ready
			}
			(FillToolFsmState::Filling, FillToolMessage::Abort) => {
				responses.add(DocumentMessage::AbortTransaction);

				FillToolFsmState::Ready
			}
			_ => self,
		}
	}

	fn update_hints(&self, responses: &mut VecDeque<Message>) {
		let hint_data = match self {
			FillToolFsmState::Ready => HintData(vec![HintGroup(vec![
				HintInfo::mouse(MouseMotion::Lmb, "Fill with Primary"),
				HintInfo::keys([Key::Shift], "Fill with Secondary").prepend_plus(),
			])]),
			FillToolFsmState::Filling => HintData(vec![HintGroup(vec![HintInfo::mouse(MouseMotion::Rmb, ""), HintInfo::keys([Key::Escape], "Cancel").prepend_slash()])]),
		};

		hint_data.send_layout(responses);
	}

	fn update_cursor(&self, responses: &mut VecDeque<Message>) {
		responses.add(FrontendMessage::UpdateMouseCursor { cursor: MouseCursorIcon::Default });
	}
}

/// Whether the fill lands on the layer's 'Color' node rather than on geometry's Fill, which includes taking over
/// a layer the Gradient tool painted, since a whole-expanse gradient gives way to a solid color.
fn routes_to_color_chain(layer: LayerNodeIdentifier, network_interface: &NodeNetworkInterface) -> bool {
	get_upstream_color_value_node_id(layer, network_interface).is_some() || replaceable_paint_chain(layer, network_interface).is_some()
}

/// Target face discovered for fill preview/execution, optionally requiring small-gap bridging first.
struct TargetFace {
	face: FaceRegion,
	local_point: DVec2,
	gap_closing_local_tolerance: Option<f64>,
}

/// Converts a viewport-pixel gap closing tolerance to local layer units via the layer transform.
fn viewport_tolerance_to_local(to_viewport: DAffine2, viewport_tolerance: f64) -> Option<f64> {
	if !viewport_tolerance.is_finite() || viewport_tolerance <= 0.0 {
		return None;
	}
	let det = to_viewport.matrix2.determinant().abs();
	if !det.is_finite() || det < f64::EPSILON {
		return None;
	}
	let scale = det.sqrt();
	Some(viewport_tolerance / scale)
}

/// The layer the fill acts on, plus the specific planar face region under the pointer when the layer
/// is a branching vector mesh with multiple adjacent regions (or a single unfilled region enclosed by
/// intersecting or small-gap-bridged hand-drawn strokes).
fn fill_target_layer_or_face(
	document: &DocumentMessageHandler,
	input: &InputPreprocessorMessageHandler,
	viewport: &ViewportMessageHandler,
	gap_closing_px: f64,
) -> Option<(LayerNodeIdentifier, Option<TargetFace>)> {
	let pointer = input.mouse.position;
	let exact_face_in_layer = |layer: LayerNodeIdentifier| -> Option<TargetFace> {
		let vector = document.network_interface.compute_modified_vector(layer)?;
		if !vector.use_face_fill() {
			return None;
		}
		let to_viewport = document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface);
		if to_viewport.matrix2.determinant().abs() < f64::EPSILON {
			return None;
		}
		let local_point = to_viewport.inverse().transform_point2(pointer);
		let face = vector.face_region_at_point(local_point)?;
		Some(TargetFace {
			face,
			local_point,
			gap_closing_local_tolerance: None,
		})
	};

	let gap_closed_face_in_layer = |layer: LayerNodeIdentifier| -> Option<TargetFace> {
		if !gap_closing_px.is_finite() || gap_closing_px <= 0.0 {
			return None;
		}
		// Only layers with an editable Path node can materialize bridged topology cleanly.
		document.network_interface.layer_path_node(layer)?;
		let vector = document.network_interface.compute_modified_vector(layer)?;
		let to_viewport = document.metadata().transform_to_viewport_if_feeds(layer, &document.network_interface);
		let local_tol = viewport_tolerance_to_local(to_viewport, gap_closing_px)?;
		let local_point = to_viewport.inverse().transform_point2(pointer);
		let (face, bridged_count) = face_region_at_point_with_gap_closing(&vector.vector, &vector.paths, local_point, local_tol, DEFAULT_TOPOLOGY_TOLERANCE)?;
		if bridged_count == 0 {
			return None;
		}
		Some(TargetFace {
			face,
			local_point,
			gap_closing_local_tolerance: Some(local_tol),
		})
	};

	if let Some(layer) = fill_target_layer(document, input, viewport) {
		if let Some(gap_face) = gap_closed_face_in_layer(layer) {
			return Some((layer, Some(gap_face)));
		}
		let face = exact_face_in_layer(layer);
		return Some((layer, face));
	}

	// An unfilled branching mesh or open hand-drawn linework with small gaps won't be hit by `document.click`
	// when clicking inside an enclosed region, so fall back to checking visible unlocked layers by face winding.
	let mut gap_candidate: Option<(LayerNodeIdentifier, TargetFace)> = None;
	for layer in document.metadata().all_layers() {
		if layer == LayerNodeIdentifier::ROOT_PARENT
			|| document.network_interface.is_artboard(&layer.to_node(), &[])
			|| !document.network_interface.is_visible(&layer.to_node(), &[])
			|| document.network_interface.is_locked(&layer.to_node(), &[])
		{
			continue;
		}
		if let Some(face) = exact_face_in_layer(layer) {
			return Some((layer, Some(face)));
		}
		if gap_candidate.is_none()
			&& let Some(face) = gap_closed_face_in_layer(layer)
		{
			gap_candidate = Some((layer, face));
		}
	}

	gap_candidate.map(|(layer, face)| (layer, Some(face)))
}

/// The layer the fill acts on: the one under the cursor, or else a selected, unlocked layer with no geometry of its own
/// (blank, or painted whole by a color chain), since such a layer renders nothing a click could land on.
fn fill_target_layer(document: &DocumentMessageHandler, input: &InputPreprocessorMessageHandler, viewport: &ViewportMessageHandler) -> Option<LayerNodeIdentifier> {
	document.click(input, viewport).map(|layer| paint_target_layer(layer, &document.network_interface)).or_else(|| {
		document
			.network_interface
			.selected_nodes()
			.selected_visible_and_unlocked_layers(&document.network_interface)
			.find(|&layer| paints_whole_expanse(layer, &document.network_interface))
	})
}

/// Whether the color is the layer's whole content rather than paint applied to its geometry, meaning there is no
/// outline to pattern and the preview covers the layer's whole expanse instead.
fn paints_whole_expanse(layer: LayerNodeIdentifier, network_interface: &NodeNetworkInterface) -> bool {
	gradient_chain_target_input(layer, network_interface) == InputConnector::layer_secondary_input(layer.to_node()) && routes_to_color_chain(layer, network_interface)
}

/// The viewport-space area a whole-expanse color paints: the artboard containing the layer, since the color fills it,
/// or else the visible viewport for a layer living outside any artboard.
fn whole_expanse_rect(layer: LayerNodeIdentifier, document: &DocumentMessageHandler, viewport_size: DVec2) -> BezPath {
	let containing_artboard = layer
		.ancestors(document.metadata())
		.find(|&ancestor| ancestor != LayerNodeIdentifier::ROOT_PARENT && document.network_interface.is_artboard(&ancestor.to_node(), &[]));

	let [min, max] = containing_artboard
		.and_then(|artboard| document.metadata().bounding_box_viewport(artboard))
		.unwrap_or([DVec2::ZERO, viewport_size]);

	Rect::from_points(dvec2_to_point(min), dvec2_to_point(max)).to_path(DEFAULT_ACCURACY)
}

#[cfg(test)]
mod test_fill {
	pub use crate::test_utils::test_prelude::*;
	use graphene_std::Graphic;
	use graphene_std::color::SRGBA8;
	use graphene_std::list::Item;
	use graphene_std::vector::fill;

	// The Fill tool writes solid colors, which reach the paint input embedded as `Graphic` items
	async fn get_fills(editor: &mut EditorTestUtils) -> Vec<Item<Color>> {
		let instrumented = match editor.eval_graph_until_finished().await {
			Ok(instrumented) => instrumented,
			Err(e) => panic!("Failed to evaluate graph: {e}"),
		};

		instrumented
			.grab_all_input::<fill::PaintInput, Item<Graphic>>(&editor.runtime)
			.filter_map(|paint| match paint.into_element() {
				Graphic::Color(color) => Some(color),
				_ => None,
			})
			.collect()
	}

	#[tokio::test]
	async fn ignore_artboard() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.drag_tool(ToolType::Artboard, 0., 0., 100., 100., ModifierKeys::empty()).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;
		assert!(get_fills(&mut editor,).await.is_empty());
	}

	#[tokio::test]
	async fn ignore_raster() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.create_raster_image(PixelGrid::new(100, 100, Color::WHITE), Some((0., 0.))).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;
		assert!(get_fills(&mut editor,).await.is_empty());
	}

	#[tokio::test]
	async fn primary() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.drag_tool(ToolType::Rectangle, 0., 0., 100., 100., ModifierKeys::empty()).await;
		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;
		let fills = get_fills(&mut editor).await;
		assert_eq!(fills.len(), 1);
		let color = fills.first().unwrap().element();
		assert_eq!(SRGBA8::from(*color), SRGBA8::from(Color::GREEN));
	}

	#[tokio::test]
	async fn secondary() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.drag_tool(ToolType::Rectangle, 0., 0., 100., 100., ModifierKeys::empty()).await;
		editor.select_secondary_color(Color::YELLOW).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::SHIFT).await;
		let fills = get_fills(&mut editor).await;
		assert_eq!(fills.len(), 1);
		let color = fills.first().unwrap().element();
		assert_eq!(SRGBA8::from(*color), SRGBA8::from(Color::YELLOW));
	}

	#[tokio::test]
	async fn boolean_child_click_fills_the_boolean_layer() {
		use crate::messages::portfolio::document::utility_types::misc::GroupFolderType;
		use crate::messages::tool::common_functionality::graph_modification_utils::NodeGraphLayer;
		use graph_craft::document::value::TaggedValue;
		use graphene_std::vector::misc::BooleanOperation;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.drag_tool(ToolType::Rectangle, 0., 0., 100., 100., ModifierKeys::empty()).await;
		editor.drag_tool(ToolType::Ellipse, 50., 50., 150., 150., ModifierKeys::empty()).await;
		editor.handle_message(DocumentMessage::SelectAllLayers).await;
		editor
			.handle_message(DocumentMessage::GroupSelectedLayers {
				group_folder_type: GroupFolderType::BooleanOperation(BooleanOperation::Union),
			})
			.await;
		editor.handle_message(DocumentMessage::DeselectAllLayers).await;

		// Inside the rectangle child only, away from the ellipse
		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(10., 10.), ModifierKeys::empty()).await;

		let document = editor.active_document();
		let boolean_layer = document
			.metadata()
			.all_layers()
			.find(|layer| layer.has_children(document.metadata()))
			.expect("the union should be a layer with children");
		let fill_id = NodeGraphLayer::new(boolean_layer, &document.network_interface)
			.upstream_visible_node_id_from_name_in_layer(&DefinitionIdentifier::ProtoNode(fill::IDENTIFIER))
			.expect("the boolean layer should get a Fill after its operation");
		let paint = document
			.network_interface
			.document_network()
			.nodes
			.get(&fill_id)
			.and_then(|node| node.input(fill::PaintInput))
			.and_then(|input| input.as_value());
		assert!(matches!(paint, Some(TaggedValue::Color(color)) if *color == Color::GREEN));
	}

	#[tokio::test]
	async fn esc_while_held_cancels_the_fill() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.drag_tool(ToolType::Rectangle, 0., 0., 100., 100., ModifierKeys::empty()).await;
		let original = *get_fills(&mut editor).await.first().expect("the rectangle should have a fill").element();

		editor.select_primary_color(Color::GREEN).await;
		editor.select_tool(ToolType::Fill).await;
		editor.left_mousedown(50., 50., ModifierKeys::empty()).await;
		editor.press(Key::Escape, ModifierKeys::empty()).await;
		editor.left_mouseup(50., 50., ModifierKeys::empty()).await;

		let fills = get_fills(&mut editor).await;
		assert_eq!(fills.len(), 1);
		assert_eq!(SRGBA8::from(*fills[0].element()), SRGBA8::from(original), "Esc while the button is held should undo the fill");

		// Without the Esc, the fill sticks and is one undo step
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(50., 50.), ModifierKeys::empty()).await;
		assert_eq!(SRGBA8::from(*get_fills(&mut editor).await[0].element()), SRGBA8::from(Color::GREEN));
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(SRGBA8::from(*get_fills(&mut editor).await[0].element()), SRGBA8::from(original), "one undo should take the fill back");
	}

	#[tokio::test]
	async fn blank_layer_gets_whole_expanse_color() {
		use crate::messages::tool::common_functionality::graph_modification_utils::get_upstream_color_value_node_id;
		use graph_craft::document::NodeId;
		use graph_craft::document::value::TaggedValue;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor
			.handle_message(GraphOperationMessage::NewCustomLayer {
				id: NodeId::new(),
				nodes: Vec::new(),
				parent: LayerNodeIdentifier::ROOT_PARENT,
				insert_index: 0,
			})
			.await;
		let layer = editor.active_document().metadata().all_layers().next().unwrap();
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![layer.to_node()] }).await;

		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;

		let document = editor.active_document();
		let color_value_id = get_upstream_color_value_node_id(layer, &document.network_interface).expect("the fill should start a 'Color' node chain");
		let color_input = document
			.network_interface
			.document_network()
			.nodes
			.get(&color_value_id)
			.and_then(|node| node.input(graphene_std::math_nodes::color::ColorInput))
			.and_then(|input| input.as_value());
		assert!(matches!(color_input, Some(TaggedValue::Color(color)) if *color == Color::GREEN));
	}

	#[tokio::test]
	async fn replaces_a_whole_expanse_gradient_with_a_solid_color() {
		use crate::messages::tool::common_functionality::graph_modification_utils::{get_upstream_color_value_node_id, get_upstream_gradient_value_node_id};
		use graph_craft::document::NodeId;
		use graph_craft::document::value::TaggedValue;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor
			.handle_message(GraphOperationMessage::NewCustomLayer {
				id: NodeId::new(),
				nodes: Vec::new(),
				parent: LayerNodeIdentifier::ROOT_PARENT,
				insert_index: 0,
			})
			.await;
		let layer = editor.active_document().metadata().all_layers().next().unwrap();
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![layer.to_node()] }).await;

		// Paint the layer's whole expanse with a gradient, which the Fill tool then takes over
		editor.drag_tool(ToolType::Gradient, 0., 0., 100., 0., ModifierKeys::empty()).await;
		assert!(get_upstream_gradient_value_node_id(layer, &editor.active_document().network_interface).is_some());

		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;

		let document = editor.active_document();
		let color_value_id = get_upstream_color_value_node_id(layer, &document.network_interface).expect("the fill should start a 'Color' node chain");
		let color_input = document
			.network_interface
			.document_network()
			.nodes
			.get(&color_value_id)
			.and_then(|node| node.input(graphene_std::math_nodes::color::ColorInput))
			.and_then(|input| input.as_value());
		assert!(matches!(color_input, Some(TaggedValue::Color(color)) if *color == Color::GREEN));

		// The replaced gradient nodes are gone from the graph rather than left orphaned
		let gradient_reference = DefinitionIdentifier::ProtoNode(graphene_std::math_nodes::gradient::IDENTIFIER);
		let leftover_gradient_nodes = document
			.network_interface
			.document_network()
			.nodes
			.keys()
			.filter(|node_id| document.network_interface.reference(node_id, &[]).as_ref() == Some(&gradient_reference))
			.count();
		assert_eq!(leftover_gradient_nodes, 0, "the gradient it replaced should be deleted");
	}

	#[tokio::test]
	async fn replacing_a_shared_gradient_leaves_it_for_its_other_layer() {
		use crate::messages::portfolio::document::utility_types::network_interface::{InputConnector, OutputConnector};
		use crate::messages::tool::common_functionality::graph_modification_utils::{get_upstream_color_value_node_id, get_upstream_gradient_value_node_id};
		use graph_craft::document::NodeId;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let painted_id = NodeId::new();
		let sharing_id = NodeId::new();
		for id in [painted_id, sharing_id] {
			editor
				.handle_message(GraphOperationMessage::NewCustomLayer {
					id,
					nodes: Vec::new(),
					parent: LayerNodeIdentifier::ROOT_PARENT,
					insert_index: 0,
				})
				.await;
		}
		let (painted, sharing) = (LayerNodeIdentifier::new_unchecked(painted_id), LayerNodeIdentifier::new_unchecked(sharing_id));

		// Give one layer a whole-expanse gradient, then wire that same 'Gradient' node into the other layer
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![painted_id] }).await;
		editor.drag_tool(ToolType::Gradient, 0., 0., 100., 0., ModifierKeys::empty()).await;
		let gradient_value_id = get_upstream_gradient_value_node_id(painted, &editor.active_document().network_interface).expect("the drag should start a gradient chain");
		editor
			.active_document_mut()
			.network_interface
			.create_wire(&OutputConnector::primary_output(gradient_value_id), &InputConnector::layer_secondary_input(sharing_id), &[]);

		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![painted_id] }).await;
		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;

		let document = editor.active_document();
		assert!(
			get_upstream_color_value_node_id(painted, &document.network_interface).is_some(),
			"the filled layer should get its own 'Color' node chain"
		);
		assert!(
			document.network_interface.document_network().nodes.contains_key(&gradient_value_id),
			"a gradient the rest of the graph still draws from must not be deleted"
		);
		assert_eq!(
			get_upstream_gradient_value_node_id(sharing, &document.network_interface),
			Some(gradient_value_id),
			"the other layer should keep its gradient"
		);
	}

	#[tokio::test]
	async fn replacing_a_gradient_shared_through_a_transform_leaves_the_other_layer_alone() {
		use crate::messages::portfolio::document::utility_types::network_interface::{InputConnector, OutputConnector};
		use crate::messages::tool::common_functionality::graph_modification_utils::{get_fill_node_id_with_direct_fill_input, get_upstream_color_value_node_id, get_upstream_gradient_value_node_id};
		use graph_craft::document::NodeId;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		// An ellipse layer whose Fill is painted by the same chain that fills the blank layer's whole expanse
		editor.drag_tool(ToolType::Ellipse, 0., 0., 100., 100., ModifierKeys::empty()).await;
		let ellipse = editor.active_document().metadata().all_layers().next().unwrap();

		let painted_id = NodeId::new();
		editor
			.handle_message(GraphOperationMessage::NewCustomLayer {
				id: painted_id,
				nodes: Vec::new(),
				parent: LayerNodeIdentifier::ROOT_PARENT,
				insert_index: 0,
			})
			.await;
		let painted = LayerNodeIdentifier::new_unchecked(painted_id);
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![painted_id] }).await;

		// Nudging leaves a 'Transform' node, and the gradient drag paints through it
		editor
			.handle_message(DocumentMessage::NudgeSelectedLayers {
				delta_x: 10.,
				delta_y: 0.,
				resize: Key::Shift,
				resize_opposite: Key::Alt,
			})
			.await;
		editor.drag_tool(ToolType::Gradient, 0., 0., 100., 0., ModifierKeys::empty()).await;
		let gradient_value_id = get_upstream_gradient_value_node_id(painted, &editor.active_document().network_interface).expect("the drag should start a gradient chain");
		let shared_transform_id = editor
			.active_document()
			.network_interface
			.upstream_output_connector(&InputConnector::layer_secondary_input(painted_id), &[])
			.and_then(|output| output.node_id())
			.expect("the nudge should leave a Transform node feeding the layer");

		// Branch that same Transform into the ellipse's Fill, so both layers draw from it
		let ellipse_fill_id = get_fill_node_id_with_direct_fill_input(ellipse, &editor.active_document().network_interface).expect("the ellipse should have a Fill node");
		editor.active_document_mut().network_interface.create_wire(
			&OutputConnector::primary_output(shared_transform_id),
			&InputConnector::node(ellipse_fill_id, graphene_std::vector::fill::PaintInput),
			&[],
		);

		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![painted_id] }).await;
		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;

		let document = editor.active_document();
		assert!(
			get_upstream_color_value_node_id(painted, &document.network_interface).is_some(),
			"the filled layer should get its own 'Color' node chain"
		);
		assert!(
			document.network_interface.document_network().nodes.contains_key(&gradient_value_id),
			"the gradient still painting the ellipse must not be deleted"
		);
		assert_eq!(
			document
				.network_interface
				.upstream_output_connector(&InputConnector::node(ellipse_fill_id, graphene_std::vector::fill::PaintInput), &[])
				.and_then(|output| output.node_id()),
			Some(shared_transform_id),
			"the ellipse should keep being painted by the shared chain"
		);
		assert_eq!(
			get_upstream_gradient_value_node_id(ellipse, &document.network_interface),
			Some(gradient_value_id),
			"the ellipse's fill should still resolve to the gradient"
		);
	}

	#[tokio::test]
	async fn a_layer_drawing_shared_geometry_keeps_it() {
		use crate::messages::portfolio::document::utility_types::network_interface::{InputConnector, OutputConnector};
		use crate::messages::tool::common_functionality::graph_modification_utils::get_upstream_color_value_node_id;
		use graph_craft::document::NodeId;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.drag_tool(ToolType::Rectangle, 0., 0., 100., 100., ModifierKeys::empty()).await;
		let rectangle = editor.active_document().metadata().all_layers().next().unwrap();

		// A new layer above the rectangle, whose content is wired from the end of the rectangle's chain so both draw it
		let sharing_id = NodeId::new();
		editor
			.handle_message(GraphOperationMessage::NewCustomLayer {
				id: sharing_id,
				nodes: Vec::new(),
				parent: LayerNodeIdentifier::ROOT_PARENT,
				insert_index: 0,
			})
			.await;
		let sharing = LayerNodeIdentifier::new_unchecked(sharing_id);
		let shared_id = editor
			.active_document()
			.network_interface
			.upstream_output_connector(&InputConnector::layer_secondary_input(rectangle.to_node()), &[])
			.and_then(|output| output.node_id())
			.expect("the rectangle should have a chain");
		editor
			.active_document_mut()
			.network_interface
			.create_wire(&OutputConnector::primary_output(shared_id), &InputConnector::layer_secondary_input(sharing_id), &[]);
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![sharing_id] }).await;

		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(50., 50.), ModifierKeys::empty()).await;

		let network_interface = &editor.active_document().network_interface;
		assert!(
			get_upstream_color_value_node_id(sharing, network_interface).is_none(),
			"a layer drawing shared geometry isn't blank, so it mustn't get a whole-expanse color"
		);
		assert_eq!(
			network_interface
				.upstream_output_connector(&InputConnector::layer_secondary_input(sharing_id), &[])
				.and_then(|output| output.node_id()),
			Some(shared_id),
			"the layer should still draw the shared rectangle"
		);

		let fills = get_fills(&mut editor).await;
		assert!(
			fills.iter().any(|fill| SRGBA8::from(*fill.element()) == SRGBA8::from(Color::GREEN)),
			"the shared rectangle's Fill should take the color"
		);
	}

	#[tokio::test]
	async fn a_locked_blank_layer_is_not_filled() {
		use crate::messages::tool::common_functionality::graph_modification_utils::get_upstream_color_value_node_id;
		use graph_craft::document::NodeId;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		let id = NodeId::new();
		editor
			.handle_message(GraphOperationMessage::NewCustomLayer {
				id,
				nodes: Vec::new(),
				parent: LayerNodeIdentifier::ROOT_PARENT,
				insert_index: 0,
			})
			.await;
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![id] }).await;
		editor
			.handle_message(NodeGraphMessage::SetLocked {
				node_id: id,
				network_path: Vec::new(),
				locked: true,
			})
			.await;

		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;

		let layer = LayerNodeIdentifier::new_unchecked(id);
		assert!(
			get_upstream_color_value_node_id(layer, &editor.active_document().network_interface).is_none(),
			"a locked layer shouldn't be filled"
		);
	}

	#[tokio::test]
	async fn a_click_beside_a_selected_shape_painted_by_a_color_value_leaves_it() {
		use crate::messages::portfolio::document::utility_types::network_interface::{InputConnector, OutputConnector};
		use crate::messages::tool::common_functionality::graph_modification_utils::get_fill_node_id_with_direct_fill_input;
		use graph_craft::document::value::TaggedValue;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.drag_tool(ToolType::Rectangle, 0., 0., 100., 100., ModifierKeys::empty()).await;
		let rectangle = editor.active_document().metadata().all_layers().next().unwrap();

		// Paint the rectangle's Fill through a 'Color' node, so its color comes from a chain while it keeps its geometry
		let fill_id = get_fill_node_id_with_direct_fill_input(rectangle, &editor.active_document().network_interface).expect("the rectangle should have a Fill node");
		let color_value_id = editor.create_node_by_name(DefinitionIdentifier::ProtoNode(graphene_std::math_nodes::color::IDENTIFIER)).await;
		editor.active_document_mut().network_interface.create_wire(
			&OutputConnector::primary_output(color_value_id),
			&InputConnector::node(fill_id, graphene_std::vector::fill::PaintInput),
			&[],
		);
		let color_before = editor
			.active_document()
			.network_interface
			.document_network()
			.nodes
			.get(&color_value_id)
			.and_then(|node| node.input(graphene_std::math_nodes::color::ColorInput))
			.and_then(|input| input.as_value())
			.cloned();
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![rectangle.to_node()] }).await;

		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(300., 300.), ModifierKeys::empty()).await;

		let color_after = editor
			.active_document()
			.network_interface
			.document_network()
			.nodes
			.get(&color_value_id)
			.and_then(|node| node.input(graphene_std::math_nodes::color::ColorInput))
			.and_then(|input| input.as_value())
			.cloned();
		assert_eq!(color_after, color_before, "a click that misses the rectangle shouldn't recolor it");
		assert!(!matches!(color_after, Some(TaggedValue::Color(color)) if color == Color::GREEN));
	}

	#[tokio::test]
	async fn nudged_blank_layer_keeps_its_transform() {
		use crate::messages::portfolio::document::utility_types::network_interface::InputConnector;
		use crate::messages::tool::common_functionality::graph_modification_utils::get_upstream_color_value_node_id;
		use graph_craft::document::NodeId;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor
			.handle_message(GraphOperationMessage::NewCustomLayer {
				id: NodeId::new(),
				nodes: Vec::new(),
				parent: LayerNodeIdentifier::ROOT_PARENT,
				insert_index: 0,
			})
			.await;
		let layer = editor.active_document().metadata().all_layers().next().unwrap();
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![layer.to_node()] }).await;

		// Nudging an empty layer leaves a 'Transform' node in its chain, even though the layer still paints nothing
		editor
			.handle_message(DocumentMessage::NudgeSelectedLayers {
				delta_x: 10.,
				delta_y: 0.,
				resize: Key::Shift,
				resize_opposite: Key::Alt,
			})
			.await;
		let layer_content_input = InputConnector::layer_secondary_input(layer.to_node());
		let transform_id = editor
			.active_document()
			.network_interface
			.upstream_output_connector(&layer_content_input, &[])
			.and_then(|output| output.node_id())
			.expect("the nudge should leave a Transform node feeding the layer");

		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;

		let network_interface = &editor.active_document().network_interface;
		let color_value_id = get_upstream_color_value_node_id(layer, network_interface).expect("the fill should start a 'Color' node chain");
		assert_eq!(
			network_interface.upstream_output_connector(&layer_content_input, &[]).and_then(|output| output.node_id()),
			Some(transform_id),
			"the Transform node should still feed the layer"
		);
		assert_eq!(
			network_interface
				.upstream_output_connector(&InputConnector::primary_input(transform_id), &[])
				.and_then(|output| output.node_id()),
			Some(color_value_id),
			"the color should be painted through the preserved Transform node"
		);
	}

	#[tokio::test]
	async fn node_displayed_as_layer_gets_no_color_chain() {
		use crate::messages::tool::common_functionality::graph_modification_utils::get_upstream_color_value_node_id;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		// A generator node displayed as a layer looks empty from the outside, but its secondary input is a parameter of its own
		let rectangle = editor
			.create_node_by_name(DefinitionIdentifier::ProtoNode(graphene_std::vector::generator_nodes::rectangle::IDENTIFIER))
			.await;
		let network_interface = &mut editor.active_document_mut().network_interface;
		network_interface.set_to_node_or_layer(&rectangle, &[], true);
		let layer = LayerNodeIdentifier::new(rectangle, network_interface);
		network_interface.move_layer_to_stack(layer, LayerNodeIdentifier::ROOT_PARENT, 0, &[]);

		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![rectangle] }).await;
		assert!(editor.active_document().metadata().all_layers().any(|other| other == layer), "the node should sit in the layer stack");

		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(2., 2.), ModifierKeys::empty()).await;

		let document = editor.active_document();
		assert!(
			get_upstream_color_value_node_id(layer, &document.network_interface).is_none(),
			"only a 'Merge' layer may have a whole-expanse color chain started on it"
		);
	}

	#[tokio::test]
	async fn branching_mesh_fills_adjacent_faces_independently_and_aborts_cleanly() {
		use crate::messages::tool::tool_messages::freehand_tool::{FreehandOptionsUpdate, FreehandToolMessage};

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::Smooth(false),
			}))
			.await;

		// Closed rectangle + Shift-appended vertical divider => 2 adjacent planar faces on one layer
		editor
			.drag_path(
				&[
					DVec2::new(100., 100.),
					DVec2::new(300., 100.),
					DVec2::new(300., 300.),
					DVec2::new(100., 300.),
					DVec2::new(100., 100.),
				],
				ModifierKeys::empty(),
			)
			.await;
		let layer = editor.active_document().metadata().all_layers().next().unwrap();
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![layer.to_node()] }).await;
		editor.drag_path(&[DVec2::new(200., 80.), DVec2::new(200., 320.)], ModifierKeys::SHIFT).await;

		let (regions, to_viewport) = {
			let doc = editor.active_document();
			let vec = doc.network_interface.compute_modified_vector(layer).unwrap();
			(vec.construct_face_regions(), doc.metadata().transform_to_viewport(layer))
		};
		assert_eq!(regions.len(), 2);

		let p0 = to_viewport.transform_point2(regions[0].interior_point);
		let p1 = to_viewport.transform_point2(regions[1].interior_point);

		// Primary click fills face 0, Shift+click fills face 1 with secondary color
		editor.select_primary_color(Color::GREEN).await;
		editor.select_secondary_color(Color::YELLOW).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, p0, ModifierKeys::empty()).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, p1, ModifierKeys::SHIFT).await;

		let (_, modification) = editor.active_document().network_interface.layer_path_node(layer).unwrap();
		let fills = modification.unwrap().region_fills();
		assert_eq!(fills.get(&regions[0].id).copied().map(SRGBA8::from), Some(SRGBA8::from(Color::GREEN)));
		assert_eq!(fills.get(&regions[1].id).copied().map(SRGBA8::from), Some(SRGBA8::from(Color::YELLOW)));

		// Pressing on face 0 and hitting Escape rolls back the new fill without altering face 0 or face 1
		editor.select_primary_color(Color::RED).await;
		editor.left_mousedown(p0.x, p0.y, ModifierKeys::empty()).await;
		editor.press(Key::Escape, ModifierKeys::empty()).await;

		let (_, modification) = editor.active_document().network_interface.layer_path_node(layer).unwrap();
		let fills = modification.unwrap().region_fills();
		assert_eq!(fills.get(&regions[0].id).copied().map(SRGBA8::from), Some(SRGBA8::from(Color::GREEN)));
		assert_eq!(fills.get(&regions[1].id).copied().map(SRGBA8::from), Some(SRGBA8::from(Color::YELLOW)));
	}

	#[tokio::test]
	async fn small_gap_hand_drawn_linework_fills_undoes_redoes_and_reopens_editable() {
		use super::FillOptionsUpdate;
		use crate::messages::tool::tool_messages::freehand_tool::{FreehandOptionsUpdate, FreehandToolMessage};
		use graphene_std::vector::VectorModificationType;

		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.select_tool(ToolType::Freehand).await;
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::Smooth(false),
			}))
			.await;

		// Draw an open C-shaped box with a 6 px gap on the left side: (100,106) -> (100,100) -> (260,100) -> (260,260) -> (100,260) -> (100,112)
		editor
			.drag_path(
				&[
					DVec2::new(100., 106.),
					DVec2::new(100., 100.),
					DVec2::new(260., 100.),
					DVec2::new(260., 260.),
					DVec2::new(100., 260.),
					DVec2::new(100., 112.),
				],
				ModifierKeys::empty(),
			)
			.await;
		let layer = editor.active_document().metadata().all_layers().next().unwrap();

		let orig_seg_count = editor
			.active_document()
			.network_interface
			.compute_modified_vector(layer)
			.unwrap()
			.segment_ids()
			.len();
		assert!(
			editor
				.active_document()
				.network_interface
				.compute_modified_vector(layer)
				.unwrap()
				.construct_face_regions()
				.is_empty(),
			"open C-shape should initially have 0 closed face regions"
		);

		// With Gap Closing disabled (0 px), clicking inside the open stroke must NOT bridge or fill
		editor.select_tool(ToolType::Fill).await;
		editor
			.handle_message(ToolMessage::Fill(FillToolMessage::UpdateOptions {
				options: FillOptionsUpdate::GapClosing(0.0),
			}))
			.await;
		editor.select_primary_color(Color::GREEN).await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(180., 180.), ModifierKeys::empty()).await;
		{
			let (_, modification) = editor.active_document().network_interface.layer_path_node(layer).unwrap();
			assert!(modification.unwrap().region_fills().is_empty(), "0 px gap closing must leave open linework unfilled");
		}

		// Enable Gap Closing (12 px) and click inside the C-shape: should close gap & fill in one transaction
		editor
			.handle_message(ToolMessage::Fill(FillToolMessage::UpdateOptions {
				options: FillOptionsUpdate::GapClosing(12.0),
			}))
			.await;
		editor.click_tool(ToolType::Fill, MouseKeys::LEFT, DVec2::new(180., 180.), ModifierKeys::empty()).await;

		let filled_region_id = {
			let doc = editor.active_document();
			let vec = doc.network_interface.compute_modified_vector(layer).unwrap();
			let regions = vec.construct_face_regions();
			assert_eq!(regions.len(), 1, "gap-closed stroke should yield 1 closed fillable face");
			let (_, modification) = doc.network_interface.layer_path_node(layer).unwrap();
			let fills = modification.unwrap().region_fills();
			assert_eq!(fills.get(&regions[0].id).copied().map(SRGBA8::from), Some(SRGBA8::from(Color::GREEN)));
			regions[0].id
		};

		// Save & reopen (legacy JSON) preserves the closed geometry, fill, and point-by-point editability
		let serialized = editor.active_document().serialize_document();
		let reopened = DocumentMessageHandler::deserialize_document(&serialized).expect("deserialize gap-closed document");
		{
			let (_, reopened_mod) = reopened.network_interface.layer_path_node(layer).expect("reopened path node");
			let mut reopened_mod = reopened_mod.expect("reopened modification").clone();
			assert_eq!(
				reopened_mod.region_fills().get(&filled_region_id).copied().map(SRGBA8::from),
				Some(SRGBA8::from(Color::GREEN)),
				"reopened document must retain gap-closed region fill"
			);
			let mut vec = graphene_std::vector::Vector::default();
			let mut paths = graphene_std::list::List::new();
			reopened_mod.apply(&mut vec, &mut paths);
			let first_anchor = vec.anchor_points(&paths).next().expect("editable anchor after reopen");
			reopened_mod.modify(&VectorModificationType::ApplyPointDelta {
				point: first_anchor,
				delta: DVec2::new(3.0, -2.0),
			});
			let mut edited_vec = graphene_std::vector::Vector::default();
			let mut edited_paths = graphene_std::list::List::new();
			reopened_mod.apply(&mut edited_vec, &mut edited_paths);
			assert_eq!(edited_vec.construct_face_regions(&edited_paths).len(), 1, "point edit after reopen keeps closed region");
		}

		// Single-step Undo restores the exact original open path and clears the region fill
		editor.handle_message(DocumentMessage::Undo).await;
		{
			let doc = editor.active_document();
			let vec = doc.network_interface.compute_modified_vector(layer).unwrap();
			assert_eq!(vec.segment_ids().len(), orig_seg_count, "single undo must restore original open segment count");
			assert!(vec.construct_face_regions().is_empty(), "single undo must reopen the bridged gap");
			let (_, modification) = doc.network_interface.layer_path_node(layer).unwrap();
			assert!(modification.unwrap().region_fills().is_empty(), "single undo must clear region fill");
		}

		// Single-step Redo restores the bridged fill
		editor.handle_message(DocumentMessage::Redo).await;
		{
			let doc = editor.active_document();
			let vec = doc.network_interface.compute_modified_vector(layer).unwrap();
			let regions = vec.construct_face_regions();
			assert_eq!(regions.len(), 1);
			let (_, modification) = doc.network_interface.layer_path_node(layer).unwrap();
			assert_eq!(
				modification.unwrap().region_fills().get(&regions[0].id).copied().map(SRGBA8::from),
				Some(SRGBA8::from(Color::GREEN))
			);
		}
	}
}
