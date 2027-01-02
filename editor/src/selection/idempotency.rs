//! Session-scoped idempotency cache so retried writes return their original outcome instead of duplicating edits.

use super::SelectionError;
use crate::messages::prelude::DocumentId;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX_CACHE_ENTRIES: usize = 512;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdempotentRecord {
	pub created_layer_ids: Vec<String>,
	pub affected_layer_ids: Vec<String>,
	#[serde(default, skip_serializing_if = "HashMap::is_empty")]
	pub refs: HashMap<String, String>,
}

#[derive(Debug)]
pub(super) enum Cached {
	Edit(IdempotentRecord),
	Proposal(Arc<super::timeline::Inbetween>),
}

#[derive(Debug, Default)]
pub(crate) struct IdempotencyCache {
	entries: HashMap<(DocumentId, String), Cached>,
	svg_imports: HashMap<(DocumentId, String), Arc<super::svg::ImportSvgOutcome>>,
	order: VecDeque<(DocumentId, String)>,
}

impl IdempotencyCache {
	pub(crate) fn validate_request_id(request_id: Option<&str>) -> Result<Option<&str>, SelectionError> {
		match request_id {
			None => Ok(None),
			Some(id) if id.trim().is_empty() => Err(SelectionError::InvalidRequestId),
			Some(id) => Ok(Some(id)),
		}
	}

	pub(super) fn get(&self, document_id: DocumentId, request_id: &str) -> Option<&Cached> {
		self.entries.get(&(document_id, request_id.to_owned()))
	}

	pub(super) fn get_svg_import(&self, document_id: DocumentId, request_id: &str) -> Option<&Arc<super::svg::ImportSvgOutcome>> {
		self.svg_imports.get(&(document_id, request_id.to_owned()))
	}

	pub(crate) fn insert(&mut self, document_id: DocumentId, request_id: String, record: IdempotentRecord) {
		self.svg_imports.remove(&(document_id, request_id.clone()));
		self.cache(document_id, request_id, Cached::Edit(record));
	}

	pub(super) fn insert_svg_import(&mut self, document_id: DocumentId, request_id: String, record: IdempotentRecord, outcome: Arc<super::svg::ImportSvgOutcome>) {
		let key = (document_id, request_id.clone());
		self.cache(document_id, request_id, Cached::Edit(record));
		self.svg_imports.insert(key, outcome);
	}

	pub(super) fn cache(&mut self, document_id: DocumentId, request_id: String, record: Cached) {
		let key = (document_id, request_id);
		if !self.entries.contains_key(&key) {
			if self.order.len() >= MAX_CACHE_ENTRIES
				&& let Some(oldest) = self.order.pop_front()
			{
				self.entries.remove(&oldest);
				self.svg_imports.remove(&oldest);
			}
			self.order.push_back(key.clone());
		}
		self.entries.insert(key, record);
	}
}
