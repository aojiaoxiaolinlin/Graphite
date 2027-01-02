//! Inspect and edit selected artwork through the same graph operations and undo history as the tools.
//! IDs cross JSON boundaries as decimal strings so a JavaScript client can round-trip every bit.

use crate::application::Editor;
use crate::consts::DEFAULT_STROKE_WIDTH;
use crate::messages::portfolio::document::graph_operation::utility_types::ModifyInputsContext;
use crate::messages::portfolio::document::node_graph::document_node_definitions::DefinitionIdentifier;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{NodeNetworkInterface, SoleDependentStep, TransactionStatus};
use crate::messages::prelude::*;
use glam::{DAffine2, DVec2};
use graph_craft::document::NodeId;
use graph_craft::document::value::TaggedValue;
use graphene_std::color::SRGBA8;
use graphene_std::raster::BlendMode;
use graphene_std::vector::misc::BooleanOperation;
use graphene_std::vector::style::{GradientForm, GradientSettings, GradientStop, Stroke};
use graphene_std::vector::{Gradient, fill, stroke};
use graphene_std::{Color, NodeParameter};
use serde::{Deserialize, Serialize};

mod create;
mod document;
mod group;
mod idempotency;
mod ops;
#[cfg(test)]
mod ops_tests;
mod path;
mod procedural;
mod procedural_bake;
#[cfg(test)]
mod procedural_tests;
mod svg;
mod symbols;
pub mod timeline;
mod transform;
pub use create::{CreateShapes, PathSegment, Shape, ShapeGeometry};
pub use document::{DocumentLayer, DocumentSnapshot, ExportPngOptions, LayerKind, ReadLayers, ReadPaths, WriteOutcome};
pub use group::GroupSelection;
pub(crate) use idempotency::IdempotencyCache;
pub use ops::{BatchDocumentOps, BooleanLayers, DeleteLayers, DocumentLayerEdit, DocumentOp, DuplicateLayerItem, DuplicateLayers, EditLayers, GroupLayers, MoveLayers};
pub use path::{InsertPathAnchor, LayerEdit, LayerEdits, LayerPath, PathAnchor, PathSegmentEdit, ReadSelectionPaths, RemovePathAnchor, SelectedSegment};
pub use procedural::{
	AddProceduralModifier, EditLayerParameters, LayerParameterEdit, LayerParameters, NodeParameterInfo, NodeParameters, ParameterType, ParameterUpdate, ParameterValue, ProceduralModifier,
	ProceduralNodeSummary, ReadLayerParameters,
};
pub use procedural_bake::{
	AuthoringBakeDiagnostic, BakeDiagnosticCode, BakeDiagnosticSeverity, BakePeriodicMotion, BakePeriodicMotionOutcome, BakeableProceduralLayer, PeriodicFitMode, ProceduralBakeAnalysis,
	SuggestedBakeStrategy,
};
pub use svg::{ImportSvg, ImportSvgOutcome, ImportedSvgLayerNode, SvgFeatureNotice, SvgImportDiagnostics, SvgOpenPathDiagnostic};
pub use symbols::{EditSymbol, SymbolDefinition, SymbolInstance, SymbolOperation, SymbolSnapshot};
pub use transform::SelectionTransform;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionSnapshot {
	pub document_id: String,
	/// Opaque document content token, independent of pan and zoom.
	pub revision: String,
	/// Wait for a fresh snapshot before using its bounds to position artwork.
	pub geometry_pending: bool,
	pub layers: Vec<SelectedLayer>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedLayer {
	pub id: String,
	pub parent_id: Option<String>,
	/// Direct children in layer-panel order, including children outside the selection.
	pub child_ids: Vec<String>,
	pub name: String,
	pub locked: bool,
	pub visible: bool,
	/// Min and max corners of the last evaluated geometry, when available.
	pub document_bounds: Option<[[f64; 2]; 2]>,
	pub viewport_bounds: Option<[[f64; 2]; 2]>,
	pub fill: LayerFill,
	pub can_set_fill: bool,
	pub stroke: Option<LayerStroke>,
	pub can_set_stroke: bool,
	pub opacity: Option<f64>,
	pub can_set_opacity: bool,
	pub blend_mode: Option<String>,
	pub can_set_blend_mode: bool,
	pub can_transform: bool,
	pub can_edit_path: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct LayerStroke {
	pub paint: LayerFill,
	/// A connected or animated width has no static value.
	pub width: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GradientType {
	Linear,
	Radial,
}

fn default_gradient_type() -> GradientType {
	GradientType::Linear
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradientStopSpec {
	pub position: f64,
	pub color: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradientFillSpec {
	#[serde(default = "default_gradient_type")]
	pub gradient_type: GradientType,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub start: Option<[f64; 2]>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub end: Option<[f64; 2]>,
	pub stops: Vec<GradientStopSpec>,
}

/// Fill input accepting either a CSS hex solid color (`"#rrggbb"` / `"#rrggbbaa"`) or a structured linear/radial gradient.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum FillSpec {
	Solid(String),
	Gradient(GradientFillSpec),
}

impl From<&str> for FillSpec {
	fn from(color: &str) -> Self {
		Self::Solid(color.to_owned())
	}
}

impl From<String> for FillSpec {
	fn from(color: String) -> Self {
		Self::Solid(color)
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BooleanOpKind {
	Union,
	#[serde(alias = "subtractFront")]
	Subtract,
	SubtractBack,
	Intersect,
	Difference,
}

impl From<BooleanOpKind> for BooleanOperation {
	fn from(kind: BooleanOpKind) -> Self {
		match kind {
			BooleanOpKind::Union => BooleanOperation::Union,
			BooleanOpKind::Subtract => BooleanOperation::SubtractFront,
			BooleanOpKind::SubtractBack => BooleanOperation::SubtractBack,
			BooleanOpKind::Intersect => BooleanOperation::Intersect,
			BooleanOpKind::Difference => BooleanOperation::Difference,
		}
	}
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LayerFill {
	None,
	Solid {
		color: String,
	},
	Gradient {
		#[serde(rename = "gradientType")]
		gradient_type: GradientType,
		#[serde(skip_serializing_if = "Option::is_none")]
		start: Option<[f64; 2]>,
		#[serde(skip_serializing_if = "Option::is_none")]
		end: Option<[f64; 2]>,
		stops: Vec<GradientStopSpec>,
	},
	Connected,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetSelectionFill {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub layer_ids: Vec<String>,
	/// CSS sRGB in #rrggbb or #rrggbbaa form.
	pub color: String,
}

/// All provided properties apply to the same explicit set of selected layers in one undo step.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectionEdit {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub layer_ids: Vec<String>,
	pub fill: Option<FillSpec>,
	pub stroke: Option<StrokeEdit>,
	pub opacity: Option<f64>,
	pub blend_mode: Option<String>,
	pub transform: Option<SelectionTransform>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrokeEdit {
	pub color: Option<String>,
	pub width: Option<f64>,
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum SelectionError {
	#[error("No active document")]
	NoDocument,
	#[error("Select layers in the document network")]
	NestedNetwork,
	#[error("Finish the active edit or history preview first")]
	Busy,
	#[error("Document changed, read the selection again")]
	StaleDocument,
	#[error("Expected a nonempty list of unique layer IDs")]
	InvalidTargets,
	#[error("Give the group a nonempty name")]
	InvalidGroupName,
	#[error("Select layers with the same parent to form one group, excluding artboards")]
	InvalidGroupLayers,
	#[error("Expected #rrggbb or #rrggbbaa")]
	InvalidColor,
	#[error("Layer {0} is not selected")]
	NotSelected(String),
	#[error("Layer {0} does not exist in this document")]
	NotFound(String),
	#[error("Layer {0} or its parent is locked")]
	Locked(String),
	#[error("Layer {0} has no editable fill input")]
	UnsupportedFill(String),
	#[error("Specify a fill, stroke or transform")]
	EmptyEdit,
	#[error("Specify a stroke color or a finite, nonnegative width")]
	InvalidStroke,
	#[error("Layer {0} has no editable stroke input")]
	UnsupportedStroke(String),
	#[error("Wait for the current render before positioning artwork")]
	GeometryPending,
	#[error("Layer {0} has no editable transform or usable geometry")]
	UnsupportedTransform(String),
	#[error("The transform must be finite and invertible. Supply at most one of translate and position")]
	InvalidTransform,
	#[error("Supply at least one shape and give each shape a name")]
	InvalidShapes,
	#[error("Shape {0} requires finite coordinates, positive dimensions and a nonempty path")]
	InvalidGeometry(String),
	#[error("Specify the ID of a visible artboard when creating artwork in a document with multiple artboards")]
	InvalidArtboard,
	#[error("Layer {0} has no usable native Path node")]
	UnsupportedPath(String),
	#[error("Layer {0} needs a fill, stroke, anchor or segment edit")]
	EmptyLayerEdit(String),
	#[error("Layer {0} requires unique, existing anchor and segment IDs, finite coordinates and at most two controls per segment")]
	InvalidPathEdit(String),
	#[error("Target parent must be an existing group, artboard, or document root")]
	InvalidParent,
	#[error("Invalid move destination or hierarchy cycle")]
	InvalidMove,
	#[error("Request ID must be nonempty and unique to one operation")]
	InvalidRequestId,
	#[error("Invalid or unknown in-batch reference: {0}")]
	InvalidReference(String),
	#[error("Invalid export bounds, scale factor, or padding")]
	InvalidExportBounds,
	#[error("Gradient requires at least 2 valid stops (position in 0..=1, CSS hex color) and finite, distinct start/end points when specified")]
	InvalidGradient,
	#[error("Opacity must be a finite number in 0.0..=1.0")]
	InvalidOpacity,
	#[error("Layer {0} has no editable opacity input")]
	UnsupportedOpacity(String),
	#[error("Unknown blend mode: {0}")]
	InvalidBlendMode(String),
	#[error("Layer {0} has no editable blend mode input")]
	UnsupportedBlendMode(String),
	#[error("Boolean operation requires at least 2 unlocked non-artboard layers with the same parent and a nonempty name")]
	InvalidBooleanLayers,
	#[error("{0}")]
	InvalidParameter(String),
	#[error("{0}")]
	InvalidSymbol(String),
	#[error("{0}")]
	InvalidSvg(String),
}

fn layer_id(layer: LayerNodeIdentifier) -> String {
	layer.to_node().0.to_string()
}

fn parse_color(color: &str) -> Result<SRGBA8, SelectionError> {
	let hex = color.strip_prefix('#').filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit())).ok_or(SelectionError::InvalidColor)?;
	SRGBA8::from_hex_str(hex).ok_or(SelectionError::InvalidColor)
}

pub(crate) fn parse_blend_mode(name: &str) -> Result<BlendMode, SelectionError> {
	let normalized: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect();
	match normalized.as_str() {
		"normal" => Ok(BlendMode::Normal),
		"darken" => Ok(BlendMode::Darken),
		"multiply" => Ok(BlendMode::Multiply),
		"colorburn" => Ok(BlendMode::ColorBurn),
		"linearburn" => Ok(BlendMode::LinearBurn),
		"darkercolor" => Ok(BlendMode::DarkerColor),
		"lighten" => Ok(BlendMode::Lighten),
		"screen" => Ok(BlendMode::Screen),
		"colordodge" => Ok(BlendMode::ColorDodge),
		"lineardodge" | "add" | "lineardodgeadd" => Ok(BlendMode::LinearDodge),
		"lightercolor" => Ok(BlendMode::LighterColor),
		"overlay" => Ok(BlendMode::Overlay),
		"softlight" => Ok(BlendMode::SoftLight),
		"hardlight" => Ok(BlendMode::HardLight),
		"vividlight" => Ok(BlendMode::VividLight),
		"linearlight" => Ok(BlendMode::LinearLight),
		"pinlight" => Ok(BlendMode::PinLight),
		"hardmix" => Ok(BlendMode::HardMix),
		"difference" => Ok(BlendMode::Difference),
		"exclusion" => Ok(BlendMode::Exclusion),
		"subtract" => Ok(BlendMode::Subtract),
		"divide" => Ok(BlendMode::Divide),
		"hue" => Ok(BlendMode::Hue),
		"saturation" => Ok(BlendMode::Saturation),
		"color" => Ok(BlendMode::Color),
		"luminosity" => Ok(BlendMode::Luminosity),
		"erase" => Ok(BlendMode::Erase),
		"restore" => Ok(BlendMode::Restore),
		"multiplyalpha" => Ok(BlendMode::MultiplyAlpha),
		_ => Err(SelectionError::InvalidBlendMode(name.to_owned())),
	}
}

pub(crate) fn parse_boolean_operation(name: &str) -> Result<BooleanOperation, SelectionError> {
	let normalized: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect();
	match normalized.as_str() {
		"union" => Ok(BooleanOperation::Union),
		"subtract" | "subtractfront" => Ok(BooleanOperation::SubtractFront),
		"subtractback" => Ok(BooleanOperation::SubtractBack),
		"intersect" => Ok(BooleanOperation::Intersect),
		"difference" => Ok(BooleanOperation::Difference),
		_ => Err(SelectionError::InvalidParameter(format!("Unknown boolean operation: {name}"))),
	}
}

pub(crate) enum ValidatedFill {
	Solid(SRGBA8),
	Gradient {
		gradient: Gradient,
		form: GradientForm,
		start_doc: Option<DVec2>,
		end_doc: Option<DVec2>,
	},
}

pub(crate) fn validate_fill_spec(spec: &FillSpec) -> Result<ValidatedFill, SelectionError> {
	match spec {
		FillSpec::Solid(hex) => Ok(ValidatedFill::Solid(parse_color(hex)?)),
		FillSpec::Gradient(grad) => {
			if grad.stops.len() < 2 {
				return Err(SelectionError::InvalidGradient);
			}
			if grad.start.is_some() != grad.end.is_some() {
				return Err(SelectionError::InvalidGradient);
			}
			let (start_doc, end_doc) = match (grad.start, grad.end) {
				(Some([sx, sy]), Some([ex, ey])) => {
					let s = DVec2::new(sx, sy);
					let e = DVec2::new(ex, ey);
					if !s.is_finite() || !e.is_finite() || s.distance_squared(e) <= 1e-12 {
						return Err(SelectionError::InvalidGradient);
					}
					(Some(s), Some(e))
				}
				_ => (None, None),
			};
			let mut stops = Vec::with_capacity(grad.stops.len());
			for stop in &grad.stops {
				if !stop.position.is_finite() || !(0. ..=1.).contains(&stop.position) {
					return Err(SelectionError::InvalidGradient);
				}
				let color = Color::from(parse_color(&stop.color)?);
				stops.push(GradientStop {
					position: stop.position,
					midpoint: 0.5,
					color,
				});
			}
			let form = match grad.gradient_type {
				GradientType::Linear => GradientForm::Linear,
				GradientType::Radial => GradientForm::Radial,
			};
			Ok(ValidatedFill::Gradient {
				gradient: Gradient::new(stops),
				form,
				start_doc,
				end_doc,
			})
		}
	}
}

pub(crate) fn gradient_transform_from_local_points(start_local: DVec2, end_local: DVec2) -> DAffine2 {
	let x_axis = end_local - start_local;
	let y_axis = x_axis.perp();
	DAffine2::from_cols(x_axis, y_axis, start_local)
}

fn gradient_fill_from_ramp(ramp: &graphene_std::vector::style::GradientRamp, gradient_form: GradientForm, start: Option<[f64; 2]>, end: Option<[f64; 2]>) -> LayerFill {
	let gradient = Gradient::from(ramp);
	let stops = (0..gradient.len())
		.filter_map(|i| {
			let color = gradient.color(i)?;
			let position = gradient.position(i, ramp.gradient_cyclic);
			Some(GradientStopSpec {
				position,
				color: SRGBA8::from(color).to_css_hex(),
			})
		})
		.collect();
	let gradient_type = match gradient_form {
		GradientForm::Linear => GradientType::Linear,
		GradientForm::Radial => GradientType::Radial,
	};
	LayerFill::Gradient { gradient_type, start, end, stops }
}

fn paint_value(value: Option<&TaggedValue>) -> LayerFill {
	match value {
		Some(TaggedValue::Color(color)) => LayerFill::Solid {
			color: SRGBA8::from(*color).to_css_hex(),
		},
		Some(TaggedValue::GradientRamp(ramp)) => gradient_fill_from_ramp(ramp, GradientForm::Linear, None, None),
		Some(value) if value.is_no_paint() => LayerFill::None,
		_ => LayerFill::Connected,
	}
}

/// A node feeding multiple layers cannot be changed locally without editing its siblings too.
fn editable_node(id: NodeId, layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> bool {
	!network.is_locked(&id, &[])
		&& network.is_sole_dependent(id, &[], |downstream, _| {
			if downstream == layer.to_node() {
				SoleDependentStep::Terminate
			} else if network.is_layer(&downstream, &[]) {
				SoleDependentStep::Escape
			} else {
				SoleDependentStep::Continue
			}
		})
}

fn paintable(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> bool {
	!network.is_artboard(&layer.to_node(), &[]) && network.layer_hosts_paint_nodes(&layer.to_node(), &[])
}

fn fill_details(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> (LayerFill, bool) {
	let reference = DefinitionIdentifier::ProtoNode(fill::IDENTIFIER);
	let Some(id) = ModifyInputsContext::locate_node_in_layer_chain(&reference, layer, network) else {
		return (LayerFill::None, paintable(layer, network));
	};
	let Some(node) = network.document_node(&id, &[]) else {
		return (LayerFill::None, paintable(layer, network));
	};
	let fill = match node.input_value(fill::PaintInput) {
		Some(TaggedValue::GradientRamp(ramp)) => {
			let curvatures = crate::messages::tool::common_functionality::graph_modification_utils::fill_node_curvatures(node);
			let gradient_form = curvatures.and_then(GradientForm::from_curvatures).unwrap_or_default();
			let has_transform = matches!(node.input(fill::HasTransformInput).and_then(|input| input.as_value()), Some(&TaggedValue::Bool(true)));
			let (start, end) = if has_transform {
				if let Some(&TaggedValue::DAffine2(local_transform)) = node.input(fill::TransformInput).and_then(|input| input.as_value()) {
					let to_doc = network.document_metadata().transform_to_document(layer);
					let doc_xform = to_doc * local_transform;
					let s = doc_xform.transform_point2(DVec2::ZERO);
					let e = doc_xform.transform_point2(DVec2::X);
					if s.is_finite() && e.is_finite() { (Some([s.x, s.y]), Some([e.x, e.y])) } else { (None, None) }
				} else {
					(None, None)
				}
			} else {
				(None, None)
			};
			gradient_fill_from_ramp(ramp, gradient_form, start, end)
		}
		other => paint_value(other),
	};
	let editable = fill != LayerFill::Connected && paintable(layer, network) && editable_node(id, layer, network);
	(fill, editable)
}

fn can_host_blending(layer: LayerNodeIdentifier, network: &NodeNetworkInterface, proto: &graph_craft::ProtoNodeIdentifier) -> bool {
	!network.is_artboard(&layer.to_node(), &[]) && network.layer_chain_hosts_node(&layer.to_node(), &[], proto)
}

pub(super) fn opacity_details(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> (Option<f64>, bool) {
	let proto = graphene_std::blending_nodes::opacity::IDENTIFIER;
	let reference = DefinitionIdentifier::ProtoNode(proto.clone());
	let Some(id) = ModifyInputsContext::locate_node_in_layer_chain(&reference, layer, network) else {
		return (Some(1.0), can_host_blending(layer, network, &proto));
	};
	let Some(node) = network.document_node(&id, &[]) else {
		return (Some(1.0), can_host_blending(layer, network, &proto));
	};
	let has_opacity_input = node.input(graphene_std::blending_nodes::opacity::HasOpacityInput);
	let opacity_input = node.input(graphene_std::blending_nodes::opacity::OpacityInput);
	let has_opacity = match has_opacity_input.and_then(|i| i.as_non_exposed_value()) {
		Some(TaggedValue::Bool(enabled)) => *enabled,
		_ => return (None, false),
	};
	let opacity = if !has_opacity {
		Some(1.0)
	} else {
		match opacity_input.and_then(|i| i.as_non_exposed_value()) {
			Some(TaggedValue::Number(pct)) if pct.is_finite() => Some((pct / 100.).clamp(0., 1.)),
			_ => return (None, false),
		}
	};
	let editable = can_host_blending(layer, network, &proto) && editable_node(id, layer, network);
	(opacity, editable)
}

pub(super) fn blend_mode_details(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> (Option<String>, bool) {
	let proto = graphene_std::blending_nodes::blend_mode::IDENTIFIER;
	let reference = DefinitionIdentifier::ProtoNode(proto.clone());
	let Some(id) = ModifyInputsContext::locate_node_in_layer_chain(&reference, layer, network) else {
		return (Some(BlendMode::Normal.to_string()), can_host_blending(layer, network, &proto));
	};
	let Some(node) = network.document_node(&id, &[]) else {
		return (Some(BlendMode::Normal.to_string()), can_host_blending(layer, network, &proto));
	};
	let mode = match node.input(graphene_std::blending_nodes::blend_mode::BlendModeInput).and_then(|i| i.as_non_exposed_value()) {
		Some(TaggedValue::BlendMode(mode)) => mode.to_string(),
		_ => return (None, false),
	};
	let editable = can_host_blending(layer, network, &proto) && editable_node(id, layer, network);
	(Some(mode), editable)
}

fn stroke_details(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> (Option<(NodeId, LayerStroke)>, bool) {
	let reference = DefinitionIdentifier::ProtoNode(stroke::IDENTIFIER);
	let Some(id) = ModifyInputsContext::locate_node_in_layer_chain(&reference, layer, network) else {
		return (None, paintable(layer, network));
	};
	let Some(node) = network.document_node(&id, &[]) else { return (None, false) };
	let paint = paint_value(node.input_value(stroke::PaintInput));
	let width = match node.input_value(stroke::WeightInput) {
		Some(TaggedValue::Number(width)) => Some(*width),
		_ => None,
	};
	let editable = paint != LayerFill::Connected && width.is_some() && paintable(layer, network) && editable_node(id, layer, network);
	(Some((id, LayerStroke { paint, width })), editable)
}

impl StrokeEdit {
	fn validate(&self) -> Result<Option<SRGBA8>, SelectionError> {
		if (self.color.is_none() && self.width.is_none()) || self.width.is_some_and(|width| !width.is_finite() || width < 0.) {
			return Err(SelectionError::InvalidStroke);
		}
		self.color.as_deref().map(parse_color).transpose()
	}

	fn new_stroke(&self, layer: LayerNodeIdentifier, color: Option<SRGBA8>) -> Option<GraphOperationMessage> {
		let width = self.width.unwrap_or(DEFAULT_STROKE_WIDTH);
		let color = Some(color.map(Color::from).unwrap_or(Color::BLACK));
		(width > 0.).then(|| GraphOperationMessage::StrokeSet {
			layer,
			color,
			stroke: Stroke::new(width),
		})
	}

	fn plan(&self, layer: LayerNodeIdentifier, network: &NodeNetworkInterface, messages: &mut Vec<Message>) -> Result<(), SelectionError> {
		let color = self.validate()?;
		let (current, editable) = stroke_details(layer, network);
		if !editable {
			return Err(SelectionError::UnsupportedStroke(layer_id(layer)));
		}
		let Some((node_id, current)) = current else {
			if let Some(stroke) = self.new_stroke(layer, color) {
				messages.push(stroke.into());
			}
			return Ok(());
		};
		// Only touch the requested inputs. Cap, join, dashes and any wires to them belong to the artist.
		if let Some(color) = color
			&& current.paint != (LayerFill::Solid { color: color.to_css_hex() })
		{
			messages.push(
				NodeGraphMessage::SetInputValue {
					node_id,
					input_index: stroke::PaintInput::INDEX,
					value: TaggedValue::Color(color.into()).into(),
				}
				.into(),
			);
		}
		if let Some(width) = self.width
			&& current.width != Some(width)
		{
			messages.push(
				NodeGraphMessage::SetInputValue {
					node_id,
					input_index: stroke::WeightInput::INDEX,
					value: TaggedValue::Number(width).into(),
				}
				.into(),
			);
		}
		Ok(())
	}
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
	Read,
	Edit,
}

fn resolve_layer(network: &NodeNetworkInterface, id: &str) -> Result<LayerNodeIdentifier, SelectionError> {
	let node_val = id.parse::<u64>().map_err(|_| SelectionError::NotFound(id.to_owned()))?;
	if node_val.to_string() != id {
		return Err(SelectionError::NotFound(id.to_owned()));
	}
	let candidate = LayerNodeIdentifier::new_unchecked(NodeId(node_val));
	network
		.document_metadata()
		.all_layers()
		.find(|&layer| layer == candidate)
		.ok_or_else(|| SelectionError::NotFound(id.to_owned()))
}

fn document_targets<'a>(network: &NodeNetworkInterface, ids: impl Iterator<Item = &'a String>, access: Access) -> Result<Vec<LayerNodeIdentifier>, SelectionError> {
	let available: HashMap<_, _> = network.document_metadata().all_layers().map(|layer| (layer_id(layer), layer)).collect();
	let selected = network.selected_nodes();
	let mut seen = HashSet::new();
	let mut layers = Vec::new();
	for id in ids {
		let &layer = available.get(id).ok_or_else(|| SelectionError::NotFound(id.clone()))?;
		if !seen.insert(layer) {
			return Err(SelectionError::InvalidTargets);
		}
		if access == Access::Edit && selected.layer_locked(layer, network) {
			return Err(SelectionError::Locked(id.clone()));
		}
		layers.push(layer);
	}
	if layers.is_empty() {
		return Err(SelectionError::InvalidTargets);
	}
	Ok(layers)
}

fn selected_targets<'a>(network: &NodeNetworkInterface, ids: impl Iterator<Item = &'a String>, access: Access) -> Result<Vec<LayerNodeIdentifier>, SelectionError> {
	let selected = network.selected_nodes();
	let available: HashMap<_, _> = selected.selected_layers(network.document_metadata()).map(|layer| (layer_id(layer), layer)).collect();
	let mut seen = HashSet::new();
	let mut layers = Vec::new();
	for id in ids {
		let &layer = available.get(id).ok_or_else(|| SelectionError::NotSelected(id.clone()))?;
		if !seen.insert(layer) {
			return Err(SelectionError::InvalidTargets);
		}
		if access == Access::Edit && selected.layer_locked(layer, network) {
			return Err(SelectionError::Locked(id.clone()));
		}
		layers.push(layer);
	}
	if layers.is_empty() {
		return Err(SelectionError::InvalidTargets);
	}
	Ok(layers)
}

fn plan_style(layer: LayerNodeIdentifier, fill_spec: Option<&ValidatedFill>, stroke: Option<&StrokeEdit>, network: &NodeNetworkInterface, messages: &mut Vec<Message>) -> Result<(), SelectionError> {
	if let Some(validated) = fill_spec {
		let (current_fill, editable) = fill_details(layer, network);
		if !editable {
			return Err(SelectionError::UnsupportedFill(layer_id(layer)));
		}
		match validated {
			ValidatedFill::Solid(color) => {
				if current_fill != (LayerFill::Solid { color: color.to_css_hex() }) {
					let color = Some(Color::from(*color));
					messages.push(GraphOperationMessage::FillColorSet { layer, color }.into());
				}
			}
			ValidatedFill::Gradient { gradient, form, start_doc, end_doc } => {
				let transform = match (start_doc, end_doc) {
					(Some(s), Some(e)) => {
						let to_doc = network.document_metadata().transform_to_document(layer);
						if !transform::invertible(to_doc) {
							return Err(SelectionError::InvalidGradient);
						}
						let to_local = to_doc.inverse();
						let start_local = to_local.transform_point2(*s);
						let end_local = to_local.transform_point2(*e);
						if !start_local.is_finite() || !end_local.is_finite() || start_local.distance_squared(end_local) <= 1e-12 {
							return Err(SelectionError::InvalidGradient);
						}
						Some(gradient_transform_from_local_points(start_local, end_local))
					}
					_ => None,
				};
				messages.push(
					GraphOperationMessage::FillGradientSet {
						layer,
						gradient: gradient.clone(),
						gradient_form: Some(*form),
						gradient_settings: GradientSettings::default(),
						transform,
					}
					.into(),
				);
			}
		}
	}
	if let Some(stroke) = stroke {
		stroke.plan(layer, network, messages)?;
	}
	Ok(())
}

pub(super) fn plan_blending(
	layer: LayerNodeIdentifier,
	opacity: Option<f64>,
	blend_mode: Option<BlendMode>,
	network: &NodeNetworkInterface,
	messages: &mut Vec<Message>,
) -> Result<(), SelectionError> {
	if let Some(opacity) = opacity {
		if !opacity.is_finite() || !(0. ..=1.).contains(&opacity) {
			return Err(SelectionError::InvalidOpacity);
		}
		let (_, editable) = opacity_details(layer, network);
		if !editable {
			return Err(SelectionError::UnsupportedOpacity(layer_id(layer)));
		}
		messages.push(GraphOperationMessage::OpacitySet { layer, opacity }.into());
	}
	if let Some(blend_mode) = blend_mode {
		let (_, editable) = blend_mode_details(layer, network);
		if !editable {
			return Err(SelectionError::UnsupportedBlendMode(layer_id(layer)));
		}
		messages.push(GraphOperationMessage::BlendModeSet { layer, blend_mode }.into());
	}
	Ok(())
}

impl Editor {
	fn selection_document(&self) -> Result<(DocumentId, &DocumentMessageHandler), SelectionError> {
		let (id, document) = self.active_document().ok_or(SelectionError::NoDocument)?;
		if !document.selection_network_path().is_empty() {
			return Err(SelectionError::NestedNetwork);
		}
		Ok((id, document))
	}

	fn editable_document(&self, document_id: &str, revision: &str) -> Result<(DocumentId, &DocumentMessageHandler), SelectionError> {
		let (id, document) = self.selection_document()?;
		if document.network_interface.transaction_status() != TransactionStatus::Finished
			|| document.previewed_history_step().is_some()
			|| self.dispatcher.message_handlers.animation_message_handler.is_scrubbing(Some(id))
			|| self.dispatcher.message_handlers.animation_message_handler.is_rig_dragging(Some(id))
		{
			return Err(SelectionError::Busy);
		}
		if document_id != id.0.to_string() || revision != document.current_hash().to_string() {
			return Err(SelectionError::StaleDocument);
		}
		Ok((id, document))
	}

	fn check_idempotent(&self, document_id: &str, request_id: &str) -> Result<Option<idempotency::IdempotentRecord>, SelectionError> {
		match self.cached_request(document_id, request_id)? {
			Some(idempotency::Cached::Edit(record)) => Ok(Some(record.clone())),
			Some(idempotency::Cached::Proposal(_)) => Err(SelectionError::InvalidRequestId),
			None => Ok(None),
		}
	}

	fn check_idempotent_svg(&self, document_id: &str, request_id: &str) -> Result<Option<ImportSvgOutcome>, SelectionError> {
		if self.cached_request(document_id, request_id)?.is_none() {
			return Ok(None);
		}
		let (id, document) = self.selection_document()?;
		let Some(saved) = self.idempotency.get_svg_import(id, request_id) else {
			return Err(SelectionError::InvalidRequestId);
		};
		let mut outcome = (**saved).clone();
		outcome.document_id = id.0.to_string();
		outcome.revision = document.current_hash().to_string();
		outcome.geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id);
		outcome.replayed = true;
		Ok(Some(outcome))
	}

	fn cached_request(&self, document_id: &str, request_id: &str) -> Result<Option<&idempotency::Cached>, SelectionError> {
		let (id, document) = self.selection_document()?;
		if document.network_interface.transaction_status() != TransactionStatus::Finished
			|| document.previewed_history_step().is_some()
			|| self.dispatcher.message_handlers.animation_message_handler.is_scrubbing(Some(id))
			|| self.dispatcher.message_handlers.animation_message_handler.is_rig_dragging(Some(id))
		{
			return Err(SelectionError::Busy);
		}
		if document_id != id.0.to_string() {
			return Err(SelectionError::StaleDocument);
		}
		Ok(self.idempotency.get(id, request_id))
	}

	/// Selected artwork in layer-panel order, including layers with inherited locks.
	pub fn selection_snapshot(&self) -> Result<SelectionSnapshot, SelectionError> {
		let (id, document) = self.selection_document()?;
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id);
		let metadata = document.metadata();
		let network = &document.network_interface;
		let selected = network.selected_nodes();
		let layers = selected
			.selected_layers(metadata)
			.map(|layer| {
				let locked = selected.layer_locked(layer, network);
				let (fill, can_fill) = fill_details(layer, network);
				let (stroke, can_stroke) = stroke_details(layer, network);
				let (opacity, can_opacity) = opacity_details(layer, network);
				let (blend_mode, can_blend_mode) = blend_mode_details(layer, network);
				SelectedLayer {
					id: layer_id(layer),
					parent_id: layer.parent(metadata).filter(|&parent| parent != LayerNodeIdentifier::ROOT_PARENT).map(layer_id),
					child_ids: layer.children(metadata).map(layer_id).collect(),
					name: network.display_name(&layer.to_node(), &[]),
					locked,
					visible: selected.layer_visible(layer, network),
					document_bounds: transform::document_bounds(layer, metadata).map(|bounds| bounds.map(Into::into)),
					viewport_bounds: metadata.bounding_box_viewport(layer).map(|bounds| bounds.map(Into::into)),
					can_set_fill: !locked && can_fill,
					fill,
					stroke: stroke.map(|(_, stroke)| stroke),
					can_set_stroke: !locked && can_stroke,
					opacity,
					can_set_opacity: !locked && can_opacity,
					blend_mode,
					can_set_blend_mode: !locked && can_blend_mode,
					can_transform: !locked && !geometry_pending && transform::editable_transform(layer, network).is_some(),
					can_edit_path: !locked && !geometry_pending && path::path_transform(layer, network, Access::Edit).is_some(),
				}
			})
			.collect();
		Ok(SelectionSnapshot {
			document_id: id.0.to_string(),
			revision: document.current_hash().to_string(),
			geometry_pending,
			layers,
		})
	}

	/// Change an explicit subset of the current selection as one undo step. Deliver the returned
	/// frontend messages just like the result of Editor::handle_message.
	pub fn set_selection_fill(&mut self, request: &SetSelectionFill) -> Result<Vec<FrontendMessage>, SelectionError> {
		self.edit_selection(&SelectionEdit {
			document_id: request.document_id.clone(),
			revision: request.revision.clone(),
			request_id: request.request_id.clone(),
			layer_ids: request.layer_ids.clone(),
			fill: Some(FillSpec::Solid(request.color.clone())),
			stroke: None,
			opacity: None,
			blend_mode: None,
			transform: None,
		})
	}

	/// Preflight all targets and properties before enqueuing a single undoable edit.
	pub fn edit_selection(&mut self, request: &SelectionEdit) -> Result<Vec<FrontendMessage>, SelectionError> {
		let request_id = idempotency::IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& self.check_idempotent(&request.document_id, req_id)?.is_some()
		{
			return Ok(Vec::new());
		}
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let network = &document.network_interface;
		if request.fill.is_none() && request.stroke.is_none() && request.opacity.is_none() && request.blend_mode.is_none() && request.transform.is_none() {
			return Err(SelectionError::EmptyEdit);
		}
		let fill = request.fill.as_ref().map(validate_fill_spec).transpose()?;
		let blend_mode = request.blend_mode.as_deref().map(parse_blend_mode).transpose()?;
		let targets = selected_targets(network, request.layer_ids.iter(), Access::Edit)?;
		let affected_layer_ids: Vec<String> = targets.iter().copied().map(layer_id).collect();
		let mut messages = Vec::new();
		for &layer in &targets {
			plan_style(layer, fill.as_ref(), request.stroke.as_ref(), network, &mut messages)?;
			plan_blending(layer, request.opacity, blend_mode, network, &mut messages)?;
		}
		if let Some(transform) = &request.transform {
			if self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id) {
				return Err(SelectionError::GeometryPending);
			}
			transform.plan(&targets.into_iter().collect(), network, &mut messages)?;
		}
		let frontend = self.apply_selection_edits(messages);
		if let Some(req_id) = request_id {
			self.idempotency.insert(
				id,
				req_id.to_owned(),
				idempotency::IdempotentRecord {
					affected_layer_ids,
					..Default::default()
				},
			);
		}
		Ok(frontend)
	}

	fn apply_selection_edits(&mut self, mut messages: Vec<Message>) -> Vec<FrontendMessage> {
		if messages.is_empty() {
			return Vec::new();
		}
		messages.insert(0, DocumentMessage::StartTransaction.into());
		messages.push(DocumentMessage::EndTransaction.into());
		messages.push(OverlaysMessage::Draw.into());
		self.handle_message(Message::Batched {
			messages: messages.into_boxed_slice(),
		})
	}

	/// Select the global primary working color from a `#rrggbb` hex string (used by desktop IPC integration tests).
	pub fn select_working_color_hex(&mut self, hex: &str) -> Result<Vec<FrontendMessage>, SelectionError> {
		let color = Color::from(parse_color(hex)?);
		Ok(self.handle_message(ToolMessage::SelectWorkingColor { color, primary: true }))
	}

	/// Inspect planar face regions, per-region fills, shared boundary segments, and boundary gap for a vector layer.
	pub fn inspect_layer_topology(&self, layer_id: &str) -> Result<serde_json::Value, SelectionError> {
		let (_, doc) = self.selection_document()?;
		let layer = resolve_layer(&doc.network_interface, layer_id)?;
		let vector = doc
			.network_interface
			.compute_modified_vector(layer)
			.ok_or_else(|| SelectionError::UnsupportedPath(layer_id.to_owned()))?;
		let regions = vector.construct_face_regions();
		let fills = doc
			.network_interface
			.layer_path_node(layer)
			.and_then(|(_, m)| m)
			.map(|m| m.region_fills().clone())
			.unwrap_or_default();
		let layer_to_doc = doc.metadata().transform_to_document(layer);
		let regions_json: Vec<serde_json::Value> = regions
			.iter()
			.map(|r| {
				let doc_pt = layer_to_doc.transform_point2(r.interior_point);
				let fill_hex = fills.get(&r.id).copied().map(|c| {
					let css = graphene_std::color::SRGBA8::from(c).to_css_hex();
					css.get(..7).unwrap_or(&css).to_ascii_lowercase()
				});
				serde_json::json!({
					"id": serde_json::to_value(r.id).unwrap_or_default().to_string(),
					"interiorPoint": [doc_pt.x, doc_pt.y],
					"fill": fill_hex,
				})
			})
			.collect();
		let mut shared_segments = Vec::new();
		for i in 0..regions.len() {
			for j in (i + 1)..regions.len() {
				for seg_id in graphene_std::vector::shared_boundary_segments(&regions[i], &regions[j]) {
					if let Some((start_id, end_id, _)) = vector.segment_points_from_id(seg_id) {
						let start_pos = vector.position_from_id(start_id).map(|p| layer_to_doc.transform_point2(p));
						let end_pos = vector.position_from_id(end_id).map(|p| layer_to_doc.transform_point2(p));
						shared_segments.push(serde_json::json!({
							"id": seg_id.inner().to_string(),
							"startAnchor": start_id.inner().to_string(),
							"endAnchor": end_id.inner().to_string(),
							"startPos": start_pos.map(|p| [p.x, p.y]),
							"endPos": end_pos.map(|p| [p.x, p.y]),
						}));
					}
				}
			}
		}
		let gap = graphene_std::vector::max_shared_boundary_gap(&vector.vector, &vector.paths);
		Ok(serde_json::json!({
			"regionCount": regions.len(),
			"regions": regions_json,
			"sharedSegments": shared_segments,
			"maxSharedBoundaryGap": gap,
			"anchorCount": vector.anchor_points().count(),
			"closed": vector.anchor_endpoints().count() == 0,
		}))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::messages::portfolio::document::graph_operation::utility_types::TransformIn;
	use crate::messages::portfolio::document::utility_types::misc::GroupFolderType;
	use crate::messages::portfolio::document::utility_types::network_interface::InputConnector;
	use crate::messages::tool::common_functionality::graph_modification_utils::{get_fill_color, get_fill_id, get_stroke_id, get_stroke_options};
	use crate::test_utils::EditorTestUtils;
	use glam::{DAffine2, DVec2};
	use graph_craft::document::NodeInput;
	use graphene_std::vector::style::StrokeCap;
	use serde_json::json;

	fn edit(editor: &EditorTestUtils, mut properties: serde_json::Value) -> SelectionEdit {
		let snapshot = editor.editor.selection_snapshot().unwrap();
		properties["documentId"] = json!(snapshot.document_id);
		properties["revision"] = json!(snapshot.revision);
		properties["layerIds"] = json!(snapshot.layers.iter().map(|layer| &layer.id).collect::<Vec<_>>());
		serde_json::from_value(properties).unwrap()
	}

	fn recolor(snapshot: &SelectionSnapshot) -> SetSelectionFill {
		SetSelectionFill {
			document_id: snapshot.document_id.clone(),
			revision: snapshot.revision.clone(),
			request_id: None,
			layer_ids: snapshot.layers.iter().map(|layer| layer.id.clone()).collect(),
			color: "#d4a63980".into(),
		}
	}

	async fn rectangles(editor: &mut EditorTestUtils) -> [LayerNodeIdentifier; 2] {
		editor.new_document().await;
		editor.draw_rect(10., 20., 50., 60.).await;
		let left = editor.get_selected_layer().await.unwrap();
		editor.draw_rect(100., 20., 140., 60.).await;
		[left, editor.get_selected_layer().await.unwrap()]
	}

	#[tokio::test]
	async fn combined_edit_uses_document_axes_inside_a_rotated_scaled_parent() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		editor
			.handle_message(DocumentMessage::GroupSelectedLayers {
				group_folder_type: GroupFolderType::Layer,
			})
			.await;
		let group = right.parent(editor.active_document().metadata()).unwrap();
		editor
			.handle_message(GraphOperationMessage::TransformSet {
				layer: group,
				transform: DAffine2::from_scale_angle_translation(DVec2::new(2., 0.75), 0.42, DVec2::new(-65., 17.)),
				transform_in: TransformIn::Local,
				skip_rerender: false,
			})
			.await;
		editor
			.handle_message(NodeGraphMessage::SelectedNodesSet {
				nodes: vec![left.to_node(), right.to_node()],
			})
			.await;
		let before = editor.editor.selection_snapshot().unwrap();
		assert!(before.layers.iter().all(|layer| layer.can_transform && layer.can_set_stroke));
		let original = [left, right].map(|layer| editor.active_document().metadata().transform_to_document(layer));
		let request = edit(
			&editor,
			json!({
				"fill": "#ffdc00", "stroke": {"color": "#174aaa80", "width": 7.5},
				"transform": { "scale": [1.5, 0.5], "rotationDegrees": 90, "pivot": [25, 20], "translate": [13, -22] }
			}),
		);
		editor.editor.edit_selection(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let after = editor.editor.selection_snapshot().unwrap();
		for layer in &after.layers {
			assert_eq!(layer.fill, LayerFill::Solid { color: "#ffdc00".into() });
			let stroke = layer.stroke.as_ref().unwrap();
			assert_eq!(stroke.width, Some(7.5));
			assert_eq!(stroke.paint, LayerFill::Solid { color: "#174aaa80".into() });
		}
		for (layer, old) in [left, right].into_iter().zip(original) {
			let actual = editor.active_document().metadata().transform_to_document(layer);
			for point in [DVec2::ZERO, DVec2::X, DVec2::Y] {
				let relative = old.transform_point2(point) - DVec2::new(25., 20.);
				let expected = DVec2::new(-relative.y * 0.5, relative.x * 1.5) + DVec2::new(38., -2.);
				assert!(actual.transform_point2(point).abs_diff_eq(expected, 1e-6));
			}
		}
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, before.revision);
		editor.handle_message(DocumentMessage::Redo).await;
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, after.revision);
	}

	#[tokio::test]
	async fn group_and_child_move_once_and_only_requested_layers_determine_the_pivot() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		editor
			.handle_message(DocumentMessage::GroupSelectedLayers {
				group_folder_type: GroupFolderType::Layer,
			})
			.await;
		let group = right.parent(editor.active_document().metadata()).unwrap();
		let nodes = vec![left.to_node(), group.to_node(), right.to_node()];
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes }).await;
		let original_left = editor.active_document().metadata().bounding_box_document(left).unwrap();
		let mut request = edit(&editor, json!({ "transform": { "position": [40., 50.], "scale": [2., 3.] } }));
		assert_eq!(request.layer_ids.len(), 3);
		request.layer_ids.retain(|id| *id != layer_id(left));
		editor.editor.edit_selection(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let metadata = editor.active_document().metadata();
		assert_eq!(metadata.bounding_box_document(left).unwrap(), original_left);
		let [min, max] = metadata.bounding_box_document(right).unwrap();
		assert!(((min + max) * 0.5).abs_diff_eq(DVec2::new(40., 50.), 1e-6), "{min} {max}");
		assert!((max - min).abs_diff_eq(DVec2::new(80., 120.), 1e-6));
	}

	#[tokio::test]
	async fn editing_stroke_width_preserves_other_settings_and_creates_a_missing_stroke() {
		let mut editor = EditorTestUtils::create();
		let [_, right] = rectangles(&mut editor).await;
		let mut stroke = Stroke::new(3.);
		stroke.cap = StrokeCap::Round;
		stroke.dash_lengths = vec![5., 2.];
		editor
			.handle_message(GraphOperationMessage::StrokeSet {
				layer: right,
				color: Some(Color::RED),
				stroke,
			})
			.await;
		let options = get_stroke_options(right, &editor.active_document().network_interface).unwrap();
		let request = edit(&editor, json!({ "stroke": { "width": 6. } }));
		editor.editor.edit_selection(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let snapshot = editor.editor.selection_snapshot().unwrap();
		let current = snapshot.layers[0].stroke.as_ref().unwrap();
		assert_eq!(current.width, Some(6.));
		assert_eq!(current.paint, LayerFill::Solid { color: "#ff0000".into() });
		assert_eq!(get_stroke_options(right, &editor.active_document().network_interface).unwrap(), options);
		let stroke = get_stroke_id(right, &editor.active_document().network_interface).unwrap();
		editor
			.handle_message(NodeGraphMessage::DeleteNodes {
				node_ids: vec![stroke],
				delete_children: true,
			})
			.await;
		assert!(editor.editor.selection_snapshot().unwrap().layers[0].stroke.is_none());
		let request = edit(&editor, json!({ "stroke": { "color": "#aaffcc" } }));
		editor.editor.edit_selection(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let snapshot = editor.editor.selection_snapshot().unwrap();
		let stroke = snapshot.layers[0].stroke.as_ref().unwrap();
		assert_eq!(stroke.paint, LayerFill::Solid { color: "#aaffcc".into() });
		assert_eq!(stroke.width, Some(DEFAULT_STROKE_WIDTH));
	}

	#[tokio::test]
	async fn wired_stroke_and_transform_inputs_are_preserved() {
		use crate::messages::portfolio::document::utility_types::network_interface::OutputConnector;
		use graphene_std::transform_nodes::transform;

		let mut editor = EditorTestUtils::create();
		let [_, right] = rectangles(&mut editor).await;
		let number = editor.create_node_by_name(DefinitionIdentifier::ProtoNode(graphene_std::math_nodes::number::IDENTIFIER)).await;
		let network = &mut editor.active_document_mut().network_interface;
		let stroke_id = get_stroke_id(right, network).unwrap();
		let transform_id = ModifyInputsContext::locate_node_in_layer_chain(&DefinitionIdentifier::ProtoNode(transform::IDENTIFIER), right, network).unwrap();
		let width = InputConnector::node(stroke_id, stroke::WeightInput);
		let rotation = InputConnector::node(transform_id, transform::RotationInput);
		for input in [&width, &rotation] {
			network.create_wire(&OutputConnector::primary_output(number), input, &[]);
		}
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![right.to_node()] }).await;
		let snapshot = editor.editor.selection_snapshot().unwrap();
		let layer = &snapshot.layers[0];
		assert!(!layer.can_set_stroke && !layer.can_transform);
		assert_eq!(layer.stroke.as_ref().unwrap().width, None);
		let edit_width = edit(&editor, json!({"fill": "#990000", "stroke": {"width": 8.}}));
		assert_eq!(editor.editor.edit_selection(&edit_width).unwrap_err(), SelectionError::UnsupportedStroke(layer_id(right)));
		let rotate = edit(&editor, json!({"fill": "#990000", "transform": {"rotationDegrees": 45.}}));
		assert_eq!(editor.editor.edit_selection(&rotate).unwrap_err(), SelectionError::UnsupportedTransform(layer_id(right)));
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
	}

	#[tokio::test]
	async fn invalid_or_stale_geometry_prevents_partial_writes() {
		let mut editor = EditorTestUtils::create();
		rectangles(&mut editor).await;
		let original = editor.active_document().current_hash();
		for invalid in [json!({"scale":[0., 1.]}), json!({"translate":[1., 0.], "position":[0., 1.]})] {
			let request = edit(&editor, json!({ "fill": "#ff3300", "stroke": {"width": 12.}, "transform": invalid }));
			assert_eq!(editor.editor.edit_selection(&request).unwrap_err(), SelectionError::InvalidTransform);
		}
		let request = edit(&editor, json!({ "fill": "#ff3300", "stroke": { "width": -2. } }));
		assert_eq!(editor.editor.edit_selection(&request).unwrap_err(), SelectionError::InvalidStroke);
		let request = edit(&editor, json!({ "transform": { "rotationDegrees": 360. } }));
		assert!(editor.editor.edit_selection(&request).unwrap().is_empty());
		editor.render_without_applying().await;
		assert!(editor.editor.selection_snapshot().unwrap().geometry_pending);
		let request = edit(&editor, json!({ "fill": "#ff3300", "transform": { "translate": [2., 0.] } }));
		assert_eq!(editor.editor.edit_selection(&request).unwrap_err(), SelectionError::GeometryPending);
		assert_eq!(editor.active_document().current_hash(), original);
		assert_eq!(editor.active_document().network_interface.transaction_status(), TransactionStatus::Finished);
	}

	#[tokio::test]
	async fn recolor_selected_layers_in_one_undo_step() {
		let mut editor = EditorTestUtils::create();
		let layers = rectangles(&mut editor).await;
		let nodes = layers.map(|layer| layer.to_node()).to_vec();
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes }).await;
		let snapshot = editor.editor.selection_snapshot().unwrap();
		assert_eq!(snapshot.layers.len(), 2);
		assert_eq!(snapshot.layers[0].name, snapshot.layers[1].name);
		assert!(snapshot.layers.iter().all(|layer| layer.document_bounds.is_some() && layer.can_set_fill));
		assert_ne!(snapshot.layers[0].document_bounds, snapshot.layers[1].document_bounds);
		let json = serde_json::to_value(&snapshot).unwrap();
		assert!(json["layers"][0]["id"].is_string());
		let before = layers.map(|layer| get_fill_color(layer, &editor.active_document().network_interface));
		let request = recolor(&snapshot);
		editor.editor.set_selection_fill(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let after = editor.editor.selection_snapshot().unwrap();
		assert_ne!(snapshot.revision, after.revision);
		assert!(after.layers.iter().all(|layer| layer.fill == LayerFill::Solid { color: request.color.clone() }));
		assert!(editor.editor.set_selection_fill(&recolor(&after)).unwrap().is_empty());
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::StaleDocument);

		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(layers.map(|layer| get_fill_color(layer, &editor.active_document().network_interface)), before);
		editor.handle_message(DocumentMessage::Redo).await;
		for layer in layers {
			let fill = get_fill_color(layer, &editor.active_document().network_interface).unwrap();
			assert_eq!(SRGBA8::from(fill).to_css_hex(), request.color);
		}
	}

	#[tokio::test]
	async fn a_fill_shared_with_an_unselected_layer_is_read_only() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		let network = &mut editor.active_document_mut().network_interface;
		// A new Transform would be inserted before this shared Fill, affecting both layers.
		let reference = DefinitionIdentifier::ProtoNode(graphene_std::transform_nodes::transform::IDENTIFIER);
		let transform = ModifyInputsContext::locate_node_in_layer_chain(&reference, right, network).unwrap();
		network.delete_nodes(vec![transform], false, &[]);
		assert!(ModifyInputsContext::locate_node_in_layer_chain(&reference, right, network).is_none());
		let shared = get_fill_id(right, network).unwrap();
		network.set_input(&InputConnector::layer_secondary_input(left.to_node()), NodeInput::node(shared, 0), &[]);
		let snapshot = editor.editor.selection_snapshot().unwrap();
		assert_eq!(snapshot.layers.len(), 1);
		assert_eq!(snapshot.layers[0].id, layer_id(right));
		assert!(!snapshot.layers[0].can_set_fill);
		assert!(!snapshot.layers[0].can_transform);
		let move_right = edit(&editor, json!({"transform": {"translate": [12., 0.]}}));
		assert_eq!(editor.editor.edit_selection(&move_right).unwrap_err(), SelectionError::UnsupportedTransform(layer_id(right)));
		assert_eq!(editor.editor.set_selection_fill(&recolor(&snapshot)).unwrap_err(), SelectionError::UnsupportedFill(layer_id(right)));
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
	}

	#[tokio::test]
	async fn stale_selection_and_bad_requests_leave_the_document_untouched() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		let snapshot = editor.editor.selection_snapshot().unwrap();
		let mut request = recolor(&snapshot);
		request.color = "#ééé".into();
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::InvalidColor);
		request = recolor(&snapshot);
		request.layer_ids.push(layer_id(right));
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::InvalidTargets);
		request = recolor(&snapshot);
		editor.dispatch(DocumentMessage::StartTransaction);
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::Busy);
		editor.dispatch(DocumentMessage::EndTransaction);
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![left.to_node()] }).await;
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::NotSelected(layer_id(right)));
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
		editor.new_document().await;
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::StaleDocument);
	}

	#[tokio::test]
	async fn reject_a_locked_descendant_before_changing_any_layer() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		editor
			.handle_message(DocumentMessage::GroupSelectedLayers {
				group_folder_type: GroupFolderType::Layer,
			})
			.await;
		let parent = right.parent(editor.active_document().metadata()).unwrap();
		editor
			.handle_message(NodeGraphMessage::SetLocked {
				node_id: parent.to_node(),
				network_path: vec![],
				locked: true,
			})
			.await;
		editor
			.handle_message(NodeGraphMessage::SelectedNodesSet {
				nodes: vec![left.to_node(), right.to_node()],
			})
			.await;

		let snapshot = editor.editor.selection_snapshot().unwrap();
		let child = snapshot.layers.iter().find(|layer| layer.id == layer_id(right)).unwrap();
		assert_eq!(child.parent_id, Some(layer_id(parent)));
		assert!(child.locked && !child.can_set_fill);
		let mut request = recolor(&snapshot);
		request.layer_ids = vec![layer_id(left), layer_id(right)];
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::Locked(layer_id(right)));
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
		request.layer_ids.pop();
		editor.editor.set_selection_fill(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		assert_eq!(fill_details(left, &editor.active_document().network_interface).0, LayerFill::Solid { color: request.color });
		assert_eq!(fill_details(right, &editor.active_document().network_interface).0, child.fill);
	}
}
