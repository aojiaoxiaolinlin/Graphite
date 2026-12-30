use super::{FillSpec, SelectionError, StrokeEdit, ValidatedFill, gradient_transform_from_local_points, layer_id, parse_blend_mode, validate_fill_spec};
use crate::application::Editor;
use crate::consts::DEFAULT_STROKE_WIDTH;
use crate::messages::portfolio::document::graph_operation::utility_types::{ModifyInputsContext, TransformIn};
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{NodeNetworkInterface, NodeTemplate};
use crate::messages::prelude::*;
use crate::messages::tool::common_functionality::graph_modification_utils;
use crate::messages::tool::common_functionality::shapes::{Ellipse, Rectangle, circle_shape::Circle};
use glam::{DAffine2, DVec2};
use graph_craft::document::NodeId;
use graphene_std::Color;
use graphene_std::vector::style::GradientSettings;
use kurbo::BezPath;
use serde::Deserialize;

#[cfg(test)]
mod tests;

/// A batch of layers in panel order (front to back), with geometry in document coordinates.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateShapes {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	/// Defaults to the only artboard, or the root of an infinite canvas.
	pub artboard_id: Option<String>,
	/// Optional explicit container (group or artboard) ID. Mutually exclusive with artboardId.
	pub parent_id: Option<String>,
	/// When false, keep the artist's current selection untouched. Defaults to true for legacy createShapes.
	#[serde(default = "default_select_created")]
	pub select_created: bool,
	pub shapes: Vec<Shape>,
}

fn default_select_created() -> bool {
	true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Shape {
	#[serde(default)]
	pub client_id: Option<String>,
	pub name: String,
	pub geometry: ShapeGeometry,
	pub fill: Option<FillSpec>,
	pub stroke: Option<StrokeEdit>,
	pub opacity: Option<f64>,
	pub blend_mode: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum ShapeGeometry {
	Rectangle {
		center: DVec2,
		size: DVec2,
	},
	Circle {
		center: DVec2,
		radius: f64,
	},
	Ellipse {
		center: DVec2,
		radii: DVec2,
	},
	Path {
		start: DVec2,
		segments: Vec<PathSegment>,
		#[serde(default)]
		closed: bool,
	},
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum PathSegment {
	Line { to: DVec2 },
	Quadratic { control: DVec2, to: DVec2 },
	Cubic { control1: DVec2, control2: DVec2, to: DVec2 },
}

impl ShapeGeometry {
	fn node(&self) -> Option<(NodeTemplate, DVec2)> {
		match *self {
			Self::Rectangle { center, size } if center.is_finite() && size.is_finite() && size.min_element() > 0. => Some((Rectangle::with_size(size), center)),
			Self::Circle { center, radius } if center.is_finite() && radius.is_finite() && radius > 0. => Some((Circle::with_radius(radius), center)),
			Self::Ellipse { center, radii } if center.is_finite() && radii.is_finite() && radii.min_element() > 0. => Some((Ellipse::with_radii(radii), center)),
			Self::Path { start, ref segments, closed } if start.is_finite() && !segments.is_empty() => {
				// Store the path relative to its first anchor so moving the layer only changes its Transform node.
				let local = |point: DVec2| (point.x - start.x, point.y - start.y);
				let mut path = BezPath::new();
				path.move_to((0., 0.));
				for segment in segments {
					match *segment {
						PathSegment::Line { to } => path.line_to(local(to)),
						PathSegment::Quadratic { control, to } => path.quad_to(local(control), local(to)),
						PathSegment::Cubic { control1, control2, to } => path.curve_to(local(control1), local(control2), local(to)),
					}
				}
				if closed {
					path.close_path();
				}
				path.is_finite().then(|| (ModifyInputsContext::path_node_template(&path), start))
			}
			_ => None,
		}
	}
}

impl Shape {
	pub(super) fn plan(&self, parent: LayerNodeIdentifier, document_to_viewport: DAffine2, messages: &mut VecDeque<Message>) -> Result<NodeId, SelectionError> {
		if self.name.trim().is_empty() {
			return Err(SelectionError::InvalidShapes);
		}
		let (node, origin) = self.geometry.node().ok_or_else(|| SelectionError::InvalidGeometry(self.name.clone()))?;
		let transform = document_to_viewport * DAffine2::from_translation(origin);
		if !transform.is_finite() {
			return Err(SelectionError::InvalidGeometry(self.name.clone()));
		}
		let id = NodeId::new();
		let layer = graph_modification_utils::new_custom(id, vec![(NodeId(0), node)], parent, messages);
		messages.add(NodeGraphMessage::SetDisplayNameImpl {
			node_id: id,
			network_path: Vec::new(),
			alias: self.name.clone(),
		});
		// Use the drawing tools' placement correction for artboards whose child transform is only known after rendering.
		messages.add(GraphOperationMessage::TransformSet {
			layer,
			transform,
			transform_in: TransformIn::Viewport,
			skip_rerender: false,
		});

		let mut fill = self.fill.as_ref().map(validate_fill_spec).transpose()?;
		let opacity = self.opacity;
		if let Some(op) = opacity
			&& (!op.is_finite() || !(0. ..=1.).contains(&op))
		{
			return Err(SelectionError::InvalidOpacity);
		}
		let blend_mode = self.blend_mode.as_deref().map(parse_blend_mode).transpose()?;
		let default_stroke = StrokeEdit {
			color: None,
			width: Some(DEFAULT_STROKE_WIDTH),
		};
		let mut stroke = self.stroke.as_ref();
		if fill.is_none() && stroke.is_none() {
			if matches!(self.geometry, ShapeGeometry::Path { closed: false, .. }) {
				stroke = Some(&default_stroke);
			} else {
				fill = Some(ValidatedFill::Solid(graphene_std::color::SRGBA8::new(0, 0, 0, 255)));
			}
		}
		match fill {
			Some(ValidatedFill::Solid(color)) => {
				messages.add(GraphOperationMessage::FillColorSet {
					layer,
					color: Some(Color::from(color)),
				});
			}
			Some(ValidatedFill::Gradient {
				gradient,
				form,
				start_doc,
				end_doc,
			}) => {
				let grad_transform = match (start_doc, end_doc) {
					(Some(s), Some(e)) => Some(gradient_transform_from_local_points(s - origin, e - origin)),
					_ => None,
				};
				messages.add(GraphOperationMessage::FillGradientSet {
					layer,
					gradient,
					gradient_form: Some(form),
					gradient_settings: GradientSettings::default(),
					transform: grad_transform,
				});
			}
			None => {}
		}
		if let Some(stroke) = stroke
			&& let Some(message) = stroke.new_stroke(layer, stroke.validate()?)
		{
			messages.add(message);
		}
		if let Some(opacity) = opacity {
			messages.add(GraphOperationMessage::OpacitySet { layer, opacity });
		}
		if let Some(blend_mode) = blend_mode {
			messages.add(GraphOperationMessage::BlendModeSet { layer, blend_mode });
		}
		Ok(id)
	}
}

impl CreateShapes {
	fn parent(&self, network: &NodeNetworkInterface) -> Result<LayerNodeIdentifier, SelectionError> {
		if self.parent_id.is_some() && self.artboard_id.is_some() {
			return Err(SelectionError::InvalidParent);
		}
		if let Some(parent_id) = &self.parent_id {
			let parent = super::resolve_layer(network, parent_id)?;
			if !super::document::is_container(parent, network) {
				return Err(SelectionError::InvalidParent);
			}
			if network.selected_nodes().layer_locked(parent, network) {
				return Err(SelectionError::Locked(parent_id.clone()));
			}
			return Ok(parent);
		}
		// Selection changes don't change the document revision. Never guess a destination from a moving selection.
		let mut artboards = LayerNodeIdentifier::ROOT_PARENT
			.children(network.document_metadata())
			.filter(|layer| network.is_artboard(&layer.to_node(), &[]));
		let parent = if let Some(id) = &self.artboard_id {
			artboards.find(|&layer| layer_id(layer) == *id).ok_or(SelectionError::InvalidArtboard)?
		} else {
			let Some(first) = artboards.next() else { return Ok(LayerNodeIdentifier::ROOT_PARENT) };
			if artboards.next().is_some() {
				return Err(SelectionError::InvalidArtboard);
			}
			first
		};
		if network.selected_nodes().layer_locked(parent, network) {
			return Err(SelectionError::Locked(layer_id(parent)));
		}
		if !network.is_layer_visible(parent) {
			return Err(SelectionError::InvalidArtboard);
		}
		Ok(parent)
	}
}

impl Editor {
	/// Create and optionally select a batch of native shapes. The editor only receives messages after the entire batch validates.
	pub fn create_shapes(&mut self, request: &CreateShapes) -> Result<Vec<FrontendMessage>, SelectionError> {
		let request_id = super::idempotency::IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& self.check_idempotent(&request.document_id, req_id)?.is_some()
		{
			return Ok(Vec::new());
		}
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		if request.shapes.is_empty() {
			return Err(SelectionError::InvalidShapes);
		}
		let parent = request.parent(&document.network_interface)?;
		if parent != LayerNodeIdentifier::ROOT_PARENT && self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id) {
			return Err(SelectionError::GeometryPending);
		}
		let mut messages = VecDeque::new();
		messages.add(DocumentMessage::StartTransaction);
		messages.add(DocumentMessage::NameInteraction { action: "Created Shapes".into() });
		// new_custom inserts each layer at the top of the stack.
		let mut nodes = Vec::with_capacity(request.shapes.len());
		let mut refs = HashMap::new();
		for shape in request.shapes.iter().rev() {
			let node_id = shape.plan(parent, document.metadata().document_to_viewport, &mut messages)?;
			if let Some(client_id) = &shape.client_id {
				if client_id.trim().is_empty() || refs.insert(client_id.clone(), node_id.0.to_string()).is_some() {
					return Err(SelectionError::InvalidReference(client_id.clone()));
				}
			}
			nodes.push(node_id);
		}
		nodes.reverse();
		let created_layer_ids: Vec<String> = nodes.iter().map(|n| n.0.to_string()).collect();
		if request.select_created {
			messages.add(NodeGraphMessage::SelectedNodesSet { nodes });
		}
		messages.add(DocumentMessage::EndTransaction);
		let frontend = self.handle_message(Message::Batched {
			messages: Vec::from(messages).into_boxed_slice(),
		});
		if let Some(req_id) = request_id {
			self.idempotency.insert(
				id,
				req_id.to_owned(),
				super::idempotency::IdempotentRecord {
					affected_layer_ids: created_layer_ids.clone(),
					created_layer_ids,
					refs,
				},
			);
		}
		Ok(frontend)
	}
}
