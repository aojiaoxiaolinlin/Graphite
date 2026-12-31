//! Onion-skin contour cache keys and viewport partial-invalidation markers.
//!
//! This Phase 0 contract locks the cache identity and dirty-scope types consumed by
//! `feature/viewport-perf` without changing the current overlay draw path or `wgpu-sync`.
//!
//! Key invariant:
//! - Document-space onion-skin contours depend only on [`OnionGeometryKey`] (document revision,
//!   backing layer versions, instance path, sampled tick, pose fingerprint, and edit target).
//! - Canvas pan, zoom, tilt, flip, or viewport resize only change [`ViewportTransformKey`],
//!   resulting in [`OnionCacheSync::ReprojectOnly`] so cached document-space contours can be
//!   re-projected through the live `DocumentView` without re-sampling the timeline or vector paths.

use crate::messages::portfolio::document::utility_types::misc::PTZ;
use crate::messages::prelude::DocumentId;
use document_format::animation::{DefinitionId, InstanceId};
use glam::DVec2;
use graph_craft::document::NodeId;
use std::collections::BTreeSet;

/// Canonicalize an `f64` into deterministic `u64` bits (`-0.0` -> `+0.0`, NaN -> canonical qNaN)
/// so cache keys implement `Eq` and `Hash` reliably.
#[inline]
pub fn canonical_f64_bits(value: f64) -> u64 {
	if value.is_nan() {
		f64::NAN.to_bits()
	} else if value == 0.0 {
		0.0_f64.to_bits()
	} else {
		value.to_bits()
	}
}

/// Canonicalize an `f32` into deterministic `u32` bits (`-0.0` -> `+0.0`, NaN -> canonical qNaN).
#[inline]
pub fn canonical_f32_bits(value: f32) -> u32 {
	if value.is_nan() {
		f32::NAN.to_bits()
	} else if value == 0.0 {
		0.0_f32.to_bits()
	} else {
		value.to_bits()
	}
}

/// Hashable snapshot of the viewport camera transform (`PTZ` + viewport logical size).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewportTransformKey {
	pub pan_bits: [u64; 2],
	pub tilt_bits: u64,
	pub zoom_bits: u64,
	pub flip: bool,
	pub viewport_size_bits: [u64; 2],
}

impl ViewportTransformKey {
	pub fn from_ptz(ptz: &PTZ, viewport_size: DVec2) -> Self {
		Self {
			pan_bits: [canonical_f64_bits(ptz.pan.x), canonical_f64_bits(ptz.pan.y)],
			tilt_bits: canonical_f64_bits(ptz.tilt()),
			zoom_bits: canonical_f64_bits(ptz.zoom()),
			flip: ptz.flip,
			viewport_size_bits: [canonical_f64_bits(viewport_size.x), canonical_f64_bits(viewport_size.y)],
		}
	}
}

/// Document-space identity of a sampled onion-skin contour.
///
/// Any change to this key invalidates the cached document-space `BezPath` and requires re-sampling.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnionGeometryKey {
	pub document_id: DocumentId,
	/// Monotonic document/animation revision counter or hash.
	pub document_revision: u64,
	/// Combined version hash of backing attachment layers contributing to this contour.
	pub layer_versions_hash: u64,
	/// Root-to-target instance path for the sampled placement.
	pub instance_path: Vec<InstanceId>,
	/// Exact document tick sampled for this neighboring frame.
	pub sample_tick: u64,
	/// Deterministic fingerprint of the evaluated pose (rig parameters, IK, overrides).
	pub pose_fingerprint: u64,
	/// Active symbol definition being edited, if any.
	pub editing_definition: Option<DefinitionId>,
}

/// Full cache key for an onion-skin contour, pairing document-space geometry with display tint
/// and live viewport transform parameters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnionContourCacheKey {
	pub geometry: OnionGeometryKey,
	pub frame_offset: i16,
	pub opacity_bits: u32,
	pub view_transform: ViewportTransformKey,
}

/// Result of comparing a cached [`OnionContourCacheKey`] against the current frame's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnionCacheSync {
	/// Geometry, tint, and viewport transform are all identical; reuse directly.
	Hit,
	/// Document-space geometry is unchanged, but viewport transform (zoom/pan/tilt/flip/size)
	/// or onion-skin tint changed; reuse cached document-space contour and re-project only.
	ReprojectOnly,
	/// Document revision, layer versions, sample tick, pose, instance path, or edit target
	/// changed; cached contour is stale and must be re-sampled.
	Invalidate,
}

impl OnionContourCacheKey {
	pub fn new(geometry: OnionGeometryKey, frame_offset: i16, opacity: f32, view_transform: ViewportTransformKey) -> Self {
		Self {
			geometry,
			frame_offset,
			opacity_bits: canonical_f32_bits(opacity),
			view_transform,
		}
	}

	/// Evaluate whether a cached entry keyed by `self` can be reused for `current`.
	pub fn evaluate_sync(&self, current: &Self) -> OnionCacheSync {
		if self == current {
			OnionCacheSync::Hit
		} else if self.geometry == current.geometry {
			OnionCacheSync::ReprojectOnly
		} else {
			OnionCacheSync::Invalidate
		}
	}
}

/// Fine-grained dirty flags describing which viewport subsystems need work on the next frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewportInvalidationScope {
	/// Document artwork needs graph evaluation/redraw (scoped to `dirty_layers` unless `full_document`).
	pub artwork: bool,
	/// Viewport vector/selection overlays need redraw.
	pub overlays: bool,
	/// Cached document-space onion-skin contours are invalidated and must be re-sampled.
	pub onion_skin: bool,
	/// Viewport rig/IK gizmos need re-sampling or redraw.
	pub rig_gizmos: bool,
	/// Only the camera transform (pan/zoom/tilt/flip/size) changed; re-project cached geometry.
	pub view_transform: bool,
	/// Conservative fallback: all layers and caches in the active document are dirty.
	pub full_document: bool,
}

impl ViewportInvalidationScope {
	pub const fn is_empty(&self) -> bool {
		!self.artwork && !self.overlays && !self.onion_skin && !self.rig_gizmos && !self.view_transform && !self.full_document
	}

	pub fn merge(&mut self, other: Self) {
		self.artwork |= other.artwork;
		self.overlays |= other.overlays;
		self.onion_skin |= other.onion_skin;
		self.rig_gizmos |= other.rig_gizmos;
		self.view_transform |= other.view_transform;
		self.full_document |= other.full_document;
	}
}

/// Viewport partial-invalidation marker accumulated between frames.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ViewportInvalidation {
	/// Specific layers touched since the last rendered frame. Empty when `scope.full_document` is set.
	pub dirty_layers: BTreeSet<NodeId>,
	/// Optional document-space bounding box `[min, max]` covering the localized edit (e.g. pen stroke).
	pub dirty_bounds_document: Option<[DVec2; 2]>,
	pub scope: ViewportInvalidationScope,
}

impl ViewportInvalidation {
	pub fn none() -> Self {
		Self::default()
	}

	pub fn full_document() -> Self {
		Self {
			dirty_layers: BTreeSet::new(),
			dirty_bounds_document: None,
			scope: ViewportInvalidationScope {
				artwork: true,
				overlays: true,
				onion_skin: true,
				rig_gizmos: true,
				view_transform: true,
				full_document: true,
			},
		}
	}

	/// Localized pen/freehand stroke preview invalidation: marks only the active layer and its
	/// document-space dirty bounds without invalidating neighboring onion-skin frame caches.
	pub fn for_stroke_preview(layer: NodeId, bounds_document: [DVec2; 2]) -> Self {
		let mut dirty_layers = BTreeSet::new();
		dirty_layers.insert(layer);
		Self {
			dirty_layers,
			dirty_bounds_document: normalize_bounds(bounds_document),
			scope: ViewportInvalidationScope {
				artwork: true,
				overlays: true,
				onion_skin: false,
				rig_gizmos: false,
				view_transform: false,
				full_document: false,
			},
		}
	}

	/// Playhead scrub or frame step: current artwork, onion-skin neighbor window, and rig gizmos move.
	pub fn for_playhead_change() -> Self {
		Self {
			dirty_layers: BTreeSet::new(),
			dirty_bounds_document: None,
			scope: ViewportInvalidationScope {
				artwork: true,
				overlays: true,
				onion_skin: true,
				rig_gizmos: true,
				view_transform: false,
				full_document: false,
			},
		}
	}

	/// Camera pan, zoom, tilt, flip, or viewport resize: re-project existing overlays/contours only.
	pub fn for_view_transform() -> Self {
		Self {
			dirty_layers: BTreeSet::new(),
			dirty_bounds_document: None,
			scope: ViewportInvalidationScope {
				artwork: false,
				overlays: true,
				onion_skin: false,
				rig_gizmos: false,
				view_transform: true,
				full_document: false,
			},
		}
	}

	/// Committed edit to a specific layer (may be referenced by an onion-skin slot attachment).
	pub fn for_layer_edit(layer: NodeId) -> Self {
		let mut dirty_layers = BTreeSet::new();
		dirty_layers.insert(layer);
		Self {
			dirty_layers,
			dirty_bounds_document: None,
			scope: ViewportInvalidationScope {
				artwork: true,
				overlays: true,
				onion_skin: true,
				rig_gizmos: false,
				view_transform: false,
				full_document: false,
			},
		}
	}

	pub fn is_empty(&self) -> bool {
		self.dirty_layers.is_empty() && self.dirty_bounds_document.is_none() && self.scope.is_empty()
	}

	/// Combine another invalidation marker into `self` (union of layers, expanded AABB, OR'd scope).
	pub fn merge(&mut self, other: Self) {
		self.scope.merge(other.scope);
		if self.scope.full_document {
			self.dirty_layers.clear();
			self.dirty_bounds_document = None;
			return;
		}
		self.dirty_layers.extend(other.dirty_layers);
		self.dirty_bounds_document = match (self.dirty_bounds_document, other.dirty_bounds_document) {
			(Some([a_min, a_max]), Some([b_min, b_max])) => Some([a_min.min(b_min), a_max.max(b_max)]),
			(Some(bounds), None) | (None, Some(bounds)) => Some(bounds),
			(None, None) => None,
		};
	}

	/// Whether this invalidation requires re-sampling onion-skin contours backed by `layer_ids`.
	pub fn invalidates_onion_geometry(&self, layer_ids: &[NodeId]) -> bool {
		if self.scope.full_document {
			return true;
		}
		if !self.scope.onion_skin {
			return false;
		}
		self.dirty_layers.is_empty() || layer_ids.iter().any(|id| self.dirty_layers.contains(id))
	}

	/// Whether cached document-space contours only need view reprojection.
	pub fn requires_view_reprojection(&self) -> bool {
		self.scope.view_transform && !self.scope.onion_skin && !self.scope.full_document
	}
}

fn normalize_bounds([a, b]: [DVec2; 2]) -> Option<[DVec2; 2]> {
	if !a.is_finite() || !b.is_finite() {
		return None;
	}
	Some([a.min(b), a.max(b)])
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::collections::HashMap;

	fn sample_key(ptz: &PTZ, sample_tick: u64, doc_rev: u64, layer_hash: u64, pose_fp: u64) -> OnionContourCacheKey {
		OnionContourCacheKey::new(
			OnionGeometryKey {
				document_id: DocumentId(1),
				document_revision: doc_rev,
				layer_versions_hash: layer_hash,
				instance_path: vec![InstanceId(10)],
				sample_tick,
				pose_fingerprint: pose_fp,
				editing_definition: None,
			},
			-1,
			0.35,
			ViewportTransformKey::from_ptz(ptz, DVec2::new(1280.0, 720.0)),
		)
	}

	#[test]
	fn onion_cache_key_hits_and_canonicalizes_negative_zero() {
		let mut ptz_a = PTZ::default();
		ptz_a.pan = DVec2::new(-0.0, 0.0);
		let ptz_b = PTZ::default();

		let key_a = sample_key(&ptz_a, 1_000, 5, 0xABCD, 0x1234);
		let key_b = sample_key(&ptz_b, 1_000, 5, 0xABCD, 0x1234);
		assert_eq!(key_a, key_b);
		assert_eq!(key_a.evaluate_sync(&key_b), OnionCacheSync::Hit);

		let mut cache = HashMap::new();
		cache.insert(key_a, "cached-contour");
		assert_eq!(cache.get(&key_b), Some(&"cached-contour"));
	}

	#[test]
	fn onion_cache_key_invalidates_on_frame_switch_and_edits() {
		let ptz = PTZ::default();
		let base = sample_key(&ptz, 1_000, 5, 0xABCD, 0x1234);

		// Frame switch changes sample_tick -> Invalidate.
		let next_frame = sample_key(&ptz, 2_000, 5, 0xABCD, 0x1234);
		assert_eq!(base.evaluate_sync(&next_frame), OnionCacheSync::Invalidate);

		// Document edit bumps document_revision -> Invalidate.
		let edited_doc = sample_key(&ptz, 1_000, 6, 0xABCD, 0x1234);
		assert_eq!(base.evaluate_sync(&edited_doc), OnionCacheSync::Invalidate);

		// Layer geometry edit changes layer_versions_hash -> Invalidate.
		let edited_layer = sample_key(&ptz, 1_000, 5, 0xABCE, 0x1234);
		assert_eq!(base.evaluate_sync(&edited_layer), OnionCacheSync::Invalidate);

		// Rig/pose change updates pose_fingerprint -> Invalidate.
		let edited_pose = sample_key(&ptz, 1_000, 5, 0xABCD, 0x5678);
		assert_eq!(base.evaluate_sync(&edited_pose), OnionCacheSync::Invalidate);
	}

	#[test]
	fn onion_cache_key_reprojects_only_on_zoom_pan_tilt_and_flip() {
		let base_ptz = PTZ::default();
		let base = sample_key(&base_ptz, 1_000, 5, 0xABCD, 0x1234);

		// Zoom change -> ReprojectOnly.
		let mut zoomed_ptz = base_ptz;
		zoomed_ptz.set_zoom(2.5);
		assert_eq!(base.evaluate_sync(&sample_key(&zoomed_ptz, 1_000, 5, 0xABCD, 0x1234)), OnionCacheSync::ReprojectOnly);

		// Pan change -> ReprojectOnly.
		let mut panned_ptz = base_ptz;
		panned_ptz.pan = DVec2::new(150.0, -40.0);
		assert_eq!(base.evaluate_sync(&sample_key(&panned_ptz, 1_000, 5, 0xABCD, 0x1234)), OnionCacheSync::ReprojectOnly);

		// Tilt change -> ReprojectOnly.
		let mut tilted_ptz = base_ptz;
		tilted_ptz.set_tilt(0.35);
		assert_eq!(base.evaluate_sync(&sample_key(&tilted_ptz, 1_000, 5, 0xABCD, 0x1234)), OnionCacheSync::ReprojectOnly);

		// Flip toggle -> ReprojectOnly.
		let mut flipped_ptz = base_ptz;
		flipped_ptz.flip = true;
		assert_eq!(base.evaluate_sync(&sample_key(&flipped_ptz, 1_000, 5, 0xABCD, 0x1234)), OnionCacheSync::ReprojectOnly);
	}

	#[test]
	fn viewport_invalidation_tracks_localized_edits_and_view_reprojection() {
		let stroke_layer = NodeId(42);
		let other_layer = NodeId(99);

		let mut inv = ViewportInvalidation::for_stroke_preview(stroke_layer, [DVec2::new(10.0, 20.0), DVec2::new(50.0, 60.0)]);
		assert!(!inv.is_empty());
		assert!(!inv.invalidates_onion_geometry(&[stroke_layer]));
		assert!(!inv.requires_view_reprojection());

		// Merging a second stroke sample expands the dirty AABB without flipping full_document.
		inv.merge(ViewportInvalidation::for_stroke_preview(stroke_layer, [DVec2::new(40.0, 5.0), DVec2::new(80.0, 30.0)]));
		assert_eq!(inv.dirty_bounds_document, Some([DVec2::new(10.0, 5.0), DVec2::new(80.0, 60.0)]));
		assert!(!inv.scope.full_document);

		// View transform alone requests reprojection without invalidating onion-skin geometry.
		let view_only = ViewportInvalidation::for_view_transform();
		assert!(view_only.requires_view_reprojection());
		assert!(!view_only.invalidates_onion_geometry(&[stroke_layer, other_layer]));

		// Layer edit invalidates only onion contours that depend on that layer.
		let layer_edit = ViewportInvalidation::for_layer_edit(stroke_layer);
		assert!(layer_edit.invalidates_onion_geometry(&[stroke_layer]));
		assert!(!layer_edit.invalidates_onion_geometry(&[other_layer]));

		// Playhead change invalidates onion-skin neighbor window for any layer.
		let playhead = ViewportInvalidation::for_playhead_change();
		assert!(playhead.invalidates_onion_geometry(&[other_layer]));
	}
}
