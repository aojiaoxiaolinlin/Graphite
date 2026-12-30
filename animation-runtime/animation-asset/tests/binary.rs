use animation_asset::{AssetCodec, Binary, BinaryError, Json, Precision};

const SWING: &[u8] = include_bytes!("../../samples/swing.json");
const ENTRY: usize = 32;

fn encoded() -> Vec<u8> {
	Binary::encode(&Json::decode(SWING).unwrap()).unwrap()
}

fn directory(bytes: &[u8]) -> usize {
	u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize
}

#[test]
fn v1_header_and_directory_have_fixed_little_endian_layout() {
	let bytes = encoded();
	assert_eq!(&bytes[..16], b"G2DA\x01\0\0\0\xc0\x5d\0\0\x05\0\0\0");
	let table = directory(&bytes);
	assert_eq!(table + ENTRY * 5, bytes.len());
	let mut offset = 24;
	for (kind, mask) in [0u64, 1, 3, 5, 3].into_iter().enumerate() {
		let start = table + kind * ENTRY;
		let entry = &bytes[start..start + ENTRY];
		assert_eq!(entry[..8], [kind as u8, 0, 1, 0, 1, 0, 0, 0]);
		assert_eq!(entry[8..16], (offset as u64).to_le_bytes());
		if kind == 3 {
			// f32, two samplers, input "time", no external clock, linear, two u32 ticks.
			assert_eq!(
				bytes[offset..offset + 27],
				[0, 2, 0, 0, 0, 4, 0, 0, 0, b't', b'i', b'm', b'e', 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0x5d, 0, 0]
			);
		}
		offset += u64::from_le_bytes(entry[16..24].try_into().unwrap()) as usize;
		assert_eq!(entry[24..], mask.to_le_bytes());
	}
	assert_eq!(offset, table);
	assert_eq!(Binary::encode(&Binary::decode(&bytes).unwrap()).unwrap(), bytes);
}

fn extension() -> Vec<u8> {
	let mut bytes = encoded();
	let table = directory(&bytes);
	bytes.splice(table..table, [255, 6, 10]);
	bytes[12] = 6;
	bytes[16..24].copy_from_slice(&(table as u64 + 3).to_le_bytes());
	bytes.extend([42, 0, 7, 0, 0, 0, 0, 0]);
	bytes.extend((table as u64).to_le_bytes());
	bytes.extend(3u64.to_le_bytes());
	bytes.extend(0u64.to_le_bytes());
	bytes
}

#[test]
fn unsupported_optional_payload_is_skipped_but_its_bounds_are_checked() {
	let mut bytes = extension();
	let start = directory(&bytes) + 5 * ENTRY;
	assert_eq!(Binary::encode(&Binary::decode(&bytes).unwrap()).unwrap(), encoded());
	bytes[start + 4] = 1;
	assert!(matches!(Binary::decode(&bytes), Err(BinaryError::UnsupportedRequired { kind: 42, version: 7 })));
	bytes[start + 4] = 0;
	bytes[start + 16] = 4;
	assert!(matches!(Binary::decode(&bytes), Err(BinaryError::Bounds(42))));
}

#[test]
fn dependencies_require_decodable_blocks_and_cannot_be_erased() {
	let mut bytes = extension();
	let table = directory(&bytes);
	bytes[table + 24..table + 32].copy_from_slice(&(1u64 << 42).to_le_bytes());
	assert!(matches!(Binary::decode(&bytes), Err(BinaryError::MissingDependency { kind: 0, dependency: 42 })));
	let mut bytes = encoded();
	let table = directory(&bytes);
	bytes[table + ENTRY + 24] = 0;
	assert!(matches!(Binary::decode(&bytes), Err(BinaryError::InvalidEntry(1))));
	bytes[table + ENTRY + 24] = 1;
	bytes.drain(table + 2 * ENTRY..table + 3 * ENTRY);
	bytes[12] = 4;
	assert!(matches!(Binary::decode(&bytes), Err(BinaryError::MissingDependency { kind: 3, dependency: 2 })));
	let mut bytes = encoded();
	bytes.truncate(bytes.len() - ENTRY);
	bytes[12] = 4;
	assert!(matches!(Binary::decode(&bytes), Err(BinaryError::MissingBlock(4))));
}

#[test]
fn all_prefixes_and_malformed_directory_or_payload_are_rejected() {
	let bytes = encoded();
	for end in 0..bytes.len() {
		assert!(Binary::decode(&bytes[..end]).is_err(), "prefix {end}");
	}
	let table = directory(&bytes);
	for (at, len) in [
		(0, 1),
		(4, 4),
		(12, 4),
		(16, 8),
		(24, 4),
		(table + 2, 2),
		(table + 4, 4),
		(table + 8, 8),
		(table + 16, 8),
		(table + ENTRY + 24, 8),
	] {
		let mut damaged = bytes.clone();
		damaged[at..at + len].fill(255);
		assert!(Binary::decode(&damaged).is_err(), "offset {at}");
	}
	let mut damaged = bytes.clone();
	damaged[8..12].fill(0);
	assert!(matches!(Binary::decode(&damaged), Err(BinaryError::TimeBase)));
	let mut damaged = bytes.clone();
	damaged[table + ENTRY] = 0;
	assert!(matches!(Binary::decode(&damaged), Err(BinaryError::Duplicate(0))));
	let mut damaged = bytes.clone();
	damaged[table + ENTRY + 8..table + ENTRY + 16].copy_from_slice(&25u64.to_le_bytes());
	assert!(matches!(Binary::decode(&damaged), Err(BinaryError::Bounds(1))));
	let mut damaged = bytes;
	damaged[table + 16] -= 1;
	assert!(matches!(Binary::decode(&damaged), Err(BinaryError::Payload { kind: 0, .. })));
}

#[test]
fn out_of_range_values_require_explicit_double_precision() {
	let mut asset = Json::decode(SWING).unwrap();
	asset.definitions[0].clips[0].samplers[0].values[0] = 1e80;
	assert!(matches!(Binary::encode(&asset), Err(BinaryError::Track)));
	let bytes = Binary::encode_with_precision(&asset, Precision::F64).unwrap();
	assert_eq!(Binary::decode(&bytes).unwrap().definitions[0].clips[0].samplers[0].values[0], 1e80);
}
