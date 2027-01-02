//! Guided rig authoring and animation pose keys.
use super::contract::authoring::{AttachmentRef, AuthoringCommit, AuthoringEdit, EditTransactionHeader, SkinEdit, SymbolEdit};
use super::contract::{CurveEditOperation, RigGizmoCommit, RigGizmoDelta};
use super::view::SymbolEditPath;
use crate::application::Editor;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::prelude::*;
use crate::selection::timeline::{apply_curve_operations, apply_rig_gizmo_delta};
use crate::selection::{SelectionError, timeline::Error};
use document_format::animation::{Animation, Channel, Clip, DefinitionId, Interpolation, Joint, LocalTransform, Property, Sampler, Slot, Source, Target};
use graph_craft::document::NodeId;
use std::collections::BTreeSet;

fn invalid(message: &str) -> Error {
	SelectionError::InvalidParameter(message.into()).into()
}

// The dispatcher has a read-only document. Use the message-side counterpart of
// commit_authoring to prepare the normal conversion, but publish nothing until
// every drawing has passed AutoSkin on the proposed source tree.
fn stage_source(doc: &mut DocumentMessageHandler, plan: &VecDeque<Message>, rig_id: DefinitionId) -> Result<DefinitionId, Error> {
	let proposed = plan
		.iter()
		.find_map(|message| match message {
			Message::Portfolio(PortfolioMessage::Document(DocumentMessage::SetAnimationPreview { animation })) => Some(animation.as_ref()),
			_ => None,
		})
		.ok_or(Error::Storage)?;
	let (&new_id, definition) = proposed.definitions.iter().find(|(id, _)| !doc.animation.definitions.contains_key(id)).ok_or(Error::Storage)?;
	let (&placement, instance) = proposed.instances.iter().find(|(_, i)| i.definition_id == new_id).ok_or(Error::Storage)?;
	let group = NodeId(definition.layer_id.ok_or(Error::Storage)?);
	// Only the source group's parentage affects attachment space. Leave the
	// visible instance wiring and selection to the original queued graph plan.
	let network = &mut doc.network_interface;
	for message in plan {
		let Message::Portfolio(PortfolioMessage::Document(DocumentMessage::NodeGraph(op))) = message else {
			continue;
		};
		match op {
			NodeGraphMessage::InsertNode { node_id, node_template } if *node_id == group => {
				network.insert_node(group, *node_template.clone(), &[]);
			}
			NodeGraphMessage::MoveLayerToStack { layer, parent, insert_index } if layer.to_node() == group || *parent == LayerNodeIdentifier::new_unchecked(group) => {
				network.move_layer_to_stack(*layer, *parent, *insert_index, &[])
			}
			_ => {}
		}
	}
	let animation = &mut doc.animation;
	let existing = animation.definitions.get_mut(&rig_id).ok_or(Error::Storage)?;
	// The blank-page bone tool already allocated the definition, clip and
	// logical instance. Give those exact IDs their first source and placement.
	if existing.layer_id.is_none()
		&& existing.rig.slots.is_empty()
		&& let Some(logical) = animation
			.instances
			.values_mut()
			.find(|i| i.definition_id == rig_id && i.layer_id.is_none() && i.parent_definition_id.is_none())
	{
		existing.layer_id = Some(group.0);
		existing.name.clone_from(&definition.name);
		existing.rig.slots.clone_from(&definition.rig.slots);
		logical.layer_id = instance.layer_id;
		return Ok(rig_id);
	}
	// Match a separate unowned stack to the active skeleton without copying
	// attachments, surface sockets or animation references from the other asset.
	let mut next = definition.clone();
	next.rig.joints = existing.rig.joints.iter().filter(|j| !existing.rig.sockets.contains_key(&j.id)).cloned().collect();
	next.rig.parameters.clone_from(&existing.rig.parameters);
	next.rig.two_bone_ik.clone_from(&existing.rig.two_bone_ik);
	animation.definitions.insert(new_id, next);
	animation.instances.insert(placement, instance.clone());
	Ok(new_id)
}

fn bindings(doc: &mut DocumentMessageHandler, owner: DefinitionId, layers: &[u64]) -> Result<Vec<AttachmentRef>, Error> {
	let definition = doc.animation.definitions.get_mut(&owner).ok_or(Error::Storage)?;
	let source = LayerNodeIdentifier::new_unchecked(NodeId(definition.layer_id.ok_or(Error::Storage)?));
	let network = &doc.network_interface;
	let mut targets = BTreeSet::new();
	for &id in layers {
		let placement = doc.animation.instances.values().any(|i| i.definition_id == owner && i.layer_id == Some(id));
		let layer = if placement { source } else { LayerNodeIdentifier::new_unchecked(NodeId(id)) };
		if !layer.ancestors(network.document_metadata()).any(|parent| parent == source) {
			return Err(SelectionError::InvalidGroupLayers.into());
		}
		targets.extend(
			std::iter::once(layer)
				.chain(layer.descendants(network.document_metadata()))
				.filter(|&l| network.layer_path_node(l).is_some())
				.map(|l| l.to_node().0),
		);
	}
	let mut result = Vec::new();
	let slots = &mut definition.rig.slots;
	for layer in targets {
		if let Some((slot, name)) = slots.iter().find_map(|s| s.attachments.iter().find(|(_, id)| **id == Some(layer)).map(|(name, _)| (s, name))) {
			if slot.deformations.get(name).is_none_or(|d| d.skin.is_none()) {
				result.push(AttachmentRef {
					slot: slot.id.clone(),
					attachment: name.clone(),
				});
			}
			continue;
		}
		let name = network.display_name(&NodeId(layer), &[]);
		let base = if name.trim().is_empty() { "Path" } else { name.trim() };
		let mut id = base.to_string();
		let mut n = 2;
		while slots.iter().any(|s| s.id == id) {
			id = format!("{base} {n}");
			n += 1;
		}
		slots.push(Slot {
			id: id.clone(),
			joint: None,
			default_attachment: Some(id.clone()),
			attachments: [(id.clone(), Some(layer))].into(),
			deformations: Default::default(),
		});
		result.push(AttachmentRef { slot: id.clone(), attachment: id });
	}
	if result.is_empty() {
		return Err(invalid("Select an unskinned filled path or group"));
	}
	Ok(result)
}

pub(super) fn bind(
	handler: &AnimationMessageHandler,
	id: DocumentId,
	original: &DocumentMessageHandler,
	transaction: EditTransactionHeader,
	rig_id: DefinitionId,
	layers: Vec<u64>,
	name: String,
) -> Result<VecDeque<Message>, Error> {
	if transaction.document_id != id.0.to_string() || transaction.revision != original.current_hash().to_string() {
		return Err(SelectionError::StaleDocument.into());
	}
	let selected = original.network_interface.selected_nodes();
	if layers.is_empty() || layers.iter().any(|&layer| !selected.selected_nodes_ref().contains(&NodeId(layer))) {
		return Err(SelectionError::InvalidGroupLayers.into());
	}
	let Some(definition) = original.animation.definitions.get(&rig_id) else {
		return Err(invalid("Draw bones first"));
	};
	let joints: Vec<_> = definition.rig.joints.iter().filter(|j| !definition.rig.sockets.contains_key(&j.id)).map(|j| j.id.clone()).collect();
	if joints.is_empty() {
		return Err(invalid("Draw bones first"));
	}
	let inside = definition.layer_id.is_some_and(|source| {
		layers.iter().all(|&layer| {
			original.animation.instances.values().any(|i| i.definition_id == rig_id && i.layer_id == Some(layer))
				|| LayerNodeIdentifier::new_unchecked(NodeId(layer))
					.ancestors(original.metadata())
					.take_while(|&l| l != LayerNodeIdentifier::ROOT_PARENT)
					.any(|l| l.to_node().0 == source)
		})
	});
	let mut plan = VecDeque::new();
	let mut staged = original.clone();
	let owner = if inside {
		rig_id
	} else {
		let operation = SymbolEdit::ConvertToSymbol {
			layer_ids: layers.clone(),
			name,
			origin: [0.; 2],
		};
		let commit = AuthoringCommit {
			transaction: transaction.clone(),
			edit: AuthoringEdit::Symbol { operation },
		};
		Editor::queue_authoring_commit(handler, id, original, &commit, &mut plan)?;
		stage_source(&mut staged, &plan, rig_id)?
	};
	for binding in bindings(&mut staged, owner, &layers)? {
		let commit = AuthoringCommit {
			transaction: EditTransactionHeader {
				revision: staged.current_hash().to_string(),
				..transaction.clone()
			},
			edit: AuthoringEdit::Skin {
				definition_id: owner,
				binding,
				operation: SkinEdit::AutoSkin { joints: joints.clone() },
			},
		};
		let mut edits = VecDeque::new();
		Editor::queue_authoring_commit(handler, id, &staged, &commit, &mut edits)?;
		let Some(Message::Portfolio(PortfolioMessage::Document(DocumentMessage::CommitDocumentAttributes { mut deltas, .. }))) = edits.pop_front() else {
			return Err(Error::Storage);
		};
		staged.animation = Animation::migrate(deltas.pop().ok_or(Error::Storage)?.value.map(Into::into))?;
	}
	let next = staged.animation;
	if inside {
		if let Some(delta) = crate::selection::timeline::prepare_animation_delta(original, &next)? {
			plan.add(DocumentMessage::CommitDocumentAttributes {
				deltas: vec![delta],
				action: "Quick Bind to Rig".into(),
			});
			plan.add(PortfolioMessage::SubmitActiveGraphRender);
		}
	} else {
		for message in &mut plan {
			match message {
				Message::Portfolio(PortfolioMessage::Document(DocumentMessage::SetAnimationPreview { animation })) => **animation = next.clone(),
				Message::Portfolio(PortfolioMessage::Document(DocumentMessage::NameInteraction { action })) => *action = "Quick Bind to Rig".into(),
				_ => {}
			}
		}
	}
	if !next.clips.values().any(|c| c.definition_id == owner) {
		let path = next
			.instances
			.iter()
			.find(|(_, i)| i.definition_id == owner && i.parent_definition_id.is_none())
			.map(|(&id, _)| vec![id])
			.unwrap_or_default();
		plan.add(AnimationMessage::EnterSymbolEdit {
			document_id: id,
			path: SymbolEditPath {
				definition_id: owner,
				instance_path: path,
			},
		});
	}
	Ok(plan)
}

pub(super) fn key(doc: &DocumentMessageHandler, animation: &mut Animation, commit: &RigGizmoCommit, create: bool, name: String) -> Result<(), Error> {
	use crate::messages::portfolio::document::utility_types::network_interface::TransactionStatus;
	commit.validate().map_err(SelectionError::InvalidParameter)?;
	if doc.current_hash().to_string() != commit.transaction.revision {
		return Err(SelectionError::StaleDocument.into());
	}
	if doc.network_interface.transaction_status() != TransactionStatus::Finished || doc.previewed_history_step().is_some() {
		return Err(SelectionError::Busy.into());
	}
	let path = &commit.instance_path;
	let instance = *path.last().ok_or(Error::Storage)?;
	let owner = animation.instances.get(&instance).ok_or(Error::Storage)?.definition_id;
	if !(SymbolEditPath {
		definition_id: owner,
		instance_path: path.clone(),
	})
	.valid(animation)
	{
		return Err(Error::Storage);
	}
	let clip_id = commit.clip_id;
	if create {
		if animation.clips.contains_key(&clip_id) || animation.clips.values().any(|c| c.definition_id == owner) {
			return Err(SelectionError::StaleDocument.into());
		}
		let duration = animation.timebase.ticks_per_frame().checked_mul(24).and_then(std::num::NonZeroU32::new).ok_or(Error::Limit)?;
		animation.clips.insert(
			clip_id,
			Clip {
				definition_id: owner,
				name,
				duration,
				timeline: Default::default(),
			},
		);
		for placement in animation.instances.values_mut().filter(|i| i.definition_id == owner && i.parent_definition_id.is_none()) {
			placement.clip_id = Some(clip_id);
		}
	}
	let tick = commit.tick;
	let RigGizmoDelta::TwoBoneIkTarget { tip_joint_id, target_local, .. } = &commit.delta else {
		// Never mutate definition-level `two_bone_ik[..].weight` during clip keying:
		// doing so would silently pollute every other clip and actor sharing the definition.
		return apply_rig_gizmo_delta(animation, &doc.network_interface, path, clip_id, tick, &commit.delta, true);
	};
	// Preserve definition-level `two_bone_ik[..].weight` and other clips/instances verbatim.
	// Evaluate the 2-bone IK solution at `tick` using temporary `weight = 1.0`, bake the solved
	// `root`/`mid` rotations into `clip_id`, and restore the definition's original IK weight so
	// shared definitions never cross-talk across clips or actors.
	let original_ik_weight = animation
		.definitions
		.get(&owner)
		.and_then(|def| def.rig.two_bone_ik.iter().find(|c| c.tip == *tip_joint_id))
		.map(|c| c.weight)
		.ok_or(Error::Storage)?;
	let original = animation.instances[&instance].clone();
	if path.len() == 1 {
		animation.instances.get_mut(&instance).unwrap().clip_id = Some(clip_id);
	}
	let delta = RigGizmoDelta::TwoBoneIkTarget {
		tip_joint_id: tip_joint_id.clone(),
		target_local: *target_local,
		weight: Some(1.),
	};
	apply_rig_gizmo_delta(animation, &doc.network_interface, path, clip_id, tick, &delta, true)?;
	animation.instances.insert(instance, original);
	let rig = &mut animation.definitions.get_mut(&owner).unwrap().rig;
	let chain = rig.two_bone_ik.iter_mut().find(|c| c.tip == *tip_joint_id).ok_or(Error::Storage)?;
	chain.weight = original_ik_weight;
	// If the definition has active runtime IK (`original_ik_weight > 0`), also persist the
	// instance-scoped IK target parameters so this actor reaches the dragged target without
	// mutating the shared definition or any other actor/clip.
	if original_ik_weight > 0. {
		let target_x = chain.target.x.clone();
		let target_y = chain.target.y.clone();
		let clamped_x = match rig.parameters.get(&target_x) {
			Some(document_format::animation::Parameter::Scalar { range: Some([lo, hi]), .. }) => target_local[0].clamp(*lo, *hi),
			_ => target_local[0],
		};
		let clamped_y = match rig.parameters.get(&target_y) {
			Some(document_format::animation::Parameter::Scalar { range: Some([lo, hi]), .. }) => target_local[1].clamp(*lo, *hi),
			_ => target_local[1],
		};
		if let Some(placement) = animation.instances.get_mut(&instance) {
			placement.overrides.parameters.insert(target_x, document_format::animation::ParameterValue::Scalar(clamped_x));
			placement.overrides.parameters.insert(target_y, document_format::animation::ParameterValue::Scalar(clamped_y));
		}
	}
	let rig = &mut animation.definitions.get_mut(&owner).unwrap().rig;
	let handle = format!("IK · {tip_joint_id}");
	if let Some(joint) = rig.joints.iter().find(|j| j.id == handle) {
		if joint.parent.is_some()
			|| joint.rest != LocalTransform::default()
			|| rig.joints.iter().any(|j| j.parent.as_ref() == Some(&handle))
			|| rig.slots.iter().any(|slot| slot.joint.as_ref() == Some(&handle))
		{
			return Err(invalid("The IK controller name is in use"));
		}
	} else {
		rig.joints.push(Joint {
			id: handle.clone(),
			parent: None,
			rest: LocalTransform::default(),
		});
		for skin in rig.slots.iter_mut().flat_map(|s| s.deformations.values_mut()).filter_map(|d| d.skin.as_mut()) {
			skin.inverse_bind.push(glam::DAffine2::IDENTITY.to_cols_array());
		}
	}
	for (property, value) in [Property::X, Property::Y].into_iter().zip(*target_local) {
		let target = Target::Joint { joint: handle.clone(), property };
		let timeline = &mut animation.clips.get_mut(&clip_id).unwrap().timeline;
		if timeline.channels.iter().any(|ch| ch.target == target) {
			apply_curve_operations(animation, clip_id, &target, &[CurveEditOperation::InsertKeyframe { tick, value }])?;
		} else {
			timeline.channels.push(Channel {
				target,
				source: Source::Sampler(timeline.samplers.len()),
				scale_by: None,
			});
			timeline.samplers.push(Sampler {
				keys: vec![tick],
				values: vec![value],
				interpolation: Interpolation::Linear,
				handles: vec![],
				time_channel: None,
			});
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::messages::animation::contract::authoring::EditTransactionHeader;
	use crate::selection::timeline::SampleTimeline;
	use crate::test_utils::EditorTestUtils;
	use document_format::animation::{ClipId, IkTarget, InstanceId, Parameter, ParameterValue, TwoBoneIk};
	use std::collections::BTreeMap;

	#[tokio::test]
	async fn shared_definition_dual_actor_dual_clip_ik_and_fk_keying_has_zero_cross_talk() {
		for initial_ik_weight in [0.0_f64, 1.0_f64] {
			let mut editor = EditorTestUtils::create();
			editor.dispatch(PortfolioMessage::OpenLegacyDocumentFile {
				document_name: None,
				document_path: None,
				document_serialized_content: include_str!("../portfolio/document/storage_tests/fixtures/swing.graphite").into(),
			});
			let doc_id = editor.portfolio_message_handler().active_document_id().unwrap();
			// Extend definition 1 with a 2-bone IK chain and give Actor 11 its own Clip 102 sharing Definition 1.
			{
				let doc = editor.active_document_mut();
				let def1 = doc.animation.definitions.get_mut(&DefinitionId(1)).unwrap();
				def1.rig.joints.push(Joint {
					id: "elbow".into(),
					parent: Some("arm".into()),
					rest: LocalTransform {
						translation: [30., 0.],
						..Default::default()
					},
				});
				def1.rig.joints.push(Joint {
					id: "wrist".into(),
					parent: Some("elbow".into()),
					rest: LocalTransform {
						translation: [30., 0.],
						..Default::default()
					},
				});
				def1.rig.parameters.insert(
					"aimX".into(),
					Parameter::Scalar {
						default: 42.,
						range: Some([-80., 80.]),
					},
				);
				def1.rig.parameters.insert(
					"aimY".into(),
					Parameter::Scalar {
						default: 18.,
						range: Some([-80., 80.]),
					},
				);
				def1.rig.two_bone_ik = vec![TwoBoneIk {
					root: "arm".into(),
					mid: "elbow".into(),
					tip: "wrist".into(),
					clockwise: true,
					target: IkTarget { x: "aimX".into(), y: "aimY".into() },
					weight: initial_ik_weight,
				}];
				let clip201 = doc.animation.clips[&ClipId(101)].clone();
				doc.animation.clips.insert(ClipId(201), clip201);
				doc.animation.instances.get_mut(&InstanceId(11)).unwrap().clip_id = Some(ClipId(201));
			}

			let sample_actor = |ed: &EditorTestUtils, instance_id: InstanceId| {
				ed.editor
					.sample_timeline(&SampleTimeline {
						instance_id,
						tick: Some(12_000),
						looping: false,
						parameters: BTreeMap::new(),
						clocks: BTreeMap::new(),
						rigs: BTreeMap::new(),
					})
					.unwrap()
			};

			let baseline_clip201 = editor.active_document().animation.clips[&ClipId(201)].clone();
			let baseline_actor11 = editor.active_document().animation.instances[&InstanceId(11)].clone();
			let baseline_pose11 = sample_actor(&editor, InstanceId(11));

			// Alternate IK -> FK -> IK keying on Actor 10 / Clip 101.
			let steps = [
				RigGizmoDelta::TwoBoneIkTarget {
					tip_joint_id: "wrist".into(),
					target_local: [28., 36.],
					weight: None,
				},
				RigGizmoDelta::JointRotation {
					joint_id: "arm".into(),
					rotation_radians: 0.72,
				},
				RigGizmoDelta::TwoBoneIkTarget {
					tip_joint_id: "wrist".into(),
					target_local: [16., 44.],
					weight: None,
				},
			];
			for (step_idx, delta) in steps.into_iter().enumerate() {
				let rev = editor.active_document().current_hash().to_string();
				let commit = RigGizmoCommit {
					transaction: EditTransactionHeader {
						document_id: doc_id.0.to_string(),
						revision: rev,
						request_id: Some(format!("ik-fk-step-{step_idx}")),
					},
					instance_path: vec![InstanceId(10)],
					clip_id: ClipId(101),
					tick: 12_000,
					delta,
					record_keyframe: true,
				};
				let doc = editor.active_document();
				let mut next = doc.animation.clone();
				key(doc, &mut next, &commit, false, "swing".into()).expect("guided::key should succeed");
				editor.active_document_mut().animation = next;

				let anim = &editor.active_document().animation;
				let weight_now = anim.definitions[&DefinitionId(1)].rig.two_bone_ik[0].weight;
				assert_eq!(
					weight_now, initial_ik_weight,
					"step {step_idx} (init_weight={initial_ik_weight}): shared definition IK weight must never mutate"
				);
				assert_eq!(
					anim.clips[&ClipId(201)], baseline_clip201,
					"step {step_idx} (init_weight={initial_ik_weight}): Clip 201 must remain completely untouched"
				);
				assert_eq!(
					anim.instances[&InstanceId(11)], baseline_actor11,
					"step {step_idx} (init_weight={initial_ik_weight}): Actor 11 overrides must remain untouched"
				);
				let mut pose11_now = sample_actor(&editor, InstanceId(11));
				// Ignore the non-deforming curve-display helper joint `IK · wrist` (identity rest, 0 weight).
				pose11_now[0].joints.remove("IK · wrist");
				assert_eq!(
					pose11_now,
					baseline_pose11,
					"step {step_idx} (init_weight={initial_ik_weight}): Actor 11 sampled pose must have zero cross-talk"
				);
			}
			// Actor 10 should have received its own parameter overrides when runtime IK was active.
			if initial_ik_weight > 0. {
				let actor10_params = &editor.active_document().animation.instances[&InstanceId(10)].overrides.parameters;
				assert_eq!(actor10_params.get("aimX"), Some(&ParameterValue::Scalar(16.)));
				assert_eq!(actor10_params.get("aimY"), Some(&ParameterValue::Scalar(44.)));
			}
		}
	}
}
