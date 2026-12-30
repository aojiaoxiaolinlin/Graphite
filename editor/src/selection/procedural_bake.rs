//! Authoring-side procedural baking analysis & periodic curve baking into `.graphite` clips.
//! Keeps original procedural node graphs untouched and editable while producing G2DA v1-compatible
//! sparse curves (preserving live scalar parameters like `wind`) and structured diagnostics.

use super::document::WriteOutcome;
use super::procedural::procedural_node_summaries;
use super::{LayerFill, SelectionError};
use crate::application::Editor;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::messages::prelude::{DocumentMessage, FrontendMessage};
use document_format::animation::{Channel, ClipId, Interpolation, ParameterValue, Sampler, Source, Target};
use kurbo::{CubicBez, ParamCurve, common::solve_itp};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BakeDiagnosticSeverity {
	Info,
	Warning,
	Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BakeDiagnosticCode {
	DynamicTopology,
	UnsupportedBlendMode,
	GradientApproximation,
	UnsupportedEffectNode,
	UnsupportedGroupOpacity,
	UnsupportedParameterBinding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum SuggestedBakeStrategy {
	BakeToExposureSequence { suggested_fps: u32, reason: String },
	DegradeToStaticSharedGeometry { reason: String },
	FlattenStyleApproximation { fallback: String, reason: String },
	BakeToTextureAtlas { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoringBakeDiagnostic {
	pub code: BakeDiagnosticCode,
	pub severity: BakeDiagnosticSeverity,
	pub layer_id: Option<String>,
	pub layer_name: Option<String>,
	pub node_reference: Option<String>,
	pub affected_parameters: Vec<String>,
	pub message: String,
	pub suggested_strategies: Vec<SuggestedBakeStrategy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BakeableProceduralLayer {
	pub layer_id: String,
	pub layer_name: String,
	pub procedural_nodes: Vec<String>,
	pub preserves_editability: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProceduralBakeAnalysis {
	pub document_id: String,
	pub revision: String,
	pub bakeable_layers: Vec<BakeableProceduralLayer>,
	pub diagnostics: Vec<AuthoringBakeDiagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodicFitMode {
	CubicBezier,
	Linear,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BakePeriodicMotion {
	pub document_id: String,
	pub revision: String,
	pub clip_id: ClipId,
	pub target: Target,
	/// Dense `(tick, value)` samples evaluated at unit amplitude (`scale_by = 1.0`).
	pub samples: Vec<(u32, f64)>,
	pub max_error: f64,
	pub mode: PeriodicFitMode,
	#[serde(default)]
	pub time_channel: Option<String>,
	/// Optional live runtime scalar parameter preserved via `Channel.scale_by` (e.g. `"wind"`).
	#[serde(default)]
	pub live_scale_parameter: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BakePeriodicMotionOutcome {
	pub write: WriteOutcome,
	pub sampler_index: usize,
	pub source_sample_count: usize,
	pub key_count: usize,
	pub max_error: f64,
	pub rms_error: f64,
	pub preserved_parameters: Vec<String>,
}

fn normalize_ref(s: &str) -> String {
	s.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn is_bakeable_procedural_ref(reference: &str, name: &str) -> bool {
	let r = normalize_ref(reference);
	let n = normalize_ref(name);
	let matches = |s: &str| s.contains("repeatarray") || s.contains("repeatradial") || s.contains("booleanoperation") || s == "boolean";
	matches(&r) || matches(&n)
}

fn is_unsupported_effect_ref(reference: &str, name: &str) -> Option<&'static str> {
	let combined = format!("{} {}", normalize_ref(reference), normalize_ref(name));
	if combined.contains("gaussianblur") || combined.contains("blur") {
		Some("blur/filter shader")
	} else if combined.contains("noisepattern") || combined.contains("perlin") || combined.contains("simplex") {
		Some("procedural raster shader")
	} else if combined.contains("dropshadow") || combined.contains("glowfilter") {
		Some("post-process effect shader")
	} else if combined.contains("huesaturation") || combined.contains("brightnesscontrast") || combined.contains("levels") || combined.contains("exposure") {
		Some("raster color-adjustment shader")
	} else {
		None
	}
}

fn collect_layers(network: &NodeNetworkInterface, parent: LayerNodeIdentifier, out: &mut Vec<LayerNodeIdentifier>) {
	for child in parent.children(network.document_metadata()) {
		out.push(child);
		collect_layers(network, child, out);
	}
}

fn eval_cubic_segment(t0: f64, v0: f64, t1: f64, v1: f64, handles: [[f64; 2]; 2], t: f64) -> f64 {
	let fraction = (t - t0) / (t1 - t0);
	let [[x1, y1], [x2, y2]] = handles;
	let curve = CubicBez::new((0., 0.), (x1, y1), (x2, y2), (1., 1.));
	let u = solve_itp(|u| curve.eval(u).x - fraction, 0., 1., 1e-12, 1, 0.2, -fraction, 1. - fraction);
	let weight = curve.eval(u).y;
	(1. - weight) * v0 + weight * v1
}

fn fit_cubic_handles(samples: &[(u32, f64)], i0: usize, i1: usize) -> [[f64; 2]; 2] {
	let (t0, v0) = (f64::from(samples[i0].0), samples[i0].1);
	let (t1, v1) = (f64::from(samples[i1].0), samples[i1].1);
	let dt = t1 - t0;
	let dv = v1 - v0;
	if dt <= 0.0 || dv.abs() < 1e-12 {
		return [[1.0 / 3.0, 0.0], [2.0 / 3.0, 1.0]];
	}
	if i1 - i0 >= 3 {
		let mut a11 = 0.0;
		let mut a12 = 0.0;
		let mut a22 = 0.0;
		let mut b1 = 0.0;
		let mut b2 = 0.0;
		for &(tick, val) in &samples[(i0 + 1)..i1] {
			let u = (f64::from(tick) - t0) / dt;
			let omt = 1.0 - u;
			let c1 = 3.0 * omt * omt * u;
			let c2 = 3.0 * omt * u * u;
			let rhs = (val - v0) / dv - u * u * u;
			a11 += c1 * c1;
			a12 += c1 * c2;
			a22 += c2 * c2;
			b1 += c1 * rhs;
			b2 += c2 * rhs;
		}
		let det = a11 * a22 - a12 * a12;
		if det.abs() > 1e-18 {
			let y1 = (a22 * b1 - a12 * b2) / det;
			let y2 = (a11 * b2 - a12 * b1) / det;
			if y1.is_finite() && y2.is_finite() {
				return [[1.0 / 3.0, y1], [2.0 / 3.0, y2]];
			}
		}
	}
	let d0 = (samples[i0 + 1].1 - samples[i0].1) / f64::from(samples[i0 + 1].0 - samples[i0].0);
	let d1 = (samples[i1].1 - samples[i1 - 1].1) / f64::from(samples[i1].0 - samples[i1 - 1].0);
	let y1 = (d0 * dt) / (3.0 * dv);
	let y2 = 1.0 - (d1 * dt) / (3.0 * dv);
	if y1.is_finite() && y2.is_finite() {
		[[1.0 / 3.0, y1], [2.0 / 3.0, y2]]
	} else {
		[[1.0 / 3.0, 1.0 / 3.0], [2.0 / 3.0, 2.0 / 3.0]]
	}
}

fn fit_sparse_sampler(samples: &[(u32, f64)], duration: u32, mode: PeriodicFitMode, max_error: f64, time_channel: Option<String>) -> Result<(Sampler, f64, f64), SelectionError> {
	if samples.len() < 2 || !max_error.is_finite() || max_error <= 0.0 {
		return Err(SelectionError::InvalidParameter("invalid periodic samples or max_error".into()));
	}
	if samples.windows(2).any(|w| w[0].0 >= w[1].0) || samples.iter().any(|&(t, v)| t > duration || !v.is_finite()) {
		return Err(SelectionError::InvalidParameter("sample ticks must be strictly increasing within clip duration".into()));
	}
	let mut knots = vec![0usize];
	for i in 1..(samples.len() - 1) {
		let prev = samples[i].1 - samples[i - 1].1;
		let next = samples[i + 1].1 - samples[i].1;
		if (prev > 0.0 && next <= 0.0) || (prev < 0.0 && next >= 0.0) {
			knots.push(i);
		}
	}
	knots.push(samples.len() - 1);

	let mut idx = 0;
	while idx + 1 < knots.len() {
		let i0 = knots[idx];
		let i1 = knots[idx + 1];
		if i1 - i0 <= 1 {
			idx += 1;
			continue;
		}
		let (t0, v0) = (f64::from(samples[i0].0), samples[i0].1);
		let (t1, v1) = (f64::from(samples[i1].0), samples[i1].1);
		let handles = (mode == PeriodicFitMode::CubicBezier).then(|| fit_cubic_handles(samples, i0, i1));
		let mut worst_idx = None;
		let mut worst_err = 0.0_f64;
		for (offset, &(tick, expected)) in samples[(i0 + 1)..i1].iter().enumerate() {
			let t = f64::from(tick);
			let predicted = match handles {
				Some(h) => eval_cubic_segment(t0, v0, t1, v1, h, t),
				None => {
					let frac = (t - t0) / (t1 - t0);
					(1.0 - frac) * v0 + frac * v1
				}
			};
			let err = (predicted - expected).abs();
			if err > worst_err {
				worst_err = err;
				worst_idx = Some(i0 + 1 + offset);
			}
		}
		if worst_err > max_error
			&& let Some(split) = worst_idx
		{
			knots.insert(idx + 1, split);
		} else {
			idx += 1;
		}
	}

	let keys: Vec<u32> = knots.iter().map(|&i| samples[i].0).collect();
	let values: Vec<f64> = knots.iter().map(|&i| samples[i].1).collect();
	let handles = if mode == PeriodicFitMode::CubicBezier {
		knots.windows(2).map(|w| fit_cubic_handles(samples, w[0], w[1])).collect()
	} else {
		Vec::new()
	};
	let mut measured_max = 0.0_f64;
	let mut sum_sq = 0.0_f64;
	for &(tick, expected) in samples {
		let t = f64::from(tick);
		let right = keys.partition_point(|&k| f64::from(k) <= t);
		let actual = if right == 0 {
			values[0]
		} else if right == keys.len() || t == f64::from(keys[right - 1]) {
			values[right - 1]
		} else {
			let left = right - 1;
			let (t0, v0) = (f64::from(keys[left]), values[left]);
			let (t1, v1) = (f64::from(keys[right]), values[right]);
			match mode {
				PeriodicFitMode::Linear => {
					let frac = (t - t0) / (t1 - t0);
					(1.0 - frac) * v0 + frac * v1
				}
				PeriodicFitMode::CubicBezier => eval_cubic_segment(t0, v0, t1, v1, handles[left], t),
			}
		};
		let err = (actual - expected).abs();
		measured_max = measured_max.max(err);
		sum_sq += err * err;
	}
	let rms = (sum_sq / samples.len() as f64).sqrt();
	let sampler = Sampler {
		keys,
		values,
		interpolation: match mode {
			PeriodicFitMode::CubicBezier => Interpolation::CubicBezier,
			PeriodicFitMode::Linear => Interpolation::Linear,
		},
		handles,
		time_channel,
	};
	Ok((sampler, measured_max, rms))
}

impl Editor {
	/// Inspect the active document for bakeable procedural layers (RepeatArray / Boolean)
	/// and structured diagnostics for effects outside G2DA v1 expressive scope.
	pub fn analyze_procedural_baking(&self) -> Result<ProceduralBakeAnalysis, SelectionError> {
		let (id, document) = self.selection_document()?;
		let snapshot = self.document_snapshot()?;
		let fps_hint = (document.animation.timebase.fps().p / document.animation.timebase.fps().q).max(1);
		let mut bakeable_layers = Vec::new();
		let mut diagnostics = Vec::new();

		let mut all_layers = Vec::new();
		collect_layers(&document.network_interface, LayerNodeIdentifier::ROOT_PARENT, &mut all_layers);

		for layer in all_layers {
			let layer_id = layer.to_node().0.to_string();
			let layer_name = document.network_interface.display_name(&layer.to_node(), &[]);
			let nodes = procedural_node_summaries(layer, false, &document.network_interface);
			let mut bakeable_nodes = Vec::new();
			for node in &nodes {
				if is_bakeable_procedural_ref(&node.reference, &node.name) {
					bakeable_nodes.push(if node.reference.is_empty() { node.name.clone() } else { node.reference.clone() });
				}
				if let Some(kind) = is_unsupported_effect_ref(&node.reference, &node.name) {
					diagnostics.push(AuthoringBakeDiagnostic {
						code: BakeDiagnosticCode::UnsupportedEffectNode,
						severity: BakeDiagnosticSeverity::Warning,
						layer_id: Some(layer_id.clone()),
						layer_name: Some(layer_name.clone()),
						node_reference: Some(node.reference.clone()),
						affected_parameters: vec!["effect".into()],
						message: format!("Layer '{layer_name}' uses '{ref_name}' ({kind}), which exceeds G2DA v1 vector support.", ref_name = node.reference),
						suggested_strategies: vec![
							SuggestedBakeStrategy::BakeToTextureAtlas {
								reason: "将受特效影响的图层离线烘焙为纹理图集/序列帧".into(),
							},
							SuggestedBakeStrategy::DegradeToStaticSharedGeometry {
								reason: "忽略滤镜/着色器节点，降级为纯矢量共享轮廓".into(),
							},
						],
					});
				}
			}
			if !bakeable_nodes.is_empty() {
				bakeable_layers.push(BakeableProceduralLayer {
					layer_id,
					layer_name,
					procedural_nodes: bakeable_nodes,
					preserves_editability: true,
				});
			}
		}

		// Inspect snapshot styles for non-normal blend modes and gradient fills.
		for layer in &snapshot.layers {
			if let Some(mode) = &layer.blend_mode
				&& !mode.eq_ignore_ascii_case("Normal")
			{
				diagnostics.push(AuthoringBakeDiagnostic {
					code: BakeDiagnosticCode::UnsupportedBlendMode,
					severity: BakeDiagnosticSeverity::Warning,
					layer_id: Some(layer.id.clone()),
					layer_name: Some(layer.name.clone()),
					node_reference: None,
					affected_parameters: vec!["blendMode".into()],
					message: format!("Layer '{}' uses blend mode '{mode}', which G2DA v1 flattens to Normal.", layer.name),
					suggested_strategies: vec![
						SuggestedBakeStrategy::FlattenStyleApproximation {
							fallback: "Normal".into(),
							reason: "按 G2DA v1 语义降级为普通叠加".into(),
						},
						SuggestedBakeStrategy::BakeToTextureAtlas {
							reason: "若需保留非普通混合模式，离线烘焙为纹理图集".into(),
						},
					],
				});
			}
			if matches!(layer.fill, LayerFill::Gradient { .. }) {
				diagnostics.push(AuthoringBakeDiagnostic {
					code: BakeDiagnosticCode::GradientApproximation,
					severity: BakeDiagnosticSeverity::Warning,
					layer_id: Some(layer.id.clone()),
					layer_name: Some(layer.name.clone()),
					node_reference: None,
					affected_parameters: vec!["fill".into()],
					message: format!("Layer '{}' uses a gradient fill; G2DA v1 approximates gradients with their midpoint color.", layer.name),
					suggested_strategies: vec![
						SuggestedBakeStrategy::FlattenStyleApproximation {
							fallback: "midpoint solid RGBA8 color".into(),
							reason: "按 G2DA v1 语义取渐变中点纯色".into(),
						},
						SuggestedBakeStrategy::BakeToTextureAtlas {
							reason: "若需保留渐变色带，离线烘焙为纹理图集或拆分为多层纯色共享轮廓".into(),
						},
					],
				});
			}
		}

		// Inspect animation metadata for unsupported group opacity / boolean overrides.
		for (&inst_id, instance) in &document.animation.instances {
			if let Some(alpha) = instance.opacity
				&& (alpha - 1.0).abs() > f64::EPSILON
			{
				diagnostics.push(AuthoringBakeDiagnostic {
					code: BakeDiagnosticCode::UnsupportedGroupOpacity,
					severity: BakeDiagnosticSeverity::Warning,
					layer_id: instance.layer_id.map(|id| id.to_string()),
					layer_name: Some(format!("instance/{}", inst_id.0)),
					node_reference: None,
					affected_parameters: vec!["opacity".into()],
					message: format!("Instance {:?} sets group opacity {alpha:.3}, which G2DA v1 flattens to opaque.", inst_id),
					suggested_strategies: vec![
						SuggestedBakeStrategy::FlattenStyleApproximation {
							fallback: "opaque placement".into(),
							reason: "按 G2DA v1 语义降级为不透明放置或预乘子图层颜色".into(),
						},
						SuggestedBakeStrategy::BakeToExposureSequence {
							suggested_fps: fps_hint,
							reason: "按帧烘焙曝光序列以保留逐帧透明度变化".into(),
						},
					],
				});
			}
			if instance.parent_definition_id.is_some() {
				for (param_name, value) in &instance.overrides.parameters {
					if matches!(value, ParameterValue::Bool(_)) {
						diagnostics.push(AuthoringBakeDiagnostic {
							code: BakeDiagnosticCode::UnsupportedParameterBinding,
							severity: BakeDiagnosticSeverity::Error,
							layer_id: instance.layer_id.map(|id| id.to_string()),
							layer_name: Some(format!("instance/{}", inst_id.0)),
							node_reference: None,
							affected_parameters: vec![param_name.clone()],
							message: format!("Instance {:?} overrides boolean parameter '{param_name}', unsupported on G2DA v1 child instances.", inst_id),
							suggested_strategies: vec![
								SuggestedBakeStrategy::BakeToExposureSequence {
									suggested_fps: fps_hint,
									reason: "改用插槽曝光切换表达布尔状态".into(),
								},
								SuggestedBakeStrategy::DegradeToStaticSharedGeometry {
									reason: "拆分为独立静态共享几何分支".into(),
								},
							],
						});
					}
				}
			}
		}

		Ok(ProceduralBakeAnalysis {
			document_id: id.0.to_string(),
			revision: document.current_hash().to_string(),
			bakeable_layers,
			diagnostics,
		})
	}

	/// Fit a periodic procedural motion into a sparse G2DA v1-compatible `Sampler` + `Channel`
	/// on the target clip, preserving any live scalar parameter (`scale_by`, e.g. `wind`).
	pub fn bake_periodic_motion(&mut self, request: &BakePeriodicMotion) -> Result<(Vec<FrontendMessage>, BakePeriodicMotionOutcome), SelectionError> {
		let (_, document) = self.editable_document(&request.document_id, &request.revision)?;
		let mut next = document.animation.clone();
		let duration = next
			.clips
			.get(&request.clip_id)
			.ok_or_else(|| SelectionError::InvalidParameter("unknown clip_id".into()))?
			.duration
			.get();
		let (sampler, max_error, rms_error) = fit_sparse_sampler(&request.samples, duration, request.mode, request.max_error, request.time_channel.clone())?;
		let key_count = sampler.keys.len();

		let clip = next.clips.get_mut(&request.clip_id).unwrap();
		let sampler_index = clip.timeline.samplers.len();
		clip.timeline.samplers.push(sampler);
		clip.timeline.channels.push(Channel {
			source: Source::Sampler(sampler_index),
			target: request.target.clone(),
			scale_by: request.live_scale_parameter.clone(),
		});

		let delta = next
			.attribute_delta()
			.map_err(|e| SelectionError::InvalidParameter(format!("baked curve failed animation validation: {e}")))?;
		if document.storage().is_none() {
			return Err(SelectionError::InvalidParameter("document storage unavailable".into()));
		}
		let messages = self.handle_message(DocumentMessage::CommitDocumentAttributes {
			deltas: vec![delta],
			action: "Bake Periodic Motion".into(),
		});
		let write = self.write_outcome(Default::default(), false)?;
		let preserved_parameters = request.live_scale_parameter.iter().cloned().collect();
		Ok((
			messages,
			BakePeriodicMotionOutcome {
				write,
				sampler_index,
				source_sample_count: request.samples.len(),
				key_count,
				max_error,
				rms_error,
				preserved_parameters,
			},
		))
	}
}
