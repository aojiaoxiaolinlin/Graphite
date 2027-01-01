//! Exercise the public editor operations, including save/reopen, without a native-driver subprocess.
use graph_craft::application_io::PlatformApplicationIo;
use graph_craft::application_io::resource::HashMapResourceStorage;
use graphene_cli::TokioSpawner;
use graphite_editor::application::{Editor, Environment, Host, Platform};
use graphite_editor::builder::{Builder, EditorBuilder, RuntimeBuilder};
use graphite_editor::document_store::MemoryStore;
use graphite_editor::messages::prelude::*;
use graphite_editor::node_graph_executor::NodeRuntime;
use graphite_editor::selection::WriteOutcome;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Notify;

pub struct Studio {
	pub editor: Editor,
	runtime: NodeRuntime,
	wake: Arc<Notify>,
}

impl Studio {
	pub async fn new() -> Self {
		let wake = Arc::new(Notify::new());
		let editor_wake = wake.clone();
		let runtime_wake = wake.clone();
		let (mut editor, runtime) = Builder::new()
			.with_editor(
				EditorBuilder::new()
					.with_wake(move || editor_wake.notify_one())
					.with_environment(Environment {
						platform: Platform::Desktop,
						host: if cfg!(windows) { Host::Windows } else { Host::Linux },
						url: "https://editor.graphite.art/",
					})
					.with_resource_storage(Arc::new(HashMapResourceStorage::new()))
					.with_document_store(Arc::new(MemoryStore::default())),
			)
			.with_runtime(
				RuntimeBuilder::new()
					.with_wake(move || runtime_wake.notify_one())
					.with_application_io(PlatformApplicationIo::new().await),
			)
			.with_spawner(TokioSpawner::default())
			.with_random_seed(15)
			.build();
		editor.handle_message(PortfolioMessage::Init);
		editor.handle_message(ViewportMessage::Update {
			x: 0.,
			y: 0.,
			width: 512.,
			height: 512.,
			scale: 1.,
			inset: (0., 0.),
		});
		let mut studio = Self { editor, runtime, wake };
		studio.editor.handle_message(PortfolioMessage::NewDocumentWithName { name: "Swing".into() });
		studio.settle().await;
		studio
	}

	pub(super) async fn settle(&mut self) {
		loop {
			if let Ok(snapshot) = self.editor.document_snapshot() {
				if snapshot.geometry_pending {
					self.runtime.update();
					self.runtime.run().await;
				} else if self.editor.active_document().unwrap().1.storage().is_some() {
					return;
				}
			}
			tokio::task::yield_now().await;
			self.wake.notified().await;
			self.editor.handle_message(Message::Wake);
		}
	}

	pub async fn save(&mut self) -> Vec<u8> {
		self.settle().await;
		let mut messages = self.editor.handle_message(DocumentMessage::SaveDocumentAs);
		loop {
			for message in messages {
				if let FrontendMessage::TriggerSaveDocument { content, .. } = message {
					self.editor.handle_message(DocumentMessage::SavedDocument { path: None });
					return content.to_vec();
				}
			}
			self.wake.notified().await;
			messages = self.editor.handle_message(Message::Wake);
		}
	}

	pub async fn reopen(&mut self, content: Vec<u8>) {
		let before = self.editor.read_timeline().unwrap().animation.clone();
		let id = self.editor.active_document().unwrap().0;
		self.editor.handle_message(PortfolioMessage::OpenDocumentFile {
			document_name: None,
			document_path: None,
			content,
			fresh_identity: true,
		});
		while self.editor.active_document().is_none_or(|(active, _)| active == id) {
			self.wake.notified().await;
			self.editor.handle_message(Message::Wake);
		}
		self.settle().await;
		assert_eq!(&before, self.editor.read_timeline().unwrap().animation);
	}

	pub(super) fn request<T: serde::de::DeserializeOwned>(&self, mut body: Value) -> T {
		let snapshot = self.editor.document_snapshot().unwrap();
		body["documentId"] = json!(snapshot.document_id);
		body["revision"] = json!(snapshot.revision);
		serde_json::from_value(body).unwrap()
	}

	pub async fn symbol(&mut self, operation: Value) -> WriteOutcome {
		let request = self.request(json!({"operation":operation}));
		let (_, result) = self.editor.edit_symbol(&request).unwrap();
		self.settle().await;
		result
	}

	pub async fn timeline(&mut self, operations: Value) {
		let request = self.request(json!({"operations":operations}));
		self.editor.edit_timeline(&request).unwrap();
		self.settle().await;
	}

	pub(super) async fn group(&mut self, name: &str, drawings: &[&str]) -> Group {
		let shapes: Vec<_> = drawings
			.iter()
			.map(|&id| {
				let mut geometry = json!({"type":"path", "start":[5,0], "closed":true,"segments":[
					{"type":"line","to":[0,1]}, {"type":"line","to":[0,-1]}
				]});
				if id == "smear" {
					geometry["segments"][0] = json!({"type":"quadratic","control":[3,3],"to":[0,1]});
				}
				if id == "fire" {
					geometry["segments"][1] = json!({"type":"cubic","control1":[-1,1],"control2":[-2,-1],"to":[0,-1]});
				}
				json!({"name":"ink", "clientId":id, "fill":"#81e6ee", "geometry":geometry})
			})
			.collect();
		let refs: Vec<_> = drawings.iter().map(|name| format!("${name}")).collect();
		self.create_group(json!([{"op":"createShapes","shapes":shapes},
			{"op":"groupLayers","clientId":"group","name":name,"layerIds":refs}]))
			.await
	}

	pub(super) async fn create_group(&mut self, operations: Value) -> Group {
		let batch = self.request(json!({"operations":operations}));
		let (_, result) = self.editor.apply_document_batch(&batch).unwrap();
		self.settle().await;
		let layer = result.refs["group"].clone();
		let def = self.symbol(json!({"op":"createDefinition","layerId":layer,"origin":[1,0]})).await;
		Group {
			id: def.refs["definitionId"].parse().unwrap(),
			layer,
			layers: result.refs,
		}
	}

	async fn place(&mut self, group: &Group, parent: Option<&Group>, x: f64) -> u64 {
		let instance = self
			.symbol(json!({"op":"placeInstance", "definitionId":group.id.to_string(),
			"parentId":parent.map(|group| &group.layer), "transform":{"translation":[x,0]}}))
			.await;
		instance.refs["instanceId"].parse().unwrap()
	}
}

pub(super) struct Group {
	id: u64,
	layer: String,
	layers: std::collections::HashMap<String, String>,
}

impl Group {
	pub(super) fn drawing(&self, name: &str) -> u64 {
		self.layers[name].parse().unwrap()
	}
}

pub struct Swing {
	pub actors: [u64; 2],
	pub path: [u64; 3],
	pub definitions: [u64; 4],
	pub steel: u64,
}

pub async fn swing(studio: &mut Studio) -> Swing {
	let hero = studio.group("character", &["sleeve", "smear"]).await;
	let hand = studio.group("hand", &["glove"]).await;
	let sword = studio.group("sword", &["steel", "fire"]).await;
	bind(studio, hero, hand, sword, 2).await
}

pub(super) async fn bind(studio: &mut Studio, hero: Group, hand: Group, sword: Group, sword_paths: usize) -> Swing {
	let glow = studio.group("glow", &["lit"]).await;
	let light = studio.place(&glow, Some(&sword), 0.).await;
	let weapon = studio.place(&sword, Some(&hand), 0.).await;
	let grip = studio.place(&hand, Some(&hero), 10.).await;
	let left = studio.place(&hero, None, 0.).await;
	let right = studio.place(&hero, None, 100.).await;
	let still = super::export(&studio.save().await);
	let static_frame = still.instance().sample("scene", 0.).unwrap();
	for id in [left, right] {
		let placed = super::pose(&static_frame, id, &[grip, weapon]);
		assert_eq!(placed.definition, sword.id.to_string());
		assert_eq!(placed.slots().len(), 1);
		assert_eq!(placed.slots()[0].paths.len(), sword_paths);
	}
	studio
		.timeline(json!([
			{"op":"setRig","definitionId":hero.id,"rig":{
				"parameters":{"wind":{"type":"scalar","default":1,"range":[0,2]}},
				"joints":[{"id":"arm","rest":{"translation":[2,3]}}],
				"slots":[{"id":"armArt","joint":"arm","defaultAttachment":"sleeve","attachments":{"sleeve":hero.drawing("sleeve"),"smear":hero.drawing("smear")}}]}},
			{"op":"setRig","definitionId":hand.id,"rig":{"parameters":{"tilt":{"type":"scalar","default":0}},
				"slots":[{"id":"handArt","defaultAttachment":"glove","attachments":{"glove":hand.drawing("glove")}}]}},
			{"op":"setRig","definitionId":sword.id,"rig":{
				"parameters":{"flameTilt":{"type":"scalar","default":0}},
				"joints":[{"id":"tip","parent":"blade","rest":{"translation":[6,0]}},{"id":"blade","rest":{"translation":[1,0]}},{"id":"flame","parent":"blade","rest":{"translation":[4,0]}}],
				"slots":[{"id":"fireArt","joint":"flame","defaultAttachment":"fire","attachments":{"fire":sword.drawing("fire")}},
				{"id":"bladeArt","joint":"blade","defaultAttachment":"steel","attachments":{"steel":sword.drawing("steel")}}]}},
			{"op":"setRig","definitionId":glow.id,"rig":{"slots":[{"id":"light","attachments":{"lit":glow.drawing("lit")}}]}},
			{"op":"putClip","clipId":101,"clip":{"definitionId":hero.id,"name":"swing","duration":24000,
				"samplers":[{"keys":[0,11000,12000,24000],"values":[-1,-0.08333333333333333,0,1],"interpolation":"linear"},
				{"keys":[0,12000,24000],"values":[0,0.25,0],"interpolation":"linear","timeChannel":"flame"}],
				"channels":[{"source":{"sampler":0},"target":{"kind":"joint","joint":"arm","property":"rotation"}},
				{"source":{"sampler":1},"target":{"kind":"parameter","instance":grip,"name":"tilt"},"scaleBy":"wind"}],
				"exposures":[{"slot":"armArt","start":12000,"end":14000,"attachment":"smear"}],
				"children":[{"instance":grip,"clip":102,"joint":"arm"}],"markers":[{"time":12000,"name":"sword_pass"}]}},
			{"op":"putClip","clipId":102,"clip":{"definitionId":hand.id,"name":"grip","duration":24000,
				"channels":[{"source":{"parameter":"tilt"},"target":{"kind":"parameter","instance":weapon,"name":"flameTilt"}}],"children":[{"instance":weapon,"clip":103}]}},
			{"op":"putClip","clipId":103,"clip":{"definitionId":sword.id,"name":"sword","duration":24000,
				"channels":[{"source":{"parameter":"flameTilt"},"target":{"kind":"joint","joint":"flame","property":"rotation"}}],
				"children":[{"instance":light,"clip":104,"start":8000,"offset":1000,"mode":"loop","timeChannel":"glow"}]}},
			{"op":"putClip","clipId":104,"clip":{"definitionId":glow.id,"name":"glow","duration":6000,
				"exposures":[{"slot":"light","start":4000,"end":6000,"attachment":"lit"}]}},
			{"op":"bindInstance","instanceId":left,"clipId":101},{"op":"bindInstance","instanceId":right,"clipId":101},
			{"op":"setOverrides","instanceId":right,"parameters":{"wind":2}}
		]))
		.await;
	Swing {
		actors: [left, right],
		path: [grip, weapon, light],
		definitions: [hero.id, hand.id, sword.id, glow.id],
		steel: sword.drawing("steel"),
	}
}
