//! Read and edit the same Path-node geometry used by the Path tool. Coordinates at the API boundary
//! are absolute document positions. The graph stores anchor deltas and anchor-relative controls.

use super::{Access, SelectionError, StrokeEdit, editable_node, layer_id, parse_color, plan_style, selected_targets, transform};
use crate::application::Editor;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::messages::prelude::*;
use crate::messages::tool::common_functionality::path_flows::relative_handles;
use glam::{DAffine2, DVec2};
use graphene_std::vector::misc::{HandleId, point_to_dvec2, segment_to_handles};
use graphene_std::vector::{PointId, VectorGeometry, VectorModificationType};
use kurbo::{ParamCurve, PathSeg};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadSelectionPaths {
	pub document_id: String,
	pub revision: String,
	pub layer_ids: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerPath {
	pub layer_id: String,
	pub anchors: Vec<PathAnchor>,
	pub segments: Vec<SelectedSegment>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathAnchor {
	pub id: String,
	pub position: DVec2,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedSegment {
	pub id: String,
	pub start_id: String,
	pub end_id: String,
	pub begins_path: bool,
	/// A line has zero controls, a quadratic has one and a cubic has two, in drawing order.
	pub controls: Vec<DVec2>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayerEdits {
	pub document_id: String,
	pub revision: String,
	pub edits: Vec<LayerEdit>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayerEdit {
	pub layer_id: String,
	pub fill: Option<String>,
	pub stroke: Option<StrokeEdit>,
	#[serde(default)]
	pub anchors: Vec<PathAnchor>,
	#[serde(default)]
	pub segments: Vec<PathSegmentEdit>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathSegmentEdit {
	pub id: String,
	/// Replace this segment's controls, keeping both endpoint IDs. An empty list straightens it.
	pub controls: Vec<DVec2>,
}

pub(super) fn path_transform(layer: LayerNodeIdentifier, network: &NodeNetworkInterface, access: Access) -> Option<DAffine2> {
	let metadata = network.document_metadata();
	let (node, Some(_)) = network.layer_path_node(layer)? else { return None };
	// A rendered outline downstream of a path effect can have different point IDs from the Path input.
	if !metadata.is_evaluated(layer) || !metadata.vector_modify.contains_key(&node) || (access == Access::Edit && !editable_node(node, layer, network)) {
		return None;
	}
	let to_document = metadata.transform_to_document_as_rendered_if_feeds(layer, network);
	transform::invertible(to_document).then_some(to_document)
}

impl LayerPath {
	fn read(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> Result<Self, SelectionError> {
		let unsupported = || SelectionError::UnsupportedPath(layer_id(layer));
		let to_document = path_transform(layer, network, Access::Read).ok_or_else(unsupported)?;
		let vector = network.compute_modified_vector(layer).ok_or_else(unsupported)?;
		let anchors = vector
			.anchors()
			.map(|(id, position)| PathAnchor {
				id: id.inner().to_string(),
				position: to_document.transform_point2(position),
			})
			.collect();
		let beginnings = vector.path_beginnings();
		let segments = vector
			.segment_iter()
			.map(|(id, segment, start, end)| {
				let handles = segment_to_handles(&segment).apply_transformation(|position| to_document.transform_point2(position));
				SelectedSegment {
					id: id.inner().to_string(),
					start_id: start.inner().to_string(),
					end_id: end.inner().to_string(),
					begins_path: beginnings.contains(&id),
					controls: handles.start().into_iter().chain(handles.end()).collect(),
				}
			})
			.collect();
		Ok(Self {
			layer_id: layer_id(layer),
			anchors,
			segments,
		})
	}
}

impl LayerEdit {
	fn invalid_path(&self) -> SelectionError {
		SelectionError::InvalidPathEdit(self.layer_id.clone())
	}

	// Index only the requested IDs. A single edit on a long freehand stroke should not allocate a string per point.
	fn index_edits<'a, T>(&self, edits: &'a [T], id: impl Fn(&T) -> &str) -> Result<HashMap<u64, &'a T>, SelectionError> {
		let mut indexed = HashMap::with_capacity(edits.len());
		for edit in edits {
			let key = id(edit).parse::<u64>().map_err(|_| self.invalid_path())?;
			if key.to_string() != id(edit) || indexed.insert(key, edit).is_some() {
				return Err(self.invalid_path());
			}
		}
		Ok(indexed)
	}

	fn anchor_deltas(&self, vector: &VectorGeometry, to_document: DAffine2) -> Result<HashMap<PointId, DVec2>, SelectionError> {
		let mut requested = self.index_edits(&self.anchors, |anchor| &anchor.id)?;
		let mut deltas = HashMap::new();
		if requested.is_empty() {
			return Ok(deltas);
		}
		let inverse = to_document.inverse();
		for (id, current) in vector.anchors() {
			let Some(anchor) = requested.remove(&id.inner()) else { continue };
			let delta = inverse.transform_vector2(anchor.position - to_document.transform_point2(current));
			if !delta.is_finite() || !(current + delta).is_finite() {
				return Err(self.invalid_path());
			}
			if delta != DVec2::ZERO {
				deltas.insert(id, delta);
			}
		}
		if !requested.is_empty() {
			return Err(self.invalid_path());
		}
		Ok(deltas)
	}

	fn control_offsets(&self, segment: PathSeg, movement: [DVec2; 2], controls: &[DVec2], to_document: DAffine2) -> Result<[Option<DVec2>; 2], SelectionError> {
		if controls.len() > 2 {
			return Err(self.invalid_path());
		}
		let positions = segment_to_handles(&segment);
		let previous = [positions.start(), positions.end()];
		let origins = [point_to_dvec2(segment.start()), point_to_dvec2(segment.end())];
		let mut offsets = [None; 2];
		for (index, &control) in controls.iter().enumerate() {
			let origin = origins[index] + movement[index];
			// Round-tripping a control through a rotated frame must not introduce a tiny edit and unlink a smooth pair.
			let offset = match previous[index] {
				Some(old) if to_document.transform_point2(old + movement[index]) == control => old - origins[index],
				_ => to_document.inverse().transform_vector2(control - to_document.transform_point2(origin)),
			};
			if !control.is_finite() || !offset.is_finite() || !(origin + offset).is_finite() {
				return Err(self.invalid_path());
			}
			offsets[index] = Some(offset);
		}
		Ok(offsets)
	}

	fn path_edits(&self, vector: &VectorGeometry, to_document: DAffine2) -> Result<Vec<VectorModificationType>, SelectionError> {
		let deltas = self.anchor_deltas(vector, to_document)?;
		let mut changes: Vec<_> = deltas.iter().map(|(&point, &delta)| VectorModificationType::ApplyPointDelta { point, delta }).collect();
		let mut requested = self.index_edits(&self.segments, |segment| &segment.id)?;
		let mut changed_handles = HashSet::new();
		for (id, segment, start, end) in vector.segment_iter() {
			let Some(edit) = requested.remove(&id.inner()) else {
				// Like ShapeState::move_anchor, carry a quadratic's sole handle with either endpoint, just once.
				// The graph already carries it with the start anchor.
				if let PathSeg::Quad(curve) = segment
					&& let Some(&delta) = deltas.get(&end)
					&& !deltas.contains_key(&start)
				{
					let position = point_to_dvec2(curve.p1) + delta;
					let relative_position = position - point_to_dvec2(curve.p0);
					if !position.is_finite() || !relative_position.is_finite() {
						return Err(self.invalid_path());
					}
					changes.push(VectorModificationType::SetHandlePosition {
						handle: HandleId::primary(id),
						relative_position,
					});
				}
				continue;
			};
			// Explicit positions are absolute even when their anchor moves in this same batch.
			let start_delta = deltas.get(&start).copied().unwrap_or_default();
			let end_delta = deltas.get(&end).copied().unwrap_or_default();
			let old = relative_handles(&segment);
			let handles = self.control_offsets(segment, [start_delta, end_delta], &edit.controls, to_document)?;
			for (index, handle) in [HandleId::primary(id), HandleId::end(id)].into_iter().enumerate() {
				if handles[index] != old[index] {
					changed_handles.insert(handle);
				}
			}
			if handles != old {
				changes.push(VectorModificationType::SetHandles { segment: id, handles });
			}
		}
		if !requested.is_empty() {
			return Err(self.invalid_path());
		}
		// Match numeric handle positioning in the Path tool. Leave the opposite handle where the artist put it.
		if !changed_handles.is_empty() {
			for handles in vector.smooth_pairs() {
				if handles.iter().any(|handle| changed_handles.contains(handle)) {
					changes.push(VectorModificationType::SetSmoothPair { handles, smooth: false });
				}
			}
		}
		Ok(changes)
	}
}

impl Editor {
	/// Resolve only the requested paths, in request order, against the same revision as the selection snapshot.
	pub fn read_selection_paths(&self, request: &ReadSelectionPaths) -> Result<Vec<LayerPath>, SelectionError> {
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		if self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id) {
			return Err(SelectionError::GeometryPending);
		}
		let network = &document.network_interface;
		selected_targets(network, request.layer_ids.iter(), Access::Read)?
			.into_iter()
			.map(|layer| LayerPath::read(layer, network))
			.collect()
	}

	/// Apply distinct path and paint edits to selected layers in a single transaction.
	pub fn edit_selected_layers(&mut self, request: &LayerEdits) -> Result<Vec<FrontendMessage>, SelectionError> {
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let network = &document.network_interface;
		let targets = selected_targets(network, request.edits.iter().map(|edit| &edit.layer_id), Access::Edit)?;
		let mut messages = Vec::new();
		for (layer, edit) in targets.into_iter().zip(&request.edits) {
			let color = edit.fill.as_deref().map(parse_color).transpose()?;
			plan_style(layer, color, edit.stroke.as_ref(), network, &mut messages)?;
			if edit.anchors.is_empty() && edit.segments.is_empty() {
				if color.is_none() && edit.stroke.is_none() {
					return Err(SelectionError::EmptyLayerEdit(edit.layer_id.clone()));
				}
				continue;
			}
			if self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id) {
				return Err(SelectionError::GeometryPending);
			}
			let unsupported = || SelectionError::UnsupportedPath(edit.layer_id.clone());
			let to_document = path_transform(layer, network, Access::Edit).ok_or_else(unsupported)?;
			let vector = network.compute_modified_vector(layer).ok_or_else(unsupported)?;
			let modification_types = edit.path_edits(&vector, to_document)?;
			if !modification_types.is_empty() {
				messages.push(GraphOperationMessage::VectorEdits { layer, modification_types }.into());
			}
		}
		Ok(self.apply_selection_edits(messages))
	}
}
