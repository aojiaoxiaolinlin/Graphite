//! Lightweight runtime i18n lookup contract for the egui desktop UI.
//!
//! This Phase 0 module defines the locale enum, catalog lookup trait, runtime state holder, and
//! automatic fallback to `en-US` when a key is missing in the active locale. Full UI string
//! translations belong to `feature/cjk-ime-i18n`.

use serde::{Deserialize, Serialize};

/// Supported UI locales for runtime language switching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Locale {
	/// American English (canonical fallback locale).
	#[default]
	#[serde(rename = "en-US")]
	EnUs,
	/// Simplified Chinese.
	#[serde(rename = "zh-CN")]
	ZhCn,
}

impl Locale {
	/// All supported locales in display order.
	pub const ALL: &'static [Self] = &[Self::EnUs, Self::ZhCn];

	/// BCP 47 language tag (`"en-US"` or `"zh-CN"`).
	pub const fn code(self) -> &'static str {
		match self {
			Self::EnUs => "en-US",
			Self::ZhCn => "zh-CN",
		}
	}

	/// Native display name for language switchers.
	pub const fn display_name(self) -> &'static str {
		match self {
			Self::EnUs => "English (US)",
			Self::ZhCn => "简体中文",
		}
	}

	/// Parse a BCP 47 or POSIX locale tag (case-insensitive).
	pub fn from_code(code: &str) -> Option<Self> {
		let normalized = code.trim().replace('_', "-").to_ascii_lowercase();
		match normalized.as_str() {
			"en" | "en-us" => Some(Self::EnUs),
			"zh" | "zh-cn" | "zh-hans" | "zh-hans-cn" => Some(Self::ZhCn),
			_ => None,
		}
	}
}

/// Static key-value entry in a [`StaticCatalog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
	pub key: &'static str,
	pub en_us: &'static str,
	pub zh_cn: Option<&'static str>,
}

/// Trait for looking up localized UI strings by key.
pub trait TextCatalog {
	/// Look up `key` strictly in `locale` without fallback.
	fn lookup(&self, locale: Locale, key: &str) -> Option<&str>;

	/// Resolve `key` for `locale`, falling back to [`Locale::EnUs`] when missing, and finally to
	/// `key` itself if no English entry exists.
	fn translate<'a>(&'a self, locale: Locale, key: &'a str) -> &'a str {
		if let Some(text) = self.lookup(locale, key) {
			return text;
		}
		if locale != Locale::EnUs
			&& let Some(fallback) = self.lookup(Locale::EnUs, key)
		{
			return fallback;
		}
		key
	}
}

/// Slice-backed compile-time catalog implementing [`TextCatalog`].
#[derive(Clone, Copy, Debug)]
pub struct StaticCatalog {
	entries: &'static [CatalogEntry],
}

impl StaticCatalog {
	pub const fn new(entries: &'static [CatalogEntry]) -> Self {
		Self { entries }
	}

	pub const fn entries(&self) -> &'static [CatalogEntry] {
		self.entries
	}
}

impl TextCatalog for StaticCatalog {
	fn lookup(&self, locale: Locale, key: &str) -> Option<&str> {
		let entry = self.entries.iter().find(|entry| entry.key == key)?;
		match locale {
			Locale::EnUs => Some(entry.en_us),
			Locale::ZhCn => entry.zh_cn,
		}
	}
}

/// Minimal seed catalog for contract verification; downstream `feature/cjk-ime-i18n` populates
/// the full desktop UI string table.
pub const DEFAULT_CATALOG: StaticCatalog = StaticCatalog::new(&[
	CatalogEntry {
		key: "locale.name",
		en_us: "English (US)",
		zh_cn: Some("简体中文"),
	},
	CatalogEntry {
		key: "panel.timeline",
		en_us: "Timeline",
		zh_cn: Some("时间轴"),
	},
	CatalogEntry {
		key: "panel.symbols",
		en_us: "Symbols",
		zh_cn: Some("元件库"),
	},
	CatalogEntry {
		key: "action.export_g2da",
		en_us: "Export G2DA…",
		zh_cn: None,
	},
]);

/// Convenience lookup against [`DEFAULT_CATALOG`] with automatic fallback to `en-US`.
pub fn translate(locale: Locale, key: &str) -> &str {
	DEFAULT_CATALOG.translate(locale, key)
}

/// Runtime locale state held by the desktop UI store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct I18nState {
	locale: Locale,
}

impl I18nState {
	pub const fn new(locale: Locale) -> Self {
		Self { locale }
	}

	pub const fn locale(&self) -> Locale {
		self.locale
	}

	pub fn set_locale(&mut self, locale: Locale) {
		self.locale = locale;
	}

	pub fn toggle(&mut self) -> Locale {
		self.locale = match self.locale {
			Locale::EnUs => Locale::ZhCn,
			Locale::ZhCn => Locale::EnUs,
		};
		self.locale
	}

	pub fn text<'a>(&self, key: &'a str) -> &'a str {
		DEFAULT_CATALOG.translate(self.locale, key)
	}

	pub fn text_in<'a>(&self, catalog: &'a impl TextCatalog, key: &'a str) -> &'a str {
		catalog.translate(self.locale, key)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn locale_codes_and_serde_round_trip() {
		assert_eq!(Locale::EnUs.code(), "en-US");
		assert_eq!(Locale::ZhCn.code(), "zh-CN");
		assert_eq!(Locale::from_code("zh_CN"), Some(Locale::ZhCn));
		assert_eq!(Locale::from_code("ZH-HANS"), Some(Locale::ZhCn));
		assert_eq!(Locale::from_code("en-us"), Some(Locale::EnUs));
		assert_eq!(Locale::from_code("fr-FR"), None);

		let encoded = serde_json::to_string(&Locale::ZhCn).unwrap();
		assert_eq!(encoded, "\"zh-CN\"");
		let decoded: Locale = serde_json::from_str(&encoded).unwrap();
		assert_eq!(decoded, Locale::ZhCn);
	}

	#[test]
	fn runtime_switching_and_english_fallback() {
		let mut i18n = I18nState::default();
		assert_eq!(i18n.locale(), Locale::EnUs);
		assert_eq!(i18n.text("panel.timeline"), "Timeline");
		assert_eq!(i18n.text("action.export_g2da"), "Export G2DA…");

		i18n.set_locale(Locale::ZhCn);
		assert_eq!(i18n.text("panel.timeline"), "时间轴");
		// Entry missing zh-CN automatically falls back to en-US.
		assert_eq!(i18n.text("action.export_g2da"), "Export G2DA…");
		// Unknown key falls back to the key string itself.
		assert_eq!(i18n.text("missing.key"), "missing.key");

		assert_eq!(i18n.toggle(), Locale::EnUs);
		assert_eq!(i18n.text("panel.timeline"), "Timeline");
	}
}
