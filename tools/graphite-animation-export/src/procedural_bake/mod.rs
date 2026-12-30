//! Procedural drawing baking bridge for G2DA v1 export:
//! - Shared geometry canonicalization, deterministic point ordering, and content-addressed reusable IDs
//! - Periodic procedural motion sparse curve fitting (`CubicBezier` / `Linear`) with live parameter preservation
//! - Structured diagnostics and bake strategy suggestions for effects beyond G2DA v1 scope

pub mod curve_fit;
pub mod diagnostics;
pub mod geometry;

pub use curve_fit::{FitMetrics, FitMode, FittedPeriodicTrack, PeriodicBakeSpec, angle_tolerance_for_pixels, evaluate_sampler, fit_periodic_doc_sampler, fit_periodic_sampler, fit_periodic_track};
pub use diagnostics::{BakeDiagnostic, BakeStrategy, DiagnosticCode, DiagnosticReport, DiagnosticSeverity, analyze_animation, analyze_network, diagnose_parameter_dependency};
pub use geometry::{BakeGeometrySummary, SharedGeometryPool, SharedGeometryRecord, canonicalize_attachment, geometry_fingerprint};

use serde::{Deserialize, Serialize};

/// Combined procedural bake report produced alongside a G2DA v1 export.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProceduralBakeReport {
	pub shared_geometry: BakeGeometrySummary,
	pub diagnostics: DiagnosticReport,
}
