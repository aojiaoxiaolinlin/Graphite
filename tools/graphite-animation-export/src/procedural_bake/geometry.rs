//! Canonicalize evaluated procedural vector geometry (e.g. RepeatArray wraps, Boolean guards)
//! into deterministic, shareable G2DA v1 geometry with stable point ordering and reusable IDs.

use animation_asset::{Attachment, FillRule, Segment, Winding};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedGeometryRecord {
	/// Deterministic content-addressed ID (`geom/<16-hex>`) reusable across instances and slots.
	pub geometry_id: String,
	/// First source layer ID that produced this geometry, when known.
	pub source_layer: Option<u64>,
	/// Point count after deterministic compaction.
	pub point_count: usize,
	/// Path count in back-to-front drawing order.
	pub path_count: usize,
	/// Total contour count across all paths.
	pub contour_count: usize,
	/// Number of attachments / slots referencing this shared geometry.
	pub reuse_count: usize,
	/// Labels of all consumers referencing this geometry.
	pub consumers: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BakeGeometrySummary {
	pub unique_geometries: usize,
	pub total_consumers: usize,
	pub deduplicated_count: usize,
	pub records: Vec<SharedGeometryRecord>,
}

/// Registry of baked shared geometries, avoiding redundant copies across consumers while
/// preserving original `.graphite` procedural node graphs for continued editing.
#[derive(Debug, Default)]
pub struct SharedGeometryPool {
	records: BTreeMap<String, SharedGeometryRecord>,
}

impl SharedGeometryPool {
	pub fn new() -> Self {
		Self::default()
	}

	/// Canonicalize `attachment` in place (stable point order, compacted pool, normalized zero)
	/// and register it in the shared pool, returning its reusable record.
	pub fn register(&mut self, source_layer: Option<u64>, consumer: impl Into<String>, attachment: &mut Attachment) -> SharedGeometryRecord {
		canonicalize_attachment(attachment);
		let geometry_id = geometry_fingerprint(attachment);
		let consumer = consumer.into();
		let contour_count: usize = attachment.paths.iter().map(|p| p.contours.len()).sum();
		let entry = self.records.entry(geometry_id.clone()).or_insert_with(|| SharedGeometryRecord {
			geometry_id,
			source_layer,
			point_count: attachment.points.len(),
			path_count: attachment.paths.len(),
			contour_count,
			reuse_count: 0,
			consumers: Vec::new(),
		});
		entry.reuse_count += 1;
		entry.consumers.push(consumer);
		entry.clone()
	}

	pub fn get(&self, geometry_id: &str) -> Option<&SharedGeometryRecord> {
		self.records.get(geometry_id)
	}

	pub fn summary(&self) -> BakeGeometrySummary {
		let records: Vec<_> = self.records.values().cloned().collect();
		let unique_geometries = records.len();
		let total_consumers: usize = records.iter().map(|r| r.reuse_count).sum();
		let deduplicated_count = total_consumers.saturating_sub(unique_geometries);
		BakeGeometrySummary {
			unique_geometries,
			total_consumers,
			deduplicated_count,
			records,
		}
	}
}

fn normalize_zero(v: f64) -> f64 {
	if v == 0.0 { 0.0 } else { v }
}

/// Compact and reorder `attachment.points` in deterministic path/contour/segment traversal order.
/// Unreferenced points are removed; morph/skin point indices are remapped consistently.
/// Winding, curve types, drawing order, and styles are preserved identically.
pub fn canonicalize_attachment(attachment: &mut Attachment) {
	if attachment.points.is_empty() {
		return;
	}
	// If there are no paths (e.g. point-only attachment), only normalize -0.0.
	if attachment.paths.is_empty() {
		for point in &mut attachment.points {
			point[0] = normalize_zero(point[0]);
			point[1] = normalize_zero(point[1]);
		}
		return;
	}

	let old_points = &attachment.points;
	let mut remap: HashMap<u32, u32> = HashMap::with_capacity(old_points.len());
	let mut new_points: Vec<[f64; 2]> = Vec::with_capacity(old_points.len());

	let mut intern = |old_idx: u32| -> u32 {
		if let Some(&mapped) = remap.get(&old_idx) {
			return mapped;
		}
		let mapped = new_points.len() as u32;
		let raw = old_points.get(old_idx as usize).copied().unwrap_or([0.0, 0.0]);
		new_points.push([normalize_zero(raw[0]), normalize_zero(raw[1])]);
		remap.insert(old_idx, mapped);
		mapped
	};

	for path in &mut attachment.paths {
		for contour in &mut path.contours {
			contour.start = intern(contour.start);
			for segment in &mut contour.segments {
				match segment {
					Segment::Line { to } => {
						*to = intern(*to);
					}
					Segment::Quadratic { control, to } => {
						*control = intern(*control);
						*to = intern(*to);
					}
					Segment::Cubic { control1, control2, to } => {
						*control1 = intern(*control1);
						*control2 = intern(*control2);
						*to = intern(*to);
					}
				}
			}
		}
	}

	// Remap morph target offsets to the compacted indices.
	for morph in &mut attachment.morphs {
		morph.offsets.retain_mut(|offset| {
			let Some(&mapped) = remap.get(&(offset.point as u32)) else {
				return false;
			};
			offset.point = mapped as usize;
			offset.delta[0] = normalize_zero(offset.delta[0]);
			offset.delta[1] = normalize_zero(offset.delta[1]);
			true
		});
		morph.offsets.sort_by_key(|offset| offset.point);
	}

	// Remap skin weights row order if skinning is present.
	if let Some(skin) = &mut attachment.skin {
		let mut new_weights: Vec<Vec<animation_asset::Influence>> = (0..new_points.len()).map(|_| Vec::new()).collect();
		for (&old_idx, &new_idx) in &remap {
			if let Some(row) = skin.weights.get(old_idx as usize) {
				new_weights[new_idx as usize] = row
					.iter()
					.map(|inf| animation_asset::Influence {
						joint: inf.joint,
						weight: normalize_zero(inf.weight),
					})
					.collect();
			}
		}
		skin.weights = new_weights;
	}

	attachment.points = new_points;
}

struct Hasher(u64);

impl Hasher {
	fn new() -> Self {
		Self(FNV_OFFSET_BASIS)
	}

	fn write_bytes(&mut self, bytes: &[u8]) {
		for &b in bytes {
			self.0 ^= u64::from(b);
			self.0 = self.0.wrapping_mul(FNV_PRIME);
		}
	}

	fn write_u32(&mut self, v: u32) {
		self.write_bytes(&v.to_le_bytes());
	}

	fn write_f64(&mut self, v: f64) {
		// Quantize to 1e-6 design units for fingerprint stability across tiny f64 rounding noise
		// while remaining far finer than sub-pixel tolerances.
		let quantized = (normalize_zero(v) * 1_000_000.0).round() as i64;
		self.write_bytes(&quantized.to_le_bytes());
	}
}

/// Deterministic content-addressed ID (`geom/<16-hex>`) for canonicalized geometry + style.
pub fn geometry_fingerprint(attachment: &Attachment) -> String {
	let mut h = Hasher::new();
	h.write_u32(attachment.points.len() as u32);
	for &[x, y] in &attachment.points {
		h.write_f64(x);
		h.write_f64(y);
	}
	h.write_u32(attachment.paths.len() as u32);
	for path in &attachment.paths {
		h.write_bytes(&[match path.fill_rule {
			FillRule::NonZero => 0,
			FillRule::EvenOdd => 1,
		}]);
		match path.fill {
			Some(rgba) => {
				h.write_bytes(&[1]);
				h.write_bytes(&rgba);
			}
			None => h.write_bytes(&[0]),
		}
		match &path.stroke {
			Some(stroke) => {
				h.write_bytes(&[1]);
				h.write_bytes(&stroke.color);
				h.write_f64(stroke.width);
			}
			None => h.write_bytes(&[0]),
		}
		h.write_u32(path.contours.len() as u32);
		for contour in &path.contours {
			h.write_u32(contour.start);
			h.write_bytes(&[
				u8::from(contour.closed),
				match contour.winding {
					Winding::Clockwise => 0,
					Winding::Counterclockwise => 1,
				},
			]);
			h.write_u32(contour.segments.len() as u32);
			for &seg in &contour.segments {
				match seg {
					Segment::Line { to } => {
						h.write_bytes(&[1]);
						h.write_u32(to);
					}
					Segment::Quadratic { control, to } => {
						h.write_bytes(&[2]);
						h.write_u32(control);
						h.write_u32(to);
					}
					Segment::Cubic { control1, control2, to } => {
						h.write_bytes(&[3]);
						h.write_u32(control1);
						h.write_u32(control2);
						h.write_u32(to);
					}
				}
			}
		}
	}
	format!("geom/{:016x}", h.0)
}
