#[cfg(feature = "ui_egui")]
use graphite_desktop_ui_types::CanvasBackground;
use graphite_desktop_wrapper::messages::Preferences;
use wgpu::PresentMode;

#[derive(Clone, PartialEq)]
pub(crate) struct DesktopPreferences {
	pub(crate) present_mode: Option<PresentMode>,
	pub(crate) ui_scale: f64,
}

impl From<&Preferences> for DesktopPreferences {
	fn from(preferences: &Preferences) -> Self {
		#[cfg(not(target_os = "macos"))]
		let present_mode = None;
		#[cfg(target_os = "macos")]
		let present_mode = if !preferences.vsync { Some(PresentMode::Immediate) } else { None };

		Self {
			present_mode,
			ui_scale: preferences.ui_scale,
		}
	}
}

pub(crate) fn write(preferences: Preferences) {
	let Ok(preferences) = ron::ser::to_string_pretty(&preferences, Default::default()) else {
		tracing::error!("Failed to serialize preferences");
		return;
	};
	std::fs::write(file_path(), &preferences).unwrap_or_else(|e| {
		tracing::error!("Failed to write preferences to disk: {e}");
	});
}

pub(crate) fn read() -> Preferences {
	let Ok(data) = std::fs::read_to_string(file_path()) else {
		return Preferences::default();
	};
	let Ok(preferences) = ron::from_str(&data) else {
		return Preferences::default();
	};
	preferences
}

fn file_path() -> std::path::PathBuf {
	let mut path = crate::dirs::app_data_dir();
	path.push(crate::consts::APP_PREFERENCES_FILE_NAME);
	path
}

fn locale_file_path() -> std::path::PathBuf {
	crate::dirs::app_data_dir().join(crate::consts::APP_LOCALE_FILE_NAME)
}

#[cfg(feature = "ui_egui")]
pub(crate) fn read_canvas_background() -> CanvasBackground {
	std::fs::read_to_string(crate::dirs::app_data_dir().join("canvas-background.ron"))
		.ok()
		.and_then(|data| ron::from_str(&data).ok())
		.unwrap_or_default()
}

#[cfg(feature = "ui_egui")]
pub(crate) fn write_canvas_background(background: CanvasBackground) {
	let path = crate::dirs::app_data_dir().join("canvas-background.ron");
	let data = ron::to_string(&background).expect("unit enum is serializable");
	if let Err(error) = std::fs::write(path, data) {
		tracing::error!("Failed to save canvas background: {error}");
	}
}

pub(crate) fn read_locale() -> String {
	read_locale_from(&locale_file_path())
}

pub(crate) fn write_locale(locale: &str) {
	if let Err(e) = write_locale_to(&locale_file_path(), locale) {
		tracing::error!("Failed to write locale preference to disk: {e}");
	}
}

pub(crate) fn read_locale_from(path: &std::path::Path) -> String {
	let Ok(raw) = std::fs::read_to_string(path) else {
		return "en-US".to_string();
	};
	normalize_locale_code(&raw).to_string()
}

pub(crate) fn write_locale_to(path: &std::path::Path, locale: &str) -> std::io::Result<()> {
	if let Some(parent) = path.parent() {
		std::fs::create_dir_all(parent)?;
	}
	let normalized = normalize_locale_code(locale);
	std::fs::write(path, normalized)
}

fn normalize_locale_code(code: &str) -> &'static str {
	let normalized = code.trim().replace('_', "-").to_ascii_lowercase();
	match normalized.as_str() {
		"zh" | "zh-cn" | "zh-hans" | "zh-hans-cn" => "zh-CN",
		_ => "en-US",
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn locale_preference_persists_and_normalizes_across_restarts() {
		let dir = std::env::temp_dir().join(format!("graphite-locale-test-{}", std::process::id()));
		let path = dir.join("locale.txt");
		let _ = std::fs::remove_file(&path);

		// Missing file defaults to en-US.
		assert_eq!(read_locale_from(&path), "en-US");

		// Writing zh-CN persists and reloads identically.
		write_locale_to(&path, "zh-CN").unwrap();
		assert_eq!(read_locale_from(&path), "zh-CN");

		// POSIX / variant tags normalize cleanly.
		write_locale_to(&path, "zh_CN\n").unwrap();
		assert_eq!(read_locale_from(&path), "zh-CN");

		// Switching back to en-US persists.
		write_locale_to(&path, "en-US").unwrap();
		assert_eq!(read_locale_from(&path), "en-US");

		let _ = std::fs::remove_dir_all(&dir);
	}
}
