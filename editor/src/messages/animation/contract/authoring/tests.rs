use super::*;
use serde_json::{Value, json};

fn commit(edit: Value) -> Value {
	json!({"op":"commit","documentId":"7","revision":"rev-1","requestId":"gesture-42","edit":edit})
}

fn rig(operation: Value) -> Value {
	json!({"domain":"rig","definitionId":1,"operation":operation})
}

fn skin(operation: Value) -> Value {
	json!({"domain":"skin","definitionId":1,"binding":{"slot":"arm","attachment":"sleeve"},"operation":operation})
}

fn symbol(operation: Value) -> Value {
	json!({"domain":"symbol","operation":operation})
}

fn timeline(operation: Value) -> Value {
	json!({"domain":"timeline","operation":operation})
}

fn round_trip(value: Value) -> AuthoringMessage {
	let message: AuthoringMessage = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{e}: {value}"));
	message.validate().unwrap();
	let encoded = serde_json::to_string(&message).unwrap();
	assert_eq!(serde_json::from_str::<AuthoringMessage>(&encoded).unwrap(), message);
	message
}

fn ik() -> Value {
	json!({"root":"arm","mid":"elbow","tip":"hand","target":{"x":"aimX","y":"aimY"},"clockwise":true,"weight":0.75})
}

#[test]
fn each_authoring_operation_round_trips_with_one_document_lock() {
	let surface = json!({"kind":"surface","binding":{"slot":"arm","attachment":"sleeve"},"path":0,"contour":1,"segment":2,"t":0.25});
	let transform = json!({"kind":"transform","joint":"hand","local":{"translation":[5,0]}});
	for edit in [
		rig(json!({"op":"create_joint","joint":{"id":"root"}})),
		rig(json!({"op":"connect_joint","joint":"arm","parent":"root"})),
		rig(json!({"op":"connect_joint","joint":"arm","parent":null})),
		rig(json!({"op":"rename_joint","joint":"arm","name":"上臂"})),
		rig(json!({"op":"delete_joint","joint":"arm"})),
		rig(json!({"op":"set_rest_pose","joint":"arm","rest":{"rotation":1.25,"scale":[-1,1]}})),
		rig(json!({"op":"create_ik","chain":ik(),"targetLocal":[15,2]})),
		rig(json!({"op":"edit_ik","tip":"hand","chain":ik(),"targetLocal":[0,8]})),
		rig(json!({"op":"delete_ik","tip":"hand"})),
		rig(json!({"op":"create_socket","name":"剑尖","binding":transform})),
		rig(json!({"op":"edit_socket","name":"剑尖","binding":surface})),
		rig(json!({"op":"delete_socket","name":"剑尖"})),
		skin(json!({"op":"auto_skin","joints":["arm","elbow"]})),
		skin(json!({"op":"bind_layer","layerId":42,"makeDefault":true})),
		skin(json!({"op":"set_weights","pool":"control_point","rows":[{"index":0,"influences":[{"joint":1,"weight":1}]}]})),
		symbol(json!({"op":"convert_to_symbol","layerIds":[10,42],"name":"剑","origin":[-2,0]})),
		symbol(json!({"op":"place_instance","definitionId":1,"parentLayerId":10,"transform":{}})),
		symbol(json!({"op":"duplicate_instance","instanceId":2,"transform":{"translation":[25,10]}})),
		timeline(json!({"op":"create_clip","definitionId":1,"clipId":101,"duration":24000,"name":"挥剑"})),
		timeline(json!({"op":"delete_clip","clipId":101})),
		timeline(json!({"op":"create_slot","definitionId":1,"slot":"arm","joint":"arm"})),
		timeline(json!({"op":"delete_slot","definitionId":1,"slot":"arm"})),
		timeline(json!({"op":"set_exposure","clipId":101,"exposure":{"slot":"arm","start":0,"end":1000,"attachment":null}})),
		timeline(json!({"op":"remove_exposure","clipId":101,"slot":"arm","start":0,"end":1000})),
		timeline(json!({"op":"create_marker","clipId":101,"marker":{"time":12000,"name":"sword_pass"}})),
		timeline(json!({"op":"delete_marker","clipId":101,"sourceIndex":0})),
	] {
		let message = round_trip(commit(edit));
		let lock = &message.commit().unwrap().transaction;
		assert_eq!(lock.document_id, "7");
		assert_eq!(lock.revision, "rev-1");
		assert_eq!(lock.request_id.as_deref(), Some("gesture-42"));
	}
}

#[test]
fn only_the_coalesced_brush_release_can_enter_history() {
	let edit = skin(json!({"op":"set_weights","pool":"mesh_vertex","rows":[
		{"index":17,"influences":[{"joint":0,"weight":0.25},{"joint":1,"weight":0.75}]},
		{"index":1042,"influences":[{"joint":1,"weight":1}]}
	]}));
	let preview = round_trip(json!({"op":"preview","documentId":"7","revision":"rev-1","edit":edit}));
	let cancel = round_trip(json!({"op":"cancel_preview","documentId":"7"}));
	assert!(preview.commit().is_none() && cancel.commit().is_none());
	let release = round_trip(commit(edit));
	let AuthoringEdit::Skin {
		operation: SkinEdit::SetWeights { rows, .. },
		..
	} = &release.commit().unwrap().edit
	else {
		panic!()
	};
	assert_eq!(rows.len(), 2);
}

#[test]
fn reject_malformed_locks_and_ambiguous_commands() {
	let edit = timeline(json!({"op":"delete_clip","clipId":1}));
	for field in ["documentId", "revision", "requestId"] {
		let mut bad = commit(edit.clone());
		bad[field] = json!(" ");
		assert!(serde_json::from_value::<AuthoringMessage>(bad).unwrap().validate().is_err());
	}
	for bad in [
		json!({"op":"commit","documentId":"7","edit":edit}),
		json!({"op":"cancel_preview","documentId":"7","edit":edit}),
		commit(rig(json!({"op":"connect_joint","joint":"arm"}))),
		commit(timeline(json!({"op":"create_clip","definitionId":1,"clipId":2,"duration":0,"name":"test"}))),
		commit(timeline(json!({"op":"set_exposure","clipId":2,"exposure":{"slot":"arm","start":0,"end":3}}))),
		commit(symbol(json!({"op":"duplicate_instance","instanceId":2,"transform":{},"unexpected":true}))),
	] {
		assert!(serde_json::from_value::<AuthoringMessage>(bad.clone()).is_err(), "{bad}");
	}
}

#[test]
fn invalid_edits_fail_before_consulting_the_document() {
	let mut repeated = ik();
	repeated["mid"] = json!("hand");
	let mut overweight = ik();
	overweight["weight"] = json!(1.01);
	let mut axes = ik();
	axes["target"]["x"] = json!("aimY");
	for edit in [
		rig(json!({"op":"connect_joint","joint":"arm","parent":"arm"})),
		rig(json!({"op":"rename_joint","joint":"arm","name":" "})),
		rig(json!({"op":"create_ik","chain":repeated,"targetLocal":[0,0]})),
		rig(json!({"op":"edit_ik","chain":overweight,"tip":"hand","targetLocal":[0,0]})),
		rig(json!({"op":"create_ik","chain":axes,"targetLocal":[0,0]})),
		rig(json!({"op":"create_socket","name":"tip","binding":{"kind":"surface","binding":{"slot":"a","attachment":"b"},"path":0,"contour":0,"segment":1,"t":-0.1}})),
		skin(json!({"op":"auto_skin","joints":[]})),
		skin(json!({"op":"auto_skin","joints":["arm","arm"]})),
		skin(json!({"op":"bind_layer","layerId":0,"makeDefault":true})),
		skin(json!({"op":"set_weights","pool":"mesh_vertex","rows":[]})),
		symbol(json!({"op":"convert_to_symbol","layerIds":[10,10],"name":"剑","origin":[0,0]})),
		symbol(json!({"op":"place_instance","definitionId":1,"transform":{"scale":[0,1]}})),
		timeline(json!({"op":"remove_exposure","clipId":1,"slot":"a","start":7,"end":7})),
		timeline(json!({"op":"create_marker","clipId":1,"marker":{"time":0,"name":""}})),
	] {
		let message: AuthoringMessage = serde_json::from_value(commit(edit)).unwrap();
		assert!(message.validate().is_err(), "{message:?}");
	}
	assert!(
		RigEdit::SetRestPose {
			joint: "arm".into(),
			rest: LocalTransform {
				rotation: f64::NAN,
				..Default::default()
			}
		}
		.validate()
		.is_err()
	);
	let row = |pairs: &[(u32, f64)]| WeightRow {
		index: 1,
		influences: pairs.iter().map(|&(joint, weight)| Influence { joint, weight }).collect(),
	};
	for rows in [
		vec![row(&[])],
		vec![row(&[(0, 0.99)])],
		vec![row(&[(0, f64::NAN)])],
		vec![row(&[(0, -0.5), (1, 1.5)])],
		vec![row(&[(0, 0.5), (0, 0.5)])],
		vec![row(&[(0, 1.)]), row(&[(1, 1.)])],
	] {
		assert!(SkinEdit::SetWeights { pool: WeightPool::MeshVertex, rows }.validate().is_err());
	}
}
