mod addressing;
pub mod algorithms;
pub mod click_target;
mod connectivity;
mod contour;
mod flatten;
mod geometry;
mod geometry_cache;
pub mod misc;
mod path;
pub mod reference_point;
pub mod style;
pub mod topology;
mod vector_attributes;
mod vector_modification;
mod vector_types;

pub use addressing::*;
pub use connectivity::*;
pub use contour::*;
pub use flatten::{WorkingVector, vector_from_legacy_parts};
pub use geometry::VectorGeometry;
pub use geometry_cache::{GeometryCache, PlacedContours, SetVectorPaths, set_paths_at};
pub use path::*;
pub use reference_point::*;
pub use topology::{
	DEFAULT_TOPOLOGY_TOLERANCE, TopologySplitResult, find_intersection_points, max_shared_boundary_gap, shared_boundary_segments, split_at_intersections, split_modification_from_vector,
};
pub use vector_attributes::*;
pub use vector_modification::*;
pub use vector_types::*;
