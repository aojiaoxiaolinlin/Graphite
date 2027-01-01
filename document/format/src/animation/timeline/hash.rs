//! Hash in place for the editor's revision and saved-state checks. Empty extensions
//! contribute no bytes, preserving the exact hashes of v1 metadata-only projects.

use super::*;

fn bits(value: f64) -> u64 {
	if value == 0. { 0 } else { value.to_bits() }
}

fn hash_rows(rows: &[Vec<Influence>], state: &mut impl Hasher) {
	rows.len().hash(state);
	for row in rows {
		row.len().hash(state);
		for influence in row {
			(influence.joint, bits(influence.weight)).hash(state);
		}
	}
}

impl Hash for Slot {
	fn hash<H: Hasher>(&self, state: &mut H) {
		(&self.id, &self.joint, &self.default_attachment, &self.attachments).hash(state);
		if !self.deformations.is_empty() {
			self.deformations.hash(state);
		}
	}
}

impl Hash for Deformation {
	fn hash<H: Hasher>(&self, state: &mut H) {
		(self.point_count, self.morphs.len()).hash(state);
		for morph in &self.morphs {
			(&morph.name, morph.offsets.len()).hash(state);
			for offset in &morph.offsets {
				(offset.point, offset.delta.map(bits)).hash(state);
			}
		}
		self.skin.is_some().hash(state);
		let Some(skin) = &self.skin else { return };
		skin.inverse_bind.len().hash(state);
		for matrix in &skin.inverse_bind {
			matrix.map(bits).hash(state);
		}
		hash_rows(&skin.weights, state);
		skin.bend.map(|b| (b.joints, b.from.map(bits), b.to.map(bits), b.smooth)).hash(state);
		skin.mesh.is_some().hash(state);
		if let Some(mesh) = &skin.mesh {
			(mesh.scale_range.map(bits), &mesh.triangles, mesh.vertices.len()).hash(state);
			for vertex in &mesh.vertices {
				vertex.map(bits).hash(state);
			}
			hash_rows(&mesh.weights, state);
			mesh.pose_ranges.len().hash(state);
			for range in &mesh.pose_ranges {
				(range.joint, range.rotation.map(bits)).hash(state);
			}
		}
	}
}

impl Hash for TwoBoneIk {
	fn hash<H: Hasher>(&self, state: &mut H) {
		(&self.root, &self.mid, &self.tip, self.clockwise, &self.target, bits(self.weight)).hash(state);
	}
}

impl Hash for Rig {
	fn hash<H: Hasher>(&self, state: &mut H) {
		if self.is_empty() {
			return;
		}
		self.parameters.len().hash(state);
		for (name, &parameter) in &self.parameters {
			(name, std::mem::discriminant(&parameter)).hash(state);
			match parameter {
				Parameter::Bool { default } => default.hash(state),
				Parameter::Scalar { default, range } => (bits(default), range.map(|r| r.map(bits))).hash(state),
			}
		}
		self.joints.len().hash(state);
		for Joint { id, parent, rest } in &self.joints {
			(id, parent, rest.translation.map(bits), bits(rest.rotation), rest.scale.map(bits)).hash(state);
		}
		if !self.sockets.is_empty() {
			self.sockets.len().hash(state);
			for (name, binding) in &self.sockets {
				name.hash(state);
				binding.as_ref().map(|s| (&s.slot, &s.attachment, s.path, s.contour, s.segment, bits(s.t))).hash(state);
			}
		}
		self.slots.hash(state);
		if self.has_advanced_bindings() {
			(&self.two_bone_ik, &self.skins, self.layers.len()).hash(state);
			for layer in &self.layers {
				(&layer.id, layer.clip_id, &layer.mask, bits(layer.weight)).hash(state);
			}
		}
	}
}

impl Hash for Overrides {
	fn hash<H: Hasher>(&self, state: &mut H) {
		if self.is_empty() {
			return;
		}
		self.parameters.len().hash(state);
		for (name, &value) in &self.parameters {
			(name, std::mem::discriminant(&value)).hash(state);
			match value {
				ParameterValue::Bool(v) => v.hash(state),
				ParameterValue::Scalar(v) => bits(v).hash(state),
			}
		}
		self.offsets.hash(state);
	}
}

impl Hash for Timeline {
	fn hash<H: Hasher>(&self, state: &mut H) {
		if *self == Self::default() {
			return;
		}
		self.samplers.len().hash(state);
		for Sampler {
			keys,
			values,
			interpolation,
			handles,
			time_channel,
		} in &self.samplers
		{
			(keys, interpolation, time_channel).hash(state);
			for &value in values {
				bits(value).hash(state);
			}
			for points in handles {
				points.map(|p| p.map(bits)).hash(state);
			}
		}
		self.channels.hash(state);
		self.exposures.hash(state);
		self.children.len().hash(state);
		for Child {
			instance,
			clip,
			joint,
			start,
			end,
			offset,
			rate,
			mode,
			time_channel,
		} in &self.children
		{
			(instance, clip, joint, start, end, offset, bits(*rate), mode, time_channel).hash(state);
		}
		self.markers.hash(state);
	}
}
