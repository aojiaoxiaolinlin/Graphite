//! Semantic SVG import with single-undo transactional execution, optional document-space bounds
//! alignment, recursive layer-tree summary, and animation/skinning-friendliness diagnostics.

use super::document::{LayerKind, is_container, layer_kind};
use super::idempotency::{IdempotencyCache, IdempotentRecord};
use super::{SelectionError, layer_id, resolve_layer, transform};
use crate::application::Editor;
use crate::messages::portfolio::document::graph_operation::graph_operation_message_handler::{parse_imported_svg_with_names, usvg_node_makes_layer};
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::messages::prelude::*;
use glam::{DAffine2, DVec2};
use graph_craft::document::NodeId;
use graphene_std::vector::VectorGeometry;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportSvg {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	#[serde(default)]
	pub client_id: Option<String>,
	pub svg: String,
	#[serde(default)]
	pub name: Option<String>,
	#[serde(default)]
	pub artboard_id: Option<String>,
	#[serde(default, alias = "parentId")]
	pub parent_layer_id: Option<String>,
	#[serde(default)]
	pub target_bounds: Option<[[f64; 2]; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSvgOutcome {
	pub document_id: String,
	pub revision: String,
	pub geometry_pending: bool,
	pub root_layer_id: String,
	pub created_layer_ids: Vec<String>,
	pub affected_layer_ids: Vec<String>,
	pub replayed: bool,
	#[serde(default, skip_serializing_if = "HashMap::is_empty")]
	pub refs: HashMap<String, String>,
	pub layer_tree: ImportedSvgLayerNode,
	pub diagnostics: SvgImportDiagnostics,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSvgLayerNode {
	pub id: String,
	pub name: String,
	pub parent_id: Option<String>,
	pub kind: LayerKind,
	/// For vector path layers: whether all subpaths are closed. Omitted for groups and non-path layers.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub closed: Option<bool>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub children: Vec<ImportedSvgLayerNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SvgImportDiagnostics {
	pub path_count: usize,
	pub group_count: usize,
	pub total_anchors: usize,
	pub total_segments: usize,
	pub open_paths: Vec<SvgOpenPathDiagnostic>,
	pub feature_notices: Vec<SvgFeatureNotice>,
	pub skinning_friendly: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SvgOpenPathDiagnostic {
	pub layer_id: String,
	pub name: String,
	pub open_subpath_count: usize,
	pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SvgFeatureNotice {
	pub feature: String,
	pub count: usize,
	pub severity: String,
	pub message: String,
}

pub(super) struct PreparedSvgImport {
	pub(super) root_id: NodeId,
	pub(super) parent: LayerNodeIdentifier,
	pub(super) transform: DAffine2,
	pub(super) name: Option<String>,
	pub(super) feature_notices: Vec<SvgFeatureNotice>,
}

fn resolve_svg_parent(
	artboard_id: Option<&str>,
	parent_layer_id: Option<&str>,
	network: &NodeNetworkInterface,
) -> Result<LayerNodeIdentifier, SelectionError> {
	if parent_layer_id.is_some() && artboard_id.is_some() {
		return Err(SelectionError::InvalidParent);
	}
	if let Some(pid) = parent_layer_id {
		let parent = resolve_layer(network, pid)?;
		if !is_container(parent, network) {
			return Err(SelectionError::InvalidParent);
		}
		if network.selected_nodes().layer_locked(parent, network) {
			return Err(SelectionError::Locked(pid.to_owned()));
		}
		return Ok(parent);
	}
	let mut artboards = LayerNodeIdentifier::ROOT_PARENT
		.children(network.document_metadata())
		.filter(|layer| network.is_artboard(&layer.to_node(), &[]));
	let parent = if let Some(aid) = artboard_id {
		artboards.find(|&layer| layer_id(layer) == aid).ok_or(SelectionError::InvalidArtboard)?
	} else {
		let Some(first) = artboards.next() else {
			return Ok(LayerNodeIdentifier::ROOT_PARENT);
		};
		if artboards.next().is_some() {
			return Err(SelectionError::InvalidArtboard);
		}
		first
	};
	if network.selected_nodes().layer_locked(parent, network) {
		return Err(SelectionError::Locked(layer_id(parent)));
	}
	if !network.is_layer_visible(parent) {
		return Err(SelectionError::InvalidArtboard);
	}
	Ok(parent)
}

fn compute_target_bounds_transform(
	tree: &usvg::Tree,
	target_bounds: [[f64; 2]; 2],
	parent: LayerNodeIdentifier,
	network: &NodeNetworkInterface,
) -> Result<DAffine2, SelectionError> {
	let [[min_x, min_y], [max_x, max_y]] = target_bounds;
	if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() || max_x <= min_x || max_y <= min_y {
		return Err(SelectionError::InvalidSvg("targetBounds must have finite coordinates with max > min".into()));
	}

	let bbox = tree
		.root()
		.abs_bounding_box()
		.ok_or_else(|| SelectionError::InvalidSvg("SVG has no finite visual bounding box for targetBounds alignment".into()))?;
	let src_w = (bbox.right() - bbox.left()) as f64;
	let src_h = (bbox.bottom() - bbox.top()) as f64;
	if !src_w.is_finite() || !src_h.is_finite() || (src_w <= 1e-9 && src_h <= 1e-9) {
		return Err(SelectionError::InvalidSvg("SVG visual bounding box has zero extent".into()));
	}

	let dst_w = max_x - min_x;
	let dst_h = max_y - min_y;
	let scale = if src_w > 1e-9 && src_h > 1e-9 {
		(dst_w / src_w).min(dst_h / src_h)
	} else if src_w > 1e-9 {
		dst_w / src_w
	} else {
		dst_h / src_h
	};
	if !scale.is_finite() || scale <= 0. {
		return Err(SelectionError::InvalidSvg("Unable to compute finite scale for targetBounds".into()));
	}

	let src_center = DVec2::new((bbox.left() + bbox.right()) as f64 * 0.5, (bbox.top() + bbox.bottom()) as f64 * 0.5);
	let dst_center = DVec2::new((min_x + max_x) * 0.5, (min_y + max_y) * 0.5);
	let doc_transform = DAffine2::from_translation(dst_center) * DAffine2::from_scale(DVec2::splat(scale)) * DAffine2::from_translation(-src_center);

	let local_transform = if parent == LayerNodeIdentifier::ROOT_PARENT {
		doc_transform
	} else {
		let parent_to_doc = network.document_metadata().transform_to_document_as_rendered(parent);
		if transform::invertible(parent_to_doc) {
			parent_to_doc.inverse() * doc_transform
		} else {
			doc_transform
		}
	};
	if !local_transform.is_finite() {
		return Err(SelectionError::InvalidSvg("Computed SVG placement transform is not finite".into()));
	}
	Ok(local_transform)
}

fn collect_svg_feature_notices(svg: &str) -> Vec<SvgFeatureNotice> {
	let Ok(doc) = usvg::roxmltree::Document::parse(svg) else {
		return Vec::new();
	};

	let mut filter_count = 0usize;
	let mut mask_count = 0usize;
	let mut script_count = 0usize;
	let mut foreign_object_count = 0usize;
	let mut external_image_count = 0usize;
	let mut clip_path_count = 0usize;
	let mut smil_animation_count = 0usize;

	for node in doc.descendants() {
		if !node.is_element() {
			continue;
		}
		match node.tag_name().name() {
			"filter" => filter_count += 1,
			"mask" => mask_count += 1,
			"script" => script_count += 1,
			"foreignObject" => foreign_object_count += 1,
			"clipPath" => clip_path_count += 1,
			"animate" | "animateTransform" | "animateMotion" | "set" => smil_animation_count += 1,
			"image" => {
				let href = node.attribute("href").or_else(|| node.attribute((XLINK_NAMESPACE, "href"))).map(str::trim);
				if let Some(href) = href
					&& !href.is_empty()
					&& !href.to_ascii_lowercase().starts_with("data:")
				{
					external_image_count += 1;
				}
			}
			_ => {}
		}
	}

	let mut notices = Vec::new();
	if filter_count > 0 {
		notices.push(SvgFeatureNotice {
			feature: "filter".into(),
			count: filter_count,
			severity: "warning".into(),
			message: format!("SVG contains {filter_count} <filter> element(s); SVG filter effects are not imported as editable Graphite nodes"),
		});
	}
	if mask_count > 0 {
		notices.push(SvgFeatureNotice {
			feature: "mask".into(),
			count: mask_count,
			severity: "warning".into(),
			message: format!("SVG contains {mask_count} <mask> element(s); SVG masks are not imported as editable Graphite masks"),
		});
	}
	if script_count > 0 {
		notices.push(SvgFeatureNotice {
			feature: "script".into(),
			count: script_count,
			severity: "warning".into(),
			message: format!("SVG contains {script_count} <script> element(s); scripts are ignored during import"),
		});
	}
	if foreign_object_count > 0 {
		notices.push(SvgFeatureNotice {
			feature: "foreignObject".into(),
			count: foreign_object_count,
			severity: "warning".into(),
			message: format!("SVG contains {foreign_object_count} <foreignObject> element(s); embedded HTML/foreign content is ignored"),
		});
	}
	if external_image_count > 0 {
		notices.push(SvgFeatureNotice {
			feature: "externalImage".into(),
			count: external_image_count,
			severity: "warning".into(),
			message: format!("SVG references {external_image_count} external <image> href(s); external files and URLs are blocked and skipped"),
		});
	}
	if clip_path_count > 0 {
		notices.push(SvgFeatureNotice {
			feature: "clipPath".into(),
			count: clip_path_count,
			severity: "info".into(),
			message: format!("SVG contains {clip_path_count} <clipPath> element(s); check clipped layers if exact silhouette masking is needed"),
		});
	}
	if smil_animation_count > 0 {
		notices.push(SvgFeatureNotice {
			feature: "smilAnimation".into(),
			count: smil_animation_count,
			severity: "info".into(),
			message: format!("SVG contains {smil_animation_count} SMIL animation element(s); use Graphite's timeline/rig tools for animation"),
		});
	}
	notices
}

pub(super) fn prepare_svg_import(
	svg: &str,
	name: Option<&str>,
	artboard_id: Option<&str>,
	parent_layer_id: Option<&str>,
	target_bounds: Option<[[f64; 2]; 2]>,
	client_id: Option<&str>,
	network: &NodeNetworkInterface,
	geometry_pending: bool,
) -> Result<PreparedSvgImport, SelectionError> {
	if svg.trim().is_empty() {
		return Err(SelectionError::InvalidSvg("SVG content must not be empty".into()));
	}
	if let Some(cid) = client_id
		&& cid.trim().is_empty()
	{
		return Err(SelectionError::InvalidReference(cid.to_owned()));
	}
	let normalized_name = match name {
		Some(n) if n.trim().is_empty() => return Err(SelectionError::InvalidSvg("name must be nonempty when provided".into())),
		Some(n) => Some(n.to_owned()),
		None => None,
	};

	let (tree, _names) = parse_imported_svg_with_names(svg).map_err(|e| SelectionError::InvalidSvg(format!("SVG parsing failed: {e}")))?;
	if !tree.root().children().iter().any(usvg_node_makes_layer) {
		return Err(SelectionError::InvalidSvg("SVG contains no importable geometry or visible elements".into()));
	}

	let parent = resolve_svg_parent(artboard_id, parent_layer_id, network)?;
	if parent != LayerNodeIdentifier::ROOT_PARENT && geometry_pending {
		return Err(SelectionError::GeometryPending);
	}

	let transform = match target_bounds {
		Some(bounds) => compute_target_bounds_transform(&tree, bounds, parent, network)?,
		None => DAffine2::IDENTITY,
	};

	let feature_notices = collect_svg_feature_notices(svg);

	Ok(PreparedSvgImport {
		root_id: NodeId::new(),
		parent,
		transform,
		name: normalized_name,
		feature_notices,
	})
}

fn read_layer_vector_geometry(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> Option<VectorGeometry> {
	if let Some((_, Some(modification))) = network.layer_path_node(layer) {
		let mut geometry = VectorGeometry::default();
		modification.apply(&mut geometry.vector, &mut geometry.paths);
		return Some(geometry);
	}
	network.compute_modified_vector(layer)
}

pub(super) fn collect_imported_layer_ids(root: LayerNodeIdentifier, network: &NodeNetworkInterface) -> Vec<String> {
	let metadata = network.document_metadata();
	let mut ids = Vec::new();
	fn walk(layer: LayerNodeIdentifier, metadata: &crate::messages::portfolio::document::utility_types::document_metadata::DocumentMetadata, ids: &mut Vec<String>) {
		ids.push(layer_id(layer));
		for child in layer.children(metadata) {
			walk(child, metadata, ids);
		}
	}
	walk(root, metadata, &mut ids);
	ids
}

fn inspect_imported_svg_tree(
	root: LayerNodeIdentifier,
	network: &NodeNetworkInterface,
	feature_notices: Vec<SvgFeatureNotice>,
) -> (ImportedSvgLayerNode, Vec<String>, SvgImportDiagnostics) {
	let mut created_layer_ids = Vec::new();
	let mut diagnostics = SvgImportDiagnostics {
		feature_notices,
		..Default::default()
	};

	fn build_node(
		layer: LayerNodeIdentifier,
		network: &NodeNetworkInterface,
		created_layer_ids: &mut Vec<String>,
		diagnostics: &mut SvgImportDiagnostics,
	) -> ImportedSvgLayerNode {
		let metadata = network.document_metadata();
		let id = layer_id(layer);
		let name = network.display_name(&layer.to_node(), &[]);
		let parent_id = layer.parent(metadata).filter(|&p| p != LayerNodeIdentifier::ROOT_PARENT).map(layer_id);
		let kind = layer_kind(layer, network);
		created_layer_ids.push(id.clone());

		let closed = match kind {
			LayerKind::Group => {
				diagnostics.group_count += 1;
				None
			}
			LayerKind::Layer => {
				if let Some(geometry) = read_layer_vector_geometry(layer, network) {
					diagnostics.path_count += 1;
					diagnostics.total_anchors += geometry.anchors().count();
					diagnostics.total_segments += geometry.segment_iter().count();
					let open_subpaths = geometry.paths.iter_element_values().filter(|p| !p.is_closed()).count();
					let is_closed = !geometry.paths.is_empty() && open_subpaths == 0;
					if open_subpaths > 0 {
						diagnostics.open_paths.push(SvgOpenPathDiagnostic {
							layer_id: id.clone(),
							name: name.clone(),
							open_subpath_count: open_subpaths,
							message: format!("Layer '{name}' has {open_subpaths} open subpath(s); automatic skinning requires closed contours"),
						});
					}
					Some(is_closed)
				} else {
					None
				}
			}
			LayerKind::Artboard => None,
		};

		let children = layer
			.children(metadata)
			.map(|child| build_node(child, network, created_layer_ids, diagnostics))
			.collect();

		ImportedSvgLayerNode {
			id,
			name,
			parent_id,
			kind,
			closed,
			children,
		}
	}

	let layer_tree = build_node(root, network, &mut created_layer_ids, &mut diagnostics);
	diagnostics.skinning_friendly = diagnostics.open_paths.is_empty() && diagnostics.path_count > 0;
	(layer_tree, created_layer_ids, diagnostics)
}

impl Editor {
	/// Import an SVG string into editable native Graphite vector layers in a single undo transaction,
	/// preserving semantic layer names and returning the created layer hierarchy + animation/skinning diagnostics.
	pub fn import_svg(&mut self, request: &ImportSvg) -> Result<(Vec<FrontendMessage>, ImportSvgOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(replayed) = self.check_idempotent_svg(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), replayed));
		}

		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(doc_id);
		let prepared = prepare_svg_import(
			&request.svg,
			request.name.as_deref(),
			request.artboard_id.as_deref(),
			request.parent_layer_id.as_deref(),
			request.target_bounds,
			request.client_id.as_deref(),
			&document.network_interface,
			geometry_pending,
		)?;

		let root_id = prepared.root_id;
		let frontend = self.handle_message(Message::Batched {
			messages: Box::new([
				DocumentMessage::StartTransaction.into(),
				DocumentMessage::NameInteraction { action: "Imported SVG".into() }.into(),
				GraphOperationMessage::NewSvg {
					id: root_id,
					svg: request.svg.clone(),
					name: prepared.name,
					transform: prepared.transform,
					parent: prepared.parent,
					insert_index: 0,
					center: false,
				}
				.into(),
				DocumentMessage::EndTransaction.into(),
			]),
		});

		let (doc_id, document) = self.selection_document()?;
		let root_layer = LayerNodeIdentifier::new_unchecked(root_id);
		let (layer_tree, created_layer_ids, diagnostics) = inspect_imported_svg_tree(root_layer, &document.network_interface, prepared.feature_notices);
		let root_layer_id = root_id.0.to_string();
		let mut refs = HashMap::new();
		if let Some(cid) = &request.client_id {
			refs.insert(cid.clone(), root_layer_id.clone());
		}

		let outcome = ImportSvgOutcome {
			document_id: doc_id.0.to_string(),
			revision: document.current_hash().to_string(),
			geometry_pending: self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(doc_id),
			root_layer_id,
			affected_layer_ids: created_layer_ids.clone(),
			created_layer_ids: created_layer_ids.clone(),
			replayed: false,
			refs: refs.clone(),
			layer_tree,
			diagnostics,
		};

		if let Some(req_id) = request_id {
			self.idempotency.insert_svg_import(
				doc_id,
				req_id.to_owned(),
				IdempotentRecord {
					affected_layer_ids: created_layer_ids.clone(),
					created_layer_ids,
					refs,
				},
				Arc::new(outcome.clone()),
			);
		}

		Ok((frontend, outcome))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::selection::{BatchDocumentOps, DocumentLayerEdit, DocumentOp};
	use crate::test_utils::test_prelude::*;

	const CHINESE_SWORD_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" viewBox="0 0 200 300" width="200" height="300">
		<defs>
			<linearGradient id="bladeGrad" x1="0" y1="0" x2="0" y2="1">
				<stop offset="0%" stop-color="#e3f2fd"/>
				<stop offset="100%" stop-color="#607d8b"/>
			</linearGradient>
		</defs>
		<g id="短剑">
			<path id="剑身" d="M 100 20 L 116 180 L 84 180 Z" fill="url(#bladeGrad)" stroke="#263238" stroke-width="2"/>
			<rect data-name="护手" x="55" y="180" width="90" height="18" fill="#d4af37" stroke="#5d4037" stroke-width="2"/>
			<path id="handle_raw" inkscape:label="剑柄" d="M 90 198 L 110 198 L 110 270 L 90 270 Z" fill="#5d4037"/>
		</g>
	</svg>"##;

	fn find_node<'a>(node: &'a ImportedSvgLayerNode, name: &str) -> Option<&'a ImportedSvgLayerNode> {
		if node.name == name {
			return Some(node);
		}
		node.children.iter().find_map(|c| find_node(c, name))
	}

	#[tokio::test]
	async fn import_svg_preserves_chinese_semantic_names_bounds_undo_and_idempotency() {
		let mut test_editor = EditorTestUtils::create();
		test_editor.new_document().await;
		let snap0 = test_editor.editor.document_snapshot().unwrap();
		let initial_layer_count = snap0.layers.len();

		let request = ImportSvg {
			document_id: snap0.document_id.clone(),
			revision: snap0.revision.clone(),
			request_id: Some("svg-sword-1".into()),
			client_id: Some("swordRoot".into()),
			svg: CHINESE_SWORD_SVG.into(),
			name: Some("短剑根组".into()),
			artboard_id: None,
			parent_layer_id: None,
			target_bounds: Some([[100., 50.], [300., 350.]]),
		};

		let (_, outcome) = test_editor.editor.import_svg(&request).unwrap();
		assert!(!outcome.replayed);
		assert_eq!(outcome.layer_tree.name, "短剑根组");
		assert_eq!(outcome.refs.get("swordRoot"), Some(&outcome.root_layer_id));

		let sword_group = find_node(&outcome.layer_tree, "短剑").expect("group '短剑' should exist");
		assert_eq!(sword_group.kind, LayerKind::Group);
		let blade = find_node(&outcome.layer_tree, "剑身").expect("path '剑身' should exist");
		let guard = find_node(&outcome.layer_tree, "护手").expect("rect data-name '护手' should exist");
		let handle = find_node(&outcome.layer_tree, "剑柄").expect("inkscape:label '剑柄' should exist");
		assert_eq!(blade.closed, Some(true));
		assert_eq!(guard.closed, Some(true));
		assert_eq!(handle.closed, Some(true));

		assert_eq!(outcome.diagnostics.path_count, 3);
		assert!(outcome.diagnostics.group_count >= 2);
		assert!(outcome.diagnostics.total_anchors >= 11);
		assert!(outcome.diagnostics.total_segments >= 11);
		assert!(outcome.diagnostics.open_paths.is_empty());
		assert!(outcome.diagnostics.feature_notices.is_empty());
		assert!(outcome.diagnostics.skinning_friendly);

		// Idempotent replay with identical requestId must not duplicate layers.
		let snap1 = test_editor.editor.document_snapshot().unwrap();
		let (_, replayed) = test_editor.editor.import_svg(&request).unwrap();
		assert!(replayed.replayed);
		assert_eq!(replayed.root_layer_id, outcome.root_layer_id);
		assert_eq!(replayed.layer_tree, outcome.layer_tree);
		assert_eq!(replayed.diagnostics, outcome.diagnostics);
		assert_eq!(test_editor.editor.document_snapshot().unwrap().layers.len(), snap1.layers.len());

		// Stale revision with a new requestId must fail with StaleDocument and add no history.
		let stale_req = ImportSvg {
			revision: snap0.revision.clone(),
			request_id: Some("svg-sword-stale".into()),
			..request.clone()
		};
		assert_eq!(test_editor.editor.import_svg(&stale_req).unwrap_err(), SelectionError::StaleDocument);

		// Single-step undo restores pre-import state; redo restores imported layers.
		test_editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(test_editor.editor.document_snapshot().unwrap().layers.len(), initial_layer_count);

		test_editor.handle_message(DocumentMessage::Redo).await;
		assert_eq!(test_editor.editor.document_snapshot().unwrap().layers.len(), snap1.layers.len());
	}

	#[tokio::test]
	async fn import_svg_reports_open_paths_and_ignored_features_and_rejects_invalid_without_history() {
		let mut test_editor = EditorTestUtils::create();
		test_editor.new_document().await;
		let snap0 = test_editor.editor.document_snapshot().unwrap();

		// Invalid SVG, empty SVG, and invalid targetBounds must all fail before writing and leave can_undo == false.
		for (svg, bounds) in [
			("<svg><broken", None),
			(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"></svg>"#, None),
			(CHINESE_SWORD_SVG, Some([[100., 100.], [50., 200.]])),
		] {
			let err = test_editor
				.editor
				.import_svg(&ImportSvg {
					document_id: snap0.document_id.clone(),
					revision: snap0.revision.clone(),
					request_id: None,
					client_id: None,
					svg: svg.into(),
					name: None,
					artboard_id: None,
					parent_layer_id: None,
					target_bounds: bounds,
				})
				.unwrap_err();
			assert!(matches!(err, SelectionError::InvalidSvg(_)), "expected InvalidSvg, got {err:?}");
			assert!(!test_editor.active_document().can_undo(), "failed import_svg must not create undo history");
		}

		// SVG with open path + <filter> + <mask> + <script> + <foreignObject> + external <image>.
		let noisy_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200">
			<defs>
				<filter id="glow"><feGaussianBlur stdDeviation="3"/></filter>
				<mask id="m"><rect width="200" height="200" fill="white"/></mask>
			</defs>
			<script>console.log("ignored")</script>
			<foreignObject width="50" height="20"><div>ignored</div></foreignObject>
			<image href="file:///etc/passwd.png" width="40" height="40"/>
			<path id="开放描边" d="M 10 10 L 90 10 L 90 90" fill="none" stroke="#ff0000" stroke-width="3" filter="url(#glow)"/>
			<path id="闭合轮廓" d="M 110 110 L 180 110 L 180 180 L 110 180 Z" fill="#00aa55"/>
		</svg>"##;

		let (_, outcome) = test_editor
			.editor
			.import_svg(&ImportSvg {
				document_id: snap0.document_id.clone(),
				revision: snap0.revision.clone(),
				request_id: None,
				client_id: None,
				svg: noisy_svg.into(),
				name: Some("诊断测试".into()),
				artboard_id: None,
				parent_layer_id: None,
				target_bounds: None,
			})
			.unwrap();

		assert_eq!(outcome.diagnostics.path_count, 2);
		assert!(!outcome.diagnostics.skinning_friendly);
		assert_eq!(outcome.diagnostics.open_paths.len(), 1);
		assert_eq!(outcome.diagnostics.open_paths[0].name, "开放描边");

		let features: Vec<&str> = outcome.diagnostics.feature_notices.iter().map(|n| n.feature.as_str()).collect();
		for expected in ["filter", "mask", "script", "foreignObject", "externalImage"] {
			assert!(features.contains(&expected), "expected feature notice '{expected}', got {features:?}");
		}

		let open_node = find_node(&outcome.layer_tree, "开放描边").unwrap();
		assert_eq!(open_node.closed, Some(false));
		let closed_node = find_node(&outcome.layer_tree, "闭合轮廓").unwrap();
		assert_eq!(closed_node.closed, Some(true));
	}

	#[tokio::test]
	async fn apply_document_batch_supports_import_svg_with_refs_and_single_undo() {
		let mut test_editor = EditorTestUtils::create();
		test_editor.new_document().await;
		let snap0 = test_editor.editor.document_snapshot().unwrap();
		let initial_count = snap0.layers.len();

		let (_, outcome) = test_editor
			.editor
			.apply_document_batch(&BatchDocumentOps {
				document_id: snap0.document_id.clone(),
				revision: snap0.revision.clone(),
				request_id: Some("batch-svg-1".into()),
				operations: vec![
					DocumentOp::ImportSvg {
						client_id: Some("importedSword".into()),
						svg: CHINESE_SWORD_SVG.into(),
						name: Some("批次短剑".into()),
						artboard_id: None,
						parent_layer_id: None,
						target_bounds: Some([[0., 0.], [200., 300.]]),
					},
					DocumentOp::EditLayers {
						edits: vec![DocumentLayerEdit {
							layer_id: "$importedSword".into(),
							name: Some("批次短剑-已重命名".into()),
							..Default::default()
						}],
					},
				],
			})
			.unwrap();

		let root_id = outcome.refs.get("importedSword").expect("clientId ref should be recorded");
		let snap1 = test_editor.editor.document_snapshot().unwrap();
		let root_layer = snap1.layers.iter().find(|l| l.id == *root_id).expect("root layer should exist");
		assert_eq!(root_layer.name, "批次短剑-已重命名");
		assert!(snap1.layers.iter().any(|l| l.name == "剑身"));
		assert!(snap1.layers.iter().any(|l| l.name == "护手"));
		assert!(snap1.layers.iter().any(|l| l.name == "剑柄"));

		// Single-step undo reverts the entire batch (both ImportSvg and EditLayers).
		test_editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(test_editor.editor.document_snapshot().unwrap().layers.len(), initial_count);
	}
}
