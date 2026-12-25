//! Pure settings model + normalization. R7 layering: this is the data/leaf
//! layer for the settings blob (mirrors `src/types/settings.ts`).
//!
//! `commands/settings.rs` (the Tauri command layer) and
//! `generation/provider.rs` (the business layer) both consume these types.
//! They now import them from HERE (`crate::models::settings`) instead of
//! reaching up into the command module — that removes the last
//! `generation -> commands` edge tracked in `arch_gate.rs`.
//!
//! No I/O, no Tauri, no network: `normalize_settings` is a pure
//! field-level sanitizer (the frontend owns the shape; this clamps scalars
//! so a corrupted row can never poison the UI). API keys never live in the
//! blob (S18 keychain, §P3) and never leave the process.

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ── Settings types (mirrors src/types/settings.ts) ────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSlot {
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    /// Owner live-verified model ids (vendor-scoped): lifts the catalog
    /// `pending` gate on this machine. Absent = none verified. Mirrors
    /// ProviderSlot.verified in src/types/settings.ts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<Vec<String>>,
    /// Per-preset apiKey memory (mirrors ProviderSlot.apiKeysByPreset).
    /// S18: values are EMPTY once keys moved to the OS keychain — the map
    /// KEYS are the account discovery manifest and must survive the
    /// roundtrip verbatim (no empty-value filtering on the Rust side;
    /// the TS normalizer filters/synthesizes on load after hydration).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_keys_by_preset: Option<std::collections::BTreeMap<String, String>>,
    /// Per-preset baseUrl memory (mirrors ProviderSlot.baseUrlsByPreset);
    /// passthrough for the same reason — previously dropped here, which
    /// silently lost per-preset URL memory across desktop save/load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_urls_by_preset: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GenerationDefaults {
    #[serde(default)]
    pub fps: f64,
    #[serde(default)]
    pub resolution: String,
    #[serde(default)]
    pub orientation: String,
    #[serde(default)]
    pub q_value: f64,
    #[serde(default)]
    pub c_value: f64,
    #[serde(default)]
    pub concurrency: String,
    /// Legacy rows (pre-seed) default to true: fresh seed each run.
    #[serde(default = "default_true")]
    pub always_new_seed: bool,
}

fn default_true() -> bool {
    true
}

impl Default for GenerationDefaults {
    fn default() -> Self {
        Self {
            fps: 24.0,
            resolution: "720p".into(),
            orientation: "horizontal".into(),
            q_value: 18.0,
            c_value: 7.0,
            concurrency: "sequential".into(),
            always_new_seed: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileBlock {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub theme: String,
    #[serde(default)]
    pub layout: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSlots {
    #[serde(default)]
    pub text: ProviderSlot,
    #[serde(default)]
    pub image: ProviderSlot,
    #[serde(default)]
    pub video: ProviderSlot,
}

impl Default for ProviderSlots {
    fn default() -> Self {
        // Per-kind seed — must stay in sync with the frontend DEFAULT_SETTINGS
        // (src/lib/settings/guards.ts). Model ids + host-root base URL come
        // from the Agnes catalog (docs/agnes-model-catalog.md).
        fn slot(model: &str) -> ProviderSlot {
            ProviderSlot {
                preset: "agnes".into(),
                base_url: "https://apihub.agnes-ai.com".into(),
                api_key: String::new(),
                model: model.into(),
                verified: None,
                api_keys_by_preset: None,
                base_urls_by_preset: None,
            }
        }
        Self {
            text: slot("agnes-2.5-flash"),
            image: slot("agnes-image-2.5-flash"),
            video: slot("agnes-video-2.5-flash"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolsBlock {
    /// User-supplied ffmpeg executable path (tiny-variant escape hatch; also
    /// overrides the bundled binary when set). Probed with `-version` only.
    #[serde(default)]
    pub ffmpeg_path: String,
}

/// Top-panel carousel treatment (mirrors CarouselBlock in
/// src/types/settings.ts). Immersive Snaps ships ON, auto-scroll ships OFF.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CarouselBlock {
    /// Only an explicit false disables the dissolve treatment.
    #[serde(default = "default_true")]
    pub immersive_snaps: bool,
    /// 'off' (default) | 'steady' | 'fast'; unknown values reseed to 'off'.
    #[serde(default = "default_auto_scroll")]
    pub auto_scroll: String,
}

fn default_auto_scroll() -> String {
    "off".into()
}

impl Default for CarouselBlock {
    fn default() -> Self {
        Self {
            immersive_snaps: true,
            auto_scroll: "off".into(),
        }
    }
}

/// Experimental / opt-in feature gates (mirrors ExperimentalBlock in
/// src/types/settings.ts). Every gate is OFF by default.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentalBlock {
    /// "Experimental compose pipes" — OFF (classic lossless splice) unless
    /// explicitly enabled.
    #[serde(default)]
    pub compose_pipes: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub profile: ProfileBlock,
    #[serde(default)]
    pub generation_defaults: GenerationDefaults,
    #[serde(default)]
    pub providers: ProviderSlots,
    #[serde(default)]
    pub tools: ToolsBlock,
    #[serde(default)]
    pub carousel: CarouselBlock,
    #[serde(default)]
    pub experimental: ExperimentalBlock,
}

/// Field-level sanitize: serde defaults make a blob structurally valid, but
/// scalars may be out of range — clamp back so a corrupted row can never
/// poison the UI. Mirrors the frontend normalizeSettings (guards.ts).
pub fn normalize_settings(raw: &Value) -> Settings {
    let mut out: Settings = serde_json::from_value(raw.clone()).unwrap_or_default();
    if !out.generation_defaults.fps.is_finite() || out.generation_defaults.fps <= 0.0 {
        out.generation_defaults.fps = 24.0;
    }
    // Item 3 (RC4): Q/C defaults are range-clamped like every other Q/C
    // write (Q 5..30, C 0.5..15) — a stored out-of-range default used to
    // seed pipes the sliders could not represent.
    if !out.generation_defaults.q_value.is_finite() {
        out.generation_defaults.q_value = 18.0;
    }
    out.generation_defaults.q_value = out.generation_defaults.q_value.clamp(5.0, 30.0);
    if !out.generation_defaults.c_value.is_finite() {
        out.generation_defaults.c_value = 7.0;
    }
    out.generation_defaults.c_value = out.generation_defaults.c_value.clamp(0.5, 15.0);
    if out.generation_defaults.concurrency != "sequential"
        && out.generation_defaults.concurrency != "parallel"
    {
        out.generation_defaults.concurrency = "sequential".into();
    }
    // Carousel auto-scroll: mirror guards.ts — only off/steady/fast are valid;
    // unknown values reseed to the 'off' default instead of poisoning the UI.
    if out.carousel.auto_scroll != "off"
        && out.carousel.auto_scroll != "steady"
        && out.carousel.auto_scroll != "fast"
    {
        out.carousel.auto_scroll = "off".into();
    }
    // A partially corrupted blob may carry empty slots (serde per-field
    // defaults are all-empty) — reseed them per kind, mirroring the
    // frontend normalizeSlot fallbacks.
    reseed_slot(&mut out.providers.text, "agnes-2.5-flash");
    reseed_slot(&mut out.providers.image, "agnes-image-2.5-flash");
    reseed_slot(&mut out.providers.video, "agnes-video-2.5-flash");
    out
}

fn reseed_slot(slot: &mut ProviderSlot, default_model: &str) {
    if slot.preset.is_empty() {
        slot.preset = "agnes".into();
    }
    if slot.model.is_empty() {
        slot.model = default_model.into();
    }
}
