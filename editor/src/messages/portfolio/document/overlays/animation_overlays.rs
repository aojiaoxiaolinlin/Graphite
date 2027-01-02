//! Viewport onion-skin and rig/socket/slot overlays.
//!
//! Neighboring frames share document-space paths. Drawing always uses the live document view.

use super::cache_contract::{OnionCacheSync, OnionContourCacheKey, OnionGeometryKey, ViewportTransformKey};
use super::document_view::DocumentView;
use super::grid_overlays::faded_color;
use super::utility_types::{AnimationOverlay, AnimationOverlayElement, GizmoEmphasis, OverlayContext, Pivot};
use crate::consts::{COLOR_OVERLAY_BLACK_75, COLOR_OVERLAY_BLUE, COLOR_OVERLAY_CYAN, COLOR_OVERLAY_GREEN, COLOR_OVERLAY_WHITE, COLOR_OVERLAY_YELLOW};
use crate::messages::animation::contract::RigGizmoHandle;
use crate::messages::animation::view::{AnimationViewOptions, OnionSkin, SymbolEditPath};
use crate::messages::animation::{AnimationMessageHandler, PlaybackPosition};
use crate::messages::portfolio::document::document_message_handler::DocumentMessageHandler;
use crate::messages::portfolio::document::utility_types::document_metadata::{DocumentMetadata, LayerNodeIdentifier};
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::messages::prelude::{DocumentId, ViewportMessageHandler};
use crate::selection::timeline::{Pose, SampleTimeline, SlotPose, evaluate_timeline};
use document_format::animation::{Animation, ClipId, Definition, DefinitionId, InstanceId, Joint, ParameterValue, Tick};
use glam::{DAffine2, DVec2};
use graph_craft::document::NodeId;
use graphene_std::CacheHash;
use graphene_std::math::quad::Quad;
use graphene_std::vector::VectorGeometry;
use graphene_std::vector::misc::dvec2_to_point;
use kurbo::{Affine, BezPath, ParamCurve, Shape};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

/// Cool tint for preceding onion-skin frames (`frame_offset < 0`).
pub const ONION_SKIN_BEFORE_COLOR: &str = "#2f9bff";
/// Warm tint for following onion-skin frames (`frame_offset > 0`).
pub const ONION_SKIN_AFTER_COLOR: &str = "#ff7b3a";

const BONE_LINE_THICKNESS: f64 = 1.5;
const JOINT_MARKER_RADIUS: f64 = 4.0;
const JOINT_HOVER_RADIUS: f64 = 5.5;
const JOINT_ACTIVE_RADIUS: f64 = 6.0;
const JOINT_HIT_RADIUS: f64 = 10.0;
const IK_TARGET_RADIUS: f64 = 6.5;
const IK_TARGET_HOVER_RADIUS: f64 = 8.5;
const IK_TARGET_ACTIVE_RADIUS: f64 = 9.5;
const IK_TARGET_HIT_RADIUS: f64 = 12.0;
const SOCKET_DIAMOND_RADIUS: f64 = 5.5;
const LOGICAL_SLOT_HALF_EXTENT: f64 = 6.0;

/// Visual hover/active state for viewport rig and 2-bone IK gizmos.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RigGizmoVisualState<'a> {
	pub hovered: Option<(&'a [InstanceId], &'a RigGizmoHandle)>,
	pub active: Option<(&'a [InstanceId], &'a RigGizmoHandle)>,
}

impl RigGizmoVisualState<'_> {
	fn emphasis(&self, instance_path: &[InstanceId], handle: &RigGizmoHandle) -> GizmoEmphasis {
		if self.active.is_some_and(|(path, active)| path == instance_path && active == handle) {
			GizmoEmphasis::Active
		} else if self.hovered.is_some_and(|(path, hovered)| path == instance_path && hovered == handle) {
			GizmoEmphasis::Hovered
		} else {
			GizmoEmphasis::Regular
		}
	}
}

/// Viewport hit-test result for an interactive rig joint or 2-bone IK target handle.
#[derive(Debug, Clone, PartialEq)]
pub struct RigGizmoHit {
	pub instance_path: Vec<InstanceId>,
	pub clip_id: ClipId,
	pub tick: Tick,
	pub handle: RigGizmoHandle,
	/// Document-space position of the handle (IK target position or joint pivot).
	pub pivot_document: DVec2,
	/// World transform of the owning placement in document space.
	pub instance_world: DAffine2,
	/// World transform of the joint's parent (or `instance_world` for root joints) in document space.
	pub parent_world: DAffine2,
	/// Joint's current local rotation in radians (for joint rotation handles).
	pub initial_rotation: f64,
	/// Current definition-local `[x, y]` target coordinates (for 2-bone IK target handles).
	pub initial_target_local: Option<[f64; 2]>,
}

/// Hit-test interactive rig joints and 2-bone IK target handles at `pointer_viewport`.
///
/// 2-bone IK target handles take priority over underlying joint dots when both lie within hit radius.
pub fn hit_test_rig_gizmo(
	document: &DocumentMessageHandler,
	document_id: DocumentId,
	animation: &AnimationMessageHandler,
	viewport: &ViewportMessageHandler,
	pointer_viewport: DVec2,
) -> Option<RigGizmoHit> {
	hit_test_rig_gizmo_with_policy(document, document_id, animation, viewport, pointer_viewport, None)
}

/// Hit-test interactive rig gizmos while respecting an optional transient desktop interaction policy.
pub fn hit_test_rig_gizmo_with_policy(
	document: &DocumentMessageHandler,
	document_id: DocumentId,
	animation: &AnimationMessageHandler,
	viewport: &ViewportMessageHandler,
	pointer_viewport: DVec2,
	desktop_policy: Option<crate::messages::portfolio::workspace::DesktopInteractionPolicy>,
) -> Option<RigGizmoHit> {
	if desktop_policy.is_some_and(|policy| !policy.allows_native_rig_overlay()) {
		return None;
	}
	if !document.overlays_visibility_settings.animation_rig() {
		return None;
	}
	let anim = &document.animation;
	if anim.definitions.is_empty() || anim.instances.is_empty() {
		return None;
	}
	let tick_u64 = animation.playback_position(Some(document_id), anim.timebase).tick;
	let tick = Tick::try_from(tick_u64).ok()?;
	let options = animation.view_options(document_id);
	let editing = options.editing.as_ref().filter(|path| path.valid(anim));
	let roots = root_instances_to_overlay(anim, &options, editing);
	if roots.is_empty() {
		return None;
	}

	let to_viewport = DocumentView::of(document, viewport).document_to_viewport;
	let mut best_ik: Option<(f64, RigGizmoHit)> = None;
	let mut best_joint: Option<(f64, RigGizmoHit)> = None;

	for root in roots {
		let Some(poses) = sample_root_at(document, root, tick_u64) else { continue };
		for pose in &poses {
			if !pose_matches_editing(root, pose, editing) {
				continue;
			}
			let Some(definition) = anim.definitions.get(&pose.definition_id) else { continue };
			let instance_path = full_instance_path(root, &pose.path);

			for ik in &definition.rig.two_bone_ik {
				let (Some(ParameterValue::Scalar(tx)), Some(ParameterValue::Scalar(ty))) = (pose.parameters.get(&ik.target.x), pose.parameters.get(&ik.target.y)) else {
					continue;
				};
				let target_doc = pose.world.transform_point2(DVec2::new(*tx, *ty));
				if !target_doc.is_finite() {
					continue;
				}
				let target_vp = to_viewport.transform_point2(target_doc);
				let dist = target_vp.distance(pointer_viewport);
				if dist <= IK_TARGET_HIT_RADIUS && best_ik.as_ref().is_none_or(|(best, _)| dist < *best) {
					best_ik = Some((
						dist,
						RigGizmoHit {
							instance_path: instance_path.clone(),
							clip_id: pose.clip_id,
							tick,
							handle: RigGizmoHandle::TwoBoneIkTarget { tip_joint_id: ik.tip.clone() },
							pivot_document: target_doc,
							instance_world: pose.world,
							parent_world: pose.world,
							initial_rotation: 0.,
							initial_target_local: Some([*tx, *ty]),
						},
					));
				}
			}

			for joint in &definition.rig.joints {
				if is_named_socket(anim, pose.definition_id, joint) {
					continue;
				}
				let Some(joint_pose) = pose.joints.get(&joint.id) else { continue };
				let pivot_doc = joint_pose.world.translation;
				if !pivot_doc.is_finite() {
					continue;
				}
				let pivot_vp = to_viewport.transform_point2(pivot_doc);
				let dist = pivot_vp.distance(pointer_viewport);
				if dist <= JOINT_HIT_RADIUS && best_joint.as_ref().is_none_or(|(best, _)| dist < *best) {
					let parent_world = joint
						.parent
						.as_deref()
						.and_then(|parent_id| pose.joints.get(parent_id))
						.map_or(pose.world, |parent_pose| parent_pose.world);
					best_joint = Some((
						dist,
						RigGizmoHit {
							instance_path: instance_path.clone(),
							clip_id: pose.clip_id,
							tick,
							handle: RigGizmoHandle::JointRotation { joint_id: joint.id.clone() },
							pivot_document: pivot_doc,
							instance_world: pose.world,
							parent_world,
							initial_rotation: joint_pose.local.rotation,
							initial_target_local: None,
						},
					));
				}
			}
		}
	}

	best_ik.or(best_joint).map(|(_, hit)| hit)
}

/// Compute the decayed opacity for a neighboring onion-skin frame.
/// Closer frames (`|frame_offset| == 1`) receive the configured base opacity and farther frames
/// decay monotonically while remaining strictly positive when enabled.
pub fn onion_contour_opacity(onion_skin: OnionSkin, frame_offset: i16) -> f32 {
	if !onion_skin.enabled || frame_offset == 0 || !onion_skin.opacity.is_finite() || onion_skin.opacity <= 0. {
		return 0.;
	}
	let max_range = if frame_offset < 0 { onion_skin.before } else { onion_skin.after };
	if max_range == 0 {
		return 0.;
	}
	let distance = frame_offset.unsigned_abs();
	if distance > u16::from(max_range) {
		return 0.;
	}
	let max_range = f32::from(max_range);
	let falloff = ((max_range + 1. - f32::from(distance)) / max_range).clamp(0., 1.);
	(onion_skin.opacity.clamp(0., 1.) * falloff).clamp(0., 1.)
}

/// Cool color for previous frames (`frame_offset < 0`) and warm color for next frames (`frame_offset > 0`).
pub fn onion_tint_color(frame_offset: i16, opacity: f32) -> String {
	let base = if frame_offset < 0 { ONION_SKIN_BEFORE_COLOR } else { ONION_SKIN_AFTER_COLOR };
	faded_color(base, f64::from(opacity.clamp(0., 1.)))
}

fn vector_for_layer(network: &NodeNetworkInterface, layer: LayerNodeIdentifier) -> Option<VectorGeometry> {
	network.compute_modified_vector(layer).or_else(|| {
		// Hidden source groups may never have rendered. An unfed Path stores its full editable pool
		// in its modification.
		let (node, modification) = network.layer_path_node(layer)?;
		if network.document_network().nodes.get(&node)?.inputs.first()?.as_node().is_some() {
			return None;
		}
		let mut geometry = VectorGeometry::default();
		modification?.apply(&mut geometry.vector, &mut geometry.paths);
		Some(geometry)
	})
}

fn attachment_transform(layer: LayerNodeIdentifier, definition: &Definition, network: &NodeNetworkInterface) -> DAffine2 {
	let mut transform = DAffine2::IDENTITY;
	for ancestor in layer.ancestors(network.document_metadata()).take_while(|&id| id != LayerNodeIdentifier::ROOT_PARENT) {
		transform = DocumentMetadata::transform_node_value(ancestor, network) * transform;
		if Some(ancestor.to_node().0) == definition.layer_id {
			break;
		}
	}
	transform
}

fn push_vector_to_bezpath(vector: &VectorGeometry, transform: DAffine2, out: &mut BezPath) {
	let affine = Affine::new(transform.to_cols_array());
	let mut subpath_start = None;
	let mut last_point = None;
	for (_, segment, start_id, end_id) in vector.segment_iter() {
		let segment = affine * segment;
		if last_point != Some(start_id) {
			out.move_to(segment.start());
			subpath_start = Some(start_id);
		}
		out.push(segment.as_path_el());
		if subpath_start == Some(end_id) {
			out.close_path();
			subpath_start = None;
			last_point = None;
		} else {
			last_point = Some(end_id);
		}
	}
}

fn collect_layer_bezpath(layer: LayerNodeIdentifier, definition: &Definition, slot_world: DAffine2, network: &NodeNetworkInterface, out: &mut BezPath) {
	if let Some(vector) = vector_for_layer(network, layer) {
		let to_document = slot_world * attachment_transform(layer, definition, network);
		push_vector_to_bezpath(&vector, to_document, out);
		return;
	}
	// If the attachment layer is a group, collect its vector descendants.
	for child in layer.descendants(network.document_metadata()) {
		if let Some(vector) = vector_for_layer(network, child) {
			let to_document = slot_world * attachment_transform(child, definition, network);
			push_vector_to_bezpath(&vector, to_document, out);
		}
	}
}

fn slot_contours_in_document_space(slot: &SlotPose, definition: &Definition, network: &NodeNetworkInterface) -> Option<BezPath> {
	slot.attachment.as_ref()?;
	let mut path = BezPath::new();
	if !slot.points.is_empty() && !slot.contours.is_empty() {
		for contour in &slot.contours {
			let Some(&start) = slot.points.get(contour.start as usize) else { continue };
			path.move_to(dvec2_to_point(start));
			for segment in &contour.segments {
				match segment.as_slice() {
					[end] => {
						if let Some(&p) = slot.points.get(*end as usize) {
							path.line_to(dvec2_to_point(p));
						}
					}
					[ctrl, end] => {
						if let (Some(&c), Some(&p)) = (slot.points.get(*ctrl as usize), slot.points.get(*end as usize)) {
							path.quad_to(dvec2_to_point(c), dvec2_to_point(p));
						}
					}
					[c1, c2, end] => {
						if let (Some(&p1), Some(&p2), Some(&p3)) = (slot.points.get(*c1 as usize), slot.points.get(*c2 as usize), slot.points.get(*end as usize)) {
							path.curve_to(dvec2_to_point(p1), dvec2_to_point(p2), dvec2_to_point(p3));
						}
					}
					_ => {}
				}
			}
			if contour.closed {
				path.close_path();
			}
		}
		return (!path.is_empty()).then_some(path);
	}
	let layer_id = slot.layer_id?;
	let layer = LayerNodeIdentifier::new_unchecked(NodeId(layer_id));
	if !layer.exists(network.document_metadata()) {
		return None;
	}
	collect_layer_bezpath(layer, definition, slot.world, network, &mut path);
	(!path.is_empty()).then_some(path)
}

fn slot_bounds_in_document_space(slot: &SlotPose, definition: &Definition, network: &NodeNetworkInterface) -> Option<[DVec2; 4]> {
	slot.attachment.as_ref()?;
	if !slot.points.is_empty() {
		if let Some(path) = slot_contours_in_document_space(slot, definition, network) {
			let bbox = path.bounding_box();
			let min = DVec2::new(bbox.x0, bbox.y0);
			let max = DVec2::new(bbox.x1, bbox.y1);
			if min.is_finite() && max.is_finite() {
				return Some(Quad::from_box([min, max]).0);
			}
		}
		let mut min = DVec2::splat(f64::INFINITY);
		let mut max = DVec2::splat(f64::NEG_INFINITY);
		for &p in &slot.points {
			min = min.min(p);
			max = max.max(p);
		}
		if min.is_finite() && max.is_finite() {
			return Some(Quad::from_box([min, max]).0);
		}
	}
	if let Some(layer_id) = slot.layer_id {
		let layer = LayerNodeIdentifier::new_unchecked(NodeId(layer_id));
		if layer.exists(network.document_metadata()) {
			let mut local_path = BezPath::new();
			collect_layer_bezpath(layer, definition, DAffine2::IDENTITY, network, &mut local_path);
			if !local_path.is_empty() {
				let bbox = local_path.bounding_box();
				let quad = slot.world * Quad::from_box([DVec2::new(bbox.x0, bbox.y0), DVec2::new(bbox.x1, bbox.y1)]);
				return Some(quad.0);
			}
		}
	}
	// Logical attachment without a backing layer still exposes a world-aligned slot marker box.
	let quad = slot.world * Quad::from_box([DVec2::splat(-LOGICAL_SLOT_HALF_EXTENT), DVec2::splat(LOGICAL_SLOT_HALF_EXTENT)]);
	Some(quad.0)
}

fn is_named_socket(animation: &Animation, definition_id: DefinitionId, joint: &Joint) -> bool {
	let Some(definition) = animation.definitions.get(&definition_id) else { return false };
	let rig = &definition.rig;
	let named_like_socket = joint.id == "tip" || joint.id.starts_with("socket") || joint.id.ends_with("_socket");
	named_like_socket
		&& joint.parent.is_some()
		&& !rig.joints.iter().any(|j| j.parent.as_deref() == Some(joint.id.as_str()))
		&& !rig.slots.iter().any(|s| s.joint.as_deref() == Some(joint.id.as_str()))
		&& !animation
			.clips
			.values()
			.filter(|c| c.definition_id == definition_id)
			.flat_map(|c| &c.timeline.children)
			.any(|c| c.joint.as_deref() == Some(joint.id.as_str()))
}

fn root_instances_to_overlay(animation: &Animation, options: &AnimationViewOptions, editing: Option<&SymbolEditPath>) -> Vec<InstanceId> {
	if let Some(editing) = editing
		&& let Some(&root) = editing.instance_path.first()
		&& animation
			.instances
			.get(&root)
			.is_some_and(|instance| instance.parent_definition_id.is_none() && instance.clip_id.is_some())
	{
		return vec![root];
	}
	if let Some(clip_id) = options.clip_id {
		let matching: Vec<_> = animation
			.instances
			.iter()
			.filter_map(|(&id, instance)| (instance.parent_definition_id.is_none() && instance.clip_id == Some(clip_id)).then_some(id))
			.collect();
		if !matching.is_empty() {
			return matching;
		}
	}
	animation
		.instances
		.iter()
		.filter_map(|(&id, instance)| (instance.parent_definition_id.is_none() && instance.clip_id.is_some()).then_some(id))
		.collect()
}

fn full_instance_path(root: InstanceId, relative_path: &[InstanceId]) -> Vec<InstanceId> {
	let mut full = Vec::with_capacity(1 + relative_path.len());
	full.push(root);
	full.extend_from_slice(relative_path);
	full
}

fn pose_matches_editing(root: InstanceId, pose: &Pose, editing: Option<&SymbolEditPath>) -> bool {
	let Some(editing) = editing else { return true };
	if editing.instance_path.is_empty() {
		return pose.definition_id == editing.definition_id;
	}
	let full = full_instance_path(root, &pose.path);
	full.starts_with(&editing.instance_path)
}

fn sample_root_at(document: &DocumentMessageHandler, root: InstanceId, tick: u64) -> Option<Vec<Pose>> {
	let request = SampleTimeline {
		instance_id: root,
		tick: Some(tick),
		looping: false,
		parameters: BTreeMap::new(),
		clocks: BTreeMap::new(),
		rigs: BTreeMap::new(),
	};
	evaluate_timeline(&document.animation, &document.network_interface, &request, PlaybackPosition::exact(tick)).ok()
}

fn root_clip_duration(animation: &Animation, root: InstanceId) -> Option<u64> {
	let clip_id = animation.instances.get(&root)?.clip_id?;
	let clip = animation.clips.get(&clip_id)?;
	Some(u64::from(clip.duration.get()))
}

type Contours = Vec<(Vec<InstanceId>, Arc<BezPath>)>;

/// A root sample includes all nested placements. Keep only the last drawn window so
/// playback at arbitrary ticks cannot grow the cache over time.
#[derive(Debug, Default)]
pub(super) struct OnionCache {
	samples: BTreeMap<(InstanceId, u64), (OnionContourCacheKey, Contours)>,
	#[cfg(test)]
	misses: usize,
}

fn onion_geometry(document: &DocumentMessageHandler, document_id: DocumentId, editing: Option<&SymbolEditPath>) -> OnionGeometryKey {
	let network = &document.network_interface;
	let metadata = network.document_metadata();
	let mut revision = DefaultHasher::new();
	document.animation.hash_into(&mut revision);

	// The sample has no external clocks or rig inputs. Placement visibility plus the
	// animation revision and exact tick determine the pose, including IK and overrides.
	let mut pose = DefaultHasher::new();
	for instance in document.animation.instances.values() {
		instance.overrides.hash(&mut pose);
		if let Some(id) = instance.layer_id {
			let layer = LayerNodeIdentifier::new_unchecked(NodeId(id));
			for ancestor in layer.ancestors(metadata).take_while(|&id| id != LayerNodeIdentifier::ROOT_PARENT) {
				(ancestor.to_node(), network.is_visible(&ancestor.to_node(), &[])).hash(&mut pose);
			}
		}
	}

	// Include evaluated inputs, which may arrive after the edit without another graph
	// revision. Only attachment layers and their groups contribute, never unrelated ink.
	let mut layers = DefaultHasher::new();
	for definition in document.animation.definitions.values() {
		for &id in definition.rig.slots.iter().flat_map(|slot| slot.attachments.values().flatten()) {
			let source = LayerNodeIdentifier::new_unchecked(NodeId(id));
			for layer in std::iter::once(source).chain(source.descendants(metadata)) {
				layer.to_node().hash(&mut layers);
				attachment_transform(layer, definition, network).to_cols_array().map(f64::to_bits).hash(&mut layers);
				if let Some((node, _)) = network.layer_path_node(layer) {
					node.hash(&mut layers);
					if let Some(path) = network.document_network().nodes.get(&node) {
						path.cache_hash(&mut layers);
					}
					if let Some(input) = metadata.vector_modify.get(&node) {
						input.vector.cache_hash(&mut layers);
						input.paths.cache_hash(&mut layers);
					}
				}
				if let Some(item) = metadata.layer_vector_data.get(&layer) {
					item.cache_hash(&mut layers);
				}
			}
		}
	}
	OnionGeometryKey {
		document_id,
		document_revision: revision.finish(),
		layer_versions_hash: layers.finish(),
		instance_path: editing.map(|path| path.instance_path.clone()).unwrap_or_default(),
		sample_tick: 0,
		pose_fingerprint: pose.finish(),
		editing_definition: editing.map(|path| path.definition_id),
	}
}

fn sample_contours(document: &DocumentMessageHandler, root: InstanceId, tick: u64, editing: Option<&SymbolEditPath>) -> Option<Contours> {
	let mut contours = Vec::new();
	for pose in sample_root_at(document, root, tick)? {
		if !pose_matches_editing(root, &pose, editing) {
			continue;
		}
		let definition = document.animation.definitions.get(&pose.definition_id)?;
		for slot in &pose.slots {
			if let Some(path) = slot_contours_in_document_space(slot, definition, &document.network_interface) {
				contours.push((full_instance_path(root, &pose.path), Arc::new(path)));
			}
		}
	}
	Some(contours)
}

/// Build all per-placement animation overlays in document space for `tick` and `options`.
pub fn build_animation_overlays(document: &DocumentMessageHandler, tick: u64, options: &AnimationViewOptions) -> Vec<AnimationOverlay> {
	build_animation_overlays_with_options(document, tick, options, true)
}

/// Build per-placement animation overlays in document space with independent control over
/// rig/socket/slot visibility (`include_rig`) and onion-skin (`options.onion_skin.enabled`).
pub fn build_animation_overlays_with_options(document: &DocumentMessageHandler, tick: u64, options: &AnimationViewOptions, include_rig: bool) -> Vec<AnimationOverlay> {
	build_overlays(document, tick, options, include_rig, None)
}

fn build_overlays(
	document: &DocumentMessageHandler,
	tick: u64,
	options: &AnimationViewOptions,
	include_rig: bool,
	mut cache: Option<(&mut OnionCache, DocumentId, ViewportTransformKey)>,
) -> Vec<AnimationOverlay> {
	let mut previous = cache.as_mut().map(|(cache, ..)| std::mem::take(&mut cache.samples)).unwrap_or_default();
	let animation = &document.animation;
	if animation.definitions.is_empty() || animation.instances.is_empty() {
		return Vec::new();
	}
	let onion_active = options.onion_skin.enabled && options.onion_skin.opacity.is_finite() && options.onion_skin.opacity > 0.;
	if !onion_active && !include_rig {
		return Vec::new();
	}
	if document.validate_attachment_layers(animation).is_err() {
		return Vec::new();
	}

	let editing = options.editing.as_ref().filter(|path| path.valid(animation));
	let roots = root_instances_to_overlay(animation, options, editing);
	if roots.is_empty() {
		return Vec::new();
	}

	let mut by_path: BTreeMap<Vec<InstanceId>, Vec<AnimationOverlayElement>> = BTreeMap::new();

	// 1. Sample neighboring frames for onion-skin contours (drawn beneath rig/slot overlays).
	if onion_active {
		let geometry = cache.as_ref().map(|(_, id, _)| onion_geometry(document, *id, editing));
		for (frame_offset, sample_tick) in options.onion_skin.sample_ticks(tick, animation.timebase) {
			let opacity = onion_contour_opacity(options.onion_skin, frame_offset);
			if opacity <= 0. || u32::try_from(sample_tick).is_err() {
				continue;
			}
			for &root in &roots {
				if root_clip_duration(animation, root).is_some_and(|duration| sample_tick > duration) {
					continue;
				}
				let sample = || sample_contours(document, root, sample_tick, editing);
				let contours = if let (Some((cache, _, view)), Some(mut geometry)) = (&mut cache, geometry.clone()) {
					geometry.sample_tick = sample_tick;
					if editing.is_none() {
						geometry.instance_path.push(root);
					}
					let key = OnionContourCacheKey::new(geometry, frame_offset, opacity, *view);
					let index = (root, sample_tick);
					let contours = match previous.remove(&index) {
						Some((old, contours)) if old.evaluate_sync(&key) != OnionCacheSync::Invalidate => contours,
						_ => {
							#[cfg(test)]
							{
								cache.misses += 1;
							}
							let Some(contours) = sample() else { continue };
							contours
						}
					};
					cache.samples.insert(index, (key, contours.clone()));
					contours
				} else {
					sample().unwrap_or_default()
				};
				for (key, path) in contours {
					by_path.entry(key).or_default().push(AnimationOverlayElement::OnionContour { frame_offset, opacity, path });
				}
			}
		}
	}

	// 2. Sample current frame for active slots, joints, and named sockets.
	if include_rig {
		for &root in &roots {
			let Some(poses) = sample_root_at(document, root, tick) else { continue };
			for pose in &poses {
				if !pose_matches_editing(root, pose, editing) {
					continue;
				}
				let Some(definition) = animation.definitions.get(&pose.definition_id) else { continue };
				let key = full_instance_path(root, &pose.path);
				let elements = by_path.entry(key).or_default();

				for slot in &pose.slots {
					if let Some(corners) = slot_bounds_in_document_space(slot, definition, &document.network_interface) {
						elements.push(AnimationOverlayElement::ActiveSlot { id: slot.id.clone(), corners });
					}
				}

				for joint in &definition.rig.joints {
					let Some(joint_pose) = pose.joints.get(&joint.id) else { continue };
					let position = joint_pose.world.translation;
					if !position.is_finite() {
						continue;
					}
					if is_named_socket(animation, pose.definition_id, joint) {
						elements.push(AnimationOverlayElement::Socket { id: joint.id.clone(), position });
					} else {
						elements.push(AnimationOverlayElement::Joint { id: joint.id.clone(), position });
					}
				}

				for ik in &definition.rig.two_bone_ik {
					let (Some(ParameterValue::Scalar(tx)), Some(ParameterValue::Scalar(ty))) = (pose.parameters.get(&ik.target.x), pose.parameters.get(&ik.target.y)) else {
						continue;
					};
					let position = pose.world.transform_point2(DVec2::new(*tx, *ty));
					if !position.is_finite() {
						continue;
					}
					let effector_position = pose.joints.get(&ik.tip).map(|joint| joint.world.translation).filter(|p| p.is_finite()).unwrap_or(position);
					elements.push(AnimationOverlayElement::IkTarget {
						tip_joint_id: ik.tip.clone(),
						position,
						effector_position,
					});
				}
			}
		}
	}

	by_path
		.into_iter()
		.filter(|(_, elements)| !elements.is_empty())
		.map(|(instance_path, elements)| AnimationOverlay { instance_path, tick, elements })
		.collect()
}

fn draw_diamond(overlay_context: &mut OverlayContext, center: DVec2, radius: f64, stroke_color: &str, fill_color: Option<&str>) {
	let points = [
		center + DVec2::new(0., -radius),
		center + DVec2::new(radius, 0.),
		center + DVec2::new(0., radius),
		center + DVec2::new(-radius, 0.),
	];
	overlay_context.polygon(&points, Some(stroke_color), fill_color);
}

fn resolve_definition_for_path(animation: &Animation, instance_path: &[InstanceId]) -> Option<DefinitionId> {
	let last = instance_path.last()?;
	animation.instances.get(last).map(|instance| instance.definition_id)
}

/// Render document-space [`AnimationOverlay`] items into `overlay_context` using the live [`DocumentView`].
pub fn draw_animation_overlays(document: &DocumentMessageHandler, overlays: &[AnimationOverlay], overlay_context: &mut OverlayContext) {
	draw_animation_overlays_with_state(document, overlays, RigGizmoVisualState::default(), overlay_context);
}

/// Render document-space [`AnimationOverlay`] items with hover/active rig gizmo emphasis.
pub fn draw_animation_overlays_with_state(
	document: &DocumentMessageHandler,
	overlays: &[AnimationOverlay],
	visual_state: RigGizmoVisualState<'_>,
	overlay_context: &mut OverlayContext,
) {
	if overlays.is_empty() {
		return;
	}
	let view = DocumentView::of(document, &overlay_context.viewport);
	let to_viewport = view.document_to_viewport;

	// Pass 1: Onion-skin contours underneath everything else, ordered from farthest to closest frame.
	let mut onion_contours = Vec::new();
	for overlay in overlays {
		for element in &overlay.elements {
			if let AnimationOverlayElement::OnionContour { frame_offset, opacity, path } = element {
				onion_contours.push((*frame_offset, *opacity, path));
			}
		}
	}
	onion_contours.sort_by(|a, b| b.0.unsigned_abs().cmp(&a.0.unsigned_abs()).then_with(|| a.0.cmp(&b.0)));
	for (frame_offset, opacity, path) in onion_contours {
		let color = onion_tint_color(frame_offset, opacity);
		overlay_context.stroke_cached_path(path.clone(), to_viewport, color);
	}

	// Pass 2: Active slot bounding boxes, bone connection lines, joints, named sockets, and 2-bone IK targets.
	let slot_color = faded_color(COLOR_OVERLAY_GREEN, 0.8);
	let bone_color = faded_color(COLOR_OVERLAY_YELLOW, 0.85);
	let ik_tether_color = faded_color(COLOR_OVERLAY_CYAN, 0.65);

	for overlay in overlays {
		let mut node_positions: BTreeMap<&str, DVec2> = BTreeMap::new();

		for element in &overlay.elements {
			match element {
				AnimationOverlayElement::ActiveSlot { corners, .. } => {
					let quad = Quad(corners.map(|corner| to_viewport.transform_point2(corner)));
					overlay_context.dashed_quad(quad, Some(&slot_color), None, Some(4.), Some(3.), Some(0.));
				}
				AnimationOverlayElement::Joint { id, position } | AnimationOverlayElement::Socket { id, position } => {
					node_positions.insert(id.as_str(), *position);
				}
				AnimationOverlayElement::OnionContour { .. } | AnimationOverlayElement::IkTarget { .. } => {}
			}
		}

		// Draw parent -> child bone segments in viewport space.
		if let Some(definition_id) = resolve_definition_for_path(&document.animation, &overlay.instance_path)
			&& let Some(definition) = document.animation.definitions.get(&definition_id)
		{
			for joint in &definition.rig.joints {
				let Some(parent_id) = joint.parent.as_deref() else { continue };
				let (Some(&start_doc), Some(&end_doc)) = (node_positions.get(parent_id), node_positions.get(joint.id.as_str())) else {
					continue;
				};
				let start_vp = to_viewport.transform_point2(start_doc);
				let end_vp = to_viewport.transform_point2(end_doc);
				overlay_context.line(start_vp, end_vp, Some(&bone_color), Some(BONE_LINE_THICKNESS));
			}
		}

		// Draw joint circles, socket diamonds, and 2-bone IK target reticles.
		for element in &overlay.elements {
			match element {
				AnimationOverlayElement::Joint { id, position } => {
					let pos_vp = to_viewport.transform_point2(*position);
					let emphasis = visual_state.emphasis(&overlay.instance_path, &RigGizmoHandle::JointRotation { joint_id: id.clone() });
					match emphasis {
						GizmoEmphasis::Regular => {
							overlay_context.circle(pos_vp, JOINT_MARKER_RADIUS, Some(COLOR_OVERLAY_WHITE), Some(COLOR_OVERLAY_YELLOW));
						}
						GizmoEmphasis::Hovered => {
							overlay_context.circle(pos_vp, JOINT_HOVER_RADIUS + 3.0, Some(COLOR_OVERLAY_CYAN), None);
							overlay_context.circle(pos_vp, JOINT_HOVER_RADIUS, Some(COLOR_OVERLAY_CYAN), Some(COLOR_OVERLAY_WHITE));
						}
						GizmoEmphasis::Active => {
							overlay_context.circle(pos_vp, JOINT_ACTIVE_RADIUS + 4.0, Some(COLOR_OVERLAY_BLUE), None);
							overlay_context.circle(pos_vp, JOINT_ACTIVE_RADIUS, Some(COLOR_OVERLAY_WHITE), Some(COLOR_OVERLAY_BLUE));
						}
					}
				}
				AnimationOverlayElement::Socket { id, position } => {
					let pos_vp = to_viewport.transform_point2(*position);
					draw_diamond(overlay_context, pos_vp, SOCKET_DIAMOND_RADIUS, COLOR_OVERLAY_CYAN, Some(COLOR_OVERLAY_BLACK_75));
					let cross = SOCKET_DIAMOND_RADIUS + 2.5;
					overlay_context.line(pos_vp - DVec2::X * cross, pos_vp + DVec2::X * cross, Some(COLOR_OVERLAY_CYAN), Some(1.));
					overlay_context.line(pos_vp - DVec2::Y * cross, pos_vp + DVec2::Y * cross, Some(COLOR_OVERLAY_CYAN), Some(1.));
					overlay_context.text(
						id,
						COLOR_OVERLAY_CYAN,
						Some(COLOR_OVERLAY_BLACK_75),
						DAffine2::from_translation(pos_vp + DVec2::new(cross + 3., 0.)),
						2.,
						[Pivot::Start, Pivot::Middle],
					);
				}
				AnimationOverlayElement::IkTarget {
					tip_joint_id,
					position,
					effector_position,
				} => {
					let pos_vp = to_viewport.transform_point2(*position);
					let eff_vp = to_viewport.transform_point2(*effector_position);
					if pos_vp.distance_squared(eff_vp) > 1.0 {
						overlay_context.dashed_line(eff_vp, pos_vp, Some(&ik_tether_color), Some(1.25), Some(3.), Some(3.), Some(0.));
					}
					let emphasis = visual_state.emphasis(
						&overlay.instance_path,
						&RigGizmoHandle::TwoBoneIkTarget { tip_joint_id: tip_joint_id.clone() },
					);
					let (radius, stroke, fill) = match emphasis {
						GizmoEmphasis::Regular => (IK_TARGET_RADIUS, COLOR_OVERLAY_BLUE, COLOR_OVERLAY_WHITE),
						GizmoEmphasis::Hovered => {
							overlay_context.circle(pos_vp, IK_TARGET_HOVER_RADIUS + 3.0, Some(COLOR_OVERLAY_CYAN), None);
							(IK_TARGET_HOVER_RADIUS, COLOR_OVERLAY_CYAN, COLOR_OVERLAY_WHITE)
						}
						GizmoEmphasis::Active => {
							overlay_context.circle(pos_vp, IK_TARGET_ACTIVE_RADIUS + 3.5, Some(COLOR_OVERLAY_YELLOW), None);
							(IK_TARGET_ACTIVE_RADIUS, COLOR_OVERLAY_YELLOW, COLOR_OVERLAY_BLUE)
						}
					};
					draw_diamond(overlay_context, pos_vp, radius, stroke, Some(fill));
					let cross = radius + 3.0;
					overlay_context.line(pos_vp - DVec2::X * cross, pos_vp + DVec2::X * cross, Some(stroke), Some(1.25));
					overlay_context.line(pos_vp - DVec2::Y * cross, pos_vp + DVec2::Y * cross, Some(stroke), Some(1.25));
				}
				AnimationOverlayElement::OnionContour { .. } | AnimationOverlayElement::ActiveSlot { .. } => {}
			}
		}
	}
}

/// Entry point invoked by `DocumentMessage::AnimationOverlays`.
pub fn animation_overlay(
	document: &DocumentMessageHandler,
	document_id: DocumentId,
	animation: &AnimationMessageHandler,
	desktop_policy: Option<crate::messages::portfolio::workspace::DesktopInteractionPolicy>,
	overlay_context: &mut OverlayContext,
) {
	if !overlay_context.visibility_settings.all() {
		return;
	}
	if desktop_policy.is_some_and(|policy| !policy.allows_editor_overlays()) {
		return;
	}
	let tick = animation.playback_position(Some(document_id), document.animation.timebase).tick;
	let mut options = animation.view_options(document_id);
	if desktop_policy.is_some_and(|policy| !policy.allows_onion_skin()) {
		options.onion_skin.enabled = false;
	}
	let include_rig = overlay_context.visibility_settings.animation_rig() && desktop_policy.is_none_or(crate::messages::portfolio::workspace::DesktopInteractionPolicy::allows_native_rig_overlay);
	let view = ViewportTransformKey::from_ptz(&document.document_ptz, overlay_context.viewport.size().into());
	let mut cache = document.overlays_message_handler.onion_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
	let overlays = build_overlays(document, tick, &options, include_rig, Some((&mut cache, document_id, view)));
	drop(cache);
	let visual_state = RigGizmoVisualState {
		hovered: animation.rig_gizmo_hovered(document_id),
		active: animation.rig_gizmo_active(document_id),
	};
	draw_animation_overlays_with_state(document, &overlays, visual_state, overlay_context);
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys};
	use crate::messages::portfolio::document::overlays::utility_functions::hex_to_rgba_u8;
	use crate::messages::portfolio::document::overlays::utility_types::{OverlaysType, OverlaysVisibilitySettings, RenderedLayers};
	use crate::messages::portfolio::document::utility_types::misc::PTZ;
	use crate::messages::tool::common_functionality::graph_modification_utils;
	use crate::messages::tool::common_functionality::stroke_options::StrokeOptionsUpdate;
	use crate::messages::tool::tool_messages::freehand_tool::FreehandOptionsUpdate;
	use crate::messages::tool::utility_types::ToolType;
	use crate::messages::viewport::ViewportMessageHandler;
	use crate::selection::timeline::{EditTimeline, SampleTimeline};
	use crate::test_utils::test_prelude::*;
	use document_format::animation::{ClipId, DefinitionId, InstanceId};
	use graphene_std::vector::{PointId, SegmentId, VectorModificationType};
	use serde_json::json;

	const SWING: &str = include_str!("../storage_tests/fixtures/swing.graphite");

	fn active_doc_id(editor: &EditorTestUtils) -> DocumentId {
		editor
			.editor
			.dispatcher
			.message_handlers
			.portfolio_message_handler
			.active_document_id()
			.expect("active document should exist")
	}

	fn save_document(editor: &mut EditorTestUtils) -> Vec<u8> {
		editor
			.dispatch(DocumentMessage::SaveDocumentAs)
			.into_iter()
			.find_map(|message| match message {
				FrontendMessage::TriggerSaveDocument { content, .. } => Some(content.to_vec()),
				_ => None,
			})
			.expect("SaveDocumentAs should produce a .graphite archive")
	}

	fn add_polygon_layer(editor: &mut EditorTestUtils, parent: LayerNodeIdentifier, corners: &[DVec2]) -> LayerNodeIdentifier {
		let layer = LayerNodeIdentifier::new_unchecked(NodeId::new());
		let node_type = crate::messages::portfolio::document::node_graph::document_node_definitions::resolve_proto_node_type(graphene_std::vector::path::IDENTIFIER).expect("Path proto node");
		let mut responses = std::collections::VecDeque::new();
		graph_modification_utils::new_custom(layer.to_node(), vec![(NodeId(0), node_type.default_node_template())], parent, &mut responses);
		for message in responses {
			editor.dispatch(message);
		}
		let mut modification_types = Vec::new();
		let ids: Vec<PointId> = corners.iter().map(|_| PointId::generate()).collect();
		for (&id, &position) in ids.iter().zip(corners) {
			modification_types.push(VectorModificationType::InsertPoint { id, position });
		}
		for i in 0..ids.len() {
			let next = (i + 1) % ids.len();
			modification_types.push(VectorModificationType::InsertSegment {
				id: SegmentId::generate(),
				points: [ids[i], ids[next]],
				handles: [None, None],
			});
		}
		editor.dispatch(GraphOperationMessage::VectorEdits { layer, modification_types });
		layer
	}

	async fn setup_swing_with_vector_attachments() -> (EditorTestUtils, LayerNodeIdentifier) {
		let mut editor = EditorTestUtils::create();
		editor.dispatch(PortfolioMessage::OpenLegacyDocumentFile {
			document_name: None,
			document_path: None,
			document_serialized_content: SWING.into(),
		});
		editor.dispatch(DocumentMessage::StartTransaction);

		// Create a hidden definition source folder for DefinitionId(1) ("character") containing
		// distinct vector attachments for "sleeve" and "smear".
		let def_group = LayerNodeIdentifier::new_unchecked(NodeId::new());
		editor.dispatch(GraphOperationMessage::NewCustomLayer {
			id: def_group.to_node(),
			nodes: Vec::new(),
			parent: LayerNodeIdentifier::ROOT_PARENT,
			insert_index: 0,
		});
		let sleeve_layer = add_polygon_layer(&mut editor, def_group, &[DVec2::new(0., -10.), DVec2::new(30., -10.), DVec2::new(30., 10.), DVec2::new(0., 10.)]);
		let smear_layer = add_polygon_layer(&mut editor, def_group, &[DVec2::new(-5., -25.), DVec2::new(65., -15.), DVec2::new(55., 25.), DVec2::new(-5., 20.)]);
		editor.dispatch(NodeGraphMessage::SetVisibility {
			node_id: def_group.to_node(),
			visible: false,
			network_path: Vec::new(),
		});

		// Bind definition 1 layer_id and its sleeve/smear attachments via CommitDocumentAttributes.
		let mut next = editor.active_document().animation.clone();
		let def = next.definitions.get_mut(&DefinitionId(1)).expect("character definition");
		def.layer_id = Some(def_group.to_node().0);
		let slot = def.rig.slots.iter_mut().find(|s| s.id == "armArt").expect("armArt slot");
		slot.attachments.insert("sleeve".into(), Some(sleeve_layer.to_node().0));
		slot.attachments.insert("smear".into(), Some(smear_layer.to_node().0));
		let delta = next.attribute_delta().expect("valid animation delta");
		editor.dispatch(DocumentMessage::CommitDocumentAttributes {
			deltas: vec![delta],
			action: "Bind Character Attachments".into(),
		});
		editor.dispatch(DocumentMessage::CommitTransaction);
		editor.dispatch(DocumentMessage::DeselectAllLayers);
		(editor, def_group)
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

		editor.get_selected_layer().await.expect("pressure stroke should create and select a layer")
	}

	#[test]
	fn onion_skin_opacity_decay_and_cool_warm_tinting() {
		let disabled = OnionSkin {
			enabled: false,
			before: 2,
			after: 2,
			opacity: 0.5,
		};
		assert_eq!(onion_contour_opacity(disabled, -1), 0.);
		assert_eq!(onion_contour_opacity(disabled, 1), 0.);

		let skin = OnionSkin {
			enabled: true,
			before: 3,
			after: 2,
			opacity: 0.6,
		};
		assert_eq!(onion_contour_opacity(skin, 0), 0.);
		assert_eq!(onion_contour_opacity(skin, -4), 0.);
		assert_eq!(onion_contour_opacity(skin, 3), 0.);

		let b1 = onion_contour_opacity(skin, -1);
		let b2 = onion_contour_opacity(skin, -2);
		let b3 = onion_contour_opacity(skin, -3);
		assert!(b1 > b2 && b2 > b3 && b3 > 0., "before decay must be strictly monotonic: {b1}, {b2}, {b3}");

		let a1 = onion_contour_opacity(skin, 1);
		let a2 = onion_contour_opacity(skin, 2);
		assert!(a1 > a2 && a2 > 0., "after decay must be strictly monotonic: {a1}, {a2}");

		let cool_near = hex_to_rgba_u8(&onion_tint_color(-1, b1));
		let cool_far = hex_to_rgba_u8(&onion_tint_color(-2, b2));
		let warm_near = hex_to_rgba_u8(&onion_tint_color(1, a1));
		let warm_far = hex_to_rgba_u8(&onion_tint_color(2, a2));

		assert!(cool_near[2] > cool_near[0], "previous frames must use cool tint (B > R): {cool_near:?}");
		assert!(warm_near[0] > warm_near[2], "following frames must use warm tint (R > B): {warm_near:?}");
		assert!(cool_near[3] > cool_far[3], "farther previous frame must have lower alpha");
		assert!(warm_near[3] > warm_far[3], "farther following frame must have lower alpha");
	}

	#[tokio::test]
	async fn cached_onion_window_tracks_edits_and_reprojects_without_resampling() {
		let (mut editor, _) = setup_swing_with_vector_attachments().await;
		let id = active_doc_id(&editor);
		let mut options = AnimationViewOptions {
			onion_skin: OnionSkin {
				enabled: true,
				before: 2,
				after: 2,
				opacity: 0.45,
			},
			editing: Some(SymbolEditPath {
				definition_id: DefinitionId(1),
				instance_path: vec![InstanceId(10)],
			}),
			..Default::default()
		};
		let mut cache = OnionCache::default();
		let draw = |editor: &EditorTestUtils, tick, options: &AnimationViewOptions, cache: &mut OnionCache| {
			let document = editor.active_document();
			let view = ViewportTransformKey::from_ptz(&document.document_ptz, DVec2::new(800., 600.));
			let result = build_overlays(document, tick, options, false, Some((cache, id, view)));
			assert_eq!(result, build_animation_overlays_with_options(document, tick, options, false));
			result
		};
		let original = draw(&editor, 12_000, &options, &mut cache);
		assert!(!original.is_empty());
		assert_eq!(cache.misses, 4);
		let repeated = draw(&editor, 12_000, &options, &mut cache);
		assert_eq!(original, repeated);
		let first_contour = |overlays: &[AnimationOverlay]| match &overlays[0].elements[0] {
			AnimationOverlayElement::OnionContour { path, .. } => path.clone(),
			_ => unreachable!(),
		};
		assert!(Arc::ptr_eq(&first_contour(&original), &first_contour(&repeated)));
		editor.active_document_mut().document_ptz.set_zoom(2.);
		options.onion_skin.opacity = 0.8;
		assert_ne!(original, draw(&editor, 12_000, &options, &mut cache));
		assert_eq!(cache.misses, 4);
		let before_edit = draw(&editor, 13_000, &options, &mut cache);
		assert_eq!(cache.misses, 6, "two ticks intersect the previous window");
		assert_eq!(cache.samples.len(), 4);

		let instance = editor.active_document_mut().animation.instances.get_mut(&InstanceId(10)).unwrap();
		instance.transform.translation[0] += 20.;
		let moved = draw(&editor, 13_000, &options, &mut cache);
		assert_ne!(before_edit, moved);
		assert_eq!(cache.misses, 10);

		let definition = &editor.active_document().animation.definitions[&DefinitionId(1)];
		let slot = definition.rig.slots.iter().find(|slot| slot.id == "armArt").unwrap();
		let layer = LayerNodeIdentifier::new_unchecked(NodeId(slot.attachments["sleeve"].unwrap()));
		let vector = vector_for_layer(&editor.active_document().network_interface, layer).unwrap();
		let point = vector.anchors().next().unwrap().0;
		editor.dispatch(DocumentMessage::StartTransaction);
		editor.dispatch(GraphOperationMessage::Vector {
			layer,
			modification_type: graphene_std::vector::VectorModificationType::ApplyPointDelta { point, delta: DVec2::Y },
		});
		editor.dispatch(DocumentMessage::CommitTransaction);
		assert_ne!(moved, draw(&editor, 13_000, &options, &mut cache));
		assert_eq!(cache.misses, 14);
		options.onion_skin.enabled = false;
		assert!(draw(&editor, 13_000, &options, &mut cache).is_empty());
		assert!(cache.samples.is_empty());
	}

	#[tokio::test]
	async fn overlays_stay_aligned_across_frames_zoom_pan_tilt_flip_and_clear_completely() {
		let (mut editor, _) = setup_swing_with_vector_attachments().await;
		let doc_id = active_doc_id(&editor);

		let options = AnimationViewOptions {
			clip_id: Some(ClipId(101)),
			first_track: 0,
			track_count: 16,
			onion_skin: OnionSkin {
				enabled: true,
				before: 2,
				after: 2,
				opacity: 0.45,
			},
			editing: Some(SymbolEditPath {
				definition_id: DefinitionId(1),
				instance_path: vec![InstanceId(10)],
			}),
		};
		editor.dispatch(AnimationMessage::SetView {
			document_id: doc_id,
			options: options.clone(),
		});

		// Verify alignment across multiple frames and multiple PTZ states (zoom, pan, tilt, flip).
		let viewport = ViewportMessageHandler::default();
		let make_ptz = |pan: DVec2, tilt: f64, zoom: f64, flip: bool| {
			let mut ptz = PTZ::default();
			ptz.pan = pan;
			ptz.set_tilt(tilt);
			ptz.set_zoom(zoom);
			ptz.flip = flip;
			ptz
		};
		let ptz_states = [
			make_ptz(DVec2::ZERO, 0., 1., false),
			make_ptz(DVec2::new(140., -85.), 0., 2.5, false),
			make_ptz(DVec2::new(-320., 210.), 0.35, 0.25, true),
		];

		for frame in [11u64, 12, 13, 14] {
			editor.dispatch(AnimationMessage::SetFrame { frame });
			let tick = frame * 1000;
			let expected_poses = editor
				.editor
				.sample_timeline(&SampleTimeline {
					instance_id: InstanceId(10),
					tick: Some(tick),
					looping: false,
					parameters: BTreeMap::new(),
					clocks: BTreeMap::new(),
					rigs: BTreeMap::new(),
				})
				.expect("sample timeline");

			let overlays = build_animation_overlays(editor.active_document(), tick, &options);
			let root_overlay = overlays.iter().find(|o| o.instance_path == [InstanceId(10)]).expect("character overlay");
			let sword_overlay = overlays.iter().find(|o| o.instance_path == [InstanceId(10), InstanceId(20), InstanceId(30)]).expect("sword overlay");

			// Onion contours for -2, -1, +1, +2 are all present at frame 11..=14.
			let offsets: Vec<i16> = root_overlay
				.elements
				.iter()
				.filter_map(|e| match e {
					AnimationOverlayElement::OnionContour { frame_offset, .. } => Some(*frame_offset),
					_ => None,
				})
				.collect();
			assert_eq!(offsets, vec![-2, -1, 1, 2], "frame {frame} should have all 4 onion-skin offsets");

			// Named socket "tip" and joints "blade"/"flame" are present in sword overlay at exact world positions.
			let tip_pos = sword_overlay
				.elements
				.iter()
				.find_map(|e| match e {
					AnimationOverlayElement::Socket { id, position } if id == "tip" => Some(*position),
					_ => None,
				})
				.expect("sword tip socket must be emitted");
			assert!(
				tip_pos.abs_diff_eq(expected_poses[2].joints["tip"].world.translation, 1e-10),
				"tip socket position must match sampled world pose"
			);

			for ptz in ptz_states {
				editor.active_document_mut().document_ptz = ptz;
				let expected_xform = editor.active_document().navigation_handler.calculate_offset_transform(viewport.center_in_viewport_space().into(), &ptz);
				let live_view = DocumentView::of(editor.active_document(), &viewport);
				assert!(
					live_view.document_to_viewport.abs_diff_eq(expected_xform, 1e-10),
					"DocumentView must match live PTZ transform with zero drift"
				);

				let mut ctx = OverlayContext::new(viewport, OverlaysVisibilitySettings::default());
				editor.dispatch(DocumentMessage::AnimationOverlays { context: ctx.clone() });
				assert!(ctx.command_count() > 0, "AnimationOverlays should record draw commands");
				let _scene = ctx.render(&RenderedLayers::default());
				let _ = &mut ctx;
			}
		}

		// Stale SymbolEditPath falls back cleanly instead of hiding everything.
		let mut stale = options.clone();
		stale.editing = Some(SymbolEditPath {
			definition_id: DefinitionId(999),
			instance_path: vec![InstanceId(999)],
		});
		assert!(
			!build_animation_overlays(editor.active_document(), 12_000, &stale).is_empty(),
			"stale SymbolEditPath should fall back to showing document overlays"
		);

		// Disabling onion skin clears all OnionContour elements with zero residual cache.
		let mut disabled_onion = options.clone();
		disabled_onion.onion_skin.enabled = false;
		editor.dispatch(AnimationMessage::SetView {
			document_id: doc_id,
			options: disabled_onion.clone(),
		});
		let after_disable = build_animation_overlays(editor.active_document(), 12_000, &disabled_onion);
		assert!(
			after_disable.iter().flat_map(|o| &o.elements).all(|e| !matches!(e, AnimationOverlayElement::OnionContour { .. })),
			"disabling onion skin must leave zero OnionContour elements"
		);

		// Disabling AnimationRig as well produces zero overlay commands.
		let mut no_rig = OverlaysVisibilitySettings::default();
		no_rig.animation_rig = false;
		let ctx_no_rig = OverlayContext::new(viewport, no_rig);
		editor.dispatch(DocumentMessage::AnimationOverlays { context: ctx_no_rig.clone() });
		assert_eq!(ctx_no_rig.command_count(), 0, "with both onion skin and AnimationRig disabled, zero commands should be recorded");

		// OverlaysType::AnimationRig toggle updates document visibility settings cleanly.
		editor.dispatch(DocumentMessage::SetOverlaysVisibility {
			visible: false,
			overlays_type: Some(OverlaysType::AnimationRig),
		});
		assert!(!editor.active_document().overlays_visibility_settings.animation_rig);
		editor.dispatch(DocumentMessage::SetOverlaysVisibility {
			visible: true,
			overlays_type: Some(OverlaysType::AnimationRig),
		});
		assert!(editor.active_document().overlays_visibility_settings.animation_rig);
	}

	#[tokio::test]
	async fn onion_skin_pressure_freehand_smear_redraw_undo_redo_and_deterministic_save_reopen() {
		let (mut editor, def_group) = setup_swing_with_vector_attachments().await;
		let doc_id = active_doc_id(&editor);

		// 1. Enable onion skin (before 2 / after 2) and stop at frame 12 (tick 12_000, "smear").
		let options = AnimationViewOptions {
			clip_id: Some(ClipId(101)),
			first_track: 0,
			track_count: 16,
			onion_skin: OnionSkin {
				enabled: true,
				before: 2,
				after: 2,
				opacity: 0.4,
			},
			editing: Some(SymbolEditPath {
				definition_id: DefinitionId(1),
				instance_path: vec![InstanceId(10)],
			}),
		};
		editor.dispatch(AnimationMessage::SetView {
			document_id: doc_id,
			options: options.clone(),
		});
		editor.dispatch(AnimationMessage::SetFrame { frame: 12 });

		let frame11_before_redraw = build_animation_overlays(editor.active_document(), 11_000, &options);
		let smear_onion_before = frame11_before_redraw
			.iter()
			.find(|o| o.instance_path == [InstanceId(10)])
			.and_then(|o| {
				o.elements.iter().find_map(|e| match e {
					AnimationOverlayElement::OnionContour { frame_offset: 1, path, .. } => Some(path.clone()),
					_ => None,
				})
			})
			.expect("frame 11 should see frame 12 smear as +1 onion contour");

		// 2. Select Freehand tool with pressure width enabled and draw a pressure stroke while
		//    onion skin and rig overlays are active.
		editor.select_tool(ToolType::Freehand).await;
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::LineWeight(22.0)),
			}))
			.await;
		editor
			.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::PressureWidth(true),
			}))
			.await;

		let viewport = ViewportMessageHandler::default();
		let pre_stroke_ctx = OverlayContext::new(viewport, OverlaysVisibilitySettings::default());
		editor.dispatch(DocumentMessage::AnimationOverlays { context: pre_stroke_ctx.clone() });
		assert!(pre_stroke_ctx.command_count() > 0);
		let _ = pre_stroke_ctx.render(&RenderedLayers::default());

		let pressure_points: Vec<(DVec2, Option<f64>)> = (0..=24)
			.map(|i| {
				let t = i as f64 / 24.0;
				let pos = DVec2::new(40. + t * 140., 80. + (t * std::f64::consts::PI).sin() * 25.);
				let pressure = Some(0.2 + 0.8 * (t * std::f64::consts::PI).sin());
				(pos, pressure)
			})
			.collect();
		let stroke_layer = draw_pressure_stroke(&mut editor, &pressure_points).await;

		// Verify pressure stroke produced a closed variable-width contour and overlays did not disturb selection.
		{
			let doc = editor.active_document();
			let selected: Vec<_> = doc.network_interface.selected_nodes().selected_layers(doc.metadata()).collect();
			assert_eq!(selected, vec![stroke_layer], "selection must contain only the newly drawn pressure stroke");
			let vector = doc.network_interface.compute_modified_vector(stroke_layer).expect("pressure stroke vector");
			assert_eq!(vector.anchor_endpoints().count(), 0, "pressure contour must be closed");
			assert!(vector.anchor_points().count() >= 4, "pressure contour must have >= 4 anchors");
		}

		// Render overlays again right after drawing; selection must remain untouched.
		let post_stroke_ctx = OverlayContext::new(viewport, OverlaysVisibilitySettings::default());
		editor.dispatch(DocumentMessage::AnimationOverlays { context: post_stroke_ctx.clone() });
		assert!(post_stroke_ctx.command_count() > 0);
		assert_eq!(editor.get_selected_layer().await, Some(stroke_layer));

		// 3. Move the pressure stroke into the character definition source group and bind it as
		//    the redrawn frame-12 attachment ("redrawn") on slot "armArt" in one undoable edit.
		editor.dispatch(DocumentMessage::StartTransaction);
		editor.dispatch(NodeGraphMessage::MoveLayerToStack {
			layer: stroke_layer,
			parent: def_group,
			insert_index: 0,
		});
		let mut updated_anim = editor.active_document().animation.clone();
		updated_anim
			.definitions
			.get_mut(&DefinitionId(1))
			.unwrap()
			.rig
			.slots
			.iter_mut()
			.find(|s| s.id == "armArt")
			.unwrap()
			.attachments
			.insert("redrawn".into(), Some(stroke_layer.to_node().0));
		let bind_delta = updated_anim.attribute_delta().expect("valid bind delta");
		editor.dispatch(DocumentMessage::CommitDocumentAttributes {
			deltas: vec![bind_delta],
			action: "Bind Redrawn Smear".into(),
		});
		editor.dispatch(DocumentMessage::CommitTransaction);

		let snapshot = editor.editor.read_timeline().expect("timeline snapshot");
		let redraw_req = EditTimeline {
			document_id: snapshot.document_id,
			revision: snapshot.revision,
			request_id: None,
			operations: serde_json::from_value(json!([
				{ "op": "redrawFrame", "clipId": 101, "slot": "armArt", "tick": 12000, "attachment": "redrawn" }
			]))
			.unwrap(),
		};
		editor.editor.edit_timeline(&redraw_req).expect("redrawFrame should succeed");

		// Frame 12 is now "redrawn", and frame 11's +1 onion contour reflects the new geometry.
		let pose_redrawn = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		assert_eq!(pose_redrawn[0].slots[0].attachment.as_deref(), Some("redrawn"));
		let frame11_after_redraw = build_animation_overlays(editor.active_document(), 11_000, &options);
		let smear_onion_after = frame11_after_redraw
			.iter()
			.find(|o| o.instance_path == [InstanceId(10)])
			.and_then(|o| {
				o.elements.iter().find_map(|e| match e {
					AnimationOverlayElement::OnionContour { frame_offset: 1, path, .. } => Some(path.clone()),
					_ => None,
				})
			})
			.expect("frame 11 should see redrawn frame 12 as +1 onion contour");
		assert_ne!(smear_onion_after, smear_onion_before, "onion skin must reflect the newly redrawn pressure contour");

		// 4. Undo restores the original "smear" art on frame 12 and restores frame 11's +1 onion contour.
		editor.handle_message(DocumentMessage::Undo).await;
		let pose_undone = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		assert_eq!(pose_undone[0].slots[0].attachment.as_deref(), Some("smear"));
		let frame11_after_undo = build_animation_overlays(editor.active_document(), 11_000, &options);
		let smear_onion_undone = frame11_after_undo
			.iter()
			.find(|o| o.instance_path == [InstanceId(10)])
			.and_then(|o| {
				o.elements.iter().find_map(|e| match e {
					AnimationOverlayElement::OnionContour { frame_offset: 1, path, .. } => Some(path.clone()),
					_ => None,
				})
			})
			.expect("frame 11 should see restored smear as +1 onion contour");
		assert_eq!(smear_onion_undone, smear_onion_before, "undo must restore original smear contour");

		// 5. Redo restores the redrawn frame, and Save -> Reopen -> Save is byte-for-byte identical.
		editor.handle_message(DocumentMessage::Redo).await;
		let pose_redone = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		assert_eq!(pose_redone[0].slots[0].attachment.as_deref(), Some("redrawn"));

		let overlays_before_save = build_animation_overlays(editor.active_document(), 12_000, &options);
		// Normalize legacy commit_hash (empty only when loaded from a fixture lacking the field)
		// and preserve the same user_id when reopening in a fresh editor instance so that
		// Gdd deterministic save->reopen->save produces byte-for-byte identical archives.
		editor.active_document_mut().commit_hash = crate::application::GRAPHITE_GIT_COMMIT_HASH.to_string();
		let saved = save_document(&mut editor);
		let author_user_id = editor.active_document().storage().expect("gdd storage").session().user().0;

		let mut reopened = EditorTestUtils::create();
		let mut prefs = crate::messages::preferences::PreferencesMessageHandler::default();
		prefs.user_id = author_user_id;
		reopened.dispatch(PreferencesMessage::Load { preferences: prefs });
		reopened.dispatch(PortfolioMessage::OpenDocumentFile {
			document_name: None,
			document_path: None,
			content: saved.clone(),
			fresh_identity: false,
		});
		let resaved = save_document(&mut reopened);
		assert_eq!(resaved, saved, "redo + save + reopen + save must be byte-for-byte identical");

		let overlays_after_reopen = build_animation_overlays(reopened.active_document(), 12_000, &options);
		assert_eq!(overlays_after_reopen, overlays_before_save, "reopened document must produce identical overlays");
	}

	#[tokio::test]
	async fn rig_gizmo_hit_test_hover_active_draw_and_joint_rotation_drag_undo_redo() {
		use crate::messages::animation::contract::RigGizmoHandle;
		use crate::messages::tool::tool_messages::select_tool::SelectToolMessage;
		use document_format::animation::{Property, Target};

		let (mut editor, _sleeve) = setup_swing_with_vector_attachments().await;
		let doc_id = active_doc_id(&editor);
		editor.set_viewport_size(DVec2::ZERO, DVec2::new(800., 600.)).await;
		editor.dispatch(AnimationMessage::SetTick { tick: 12_000 });
		editor.select_tool(ToolType::Select).await;

		let viewport = editor.editor.dispatcher.message_handlers.viewport_message_handler;
		let to_viewport = DocumentView::of(editor.active_document(), &viewport).document_to_viewport;
		let before_pose = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		let arm_before_rot = before_pose[0].joints["arm"].local.rotation;
		let arm_doc = before_pose[0].joints["arm"].world.translation;
		let arm_vp = to_viewport.transform_point2(arm_doc);

		// 1. Hit-test finds the "arm" joint when animation_rig overlay is enabled, and returns None when disabled.
		let hit = hit_test_rig_gizmo(
			editor.active_document(),
			doc_id,
			&editor.editor.dispatcher.message_handlers.animation_message_handler,
			&viewport,
			arm_vp,
		)
		.expect("arm joint gizmo should be hit-testable");
		assert_eq!(hit.instance_path, vec![InstanceId(10)]);
		assert_eq!(hit.clip_id, ClipId(101));
		assert_eq!(hit.tick, 12_000);
		assert_eq!(hit.handle, RigGizmoHandle::JointRotation { joint_id: "arm".into() });

		editor.dispatch(DocumentMessage::SetOverlaysVisibility {
			visible: false,
			overlays_type: Some(OverlaysType::AnimationRig),
		});
		assert!(
			hit_test_rig_gizmo(
				editor.active_document(),
				doc_id,
				&editor.editor.dispatcher.message_handlers.animation_message_handler,
				&viewport,
				arm_vp,
			)
			.is_none(),
			"rig gizmo hit-test must respect AnimationRig overlay visibility"
		);
		editor.dispatch(DocumentMessage::SetOverlaysVisibility {
			visible: true,
			overlays_type: Some(OverlaysType::AnimationRig),
		});

		// 2. Hover state adds emphasis draw commands compared to regular state.
		let regular_ctx = OverlayContext::new(viewport, OverlaysVisibilitySettings::default());
		editor.dispatch(DocumentMessage::AnimationOverlays { context: regular_ctx.clone() });
		let regular_commands = regular_ctx.command_count();

		editor.move_mouse(arm_vp.x, arm_vp.y, Default::default(), Default::default()).await;
		let hover_ctx = OverlayContext::new(viewport, OverlaysVisibilitySettings::default());
		editor.dispatch(DocumentMessage::AnimationOverlays { context: hover_ctx.clone() });
		assert!(hover_ctx.command_count() > regular_commands, "hovered rig joint should render additional emphasis ring");

		// 3. Begin drag on "arm" joint via SelectTool, verify Busy protection and live preview.
		editor.left_mousedown(arm_vp.x, arm_vp.y, Default::default()).await;
		assert!(
			editor.editor.dispatcher.message_handlers.animation_message_handler.is_rig_dragging(Some(doc_id)),
			"active rig gizmo drag must mark document busy"
		);

		let snap = editor.editor.read_timeline().unwrap();
		let busy_request: EditTimeline = serde_json::from_value(json!({
			"documentId": snap.document_id,
			"revision": snap.revision,
			"operations": [{"op": "bindInstance", "instanceId": 10, "clipId": 101}]
		}))
		.unwrap();
		assert_eq!(
			editor.editor.edit_timeline(&busy_request).unwrap_err().code(),
			"Busy",
			"concurrent MCP timeline write must be rejected with Busy during rig gizmo drag"
		);

		// Drag pointer around the joint pivot to rotate the arm by ~0.5 rad.
		let drag_vp = arm_vp + DVec2::new(40.0, 22.0);
		editor.move_mouse(drag_vp.x, drag_vp.y, Default::default(), MouseKeys::LEFT).await;
		let preview_pose = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		let preview_rot = preview_pose[0].joints["arm"].local.rotation;
		assert!((preview_rot - arm_before_rot).abs() > 0.1, "live preview should update joint rotation while dragging");

		// 4. Esc/Abort cancels the drag cleanly without committing a history step.
		editor.handle_message(SelectToolMessage::Abort).await;
		editor
			.mouseup(EditorPointerState::from_keys_and_editor_position(0, drag_vp), Default::default())
			.await;
		assert!(
			!editor.editor.dispatcher.message_handlers.animation_message_handler.is_rig_dragging(Some(doc_id)),
			"abort must clear rig drag state"
		);
		let after_abort_pose = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		assert!((after_abort_pose[0].joints["arm"].local.rotation - arm_before_rot).abs() < 1e-9);

		// 5. Drag again and release to commit keyframe at tick 12_000 as a single undo step.
		editor.left_mousedown(arm_vp.x, arm_vp.y, Default::default()).await;
		editor.move_mouse(drag_vp.x, drag_vp.y, Default::default(), MouseKeys::LEFT).await;
		editor
			.mouseup(EditorPointerState::from_keys_and_editor_position(0, drag_vp), Default::default())
			.await;
		assert!(!editor.editor.dispatcher.message_handlers.animation_message_handler.is_rig_dragging(Some(doc_id)));

		let committed_pose = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		let committed_rot = committed_pose[0].joints["arm"].local.rotation;
		assert!(
			(committed_rot - preview_rot).abs() < 1e-6,
			"expected committed_rot ({committed_rot}) == preview_rot ({preview_rot}), before={arm_before_rot}"
		);

		// Verify a keyframe was recorded at tick 12_000 on arm.rotation.
		let clip = &editor.active_document().animation.clips[&ClipId(101)];
		let arm_channel = clip
			.timeline
			.channels
			.iter()
			.find(|ch| ch.target == Target::Joint { joint: "arm".into(), property: Property::Rotation })
			.expect("arm rotation channel should exist");
		let document_format::animation::Source::Sampler(sampler_idx) = arm_channel.source else {
			panic!("arm rotation channel should use a sampler");
		};
		assert!(clip.timeline.samplers[sampler_idx].keys.contains(&12_000));

		// Single Undo restores original rotation; single Redo restores committed rotation.
		editor.handle_message(DocumentMessage::Undo).await;
		let undone_pose = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		assert!((undone_pose[0].joints["arm"].local.rotation - arm_before_rot).abs() < 1e-9);

		editor.handle_message(DocumentMessage::Redo).await;
		let redone_pose = editor
			.editor
			.sample_timeline(&SampleTimeline {
				instance_id: InstanceId(10),
				tick: Some(12_000),
				looping: false,
				parameters: BTreeMap::new(),
				clocks: BTreeMap::new(),
				rigs: BTreeMap::new(),
			})
			.unwrap();
		assert!((redone_pose[0].joints["arm"].local.rotation - committed_rot).abs() < 1e-9);
	}
}
