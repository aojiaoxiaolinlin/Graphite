use crate::error::AnimationBevyError;
use animation_asset::{AssetCodec, Binary, Json};
use animation_player::Player;
use bevy::asset::io::Reader;
use bevy::asset::{Asset, AssetLoader, LoadContext};
use bevy::reflect::TypePath;
use std::sync::Arc;

const G2DA_MAGIC: &[u8; 4] = b"G2DA";

/// Immutable, compiled 2D animation asset shared across any number of Bevy entities.
///
/// Multiple [`crate::AnimationPlayer2d`] components hold a [`bevy::asset::Handle<CompiledAnimation>`]
/// pointing to the same `Arc<Player>` while keeping all playback time, clocks, and parameters
/// isolated per entity.
#[derive(Asset, TypePath, Debug, Clone)]
pub struct CompiledAnimation {
	player: Arc<Player>,
}

impl CompiledAnimation {
	/// Wrap an already-compiled [`Player`] in a shared Bevy asset.
	pub fn from_player(player: Player) -> Self {
		Self { player: Arc::new(player) }
	}

	/// Decode and compile a JSON animation asset.
	pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, AnimationBevyError> {
		let asset = Json::decode(bytes)?;
		let player = Player::compile(asset)?;
		Ok(Self::from_player(player))
	}

	/// Decode and compile a G2DA v1 binary animation asset.
	pub fn from_binary_bytes(bytes: &[u8]) -> Result<Self, AnimationBevyError> {
		let asset = Binary::decode(bytes)?;
		let player = Player::compile(asset)?;
		Ok(Self::from_player(player))
	}

	/// Auto-detect G2DA v1 binary (`G2DA` magic header) vs JSON and compile.
	pub fn from_bytes(bytes: &[u8]) -> Result<Self, AnimationBevyError> {
		if bytes.starts_with(G2DA_MAGIC) {
			Self::from_binary_bytes(bytes)
		} else {
			Self::from_json_bytes(bytes)
		}
	}

	/// Borrow the underlying immutable [`Player`].
	pub fn player(&self) -> &Player {
		&self.player
	}

	/// Clone the shared `Arc<Player>` pointer (useful for verifying zero-copy sharing).
	pub fn player_arc(&self) -> Arc<Player> {
		Arc::clone(&self.player)
	}

	/// Document timebase in ticks per second.
	pub fn ticks_per_second(&self) -> u32 {
		self.player.asset().ticks_per_second
	}
}

/// Bevy [`AssetLoader`] supporting both `.g2da` binary containers and `.json` reference assets.
#[derive(Default, TypePath)]
pub struct CompiledAnimationLoader;

impl AssetLoader for CompiledAnimationLoader {
	type Asset = CompiledAnimation;
	type Settings = ();
	type Error = AnimationBevyError;

	async fn load(&self, reader: &mut dyn Reader, _settings: &Self::Settings, _load_context: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
		let mut bytes = Vec::new();
		reader.read_to_end(&mut bytes).await?;
		CompiledAnimation::from_bytes(&bytes)
	}

	fn extensions(&self) -> &[&str] {
		&["g2da", "json"]
	}
}
