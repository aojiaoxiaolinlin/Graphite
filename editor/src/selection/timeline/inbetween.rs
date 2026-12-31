//! Build a proposed edit in definition space. Only submitting its edit_timeline payload commits it.
use super::{EditTimeline, Editor, Error, IdempotencyCache, Operation, Pose, SelectionError, SlotPose, skin};
use crate::messages::animation::request::AnimationRequest;
use crate::selection::idempotency::Cached;
use document_format::animation::{Channel, Clip, Deformation, Exposure, Interpolation, Morph, PointOffset, Sampler, Slot, Source, Target, TimelineError};
use glam::DVec2;
use serde::Serialize;
use std::sync::Arc;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inbetween {
	pub start_tick: u32,
	pub tick: u32,
	pub end_tick: u32,
	pub weight: f64,
	pub start: SlotPose,
	pub original: SlotPose,
	pub candidate: SlotPose,
	pub end: SlotPose,
	pub accept: EditTimeline,
}

impl Editor {
	pub fn propose_inbetween(&mut self, request: &AnimationRequest) -> Result<(Arc<Inbetween>, bool), Error> {
		let AnimationRequest::ProposeInbetween {
			document_id,
			revision,
			request_id,
			clip_id,
			slot,
			start_tick,
			tick,
			end_tick,
		} = request
		else {
			return Err(SelectionError::InvalidTargets.into());
		};
		let key = IdempotencyCache::validate_request_id(request_id.as_deref())?;
		if let Some(key) = key
			&& let Some(record) = self.cached_request(document_id, key)?
		{
			return match record {
				Cached::Proposal(saved) => Ok((saved.clone(), true)),
				Cached::Edit(_) => Err(SelectionError::InvalidRequestId.into()),
			};
		}
		let (id, document) = self.editable_document(document_id, revision)?;
		if self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id) {
			return Err(SelectionError::GeometryPending.into());
		}
		let animation = &document.animation;
		let network = &document.network_interface;
		let clip = animation.clips.get(clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
		if !(start_tick < tick && tick < end_tick && *end_tick <= clip.duration.get()) {
			return Err(Error::InvalidInterval(clip.duration.get()));
		}
		document.validate_attachment_layers(animation)?;
		let definition = &animation.definitions[&clip.definition_id];
		let sample = |time| -> Result<_, Error> {
			let mut drawing = Pose::clip_slot(animation, network, *clip_id, slot, time)?;
			let rest = if drawing.layer_id.is_some() {
				skin::rest_drawing(&mut drawing, definition, network)?
			} else {
				Vec::new()
			};
			Ok((drawing, rest))
		};
		let (start, rest) = sample(*start_tick)?;
		let (original, _) = sample(*tick)?;
		let (end, _) = sample(*end_tick)?;
		let weight = f64::from(tick - start_tick) / f64::from(end_tick - start_tick);
		let mut operations = Vec::new();
		let mut updated = clip.clone();
		let mut candidate = SlotPose {
			id: slot.clone(),
			attachment: None,
			layer_id: start.layer_id,
			world: original.world,
			points: Vec::new(),
			contours: Vec::new(),
		};
		let attachment = match (start.layer_id, end.layer_id, &start.attachment, &end.attachment) {
			// Logical drawings have no editable point pool. Hold the closer drawing under the
			// authored joint interpolation. Resolve ties towards the preceding key.
			(None, None, Some(a), Some(b)) => {
				if weight <= 0.5 {
					a.clone()
				} else {
					b.clone()
				}
			}
			(Some(_), Some(_), _, _) => {
				let mut rig = definition.rig.clone();
				let drawing = rig.slots.iter_mut().find(|s| s.id == *slot).ok_or_else(|| TimelineError::reference("slot", slot))?;
				let name = drawing_name(drawing, &format!("inbetween-{}-{}", clip_id.0, tick));
				let morph = candidate.interpolate(&start, &end, weight, &rest, &name)?;
				drawing.attachments.insert(name.clone(), start.layer_id);
				drawing.deformations.insert(name.clone(), morph);
				bind_morph(&mut updated, slot, &name);
				operations.push(Operation::SetRig {
					definition_id: clip.definition_id,
					rig,
				});
				name
			}
			_ => return Err(TimelineError::reference("visible key drawings of the same kind", slot).into()),
		};
		candidate.attachment = Some(attachment.clone());
		materialize_gap(&mut updated, slot, *tick, animation.timebase.ticks_per_frame(), original.attachment.clone());
		if &updated != clip {
			operations.push(Operation::PutClip { clip_id: *clip_id, clip: updated });
		}
		operations.push(Operation::RedrawFrame {
			clip_id: *clip_id,
			slot: slot.clone(),
			tick: u64::from(*tick),
			attachment,
		});
		let proposal = Arc::new(Inbetween {
			start_tick: *start_tick,
			tick: *tick,
			end_tick: *end_tick,
			weight,
			start,
			original,
			candidate,
			end,
			accept: EditTimeline {
				document_id: document_id.clone(),
				revision: revision.clone(),
				request_id: None,
				operations,
			},
		});
		if let Some(key) = key {
			self.idempotency.cache(id, key.to_owned(), Cached::Proposal(proposal.clone()));
		}
		Ok((proposal, false))
	}
}

fn drawing_name(slot: &Slot, base: &str) -> String {
	let mut name = base.to_owned();
	let mut index = 1;
	while slot.attachments.contains_key(&name) || slot.deformations.values().any(|binding| binding.morphs.iter().any(|m| m.name == name)) {
		name = format!("{base}-{index}");
		index += 1;
	}
	name
}

impl SlotPose {
	fn interpolate(&mut self, start: &Self, end: &Self, weight: f64, rest: &[DVec2], name: &str) -> Result<Deformation, Error> {
		if start.contours.is_empty() || start.contours != end.contours || start.points.len() != end.points.len() || start.points.len() != rest.len() {
			return Err(TimelineError::reference("matching point and handle topology", &self.id).into());
		}
		if self.world.matrix2.determinant() == 0. {
			return Err(TimelineError::Transform(self.id.clone()).into());
		}
		// Interpolate evaluated points (including Bezier handles), then undo the target joint
		// transform once. A new attachment owns this morph so other exposures keep their binding.
		let inverse = self.world.inverse();
		self.contours.clone_from(&start.contours);
		let mut offsets = Vec::new();
		for (index, ((a, b), base)) in start.points.iter().zip(&end.points).zip(rest).enumerate() {
			let point = a.lerp(*b, weight);
			let delta = inverse.transform_point2(point) - base;
			if !delta.is_finite() {
				return Err(TimelineError::Transform(self.id.clone()).into());
			}
			self.points.push(point);
			if delta != DVec2::ZERO {
				offsets.push(PointOffset {
					point: index as u32,
					delta: delta.to_array(),
				});
			}
		}
		Ok(Deformation {
			point_count: rest.len() as u32,
			skin: None,
			morphs: vec![Morph { name: name.into(), offsets }],
		})
	}
}

fn bind_morph(clip: &mut Clip, slot: &str, name: &str) {
	let timeline = &mut clip.timeline;
	timeline.channels.push(Channel {
		source: Source::Sampler(timeline.samplers.len()),
		target: Target::Morph { slot: slot.into(), name: name.into() },
		scale_by: None,
	});
	timeline.samplers.push(Sampler {
		keys: vec![0],
		values: vec![1.],
		interpolation: Interpolation::Hold,
		handles: Vec::new(),
		time_channel: None,
	});
}

fn materialize_gap(clip: &mut Clip, slot: &str, tick: u32, step: u32, attachment: Option<String>) {
	// A gap uses the default attachment. Materialize only this frame's portion of it.
	let spans = &mut clip.timeline.exposures;
	if !spans.iter().any(|span| span.slot == slot && (span.start..span.end).contains(&tick)) {
		let mut start = tick - tick % step;
		let mut end = start.saturating_add(step).min(clip.duration.get());
		for span in spans.iter().filter(|span| span.slot == slot) {
			if span.end <= tick {
				start = start.max(span.end);
			} else {
				end = end.min(span.start);
			}
		}
		spans.push(Exposure {
			slot: slot.to_owned(),
			start,
			end,
			attachment,
		});
	}
}
