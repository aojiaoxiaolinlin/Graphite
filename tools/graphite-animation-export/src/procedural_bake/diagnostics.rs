//! Structured diagnostics and optional bake strategies for procedural and rendering
//! effects that exceed G2DA v1's stateless vector & scalar-curve expressive scope.

use document_format::animation::{Animation, ParameterValue};
use graph_craft::document::{DocumentNodeImplementation, NodeId, NodeInput, NodeNetwork};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
	Info,
	Warning,
	Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
	/// Topology-altering procedural node (RepeatArray/Boolean/Subdivide/etc.) driven by time or dynamic input.
	DynamicTopology,
	/// Non-normal blend mode flattened by G2DA v1.
	UnsupportedBlendMode,
	/// Gradient fill/stroke approximated to midpoint color in G2DA v1.
	GradientApproximation,
	/// Raster, shader, or filter node unsupported by G2DA v1 vector runtime.
	UnsupportedEffectNode,
	/// Live parameter alters silhouette/topology rather than scalar amplitude.
	NonScalarParameterDependency,
	/// Animated or non-opaque group/instance opacity unsupported in G2DA v1.
	UnsupportedGroupOpacity,
	/// Parameter binding type unsupported by G2DA v1 (e.g. boolean child override).
	UnsupportedParameterBinding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum BakeStrategy {
	/// Bake frame-by-frame into a G2DA v1 exposure sequence (`Exposure` intervals).
	BakeToExposureSequence { suggested_fps: u32, reason: String },
	/// Freeze the procedural output at a reference pose into static shared vector geometry.
	DegradeToStaticSharedGeometry { reason: String },
	/// Pre-sample representative silhouettes across parameter range into G2DA v1 `Morph` targets.
	BakeToMorphTargets { parameter: String, suggested_poses: u32, reason: String },
	/// Fit periodic motion into a sparse curve while preserving a live scalar `scaleBy` parameter.
	FitSparseCurveWithLiveScale { parameter: String, time_channel: Option<String>, reason: String },
	/// Accept G2DA v1 style fallback (midpoint solid color / normal blend).
	FlattenStyleApproximation { fallback: String, reason: String },
	/// Offline rasterize into a texture atlas / sprite sequence outside G2DA v1 vector paths.
	BakeToTextureAtlas { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BakeDiagnostic {
	pub code: DiagnosticCode,
	pub severity: DiagnosticSeverity,
	pub layer_id: Option<u64>,
	pub layer_name: Option<String>,
	pub node_id: Option<u64>,
	pub node_reference: Option<String>,
	pub affected_parameters: Vec<String>,
	pub message: String,
	pub suggested_strategies: Vec<BakeStrategy>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticReport {
	pub diagnostics: Vec<BakeDiagnostic>,
}

impl DiagnosticReport {
	pub fn push(&mut self, diagnostic: BakeDiagnostic) {
		if !self.diagnostics.contains(&diagnostic) {
			self.diagnostics.push(diagnostic);
		}
	}

	pub fn extend(&mut self, other: DiagnosticReport) {
		for diagnostic in other.diagnostics {
			self.push(diagnostic);
		}
	}

	pub fn is_empty(&self) -> bool {
		self.diagnostics.is_empty()
	}

	pub fn has_code(&self, code: DiagnosticCode) -> bool {
		self.diagnostics.iter().any(|d| d.code == code)
	}
}

fn node_reference_string(implementation: &DocumentNodeImplementation) -> String {
	match implementation {
		DocumentNodeImplementation::ProtoNode(id) => id.as_str().to_string(),
		DocumentNodeImplementation::Definition(id) => format!("definition:{id:?}"),
		DocumentNodeImplementation::Network(_) => "nested_network".into(),
	}
}

fn normalize_ref(s: &str) -> String {
	s.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn is_topology_procedural(reference: &str) -> bool {
	let norm = normalize_ref(reference);
	norm.contains("repeatarray")
		|| norm.contains("repeatradial")
		|| norm.contains("booleanoperation")
		|| norm.contains("subdivide")
		|| norm.contains("resample")
		|| norm.contains("offsetpath")
		|| norm.contains("morph")
}

fn is_time_or_dynamic_driver(reference: &str) -> bool {
	let norm = normalize_ref(reference);
	norm.contains("animationtime") || norm.contains("timinginformation") || norm.contains("frametime") || norm.contains("realtime") || norm.contains("noise") || norm.contains("random")
}

fn is_unsupported_effect_node(reference: &str) -> Option<&'static str> {
	let norm = normalize_ref(reference);
	if norm.contains("gaussianblur") || norm.contains("blur") {
		Some("blur/filter shader")
	} else if norm.contains("noisepattern") || norm.contains("perlin") || norm.contains("simplex") {
		Some("procedural raster shader")
	} else if norm.contains("dropshadow") || norm.contains("glowfilter") {
		Some("post-process effect shader")
	} else if norm.contains("huesaturation") || norm.contains("brightnesscontrast") || norm.contains("levels") || norm.contains("exposure") {
		Some("raster color-adjustment shader")
	} else {
		None
	}
}

fn upstream_contains_dynamic_driver(network: &NodeNetwork, start: NodeId, visited: &mut BTreeSet<NodeId>) -> Option<(NodeId, String)> {
	if !visited.insert(start) {
		return None;
	}
	let node = network.nodes.get(&start)?;
	let reference = node_reference_string(&node.implementation);
	if is_time_or_dynamic_driver(&reference) {
		return Some((start, reference));
	}
	for input in &node.inputs {
		if let Some(upstream_id) = input.as_node()
			&& let Some(found) = upstream_contains_dynamic_driver(network, upstream_id, visited)
		{
			return Some(found);
		}
	}
	None
}

/// Inspect a document's `NodeNetwork` for procedural topology drivers and unsupported shader/effect nodes.
pub fn analyze_network(network: &NodeNetwork, names: &HashMap<Vec<NodeId>, String>, fps_hint: u32) -> DiagnosticReport {
	let mut report = DiagnosticReport::default();
	let mut node_ids: Vec<NodeId> = network.nodes.keys().copied().collect();
	node_ids.sort();

	for node_id in node_ids {
		let Some(node) = network.nodes.get(&node_id) else {
			continue;
		};
		if !node.visible {
			continue;
		}
		let reference = node_reference_string(&node.implementation);
		let layer_name = names.get(&vec![node_id]).cloned();

		// 1. Check topology-altering procedural nodes for dynamic/time-driven inputs.
		if is_topology_procedural(&reference) {
			let mut dynamic_inputs = Vec::new();
			for (idx, input) in node.inputs.iter().enumerate() {
				if idx == 0 {
					continue;
				}
				if let Some(upstream_id) = input.as_node() {
					let mut visited = BTreeSet::new();
					if let Some((_, driver_ref)) = upstream_contains_dynamic_driver(network, upstream_id, &mut visited) {
						dynamic_inputs.push(format!("input_{idx} ({driver_ref})"));
					}
				} else if matches!(input, NodeInput::Scope { .. }) {
					dynamic_inputs.push(format!("input_{idx} (scoped_dynamic)"));
				}
			}
			if !dynamic_inputs.is_empty() {
				report.push(BakeDiagnostic {
					code: DiagnosticCode::DynamicTopology,
					severity: DiagnosticSeverity::Warning,
					layer_id: Some(node_id.0),
					layer_name: layer_name.clone(),
					node_id: Some(node_id.0),
					node_reference: Some(reference.clone()),
					affected_parameters: dynamic_inputs,
					message: format!("Procedural node '{reference}' has dynamic/time-driven inputs that alter contour topology across frames, which exceeds G2DA v1 static point-pool semantics."),
					suggested_strategies: vec![
						BakeStrategy::BakeToExposureSequence {
							suggested_fps: fps_hint.max(1),
							reason: "按帧求值并烘焙为 G2DA v1 曝光序列（Exposure），完整保留逐帧拓扑变化".into(),
						},
						BakeStrategy::DegradeToStaticSharedGeometry {
							reason: "在参考帧冻结当前拓扑并降级为静态共享矢量轮廓，保留最小体积".into(),
						},
					],
				});
			}
		}

		// 2. Check unsupported raster/shader/filter effect nodes.
		if let Some(kind) = is_unsupported_effect_node(&reference) {
			let params: Vec<String> = node.inputs.iter().enumerate().skip(1).map(|(i, _)| format!("input_{i}")).collect();
			report.push(BakeDiagnostic {
				code: DiagnosticCode::UnsupportedEffectNode,
				severity: DiagnosticSeverity::Warning,
				layer_id: Some(node_id.0),
				layer_name,
				node_id: Some(node_id.0),
				node_reference: Some(reference.clone()),
				affected_parameters: if params.is_empty() { vec!["effect".into()] } else { params },
				message: format!("Node '{reference}' ({kind}) is outside G2DA v1 vector runtime support."),
				suggested_strategies: vec![
					BakeStrategy::BakeToTextureAtlas {
						reason: "将受特效影响的图层离线烘焙为纹理图集或序列帧贴图".into(),
					},
					BakeStrategy::DegradeToStaticSharedGeometry {
						reason: "忽略着色器/滤镜节点，仅导出底层矢量共享轮廓".into(),
					},
				],
			});
		}

		// Recurse into nested sub-networks.
		if let DocumentNodeImplementation::Network(sub) = &node.implementation {
			report.extend(analyze_network(sub, names, fps_hint));
		}
	}

	report
}

/// Inspect animation metadata for v1 limitations (group opacity, boolean child overrides).
pub fn analyze_animation(animation: &Animation) -> DiagnosticReport {
	let mut report = DiagnosticReport::default();
	let fps_hint = (animation.timebase.fps().p / animation.timebase.fps().q).max(1);

	for (&id, instance) in &animation.instances {
		if let Some(alpha) = instance.opacity
			&& (alpha - 1.0).abs() > f64::EPSILON
		{
			report.push(BakeDiagnostic {
				code: DiagnosticCode::UnsupportedGroupOpacity,
				severity: DiagnosticSeverity::Warning,
				layer_id: instance.layer_id,
				layer_name: Some(format!("instance/{}", id.0)),
				node_id: instance.layer_id,
				node_reference: None,
				affected_parameters: vec!["opacity".into()],
				message: format!("Instance {:?} sets group opacity {alpha:.3}, which G2DA v1 flattens to opaque placement.", id),
				suggested_strategies: vec![
					BakeStrategy::FlattenStyleApproximation {
						fallback: "opaque placement (opacity = 1.0)".into(),
						reason: "将透明度预乘到子图层纯色填充中，或接受不透明放置".into(),
					},
					BakeStrategy::BakeToExposureSequence {
						suggested_fps: fps_hint,
						reason: "若透明度随时间变化且需精确还原，可按帧烘焙曝光序列".into(),
					},
				],
			});
		}
		if instance.parent_definition_id.is_some() {
			for (param_name, value) in &instance.overrides.parameters {
				if matches!(value, ParameterValue::Bool(_)) {
					report.push(BakeDiagnostic {
						code: DiagnosticCode::UnsupportedParameterBinding,
						severity: DiagnosticSeverity::Error,
						layer_id: instance.layer_id,
						layer_name: Some(format!("instance/{}", id.0)),
						node_id: instance.layer_id,
						node_reference: None,
						affected_parameters: vec![param_name.clone()],
						message: format!("Instance {:?} overrides boolean parameter '{param_name}', which G2DA v1 cannot bind on child instances.", id),
						suggested_strategies: vec![
							BakeStrategy::BakeToExposureSequence {
								suggested_fps: fps_hint,
								reason: "将布尔状态切换改写为插槽曝光（Exposure）切换".into(),
							},
							BakeStrategy::DegradeToStaticSharedGeometry {
								reason: "拆分为独立元件或静态共享几何分支".into(),
							},
						],
					});
				}
			}
		}
	}

	report
}

/// Produce a structured diagnostic when a live runtime parameter drives shape/topology changes
/// (beyond G2DA v1 scalar amplitude `scaleBy` bindings).
pub fn diagnose_parameter_dependency(layer_id: Option<u64>, layer_name: impl Into<String>, parameter_name: impl Into<String>, affects_topology: bool, fps_hint: u32) -> BakeDiagnostic {
	let layer_name = layer_name.into();
	let parameter_name = parameter_name.into();
	let mut strategies = Vec::new();
	if affects_topology {
		strategies.push(BakeStrategy::BakeToExposureSequence {
			suggested_fps: fps_hint.max(1),
			reason: format!("参数 '{parameter_name}' 会改变轮廓拓扑，建议按离散状态/帧烘焙为曝光序列"),
		});
		strategies.push(BakeStrategy::DegradeToStaticSharedGeometry {
			reason: format!("冻结 '{parameter_name}' 为默认值并降级为静态共享轮廓"),
		});
	} else {
		strategies.push(BakeStrategy::BakeToMorphTargets {
			parameter: parameter_name.clone(),
			suggested_poses: 3,
			reason: format!("参数 '{parameter_name}' 改变轮廓形状但保持拓扑一致，可预存代表性形状作为 G2DA v1 Morph 目标并按参数混合"),
		});
		strategies.push(BakeStrategy::FitSparseCurveWithLiveScale {
			parameter: parameter_name.clone(),
			time_channel: None,
			reason: format!("若可近似为标量幅度缩放，改为拟合稀疏曲线并通过 scaleBy 绑定 '{parameter_name}'"),
		});
	}
	BakeDiagnostic {
		code: if affects_topology {
			DiagnosticCode::DynamicTopology
		} else {
			DiagnosticCode::NonScalarParameterDependency
		},
		severity: DiagnosticSeverity::Warning,
		layer_id,
		layer_name: Some(layer_name.clone()),
		node_id: layer_id,
		node_reference: None,
		affected_parameters: vec![parameter_name.clone()],
		message: format!(
			"Layer '{layer_name}' depends on live parameter '{parameter_name}' for {}, which exceeds G2DA v1 scalar scaleBy bindings.",
			if affects_topology { "dynamic contour topology" } else { "silhouette deformation" }
		),
		suggested_strategies: strategies,
	}
}
