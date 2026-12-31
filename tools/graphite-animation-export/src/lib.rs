//! Graphite evaluates the saved layers once. Only B3 vector data crosses the runtime boundary.

pub mod artwork;
pub mod preview;
pub mod procedural_bake;
pub mod project;
pub mod sequence;
pub mod skin;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
