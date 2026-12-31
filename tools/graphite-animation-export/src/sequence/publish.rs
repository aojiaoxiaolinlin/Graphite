//! Publish staged frames only after the entire job succeeds, manifest last.
//! Never replace an existing directory or remove unrelated files on re-export.
use crate::Result;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(super) fn publish(output: &Path, staging: tempfile::TempDir, files: &[PathBuf]) -> Result<()> {
	let mut created = Vec::new();
	let mut replaced = Vec::new();
	let mut commit = || -> Result<()> {
		for (index, file) in files.iter().enumerate() {
			let destination = output.join(file);
			let parent = destination.parent().unwrap();
			if parent != output {
				match fs::symlink_metadata(parent) {
					Ok(meta) if meta.is_dir() => {}
					Ok(_) => return Err(format!("Expected a clip directory at '{}'.", parent.display()).into()),
					Err(err) if err.kind() == ErrorKind::NotFound => {
						fs::create_dir(parent)?;
						created.push(parent.to_owned());
					}
					Err(err) => return Err(err.into()),
				}
			}
			let backup = match fs::symlink_metadata(&destination) {
				Ok(meta) if meta.is_file() => {
					let backup = staging.path().join(format!(".previous-{index}"));
					fs::rename(&destination, &backup)?;
					Some(backup)
				}
				Ok(_) => return Err(format!("Refusing to replace '{}'.", destination.display()).into()),
				Err(err) if err.kind() == ErrorKind::NotFound => None,
				Err(err) => return Err(err.into()),
			};
			replaced.push((destination.clone(), backup));
			fs::rename(staging.path().join(file), destination)?;
		}
		Ok(())
	};
	if let Err(error) = commit() {
		let mut failed = false;
		for (destination, backup) in replaced.into_iter().rev() {
			if let Err(err) = fs::remove_file(&destination) {
				failed |= err.kind() != ErrorKind::NotFound;
			}
			if let Some(path) = backup {
				failed |= fs::rename(path, destination).is_err();
			}
		}
		for path in created.into_iter().rev() {
			let _ = fs::remove_dir(path);
		}
		if failed {
			return Err(format!("{error}. Recovery files retained in '{}'.", staging.keep().display()).into());
		}
		return Err(error);
	}
	Ok(())
}
