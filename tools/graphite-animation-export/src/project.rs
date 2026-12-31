//! A synthetic scene root preserves even the outermost placement's ID and local transform.
mod timeline;
pub(crate) use timeline::add_local_clip;

use crate::Result;
use crate::artwork::Artwork;
use crate::procedural_bake::{DiagnosticReport, ProceduralBakeReport, SharedGeometryPool, analyze_animation, analyze_network};
use animation_asset as asset;
use animation_player::DVec2;
use document_format::animation::{Animation, DefinitionId, Deformation, InstanceId, LocalTransform, Parameter, ParameterValue, Target};
use graph_craft::document::{NodeId, NodeInput};
use graphene_cli::OpenedDocument;
use graphene_std::Graphic;
use std::collections::{BTreeMap, BTreeSet};

// The editor's layer stack follows primary wires. A layer's secondary wire
// starts its own stack. Visibility starts afresh inside a hidden source group.
fn layer_order(doc: &OpenedDocument, layers: &BTreeSet<u64>, animation: &Animation) -> BTreeMap<u64, (usize, bool)> {
	let sources: BTreeSet<_> = animation.definitions.values().filter_map(|d| d.layer_id).collect();
	let mut order = BTreeMap::new();
	let mut visited = BTreeSet::new();
	let mut stack = vec![(doc.network.exports.first(), true)];
	while let Some((input, visible)) = stack.pop() {
		let Some(id) = input.and_then(NodeInput::as_node) else { continue };
		let Some(node) = doc.network.nodes.get(&id).filter(|_| visited.insert(id)) else { continue };
		stack.push((node.inputs.first(), visible));
		if layers.contains(&id.0) {
			let shown = visible && node.visible;
			order.insert(id.0, (order.len(), shown));
			stack.push((node.inputs.get(1), shown || sources.contains(&id.0)));
		}
	}
	order
}

/// Use the same decoded precision for the live inspector and offline sequences.
pub async fn compiled_asset(animation: &Animation, doc: OpenedDocument) -> Result<asset::Asset> {
	Ok(compiled_with_report(animation, doc).await?.0)
}

pub(crate) async fn compiled_with_report(animation: &Animation, doc: OpenedDocument) -> Result<(asset::Asset, ProceduralBakeReport)> {
	use asset::{AssetCodec, Binary};
	let (asset, report) = build_with_report(animation, doc).await?;
	let player = animation_player::Player::compile(asset)?;
	Ok((Binary::decode(&Binary::encode(player.asset())?)?, report))
}

pub async fn build(animation: &Animation, doc: OpenedDocument) -> Result<asset::Asset> {
	let (asset, _) = build_with_report(animation, doc).await?;
	Ok(asset)
}

pub async fn build_with_report(animation: &Animation, mut doc: OpenedDocument) -> Result<(asset::Asset, ProceduralBakeReport)> {
	animation.validate()?;
	if animation.definitions.is_empty() {
		return Err("no embedded definitions, supply a JSON animation manifest for a layered drawing".into());
	}
	let fps_hint = (animation.timebase.fps().p / animation.timebase.fps().q).max(1);
	let mut diagnostics = DiagnosticReport::default();
	if let Some(names) = doc.names.as_ref() {
		diagnostics.extend(analyze_network(&doc.network, names, fps_hint));
	}
	diagnostics.extend(analyze_animation(animation));
	let mut geometry_pool = SharedGeometryPool::new();
	let layers: BTreeSet<_> = doc
		.layers
		.iter()
		.filter_map(|path| match path.as_slice() {
			[id] => Some(id.0),
			_ => None,
		})
		.collect();
	let order = layer_order(&doc, &layers, animation);
	let mut hidden = BTreeSet::new();
	// Evaluate only editable source groups. Their ordinary scene copies would bake
	// instance transforms into the geometry and duplicate the shared point pools.
	for (id, instance) in &animation.instances {
		if let Some(layer) = instance.layer_id {
			let node = doc
				.network
				.nodes
				.get_mut(&NodeId(layer))
				.filter(|_| layers.contains(&layer))
				.ok_or_else(|| format!("{id:?}: missing instance layer {layer}"))?;
			if !node.visible || order.get(&layer).is_some_and(|&(_, visible)| !visible) {
				hidden.insert(*id);
			}
			node.visible = false;
		}
	}
	let mut stack = NodeInput::type_default(graph_craft::list!(Graphic), true);
	for (id, definition) in &animation.definitions {
		let Some(layer) = definition.layer_id else { continue };
		// A drawing can be hidden at rest and selected later by an exposure.
		for slot in &definition.rig.slots {
			for (name, drawing) in &slot.attachments {
				let Some(drawing) = *drawing else { continue };
				let node = doc
					.network
					.nodes
					.get_mut(&NodeId(drawing))
					.filter(|_| drawing != layer && layers.contains(&drawing))
					.ok_or_else(|| format!("{id:?} slot '{}' attachment '{name}': invalid layer {drawing}", slot.id))?;
				node.visible = true;
			}
		}
		let node = doc
			.network
			.nodes
			.get_mut(&NodeId(layer))
			.filter(|n| layers.contains(&layer) && n.inputs.len() >= 2)
			.ok_or_else(|| format!("{id:?}: missing source group layer {layer}"))?;
		node.visible = true;
		node.inputs[0] = stack;
		stack = NodeInput::node(NodeId(layer), 0);
	}
	let art = if stack.as_node().is_some() {
		doc.network.exports = vec![stack];
		Artwork::evaluate(doc).await?
	} else {
		Artwork::default()
	};
	let mut definitions = BTreeMap::new();
	for &id in animation.definitions.keys() {
		definitions.insert(id, definition(animation, id, &art, &mut geometry_pool, &mut diagnostics).map_err(|e| format!("{id:?}: {e}"))?);
	}
	let mut scene = empty_definition("scene".into());
	let mut placements: Vec<_> = animation.instances.iter().collect();
	// Layers are stacked top down in Graphite and drawn back to front in G2DA.
	placements.sort_by_key(|(_, instance)| std::cmp::Reverse(instance.layer_id.and_then(|layer| order.get(&layer).map(|&(rank, _)| rank))));
	for (&id, instance) in placements {
		let parent = match instance.parent_definition_id {
			Some(key) => definitions.get_mut(&key).unwrap(),
			None => &mut scene,
		};
		place(animation, parent, id)?;
	}
	for output in definitions.values_mut() {
		crate::skin::include_placement_joints(output);
	}
	timeline::populate(animation, &mut definitions, &mut scene, &hidden)?;
	let mut definitions: Vec<_> = definitions.into_values().collect();
	let root = if scene.instances.is_empty() {
		let [only] = definitions.as_slice() else {
			return Err("multiple definitions without a scene placement".into());
		};
		only.id.clone()
	} else {
		definitions.push(scene);
		"scene".into()
	};
	let report = ProceduralBakeReport {
		shared_geometry: geometry_pool.summary(),
		diagnostics,
	};
	Ok((
		asset::Asset {
			version: asset::VERSION,
			ticks_per_second: animation.timebase.ticks_per_second(),
			root,
			definitions,
		},
		report,
	))
}

fn empty_definition(id: String) -> asset::Definition {
	asset::Definition {
		id,
		rig: asset::Rig::default(),
		parameters: Vec::new(),
		joints: Vec::new(),
		sockets: Vec::new(),
		slots: Vec::new(),
		instances: Vec::new(),
		clips: Vec::new(),
	}
}

fn definition(animation: &Animation, id: DefinitionId, art: &Artwork, geometry_pool: &mut SharedGeometryPool, diagnostics: &mut DiagnosticReport) -> Result<asset::Definition> {
	let definition = &animation.definitions[&id];
	let rig = &definition.rig;
	let mut output = empty_definition(id.0.to_string());
	output.rig.skins.clone_from(&rig.skins);
	for ik in &rig.two_bone_ik {
		output.rig.two_bone_ik.push(asset::TwoBoneIk {
			root: ik.root.clone(),
			mid: ik.mid.clone(),
			tip: ik.tip.clone(),
			clockwise: ik.clockwise,
			target: asset::IkTarget {
				x: ik.target.x.clone(),
				y: ik.target.y.clone(),
			},
			weight: ik.weight,
		});
	}
	for layer in &rig.layers {
		output.rig.layers.push(asset::MotionLayer {
			id: layer.id.clone(),
			clip: layer.clip_id.0.to_string(),
			mask: layer.mask.clone(),
			weight: layer.weight,
		});
	}
	output.parameters = rig.parameters.iter().map(|(name, &p)| parameter(name.clone(), p, p.default_value())).collect();
	// Skin rows and inverse binds address the original joint order, including terminal joints.
	let skinned = rig.slots.iter().flat_map(|slot| slot.deformations.values()).any(|binding| binding.skin.is_some());
	for joint in &rig.joints {
		// The editor represents the sword tip as a terminal joint. Publish the same
		// transform as a socket unless other joints or slots need it as a joint.
		if joint.id == "tip"
			&& !skinned
			&& let Some(parent) = &joint.parent
			&& !rig.joints.iter().any(|j| j.parent.as_ref() == Some(&joint.id))
			&& !rig.slots.iter().any(|s| s.joint.as_ref() == Some(&joint.id))
			&& !animation
				.clips
				.values()
				.filter(|c| c.definition_id == id)
				.flat_map(|c| &c.timeline.children)
				.any(|c| c.joint.as_ref() == Some(&joint.id))
		{
			output.sockets.push(asset::Socket {
				id: joint.id.clone(),
				joint: parent.clone(),
				local: transform(joint.rest),
			});
		} else {
			output.joints.push(asset::Joint {
				id: joint.id.clone(),
				parent: joint.parent.clone(),
				rest: transform(joint.rest),
			});
		}
	}
	for slot in &rig.slots {
		let mut attachments = Vec::new();
		for (name, &layer) in &slot.attachments {
			let mut drawing = attachment(art, definition.layer_id, layer, name, slot.deformations.get(name), diagnostics).map_err(|e| format!("slot '{}' attachment '{name}': {e}", slot.id))?;
			if layer.is_some() {
				geometry_pool.register(layer, format!("def:{}/slot:{}/att:{name}", id.0, slot.id), &mut drawing);
			}
			attachments.push(drawing);
		}
		output.slots.push(asset::Slot {
			id: slot.id.clone(),
			joint: slot.joint.clone(),
			local: asset::Transform::default(),
			default_attachment: slot.default_attachment.clone(),
			attachments,
		});
	}
	if rig.slots.is_empty()
		&& let Some(layer) = definition.layer_id
	{
		let name = layer.to_string();
		let mut drawing = attachment(art, Some(layer), Some(layer), &name, None, diagnostics)?;
		geometry_pool.register(Some(layer), format!("def:{}/layer:{layer}", id.0), &mut drawing);
		output.slots.push(asset::Slot {
			id: format!("layer/{layer}"),
			joint: None,
			local: asset::Transform::default(),
			default_attachment: Some(name),
			attachments: vec![drawing],
		});
	}
	Ok(output)
}

fn attachment(art: &Artwork, source: Option<u64>, layer: Option<u64>, name: &str, binding: Option<&Deformation>, diagnostics: &mut DiagnosticReport) -> Result<asset::Attachment> {
	let mut drawing = asset::Attachment {
		id: name.into(),
		points: Vec::new(),
		paths: Vec::new(),
		surface_sockets: Vec::new(),
		morphs: Vec::new(),
		skin: None,
		mesh: None,
	};
	if let Some(layer) = layer {
		let source = source.ok_or_else(|| format!("attachment layer {layer} has no source group"))?;
		art.extract_id_with_diagnostics(source, layer, &mut drawing, Some(diagnostics))?;
	}
	// Bind original pool indices before shared geometry compaction remaps the drawing.
	if let Some(binding) = binding {
		crate::skin::bind_attachment(binding, &mut drawing)?;
	}
	Ok(drawing)
}

fn parameter(name: String, param: Parameter, value: ParameterValue) -> asset::Parameter {
	let (kind, range) = match param {
		Parameter::Scalar { range, .. } => (asset::ParameterType::Scalar, range),
		Parameter::Bool { .. } => (asset::ParameterType::Bool, None),
	};
	let default = match value {
		ParameterValue::Scalar(v) => asset::Value::Scalar(v),
		ParameterValue::Bool(v) => asset::Value::Bool(v),
	};
	asset::Parameter { name, kind, default, range }
}

fn transform(local: LocalTransform) -> asset::Transform {
	asset::Transform {
		translation: local.translation,
		rotation: local.rotation,
		scale: local.scale,
	}
}

fn placement_joint(id: InstanceId) -> String {
	format!("placement/{}", id.0)
}

fn place(animation: &Animation, parent: &mut asset::Definition, id: InstanceId) -> Result<()> {
	let instance = &animation.instances[&id];
	let definition = &animation.definitions[&instance.definition_id];
	let mut binding = None;
	let mut animated = false;
	for (&clip_id, clip) in &animation.clips {
		for child in clip.timeline.children.iter().filter(|c| c.instance == id) {
			if binding.replace(child.joint.clone()).is_some_and(|previous| previous != child.joint) {
				return Err(format!("{clip_id:?}: {id:?} changes parent joint across clips, G2DA v1 requires one spatial parent").into());
			}
			animated |= clip.timeline.channels.iter().any(|c| matches!(c.target, Target::Instance { instance, .. } if instance == id));
		}
	}
	let mut joint = binding.flatten();
	let mut local = transform(instance.transform);
	let origin = DVec2::from(definition.origin);
	if animated {
		// G2DA channels animate joints. Factor T(origin) * local(t) * T(-origin)
		// so a changing scale/rotation still pivots around the authored origin.
		if origin != DVec2::ZERO {
			let pivot = format!("origin/{}", id.0);
			parent.joints.push(asset::Joint {
				id: pivot.clone(),
				parent: joint,
				rest: asset::Transform {
					translation: origin.to_array(),
					..Default::default()
				},
			});
			joint = Some(pivot);
		}
		let driver = placement_joint(id);
		parent.joints.push(asset::Joint {
			id: driver.clone(),
			parent: joint,
			rest: local,
		});
		joint = Some(driver);
		local = asset::Transform {
			translation: (-origin).to_array(),
			..Default::default()
		};
	} else {
		local.translation = (DVec2::from(local.translation) + origin - DVec2::from_angle(local.rotation).rotate(origin * DVec2::from(local.scale))).to_array();
	}
	if instance.opacity.is_some_and(|alpha| alpha != 1.) {
		eprintln!("G2DA v1: {id:?} has no group opacity channel, using opaque placement");
	}
	parent.instances.push(asset::Instance {
		id: id.0.to_string(),
		definition: instance.definition_id.0.to_string(),
		parent: joint,
		local,
	});
	Ok(())
}
