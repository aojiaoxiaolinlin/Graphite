//! Graphite evaluates the saved layers once. Only B3 vector data crosses the runtime boundary.
mod artwork;
mod skin;

use animation_asset::{Asset, AssetCodec, Attachment, Binary, Clip, Definition, Instance, Joint, MeshCache, Morph, Parameter, Slot, Socket, SurfaceSocket, Transform, VERSION};
use animation_player::Player;
use artwork::Artwork;
use clap::Parser;
use serde::Deserialize;
use std::io::Write;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Compile a layered .graphite project and a JSON animation manifest into a G2DA binary.
#[derive(Parser)]
struct Args {
	project: PathBuf,
	manifest: PathBuf,
	output: PathBuf,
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
	fn extract(self, art: &Artwork, joints: &[Joint]) -> Result<Attachment> {
		let mut attachment = Attachment {
			id: self.id,
			points: Vec::new(),
			paths: Vec::new(),
			surface_sockets: self.surface_sockets,
			morphs: self.morphs,
			skin: None,
			mesh: self.mesh,
		};
		art.extract(&self.layer, self.origin, &mut attachment)?;
		if let Some(bend) = self.bend {
			bend.bake(joints, &mut attachment)?;
		}
		Ok(attachment)
	}
}

impl Source {
	fn build(self, art: &Artwork) -> Result<Definition> {
		let mut slots = Vec::new();
		for mapping in self.slots {
			let attachments = mapping.attachments.into_iter().map(|drawing| drawing.extract(art, &self.joints)).collect::<Result<_>>()?;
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
	fn encode(self, art: &Artwork) -> Result<Vec<u8>> {
		let definitions = self.definitions.into_iter().map(|source| source.build(art)).collect::<Result<_>>()?;
		let player = Player::compile(Asset {
			version: VERSION,
			ticks_per_second: self.ticks_per_second,
			root: self.root,
			definitions,
		})?;
		let bytes = Binary::encode(player.asset())?;
		// Validate the delivered precision too. Distinct scalar keys can coincide after f32 conversion.
		Player::compile(Binary::decode(&bytes)?)?;
		Ok(bytes)
	}
}

async fn run() -> Result<()> {
	let args = Args::parse();
	if let Ok(output) = args.output.canonicalize()
		&& (output == args.project.canonicalize()? || output == args.manifest.canonicalize()?)
	{
		return Err("output must be different from the project and manifest".into());
	}
	let manifest: Manifest = serde_json::from_slice(&std::fs::read(&args.manifest)?)?;
	let artwork = Artwork::open(&args.project).await?;
	let bytes = manifest.encode(&artwork)?;
	let directory = args.output.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
	std::fs::create_dir_all(directory)?;
	let mut staging = tempfile::NamedTempFile::new_in(directory)?;
	staging.write_all(&bytes)?;
	staging.persist(&args.output)?;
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
