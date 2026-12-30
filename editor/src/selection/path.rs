//! Read and edit the same Path-node geometry used by the Path tool. Coordinates at the API boundary
//! are absolute document positions. The graph stores anchor deltas and anchor-relative controls.

use super::{Access, FillSpec, SelectionError, StrokeEdit, editable_node, layer_id, plan_style, selected_targets, transform, validate_fill_spec};
use crate::application::Editor;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::messages::prelude::*;
use crate::messages::tool::common_functionality::path_flows::relative_handles;
use glam::{DAffine2, DVec2};
use graphene_std::vector::misc::{HandleId, point_to_dvec2, segment_to_handles};
use graphene_std::vector::{PointId, SegmentId, VectorGeometry, VectorModificationType};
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
	#[serde(default)]
	pub request_id: Option<String>,
	pub edits: Vec<LayerEdit>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayerEdit {
	pub layer_id: String,
	pub fill: Option<FillSpec>,
	pub stroke: Option<StrokeEdit>,
	#[serde(default)]
	pub anchors: Vec<PathAnchor>,
	#[serde(default)]
	pub segments: Vec<PathSegmentEdit>,
	#[serde(default)]
	pub insert_anchors: Vec<InsertPathAnchor>,
	#[serde(default)]
	pub remove_anchors: Vec<RemovePathAnchor>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum InsertPathAnchor {
	/// Split an existing segment at parameter `t` in `(0, 1)` (default `0.5`).
	/// When `position` is omitted, the new anchor lies on the curve and preserves its shape.
	SplitSegment {
		#[serde(rename = "segmentId")]
		segment_id: String,
		t: Option<f64>,
		position: Option<DVec2>,
	},
	/// Append a new anchor connected to an existing anchor with a new segment.
	AppendAnchor {
		#[serde(rename = "fromAnchorId")]
		from_anchor_id: String,
		position: DVec2,
		#[serde(default)]
		controls: Vec<DVec2>,
	},
}

fn default_bridge() -> bool {
	true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemovePathAnchor {
	pub id: String,
	/// When true (default), removing a degree-2 anchor bridges its two neighbors with a single segment.
	#[serde(default = "default_bridge")]
	pub bridge: bool,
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
	pub(super) fn read(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> Result<Self, SelectionError> {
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

	pub(super) fn path_edits(&self, vector: &VectorGeometry, to_document: DAffine2) -> Result<Vec<VectorModificationType>, SelectionError> {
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
		self.plan_topology_edits(vector, to_document, &mut changes)?;
		Ok(changes)
	}

	fn plan_topology_edits(&self, vector: &VectorGeometry, to_document: DAffine2, changes: &mut Vec<VectorModificationType>) -> Result<(), SelectionError> {
		if self.insert_anchors.is_empty() && self.remove_anchors.is_empty() {
			return Ok(());
		}
		let inverse = to_document.inverse();
		let anchor_map: HashMap<u64, (PointId, DVec2)> = vector.anchors().map(|(id, pos)| (id.inner(), (id, pos))).collect();
		let segment_map: HashMap<u64, (SegmentId, PathSeg, PointId, PointId)> = vector.segment_iter().map(|(id, seg, s, e)| (id.inner(), (id, seg, s, e))).collect();
		let beginnings = vector.path_beginnings();
		let smooth_pairs = vector.smooth_pairs();

		let mut touched_segments: HashSet<u64> = self.segments.iter().filter_map(|s| s.id.parse::<u64>().ok()).collect();
		let mut touched_anchors: HashSet<u64> = self.anchors.iter().filter_map(|a| a.id.parse::<u64>().ok()).collect();
		let mut removed_anchors: HashSet<u64> = HashSet::new();
		for rem in &self.remove_anchors {
			let key = rem.id.parse::<u64>().map_err(|_| self.invalid_path())?;
			if key.to_string() != rem.id || !anchor_map.contains_key(&key) || !removed_anchors.insert(key) || touched_anchors.contains(&key) {
				return Err(self.invalid_path());
			}
		}
		// Any segment incident to a removed anchor cannot also be edited or split in the same call.
		let mut removed_segments: HashSet<u64> = HashSet::new();
		for (&seg_key, &(_, _, start, end)) in &segment_map {
			if removed_anchors.contains(&start.inner()) || removed_anchors.contains(&end.inner()) {
				if touched_segments.contains(&seg_key) {
					return Err(self.invalid_path());
				}
				removed_segments.insert(seg_key);
			}
		}

		for insert in &self.insert_anchors {
			match insert {
				InsertPathAnchor::SplitSegment { segment_id, t, position } => {
					let t = t.unwrap_or(0.5);
					if !t.is_finite() || t <= 0. || t >= 1. {
						return Err(self.invalid_path());
					}
					let key = segment_id.parse::<u64>().map_err(|_| self.invalid_path())?;
					if key.to_string() != *segment_id || touched_segments.contains(&key) || removed_segments.contains(&key) {
						return Err(self.invalid_path());
					}
					let &(seg_id, path_seg, start_pt, end_pt) = segment_map.get(&key).ok_or_else(|| self.invalid_path())?;
					touched_segments.insert(key);

					let first = path_seg.subsegment(0.0..t);
					let second = path_seg.subsegment(t..1.0);
					let split_local = point_to_dvec2(first.end());
					let midpoint_local = match position {
						Some(doc_pos) => {
							if !doc_pos.is_finite() {
								return Err(self.invalid_path());
							}
							let local = inverse.transform_point2(*doc_pos);
							if !local.is_finite() {
								return Err(self.invalid_path());
							}
							local
						}
						None => split_local,
					};
					let midpoint = PointId::generate();
					let seg1 = SegmentId::generate();
					let seg2 = SegmentId::generate();
					let mut h1 = relative_handles(&first);
					let mut h2 = relative_handles(&second);
					let delta = midpoint_local - split_local;
					if delta != DVec2::ZERO {
						// Adjust midpoint-side handles so explicit position doesn't distort relative offsets unexpectedly.
						if let Some(h) = h1[1].as_mut() {
							*h -= delta;
						}
						if let Some(h) = h2[0].as_mut() {
							*h -= delta;
						}
					}
					if h1.iter().flatten().chain(h2.iter().flatten()).any(|v| !v.is_finite()) {
						return Err(self.invalid_path());
					}
					changes.push(VectorModificationType::InsertPoint {
						id: midpoint,
						position: midpoint_local,
					});
					changes.push(VectorModificationType::InsertSegment {
						id: seg1,
						points: [start_pt, midpoint],
						handles: h1,
					});
					if beginnings.contains(&seg_id) {
						changes.push(VectorModificationType::SetPathBreak { segment: seg1, breaks: true });
					}
					changes.push(VectorModificationType::InsertSegment {
						id: seg2,
						points: [midpoint, end_pt],
						handles: h2,
					});
					if position.is_none() && !matches!(path_seg, PathSeg::Line(_)) {
						changes.push(VectorModificationType::SetSmoothPair {
							handles: [HandleId::end(seg1), HandleId::primary(seg2)],
							smooth: true,
						});
					}
					changes.push(VectorModificationType::RemoveSegment { id: seg_id });
					for &pair in &smooth_pairs {
						if pair.contains(&HandleId::primary(seg_id)) {
							let other = if pair[0] == HandleId::primary(seg_id) { pair[1] } else { pair[0] };
							changes.push(VectorModificationType::SetSmoothPair { handles: pair, smooth: false });
							changes.push(VectorModificationType::SetSmoothPair {
								handles: [other, HandleId::primary(seg1)],
								smooth: true,
							});
						}
						if pair.contains(&HandleId::end(seg_id)) {
							let other = if pair[0] == HandleId::end(seg_id) { pair[1] } else { pair[0] };
							changes.push(VectorModificationType::SetSmoothPair { handles: pair, smooth: false });
							changes.push(VectorModificationType::SetSmoothPair {
								handles: [other, HandleId::end(seg2)],
								smooth: true,
							});
						}
					}
				}
				InsertPathAnchor::AppendAnchor { from_anchor_id, position, controls } => {
					if !position.is_finite() || controls.len() > 2 || controls.iter().any(|c| !c.is_finite()) {
						return Err(self.invalid_path());
					}
					let key = from_anchor_id.parse::<u64>().map_err(|_| self.invalid_path())?;
					if key.to_string() != *from_anchor_id || removed_anchors.contains(&key) {
						return Err(self.invalid_path());
					}
					let &(from_id, from_local) = anchor_map.get(&key).ok_or_else(|| self.invalid_path())?;
					touched_anchors.insert(key);
					let new_local = inverse.transform_point2(*position);
					if !new_local.is_finite() {
						return Err(self.invalid_path());
					}
					let handles = match controls.as_slice() {
						[] => [None, None],
						[c0] => {
							let offset = inverse.transform_point2(*c0) - from_local;
							if !offset.is_finite() {
								return Err(self.invalid_path());
							}
							[Some(offset), None]
						}
						[c0, c1] => {
							let h0 = inverse.transform_point2(*c0) - from_local;
							let h1 = inverse.transform_point2(*c1) - new_local;
							if !h0.is_finite() || !h1.is_finite() {
								return Err(self.invalid_path());
							}
							[Some(h0), Some(h1)]
						}
						_ => return Err(self.invalid_path()),
					};
					let new_pt = PointId::generate();
					let new_seg = SegmentId::generate();
					changes.push(VectorModificationType::InsertPoint { id: new_pt, position: new_local });
					changes.push(VectorModificationType::InsertSegment {
						id: new_seg,
						points: [from_id, new_pt],
						handles,
					});
				}
			}
		}

		let mut emitted_removed_segments: HashSet<SegmentId> = HashSet::new();
		for rem in &self.remove_anchors {
			let key = rem.id.parse::<u64>().map_err(|_| self.invalid_path())?;
			let (anchor_id, _) = anchor_map[&key];
			let connected: Vec<(SegmentId, PathSeg, PointId, PointId)> = vector
				.segment_iter()
				.filter(|&(_, _, s, e)| s == anchor_id || e == anchor_id)
				.collect();
			changes.push(VectorModificationType::RemovePoint { id: anchor_id });
			for &(seg_id, _, _, _) in &connected {
				if emitted_removed_segments.insert(seg_id) {
					changes.push(VectorModificationType::RemoveSegment { id: seg_id });
					for &pair in &smooth_pairs {
						if pair.iter().any(|h| h.segment == seg_id) {
							changes.push(VectorModificationType::SetSmoothPair { handles: pair, smooth: false });
						}
					}
				}
			}
			if rem.bridge && connected.len() == 2 {
				let (inc, out) = if connected[0].3 == anchor_id && connected[1].2 == anchor_id {
					(connected[0], connected[1])
				} else if connected[1].3 == anchor_id && connected[0].2 == anchor_id {
					(connected[1], connected[0])
				} else {
					continue;
				};
				let start_pt = inc.2;
				let end_pt = out.3;
				if start_pt != end_pt && !removed_anchors.contains(&start_pt.inner()) && !removed_anchors.contains(&end_pt.inner()) {
					let h_in = relative_handles(&inc.1);
					let h_out = relative_handles(&out.1);
					let bridge_seg = SegmentId::generate();
					changes.push(VectorModificationType::InsertSegment {
						id: bridge_seg,
						points: [start_pt, end_pt],
						handles: [h_in[0], h_out[1]],
					});
					if beginnings.contains(&inc.0) {
						changes.push(VectorModificationType::SetPathBreak {
							segment: bridge_seg,
							breaks: true,
						});
					}
				}
			}
		}

		Ok(())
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
		let request_id = super::idempotency::IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& self.check_idempotent(&request.document_id, req_id)?.is_some()
		{
			return Ok(Vec::new());
		}
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let network = &document.network_interface;
		let targets = selected_targets(network, request.edits.iter().map(|edit| &edit.layer_id), Access::Edit)?;
		let mut messages = Vec::new();
		for (layer, edit) in targets.iter().copied().zip(&request.edits) {
			let fill = edit.fill.as_ref().map(validate_fill_spec).transpose()?;
			plan_style(layer, fill.as_ref(), edit.stroke.as_ref(), network, &mut messages)?;
			if edit.anchors.is_empty() && edit.segments.is_empty() && edit.insert_anchors.is_empty() && edit.remove_anchors.is_empty() {
				if fill.is_none() && edit.stroke.is_none() {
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
		let frontend = self.apply_selection_edits(messages);
		if let Some(req_id) = request_id {
			self.idempotency.insert(
				id,
				req_id.to_owned(),
				super::idempotency::IdempotentRecord {
					affected_layer_ids: targets.into_iter().map(layer_id).collect(),
					..Default::default()
				},
			);
		}
		Ok(frontend)
	}
}
