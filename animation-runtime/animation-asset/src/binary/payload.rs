//! Blocks share definition, clip, slot and attachment order. Counts occur once in
//! the owning block. Stream records into their final positions without ID joins.
use super::{ADVANCED, ART, BLOCKS, BinaryError, Blocks, EVENTS, INDEX, MESH, Precision, RIG, Result, TRACKS};
use crate::{Asset, Attachment, Clip, Definition, Key, Sampler, Slot, VERSION};
use borsh::{BorshDeserialize, BorshSerialize};
use std::io;

fn count(len: usize) -> io::Result<u32> {
	u32::try_from(len).map_err(|_| io::ErrorKind::InvalidInput.into())
}

pub(super) fn encode(asset: &Asset, precision: Precision) -> Result<[Vec<u8>; BLOCKS]> {
	let mut blocks = std::array::from_fn(|_| Vec::new());
	let has_advanced = asset.definitions.iter().any(|def| !def.rig.is_empty());
	let has_mesh = asset.definitions.iter().flat_map(|d| &d.slots).flat_map(|s| &s.attachments).any(|a| a.mesh.is_some());
	(&asset.root, count(asset.definitions.len())?).serialize(&mut blocks[INDEX])?;
	precision.serialize(&mut blocks[TRACKS])?;
	for def in &asset.definitions {
		(&def.id, &def.parameters, &def.sockets, &def.instances, count(def.clips.len())?).serialize(&mut blocks[INDEX])?;
		def.joints.serialize(&mut blocks[RIG])?;
		if has_advanced {
			def.rig.serialize(&mut blocks[ADVANCED])?;
		}
		count(def.slots.len())?.serialize(&mut blocks[ART])?;
		for slot in &def.slots {
			(&slot.id, &slot.joint, slot.local, &slot.default_attachment, count(slot.attachments.len())?).serialize(&mut blocks[ART])?;
			for art in &slot.attachments {
				(&art.id, &art.points, &art.morphs, &art.paths, &art.surface_sockets).serialize(&mut blocks[ART])?;
				art.skin.serialize(&mut blocks[RIG])?;
				if has_mesh {
					art.mesh.serialize(&mut blocks[MESH])?;
				}
			}
		}
		for clip in &def.clips {
			(&clip.name, clip.duration).serialize(&mut blocks[INDEX])?;
			count(clip.samplers.len())?.serialize(&mut blocks[TRACKS])?;
			for sampler in &clip.samplers {
				encode_sampler(&mut blocks[TRACKS], sampler, precision)?;
			}
			clip.channels.serialize(&mut blocks[TRACKS])?;
			(&clip.exposures, &clip.children, &clip.markers).serialize(&mut blocks[EVENTS])?;
		}
	}
	Ok(blocks)
}

fn encode_sampler(out: &mut Vec<u8>, sampler: &Sampler, precision: Precision) -> Result<()> {
	(&sampler.input, &sampler.time_channel, sampler.interpolation, count(sampler.keys.len())?).serialize(out)?;
	for key in &sampler.keys {
		if sampler.input == "time" {
			let Key::Tick(tick) = key else { return Err(BinaryError::Track) };
			tick.serialize(out)?;
		} else {
			key.value().serialize(out)?;
		}
	}
	count(sampler.values.len())?.serialize(out)?;
	for &value in &sampler.values {
		precision.write(out, value)?;
	}
	count(sampler.handles.len())?.serialize(out)?;
	for &value in sampler.handles.iter().flatten().flatten() {
		precision.write(out, value)?;
	}
	Ok(())
}

impl Precision {
	fn write(self, out: &mut Vec<u8>, value: f64) -> Result<()> {
		match self {
			Self::F32 if (value as f32).is_finite() => (value as f32).serialize(out)?,
			Self::F64 if value.is_finite() => value.serialize(out)?,
			_ => return Err(BinaryError::Track),
		}
		Ok(())
	}

	fn read(self, block: &mut Reader) -> Result<f64> {
		let value = match self {
			Self::F32 => f64::from(block.read::<f32>()?),
			Self::F64 => block.read()?,
		};
		if !value.is_finite() {
			return Err(BinaryError::Track);
		}
		Ok(value)
	}
}

struct Reader<'a> {
	kind: u16,
	data: &'a [u8],
}

impl<'a> Reader<'a> {
	fn new(blocks: Blocks<'a>, kind: usize) -> Self {
		Self {
			kind: kind as u16,
			data: blocks[kind].unwrap_or_default(),
		}
	}

	fn read<T: BorshDeserialize>(&mut self) -> Result<T> {
		T::deserialize(&mut self.data).map_err(|source| BinaryError::Payload { kind: self.kind, source })
	}

	fn finish(self) -> Result<()> {
		if !self.data.is_empty() {
			return Err(BinaryError::Trailing(self.kind));
		}
		Ok(())
	}

	fn sampler(&mut self, precision: Precision) -> Result<Sampler> {
		let input: String = self.read()?;
		let time_channel = self.read()?;
		let interpolation = self.read()?;
		// Grow as records are consumed. Never reserve a count from an untrusted block.
		let mut keys = Vec::new();
		for _ in 0..self.read::<u32>()? {
			keys.push(if input == "time" { Key::Tick(self.read()?) } else { Key::Scalar(self.read()?) });
		}
		let mut values = Vec::new();
		for _ in 0..self.read::<u32>()? {
			values.push(precision.read(self)?);
		}
		let mut handles = Vec::new();
		for _ in 0..self.read::<u32>()? {
			let mut pair = [[0.; 2]; 2];
			for value in pair.iter_mut().flatten() {
				*value = precision.read(self)?;
			}
			handles.push(pair);
		}
		Ok(Sampler {
			input,
			time_channel,
			keys,
			values,
			interpolation,
			handles,
		})
	}
}

pub(super) fn decode(blocks: Blocks, ticks_per_second: u32) -> Result<Asset> {
	let mut index = Reader::new(blocks, INDEX);
	let mut art = Reader::new(blocks, ART);
	let mut rig = Reader::new(blocks, RIG);
	let mut tracks = Reader::new(blocks, TRACKS);
	let mut events = Reader::new(blocks, EVENTS);
	let mut mesh = Reader::new(blocks, MESH);
	let mut advanced = Reader::new(blocks, ADVANCED);
	let root = index.read()?;
	let precision = tracks.read()?;
	let mut definitions = Vec::new();
	for _ in 0..index.read::<u32>()? {
		let (id, parameters, sockets, instances, clip_count): (_, _, _, _, u32) = index.read()?;
		let joints = rig.read()?;
		let mut slots = Vec::new();
		for _ in 0..art.read::<u32>()? {
			let (id, joint, local, default_attachment, art_count): (_, _, _, _, u32) = art.read()?;
			let mut attachments = Vec::new();
			for _ in 0..art_count {
				attachments.push(Attachment {
					id: art.read()?,
					points: art.read()?,
					morphs: art.read()?,
					paths: art.read()?,
					surface_sockets: art.read()?,
					skin: rig.read()?,
					mesh: if blocks[MESH].is_some() { mesh.read()? } else { None },
				});
			}
			slots.push(Slot {
				id,
				joint,
				local,
				default_attachment,
				attachments,
			});
		}
		let mut clips = Vec::new();
		for _ in 0..clip_count {
			let (name, duration) = index.read()?;
			let mut samplers = Vec::new();
			for _ in 0..tracks.read::<u32>()? {
				samplers.push(tracks.sampler(precision)?);
			}
			clips.push(Clip {
				name,
				duration,
				samplers,
				channels: tracks.read()?,
				exposures: events.read()?,
				children: events.read()?,
				markers: events.read()?,
			});
		}
		definitions.push(Definition {
			rig: if blocks[ADVANCED].is_some() { advanced.read()? } else { Default::default() },
			id,
			parameters,
			joints,
			sockets,
			slots,
			instances,
			clips,
		});
	}
	for reader in [index, art, rig, tracks, events, mesh, advanced] {
		reader.finish()?;
	}
	Ok(Asset {
		version: VERSION,
		ticks_per_second,
		root,
		definitions,
	})
}
