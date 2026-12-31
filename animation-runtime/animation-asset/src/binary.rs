//! G2DA v1. The directory is independent of the block payload schemas.
mod payload;

use crate::{Asset, AssetCodec, VERSION};
use borsh::{BorshDeserialize, BorshSerialize};
use std::collections::BTreeSet;
use thiserror::Error;

const MAGIC: [u8; 4] = *b"G2DA";
const HEADER_SIZE: usize = 24;
const ENTRY_SIZE: usize = 32;
const BLOCK_VERSION: u16 = 1;
const REQUIRED: u32 = 1;

const INDEX: usize = 0;
const ART: usize = 1;
const RIG: usize = 2;
const TRACKS: usize = 3;
const EVENTS: usize = 4;
const MESH: usize = 5;
const ADVANCED: usize = 6;
const BLOCKS: usize = 7;
const DEPENDENCIES: [u64; BLOCKS] = [
	0,
	1 << INDEX,
	1 << INDEX | 1 << ART,
	1 << INDEX | 1 << RIG,
	1 << INDEX | 1 << ART,
	1 << ART | 1 << RIG,
	1 << INDEX | 1 << ART | 1 << RIG | 1 << TRACKS,
];

#[derive(BorshSerialize, BorshDeserialize)]
struct Header {
	magic: [u8; 4],
	version: u32,
	ticks_per_second: u32,
	count: u32,
	directory: u64,
}

#[derive(BorshSerialize, BorshDeserialize)]
struct Entry {
	kind: u16,
	version: u16,
	flags: u32,
	offset: u64,
	length: u64,
	dependencies: u64,
}

#[derive(Debug, Error)]
pub enum BinaryError {
	#[error("invalid G2DA magic")]
	Magic,
	#[error("unsupported G2DA version {0}")]
	Version(u32),
	#[error("ticksPerSecond must be positive")]
	TimeBase,
	#[error("truncated or invalid header or directory")]
	Directory,
	#[error("block {0} overlaps another region or exceeds the payload bounds")]
	Bounds(u16),
	#[error("duplicate block {0}")]
	Duplicate(u16),
	#[error("unsupported required block {kind} version {version}")]
	UnsupportedRequired { kind: u16, version: u16 },
	#[error("block {kind} requires unavailable block {dependency}")]
	MissingDependency { kind: u16, dependency: u16 },
	#[error("missing required block {0}")]
	MissingBlock(u16),
	#[error("invalid flags or dependency mask for block {0}")]
	InvalidEntry(u16),
	#[error("invalid block {kind} payload: {source}")]
	Payload { kind: u16, source: std::io::Error },
	#[error("trailing bytes in block {0}")]
	Trailing(u16),
	#[error("invalid time key or non-finite track value for the selected precision")]
	Track,
	#[error("cannot encode asset: {0}")]
	Encode(#[from] std::io::Error),
}

type Result<T> = std::result::Result<T, BinaryError>;
type Blocks<'a> = [Option<&'a [u8]>; BLOCKS];

#[derive(Debug, Clone, Copy, Default, BorshSerialize, BorshDeserialize)]
pub enum Precision {
	#[default]
	F32,
	F64,
}

pub struct Binary;

impl AssetCodec for Binary {
	type Error = BinaryError;

	fn encode(asset: &Asset) -> Result<Vec<u8>> {
		Self::encode_with_precision(asset, Precision::default())
	}

	fn decode(bytes: &[u8]) -> Result<Asset> {
		let mut input = bytes;
		let header = Header::deserialize(&mut input).map_err(|_| BinaryError::Directory)?;
		if header.magic != MAGIC {
			return Err(BinaryError::Magic);
		}
		validate_header(header.version, header.ticks_per_second)?;
		let blocks = directory(&header, bytes)?;
		payload::decode(blocks, header.ticks_per_second)
	}
}

fn validate_header(version: u32, ticks_per_second: u32) -> Result<()> {
	if version != VERSION {
		return Err(BinaryError::Version(version));
	}
	if ticks_per_second == 0 {
		return Err(BinaryError::TimeBase);
	}
	Ok(())
}

impl Binary {
	/// Precision affects continuous values and Bezier handles only.
	pub fn encode_with_precision(asset: &Asset, precision: Precision) -> Result<Vec<u8>> {
		validate_header(asset.version, asset.ticks_per_second)?;
		let blocks = payload::encode(asset, precision)?;
		let mut bytes = vec![0; HEADER_SIZE];
		let mut entries = Vec::new();
		for (kind, data) in blocks.into_iter().enumerate() {
			if matches!(kind, MESH | ADVANCED) && data.is_empty() {
				continue;
			}
			entries.push(Entry {
				kind: kind as u16,
				version: BLOCK_VERSION,
				flags: if kind == MESH { 0 } else { REQUIRED },
				offset: bytes.len() as u64,
				length: data.len() as u64,
				dependencies: DEPENDENCIES[kind],
			});
			bytes.extend_from_slice(&data);
		}
		let header = Header {
			magic: MAGIC,
			version: asset.version,
			ticks_per_second: asset.ticks_per_second,
			count: entries.len() as u32,
			directory: bytes.len() as u64,
		};
		header.serialize(&mut &mut bytes[..HEADER_SIZE])?;
		for entry in entries {
			entry.serialize(&mut bytes)?;
		}
		Ok(bytes)
	}
}

fn directory<'a>(header: &Header, bytes: &'a [u8]) -> Result<Blocks<'a>> {
	let offset = usize::try_from(header.directory).map_err(|_| BinaryError::Directory)?;
	let mut table = bytes.get(offset..).ok_or(BinaryError::Directory)?;
	if offset < HEADER_SIZE || header.count > u32::from(u16::MAX) + 1 || table.len() != header.count as usize * ENTRY_SIZE {
		return Err(BinaryError::Directory);
	}
	let mut entries = Vec::new();
	let mut seen = BTreeSet::new();
	while !table.is_empty() {
		let entry = Entry::deserialize(&mut table).map_err(|_| BinaryError::Directory)?;
		if !seen.insert(entry.kind) {
			return Err(BinaryError::Duplicate(entry.kind));
		}
		entries.push(entry);
	}
	// Empty blocks (e.g. no clips) may share a boundary with a nonempty block.
	entries.sort_unstable_by_key(|e| (e.offset, e.length));
	let mut end = HEADER_SIZE as u64;
	let mut blocks = [None; BLOCKS];
	let mut available = 0u64;
	for entry in &entries {
		let kind = entry.kind as usize;
		if entry.offset < end || entry.offset > header.directory || entry.length > header.directory - entry.offset {
			return Err(BinaryError::Bounds(entry.kind));
		}
		end = entry.offset + entry.length;
		if kind >= BLOCKS || entry.version != BLOCK_VERSION {
			if entry.flags & REQUIRED != 0 {
				return Err(BinaryError::UnsupportedRequired {
					kind: entry.kind,
					version: entry.version,
				});
			}
			continue;
		}
		blocks[kind] = Some(&bytes[entry.offset as usize..end as usize]);
		available |= 1 << kind;
	}
	for entry in entries {
		let kind = entry.kind as usize;
		if kind >= BLOCKS || blocks[kind].is_none() {
			continue;
		}
		let missing = (entry.dependencies | DEPENDENCIES[kind]) & !available;
		if missing != 0 {
			return Err(BinaryError::MissingDependency {
				kind: entry.kind,
				dependency: missing.trailing_zeros() as u16,
			});
		}
		let flags = if kind == MESH { 0 } else { REQUIRED };
		if entry.dependencies != DEPENDENCIES[kind] || entry.flags != flags {
			return Err(BinaryError::InvalidEntry(entry.kind));
		}
	}
	if let Some(kind) = blocks[..MESH].iter().position(Option::is_none) {
		return Err(BinaryError::MissingBlock(kind as u16));
	}
	Ok(blocks)
}
