use thiserror::Error;

/// Errors returned by the `animation-bevy` adapter when decoding, compiling,
/// sampling, or tessellating 2D animation assets.
#[derive(Debug, Error)]
pub enum AnimationBevyError {
	#[error("failed to decode JSON animation asset: {0}")]
	Json(#[from] serde_json::Error),
	#[error("failed to decode G2DA binary animation asset: {0}")]
	Binary(#[from] animation_asset::BinaryError),
	#[error("animation runtime error: {0}")]
	Player(#[from] animation_player::Error),
	#[error("I/O error while loading animation asset: {0}")]
	Io(#[from] std::io::Error),
	#[error("vector tessellation error: {0}")]
	Tessellation(String),
}
