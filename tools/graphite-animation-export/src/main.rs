//! Graphite evaluates the saved layers once. Only B3 vector data crosses the runtime boundary.

use animation_asset::{Asset, AssetCodec, Attachment, Binary, Clip, Definition, Instance, Joint, MeshCache, Morph, Parameter, Slot, Socket, SurfaceSocket, Transform, VERSION};
use animation_player::Player;
use clap::Parser;
use graphite_animation_export::artwork::Artwork;
use graphite_animation_export::procedural_bake::{DiagnosticReport, ProceduralBakeReport, SharedGeometryPool, analyze_network};
use graphite_animation_export::sequence::{SequenceControl, SequencePlan, export_baked_plan};
use graphite_animation_export::{Result, project, skin};
use serde::Deserialize;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Export embedded animation or supply a legacy JSON manifest between PROJECT and OUTPUT.
#[derive(Parser)]
#[command(allow_missing_positional = true)]
struct Args {
	project: PathBuf,
	manifest: Option<PathBuf>,
	output: PathBuf,
	/// Optional path to write structured procedural bake & G2DA v1 diagnostics JSON report.
	#[arg(long)]
	diagnostics: Option<PathBuf>,
	/// JSON sequence settings. OUTPUT becomes a frame directory. Ctrl+C cancels before publication.
	#[arg(long, conflicts_with = "diagnostics")]
	sequence: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Manifest {
	ticks_per_second: u32,
	root: String,
	definitions: Vec<Source>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
	id: String,
	#[serde(default)]
	rig: animation_asset::Rig,
	#[serde(default)]
	parameters: Vec<Parameter>,
	#[serde(default)]
	joints: Vec<Joint>,
	#[serde(default)]
	sockets: Vec<Socket>,
	#[serde(default)]
	instances: Vec<Instance>,
	clips: Vec<Clip>,
	#[serde(default)]
	slots: Vec<Mapping>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Mapping {
	id: String,
	joint: Option<String>,
	#[serde(default)]
	local: Transform,
	default_attachment: Option<String>,
	attachments: Vec<Drawing>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Drawing {
	id: String,
	layer: String,
	#[serde(default)]
	origin: [f64; 2],
	#[serde(default)]
	surface_sockets: Vec<SurfaceSocket>,
	#[serde(default)]
	morphs: Vec<Morph>,
	bend: Option<skin::Bend>,
	mesh: Option<MeshCache>,
}

impl Drawing {
	fn extract(self, art: &Artwork, joints: &[Joint], pool: &mut SharedGeometryPool, diagnostics: &mut DiagnosticReport) -> Result<Attachment> {
		let mut attachment = Attachment {
			id: self.id,
			points: Vec::new(),
			paths: Vec::new(),
			surface_sockets: self.surface_sockets,
			morphs: self.morphs,
			skin: None,
			mesh: self.mesh,
		};
		art.extract_with_diagnostics(&self.layer, self.origin, &mut attachment, Some(diagnostics))?;
		if let Some(bend) = self.bend {
			bend.bake(joints, &mut attachment)?;
		}
		pool.register(None, format!("layer:{}/att:{}", self.layer, attachment.id), &mut attachment);
		Ok(attachment)
	}
}

impl Source {
	fn build(self, art: &Artwork, pool: &mut SharedGeometryPool, diagnostics: &mut DiagnosticReport) -> Result<Definition> {
		let mut slots = Vec::new();
		for mapping in self.slots {
			let attachments = mapping
				.attachments
				.into_iter()
				.map(|drawing| drawing.extract(art, &self.joints, pool, diagnostics))
				.collect::<Result<_>>()?;
			slots.push(Slot {
				id: mapping.id,
				joint: mapping.joint,
				local: mapping.local,
				default_attachment: mapping.default_attachment,
				attachments,
			});
		}
		Ok(Definition {
			id: self.id,
			rig: self.rig,
			parameters: self.parameters,
			joints: self.joints,
			sockets: self.sockets,
			instances: self.instances,
			clips: self.clips,
			slots,
		})
	}
}

impl Manifest {
	fn build(self, art: &Artwork, pool: &mut SharedGeometryPool, diagnostics: &mut DiagnosticReport) -> Result<Asset> {
		let definitions = self.definitions.into_iter().map(|source| source.build(art, pool, diagnostics)).collect::<Result<_>>()?;
		Ok(Asset {
			version: VERSION,
			ticks_per_second: self.ticks_per_second,
			root: self.root,
			definitions,
		})
	}
}

fn encode(asset: Asset) -> Result<Vec<u8>> {
	let player = Player::compile(asset)?;
	let bytes = Binary::encode(player.asset())?;
	// Validate the delivered precision too. Distinct scalar keys can coincide after f32 conversion.
	Player::compile(Binary::decode(&bytes)?)?;
	Ok(bytes)
}

async fn run() -> Result<()> {
	let args = Args::parse();
	if let Ok(output) = args.output.canonicalize() {
		for input in std::iter::once(&args.project).chain(&args.manifest) {
			if output == input.canonicalize()? {
				return Err("output must be different from the project and manifest".into());
			}
		}
	}
	let sequence = if let Some(settings) = args.sequence {
		let plan: SequencePlan = serde_json::from_slice(&std::fs::read(settings)?)?;
		plan.validate()?;
		let control = SequenceControl::default();
		let token = control.clone();
		ctrlc::set_handler(move || token.cancel())?;
		Some((
			plan,
			control.observe(|p| eprintln!("{} / {} · {} · frame {} · {} ms", p.completed, p.total, p.clip, p.source_frame, p.elapsed_ms)),
		))
	} else {
		None
	};
	let mut doc = graphene_cli::open_document(&args.project, true).await?;
	let animation = std::mem::take(&mut doc.animation);
	let embedded = args.manifest.is_none();
	let (asset, report) = if let Some(path) = args.manifest {
		let manifest: Manifest = serde_json::from_slice(&std::fs::read(path)?)?;
		let mut diagnostics = DiagnosticReport::default();
		if let Some(names) = doc.names.as_ref() {
			diagnostics.extend(analyze_network(&doc.network, names, 24));
		}
		let mut pool = SharedGeometryPool::new();
		let art = Artwork::evaluate(doc).await?;
		let asset = manifest.build(&art, &mut pool, &mut diagnostics)?;
		(
			asset,
			ProceduralBakeReport {
				shared_geometry: pool.summary(),
				diagnostics,
			},
		)
	} else {
		project::build_with_report(&animation, doc).await?
	};
	let bytes = encode(asset)?;
	if let Some((plan, control)) = sequence {
		let summary = export_baked_plan(Binary::decode(&bytes)?, embedded.then_some(&animation), report.diagnostics.diagnostics, &args.output, &plan, &control)?;
		println!("{}", serde_json::to_string(&summary)?);
		return Ok(());
	}
	let directory = args.output.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
	std::fs::create_dir_all(directory)?;
	let mut staging = tempfile::NamedTempFile::new_in(directory)?;
	staging.write_all(&bytes)?;
	staging.persist(&args.output)?;
	if let Some(diag_path) = args.diagnostics {
		let diag_dir = diag_path.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
		std::fs::create_dir_all(diag_dir)?;
		std::fs::write(&diag_path, serde_json::to_vec_pretty(&report)?)?;
	}
	println!("{} bytes written to {}", bytes.len(), args.output.display());
	Ok(())
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
	match run().await {
		Ok(()) => std::process::ExitCode::SUCCESS,
		Err(e) => {
			eprintln!("Animation export failed: {e}");
			std::process::ExitCode::FAILURE
		}
	}
}
