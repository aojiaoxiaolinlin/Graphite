use super::*;
use TimelineError as Error;

fn unique<'a>(seen: &mut BTreeSet<&'a str>, kind: &'static str, id: &'a str) -> Result<(), Error> {
	if id.trim().is_empty() || !seen.insert(id) {
		return Err(Error::Duplicate { kind, id: id.into() });
	}
	Ok(())
}

impl Slot {
	fn validate_attachment(&self, name: Option<&str>) -> Result<(), Error> {
		if let Some(name) = name
			&& !self.attachments.contains_key(name)
		{
			return Err(Error::reference("attachment", name));
		}
		Ok(())
	}
}

impl Rig {
	/// Iterative parent-first order, also used by the editor when solving world transforms.
	pub fn joint_order(&self, definition: DefinitionId) -> Result<Vec<&Joint>, Error> {
		let mut names = BTreeSet::new();
		let mut descendants = BTreeMap::<&str, Vec<&Joint>>::new();
		let mut order = Vec::new();
		for joint in &self.joints {
			unique(&mut names, "joint", &joint.id)?;
			if let Some(parent) = &joint.parent {
				descendants.entry(parent).or_default().push(joint);
			} else {
				order.push(joint);
			}
		}
		for &parent in descendants.keys() {
			if !names.contains(parent) {
				return Err(Error::reference("parent joint", parent));
			}
		}
		let mut next = 0;
		while next < order.len() {
			if let Some(children) = descendants.remove(order[next].id.as_str()) {
				order.extend(children);
			}
			next += 1;
		}
		if order.len() != self.joints.len() {
			return Err(Error::JointCycle(definition));
		}
		Ok(order)
	}

	fn check_joint(&self, joint: Option<&str>) -> Result<(), Error> {
		if let Some(id) = joint
			&& !self.joints.iter().any(|j| j.id == id)
		{
			return Err(Error::reference("joint", id));
		}
		Ok(())
	}

	fn scalar(&self, name: &str) -> Result<(), Error> {
		if !matches!(self.parameters.get(name), Some(Parameter::Scalar { .. })) {
			return Err(Error::reference("scalar parameter", name));
		}
		Ok(())
	}

	pub fn validate_parameters(&self, values: &BTreeMap<String, ParameterValue>) -> Result<(), Error> {
		for (name, &value) in values {
			let parameter = self.parameters.get(name).ok_or_else(|| Error::reference("parameter", name))?;
			if !parameter.accepts(value) {
				return Err(Error::Parameter(name.clone()));
			}
		}
		Ok(())
	}

	fn validate(&self, definition: DefinitionId) -> Result<(), Error> {
		for (name, param) in &self.parameters {
			if name.trim().is_empty() || !param.accepts(param.default_value()) {
				return Err(Error::Parameter(name.clone()));
			}
		}
		for joint in self.joint_order(definition)? {
			let rest = joint.rest;
			if !rest.rotation.is_finite() || !rest.translation.into_iter().chain(rest.scale).all(f64::is_finite) {
				return Err(Error::Transform(joint.id.clone()));
			}
		}
		let mut names = BTreeSet::new();
		for slot in &self.slots {
			unique(&mut names, "slot", &slot.id)?;
			self.check_joint(slot.joint.as_deref())?;
			slot.validate_attachment(slot.default_attachment.as_deref())?;
			for (id, layer) in &slot.attachments {
				if id.trim().is_empty() || matches!(layer, Some(0 | u64::MAX)) {
					return Err(Error::reference("attachment", id));
				}
			}
			for (id, deformation) in &slot.deformations {
				slot.validate_attachment(Some(id))?;
				deformation.validate(id, self.joints.len())?;
			}
		}
		for (name, binding) in &self.sockets {
			let joint = self.joints.iter().find(|j| j.id == *name).ok_or_else(|| Error::reference("socket", name))?;
			if self.joints.iter().any(|j| j.parent.as_ref() == Some(name)) || self.slots.iter().any(|s| s.joint.as_ref() == Some(name)) || self.two_bone_ik.iter().any(|ik| ik.tip == *name) {
				return Err(Error::reference("terminal socket", name));
			}
			if let Some(surface) = binding {
				let slot = self.slots.iter().find(|slot| slot.id == surface.slot).ok_or_else(|| Error::reference("surface slot", &surface.slot))?;
				if !matches!(slot.attachments.get(&surface.attachment), Some(Some(_))) || !(0.0..=1.).contains(&surface.t) || joint.parent != slot.joint {
					return Err(Error::reference("surface socket", name));
				}
			} else if joint.parent.is_none() {
				return Err(Error::reference("socket parent", name));
			}
		}
		let mut tips = BTreeSet::new();
		for ik in &self.two_bone_ik {
			unique(&mut tips, "IK tip", &ik.tip)?;
			if !(0.0..=1.).contains(&ik.weight) {
				return Err(Error::IkWeight(ik.tip.clone()));
			}
			for (parent, child) in [(&ik.root, &ik.mid), (&ik.mid, &ik.tip)] {
				if !self.joints.iter().any(|j| j.id == *child && j.parent.as_ref() == Some(parent) && j.rest.translation != [0.; 2]) {
					return Err(Error::reference("IK bone", child));
				}
			}
			self.scalar(&ik.target.x)?;
			self.scalar(&ik.target.y)?;
			if ik.target.x == ik.target.y {
				return Err(Error::Duplicate {
					kind: "IK target axis",
					id: ik.target.x.clone(),
				});
			}
		}
		for (name, mappings) in &self.skins {
			if name.trim().is_empty() || mappings.is_empty() {
				return Err(Error::reference("skin", name));
			}
			for (slot, attachment) in mappings {
				let slot = self.slots.iter().find(|s| s.id == *slot).ok_or_else(|| Error::reference("skin slot", slot))?;
				slot.validate_attachment(Some(attachment))?;
			}
		}
		Ok(())
	}

	fn validate_layers(&self, definition: DefinitionId, clips: &BTreeMap<ClipId, Clip>) -> Result<(), Error> {
		let mut layers = BTreeSet::new();
		for layer in &self.layers {
			unique(&mut layers, "motion layer", &layer.id)?;
			if clips.get(&layer.clip_id).is_none_or(|clip| clip.definition_id != definition) {
				return Err(Error::reference("motion layer clip", layer.clip_id.0));
			}
			if !(0.0..=1.).contains(&layer.weight) {
				return Err(Error::LayerWeight(layer.id.clone()));
			}
			if layer.mask.is_empty() {
				return Err(Error::reference("joint mask", &layer.id));
			}
			let mut mask = BTreeSet::new();
			for joint in &layer.mask {
				unique(&mut mask, "masked joint", joint)?;
				self.check_joint(Some(joint))?;
			}
		}
		Ok(())
	}
}

impl Sampler {
	fn valid(&self, duration: Tick) -> bool {
		let count = if self.interpolation == Interpolation::CubicBezier { self.keys.len().saturating_sub(1) } else { 0 };
		self.keys.last().is_some_and(|&key| key <= duration)
			&& self.keys.len() == self.values.len()
			&& self.keys.windows(2).all(|pair| pair[0] < pair[1])
			&& self.values.iter().all(|v| v.is_finite())
			&& self.handles.len() == count
			&& self.handles.iter().flatten().all(|[x, y]| (0.0..=1.).contains(x) && y.is_finite())
			&& self.time_channel.as_ref().is_none_or(|id| !id.trim().is_empty())
	}
}

impl Clip {
	fn validate_exposures(&self, id: ClipId, rig: &Rig) -> Result<(), Error> {
		let mut spans: Vec<_> = self.timeline.exposures.iter().collect();
		spans.sort_unstable_by_key(|span| (&span.slot, span.start));
		let mut previous: Option<&Exposure> = None;
		for span in spans {
			let slot = rig.slots.iter().find(|slot| slot.id == span.slot).ok_or_else(|| Error::reference("slot", &span.slot))?;
			slot.validate_attachment(span.attachment.as_deref())?;
			if span.start >= span.end || span.end > self.duration.get() || previous.is_some_and(|p| p.slot == span.slot && p.end > span.start) {
				return Err(Error::Exposure {
					clip: id,
					slot: span.slot.clone(),
					start: span.start,
					end: span.end,
				});
			}
			previous = Some(span);
		}
		Ok(())
	}

	fn validate_channels(&self, id: ClipId, rig: &Rig, children: &BTreeMap<InstanceId, &Rig>) -> Result<(), Error> {
		for (index, sampler) in self.timeline.samplers.iter().enumerate() {
			if !sampler.valid(self.duration.get()) {
				return Err(Error::Sampler(id, index));
			}
		}
		let mut writes = BTreeSet::new();
		for channel in &self.timeline.channels {
			if !writes.insert(&channel.target) {
				return Err(Error::Duplicate {
					kind: "channel target",
					id: format!("{:?}", channel.target),
				});
			}
			match &channel.source {
				Source::Sampler(i) if *i >= self.timeline.samplers.len() => return Err(Error::reference("sampler", i)),
				Source::Sampler(_) => (),
				Source::Parameter(name) => rig.scalar(name)?,
			}
			if let Some(name) = &channel.scale_by {
				rig.scalar(name)?;
			}
			let child = |id: &InstanceId| children.get(id).ok_or_else(|| Error::reference("mapped child", id.0));
			match &channel.target {
				Target::Joint { joint, .. } => rig.check_joint(Some(joint))?,
				Target::Instance { instance, .. } => {
					child(instance)?;
				}
				Target::Parameter { instance, name } => child(instance)?.scalar(name)?,
				Target::Morph { slot, name } => {
					let drawing = rig.slots.iter().find(|s| s.id == *slot).ok_or_else(|| Error::reference("slot", slot))?;
					if !drawing.deformations.values().any(|d| d.morphs.iter().any(|m| m.name == *name)) {
						return Err(Error::reference("morph", name));
					}
				}
			}
		}
		Ok(())
	}
}

impl Animation {
	pub(in crate::animation) fn validate_timelines(&self) -> Result<(), Error> {
		for (&id, definition) in &self.definitions {
			definition.rig.validate(id)?;
			definition.rig.validate_layers(id, &self.clips)?;
		}
		for (&id, clip) in &self.clips {
			let rig = &self.definitions[&clip.definition_id].rig;
			let mut children = BTreeMap::new();
			for child in &clip.timeline.children {
				let instance = self
					.instances
					.get(&child.instance)
					.filter(|i| i.parent_definition_id == Some(clip.definition_id))
					.ok_or_else(|| Error::reference("nested instance", child.instance.0))?;
				if self.clips.get(&child.clip).is_none_or(|c| c.definition_id != instance.definition_id) {
					return Err(Error::reference("child clip", child.clip.0));
				}
				rig.check_joint(child.joint.as_deref())?;
				let end = child.end.unwrap_or(clip.duration.get());
				if child.start >= end
					|| end > clip.duration.get()
					|| !(f64::from(end - child.start) * child.rate).is_finite()
					|| child.time_channel.as_ref().is_some_and(|id| id.trim().is_empty() || child.mode == Mode::Fixed)
					|| children.insert(child.instance, &self.definitions[&instance.definition_id].rig).is_some()
				{
					return Err(Error::Mapping(id, child.instance));
				}
			}
			clip.validate_channels(id, rig, &children)?;
			clip.validate_exposures(id, rig)?;
			for marker in &clip.timeline.markers {
				if marker.name.trim().is_empty() || marker.time > clip.duration.get() {
					return Err(Error::Marker(id, marker.name.clone()));
				}
			}
		}
		for (&id, instance) in &self.instances {
			self.definitions[&instance.definition_id].rig.validate_parameters(&instance.overrides.parameters)?;
			let mut paths = BTreeSet::new();
			for binding in &instance.overrides.offsets {
				if binding.path.is_empty() || instance.parent_definition_id.is_some() || !paths.insert(&binding.path) {
					return Err(Error::reference("root offset path", id.0));
				}
				let mut clip = instance.clip_id.ok_or_else(|| Error::reference("root clip", id.0))?;
				for &step in &binding.path {
					let mapping = self.clips[&clip]
						.timeline
						.children
						.iter()
						.find(|c| c.instance == step)
						.ok_or_else(|| Error::reference("offset path", step.0))?;
					clip = mapping.clip;
				}
			}
		}
		Ok(())
	}
}
