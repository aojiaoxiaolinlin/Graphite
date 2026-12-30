//! Hash in place for the editor's revision and saved-state checks. Empty extensions
//! contribute no bytes, preserving the exact hashes of v1 metadata-only projects.

use super::*;

fn bits(value: f64) -> u64 {
	if value == 0. { 0 } else { value.to_bits() }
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
		self.slots.hash(state);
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
