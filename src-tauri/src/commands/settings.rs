// Per-profile settings + provider plumbing + generation log (Phase 1).
//
// Types mirror src/types/settings.ts (camelCase); the frontend owns the
// shape, this module persists/normalizes and exposes the provider ping.
// API keys never leave this process; ping messages never carry them (P6/P7).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use crate::AppState;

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

// ── Settings commands ───────────────────────────────────────────────────────

/// Load a profile's settings; None when never saved (frontend seeds defaults).
#[tauri::command]
pub async fn get_settings(
    profile_id: String,
    state: State<'_, AppState>,
) -> Result<Option<Settings>, String> {
    let db = state.db.lock().await;
    match db.get_profile_settings(&profile_id).await? {
        Some(raw) => {
            let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            Ok(Some(normalize_settings(&value)))
        }
        None => Ok(None),
    }
}

/// Upsert a profile's settings blob (normalized before persisting).
#[tauri::command]
pub async fn save_settings(
    profile_id: String,
    settings: Value,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let json = serde_json::to_string(&normalize_settings(&settings)).map_err(|e| e.to_string())?;
    let db = state.db.lock().await;
    db.save_profile_settings(&profile_id, &json).await
}

// ── OS keychain (S18, §P3) ──────────────────────────────────────────────────
// Provider API keys live in the OS credential store (Windows Credential
// Manager / macOS Keychain / Linux secret-service via the `keyring` crate),
// never in the settings blob. Accounts are `api-key:<profile>:<kind>:<preset>`
// (see src/lib/settings/secrets.ts). Every command degrades to Err on
// platforms without a reachable keychain; the frontend then keeps keys in
// the blob (pre-S18 behavior) instead of losing them.

const KEYCHAIN_SERVICE: &str = "visionmachine";

#[tauri::command]
pub async fn keychain_set_secret(account: String, secret: String) -> Result<(), String> {
    let entry = keyring::Entry::new(KEYCHAIN_SERVICE, &account).map_err(|e| e.to_string())?;
    entry.set_password(&secret).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn keychain_get_secret(account: String) -> Result<Option<String>, String> {
    let entry = keyring::Entry::new(KEYCHAIN_SERVICE, &account).map_err(|e| e.to_string())?;
    match entry.get_password() {
        Ok(v) => Ok(Some(v)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
pub async fn keychain_delete_secret(account: String) -> Result<(), String> {
    let entry = keyring::Entry::new(KEYCHAIN_SERVICE, &account).map_err(|e| e.to_string())?;
    match entry.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

// ── Provider ping (P7: real reachability) ───────────────────────────────────

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TestProviderResult {
    pub reachable: bool,
    pub status: Option<u16>,
    /// Human-readable result. Never contains the API key (P6).
    pub message: String,
}

/// Pure — classifies a probe outcome without touching the network.
pub fn describe_provider_status(status: Option<u16>, host: &str) -> TestProviderResult {
    match status {
        Some(code) if code < 400 => TestProviderResult {
            reachable: true,
            status: Some(code),
            message: format!("HTTP {code} - endpoint reachable"),
        },
        Some(code) if code == 401 || code == 403 => TestProviderResult {
            reachable: true,
            status: Some(code),
            message: format!("HTTP {code} - reachable; API key may be invalid"),
        },
        Some(code) if code < 500 => TestProviderResult {
            reachable: true,
            status: Some(code),
            message: format!("HTTP {code} - reachable; check the URL"),
        },
        Some(code) => TestProviderResult {
            reachable: true,
            status: Some(code),
            message: format!("HTTP {code} - reachable; server error"),
        },
        None => TestProviderResult {
            reachable: false,
            status: None,
            message: format!("Cannot reach {host} (network or TLS error)"),
        },
    }
}

/// Scheme+host of a URL, for error messages. Never includes a key (P6/P7).
pub fn url_host(url: &str) -> String {
    url.trim().split('/').take(3).collect::<Vec<_>>().join("/")
}

// ── Probe plan (pure, unit-testable — B3 keyless local health probe) ────────
// The non-MCP branch of test_provider as a pure decision: which URL to GET and
// whether an auth header is attached + under which scheme. Keyless local
// engines (ComfyUI's /system_stats: `auth: "none"` + no key) must resolve to a
// BARE GET with no key header; a cloud preset with a key rides its scheme.
// Factored out so the probe plan is provable without a live network (the
// owner ships without probing a real engine) and guards against a key ever
// leaking onto a keyless local route or the pingPath join regressing.
/// The resolved non-MCP probe plan: target URL + whether a key header is sent
/// and under which scheme. `scheme` is meaningful only when `send_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbePlan {
    pub url: String,
    /// Attach an Authorization / Key header at all (false for keyless local).
    pub send_key: bool,
    /// Header form when `send_key`: "bearer" | "key-header" | "x-api-key".
    /// "none" (or an empty key) collapses to `send_key=false`.
    pub scheme: String,
}

pub fn resolve_probe_plan(
    base_url: &str,
    ping_path: Option<&str>,
    auth: Option<&str>,
    api_key: &str,
) -> ProbePlan {
    let trimmed = base_url.trim();
    let url = match ping_path.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => format!("{}{}", trimmed.trim_end_matches('/'), p),
        None => trimmed.to_string(),
    };
    let key = api_key.trim();
    let scheme = auth.unwrap_or("bearer").to_string();
    let send_key = !key.is_empty() && !scheme.eq_ignore_ascii_case("none");
    ProbePlan { url, send_key, scheme }
}

/// Real reachability probe. GET the base URL (or the preset's kind-aware
/// ping path) with the preset's auth scheme. Any HTTP response counts as
/// reachable; a transport failure does not. `ping_path` / `auth` are
/// optional — legacy callers (base + Bearer) keep today's behavior.
/// `transport: 'mcp'` switches to the stateless MCP `initialize` handshake
/// (POST /mcp) — local MCP servers do not answer a plain GET there.
#[tauri::command]
pub async fn test_provider(
    base_url: String,
    api_key: String,
    ping_path: Option<String>,
    auth: Option<String>,
    transport: Option<String>,
) -> Result<TestProviderResult, String> {
    let host = url_host(&base_url);
    let trimmed = base_url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("URL must start with http:// or https://".into());
    }

    let plan = resolve_probe_plan(&base_url, ping_path.as_deref(), auth.as_deref(), &api_key);
    let url = plan.url.clone();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    if transport.as_deref() == Some("mcp") {
        // POST the SAME initialize body the engine's MCP client uses; a bare
        // 200 is NOT enough — the result must identify an MCP server. No key
        // is sent (keyless local transport) and no error echoes one.
        let body = crate::generation::mcp::initialize_request(
            crate::generation::mcp::DEFAULT_PROTOCOL_VERSION,
        );
        let resp = client
            .post(&url)
            .header("Accept", crate::generation::mcp::MCP_ACCEPT)
            .json(&body)
            .send()
            .await;
        return match resp {
            Ok(r) => {
                let status = r.status().as_u16();
                let raw: Value = r.json().await.unwrap_or(Value::Null);
                match crate::generation::mcp::parse_response(&raw) {
                    Ok(result) if crate::generation::mcp::initialize_ok(&result) => {
                        Ok(TestProviderResult {
                            reachable: true,
                            status: Some(status),
                            message: format!(
                                "MCP initialize ok — {}",
                                result
                                    .get("serverInfo")
                                    .and_then(|s| s.get("name"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("MCP server")
                            ),
                        })
                    }
                    Ok(_) => Ok(describe_provider_status(Some(status), &host)),
                    Err(e) => Ok(TestProviderResult {
                        reachable: false,
                        status: Some(status),
                        message: format!("MCP initialize failed: {e}"),
                    }),
                }
            }
            Err(_) => Ok(describe_provider_status(None, &host)),
        };
    }
    let mut req = client.get(&url);
    if plan.send_key {
        let key = api_key.trim();
        req = match plan.scheme.as_str() {
            "key-header" => req.header(reqwest::header::AUTHORIZATION, format!("Key {key}")),
            "x-api-key" => req.header("x-api-key", key),
            "none" => req,
            _ => req.header(reqwest::header::AUTHORIZATION, format!("Bearer {key}")),
        };
    }
    match req.send().await {
        Ok(resp) => Ok(describe_provider_status(
            Some(resp.status().as_u16()),
            &host,
        )),
        Err(_) => Ok(describe_provider_status(None, &host)),
    }
}

// ── Expanded provider system: model listing + pricing retrieval ────────────

/// One listed model: id + optional live pricing (OpenRouter's /models
/// listing carries per-token pricing; OpenAI-shape listings without pricing
/// return None). The key never appears in the result or errors (P6).
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModelListing {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing: Option<Value>,
}

/// Dynamic model listing for free-form presets (Ollama /api/tags, LM Studio
/// / llama.cpp / OpenAI / OpenRouter /v1/models). `shape` = "openai"
/// ({data:[{id, pricing?}]}) | "ollama" ({models:[{name}]}). Read-only GET;
/// the UI merges the list into the model picker (settings pass).
#[tauri::command]
pub async fn list_provider_models(
    base_url: String,
    api_key: String,
    auth: Option<String>,
    endpoint: String,
    shape: String,
) -> Result<Vec<ModelListing>, String> {
    let trimmed = base_url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("URL must start with http:// or https://".into());
    }
    let url = format!("{}{}", trimmed.trim_end_matches('/'), endpoint.trim());
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.get(&url);
    let key = api_key.trim();
    if !key.is_empty() {
        req = match auth.as_deref().unwrap_or("bearer") {
            "key-header" => req.header(reqwest::header::AUTHORIZATION, format!("Key {key}")),
            "x-api-key" => req.header("x-api-key", key),
            "none" => req,
            _ => req.header(reqwest::header::AUTHORIZATION, format!("Bearer {key}")),
        };
    }
    let resp = req.send().await.map_err(|e| format!("model list transport: {e}"))?;
    let status = resp.status().as_u16();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if status >= 400 {
        // Redacted: the body may echo request metadata, never our key header.
        return Err(format!("model list HTTP {status}: {}", body));
    }
    Ok(parse_model_listing(&body, &shape))
}

/// Pure listing parser (unit-testable, no network).
pub fn parse_model_listing(body: &Value, shape: &str) -> Vec<ModelListing> {
    let mut out = Vec::new();
    match shape {
        "ollama" => {
            if let Some(arr) = body.get("models").and_then(|m| m.as_array()) {
                for m in arr {
                    if let Some(name) = m.get("name").and_then(|n| n.as_str()) {
                        out.push(ModelListing { id: name.to_string(), pricing: None });
                    }
                }
            }
        }
        _ => {
            // openai shape: {data:[{id, pricing?}]} — OpenRouter includes
            // per-token pricing objects; plain OpenAI listings carry none.
            if let Some(arr) = body.get("data").and_then(|d| d.as_array()) {
                for m in arr {
                    if let Some(id) = m.get("id").and_then(|i| i.as_str()) {
                        out.push(ModelListing {
                            id: id.to_string(),
                            pricing: m.get("pricing").filter(|p| !p.is_null()).cloned(),
                        });
                    }
                }
            }
        }
    }
    out
}

/// Pre-run cost estimate from the model's static PriceSpec data (catalog).
/// HONEST unknown: absent/unverified pricing reports known=false with the
/// reason — never a fabricated number. Provider-reported actual cost rides
/// output.json `cost` post-run (adapter reportedCost); live OpenRouter
/// pricing rides list_provider_models. Pure — no network.
#[tauri::command]
pub async fn estimate_generation_cost(
    spec: Value,
    seconds: f64,
    resolution: String,
) -> Result<Value, String> {
    Ok(estimate_cost_pure(&spec, seconds, &resolution))
}

/// Pure estimate core (unit-testable).
pub fn estimate_cost_pure(spec: &Value, seconds: f64, resolution: &str) -> Value {
    let Some(pricing) = spec.get("pricing").filter(|p| !p.is_null()) else {
        return json!({ "known": false, "basis": "no pricing data for this model" });
    };
    let unit = pricing.get("unit").and_then(|u| u.as_str()).unwrap_or("");
    let currency = pricing.get("currency").and_then(|c| c.as_str()).unwrap_or("USD");
    let source = pricing.get("source").and_then(|s| s.as_str()).unwrap_or("");
    let verified = pricing.get("verifiedAt").and_then(|v| v.as_str()).is_some();
    let rates = pricing.get("rates").filter(|r| !r.is_null());
    // Base fields every answer carries (unit/currency/source provenance).
    let base = || {
        let mut m = serde_json::Map::<String, Value>::new();
        m.insert("unit".into(), json!(unit));
        m.insert("currency".into(), json!(currency));
        m.insert("source".into(), json!(source));
        m
    };
    let answer = |mut m: serde_json::Map<String, Value>, known: bool, basis: String| {
        m.insert("known".into(), json!(known));
        m.insert("basis".into(), json!(basis));
        Value::Object(m)
    };
    if unit == "free-local" {
        let mut m = base();
        m.insert("estimatedUsd".into(), json!(0.0));
        return answer(m, true, "local hardware — $0 marginal cost".into());
    }
    let Some(rates) = rates else {
        return answer(base(), false, "pricing rates pending research (unverified)".into());
    };
    if !verified {
        return answer(base(), false, "pricing rates unverified — research pending".into());
    }
    let rate = rates
        .get(resolution)
        .and_then(|r| r.as_f64())
        .or_else(|| rates.get("base").and_then(|r| r.as_f64()));
    match unit {
        "per-video-second" => match rate {
            Some(r) => {
                let mut m = base();
                // Round to 4 decimals: cost display precision, no float dust.
                let usd = (r * seconds.max(0.0) * 10000.0).round() / 10000.0;
                m.insert("estimatedUsd".into(), json!(usd));
                answer(m, true, format!("{r} {currency}/s × {seconds:.1}s"))
            }
            None => answer(base(), false, "no rate for this resolution".into()),
        },
        "per-video" => {
            // Per-clip pricing (MiniMax Hailuo legacy): rates keyed
            // '<resolution>-<seconds>' — the per-second model mis-estimates
            // these (10s clips carry a different effective rate than 6s).
            let mut m = base();
            let mut found = false;
            let mut usd = 0.0;
            let mut key = String::new();
            if let Some(rates) = rates.as_object() {
                let secs = seconds.max(0.0).round() as i64;
                key = format!("{resolution}-{secs}");
                if let Some(r) = rates.get(&key).and_then(|r| r.as_f64()) {
                    usd = r;
                    found = true;
                } else if let Some(r) = rates.get("base").and_then(|r| r.as_f64()) {
                    usd = r;
                    found = true;
                    key = "base".into();
                }
            }
            if found {
                m.insert("estimatedUsd".into(), json!(usd));
                answer(m, true, format!("{usd} {currency}/video ({key})"))
            } else {
                answer(m, false, "no rate for this resolution/duration combo".into())
            }
        }
        "per-image" => match rate {
            Some(r) => {
                let mut m = base();
                m.insert("estimatedUsd".into(), json!(r));
                answer(m, true, format!("{r} {currency}/image"))
            }
            None => answer(base(), false, "no per-image rate".into()),
        },
        "per-token" => answer(
            base(),
            false,
            "token pricing needs usage counts — computed post-run from the response usage block".into(),
        ),
        "per-credit" | "per-unit" => {
            let conv = rates
                .get("usdPerCredit")
                .or_else(|| rates.get("usdPerUnit"))
                .and_then(|c| c.as_f64());
            match conv {
                Some(c) => {
                    let mut m = base();
                    m.insert("usdPerUnit".into(), json!(c));
                    answer(m, false, format!("provider reports {unit} post-run; USD conversion {c} available"))
                }
                None => answer(
                    base(),
                    false,
                    "provider reports credits/units post-run; USD pack rate pending research".into(),
                ),
            }
        }
        _ => answer(base(), false, format!("unknown pricing unit '{unit}'")),
    }
}

// ── Generation log commands (P5: entries arrive already redacted) ──────────

/// Upsert a redacted log entry (no keys, no raw local paths — this process
/// never sees the key, so it only persists what the frontend redacted).
#[tauri::command]
pub async fn log_generation(entry: Value, state: State<'_, AppState>) -> Result<(), String> {
    let db = state.db.lock().await;
    db.add_generation_log(&entry).await
}

#[tauri::command]
pub async fn get_generation_log(
    task_id: String,
    state: State<'_, AppState>,
) -> Result<Option<Value>, String> {
    let db = state.db.lock().await;
    db.get_generation_log(&task_id).await
}

#[tauri::command]
pub async fn list_generation_logs(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<Vec<Value>, String> {
    let db = state.db.lock().await;
    db.list_generation_logs(&session_id).await
}

// ── ffmpeg availability (two-variant ship: bundled / user-path / system) ─────

/// Set the user-supplied ffmpeg path for the locator chain (the frontend
/// mirrors settings.tools.ffmpegPath here on load + commit). Empty string
/// clears it so the chain falls through to bundled (full variant) / system.
/// Pure env write — no exec; the path itself is validated only when the
/// locator probes it with `-version` (and `probe_ffmpeg_path` allowlists
/// the basename before probing a user value).
#[tauri::command]
pub async fn set_ffmpeg_user_path(path: String) -> Result<(), String> {
    std::env::set_var("VM_FFMPEG_USER_PATH", path.trim().to_string());
    Ok(())
}

/// Probe the ffmpeg locator chain (bundled → user → system) and report the
/// winner + version line. Pure read; no exec of user paths beyond `-version`.
#[tauri::command]
pub async fn probe_ffmpeg() -> Result<crate::generation::FfmpegAvailability, String> {
    Ok(crate::generation::resolve_ffmpeg())
}

/// Probe a user-supplied ffmpeg path (Settings "Tools" field). Security: only
/// executables whose basename is exactly `ffmpeg(.exe)` / `ffprobe(.exe)`
/// are probed (anti path-traversal / arbitrary-exec), and the probe is the
/// harmless `-version` run. Returns the availability shape so the UI can
/// show "path ok (x.y.z)" / "not an ffmpeg executable".
#[tauri::command]
pub async fn probe_ffmpeg_path(
    path: String,
) -> Result<crate::generation::FfmpegAvailability, String> {
    use crate::generation::FfmpegAvailability;
    let p = std::path::PathBuf::from(path.trim());
    let Some(basename) = p.file_name().and_then(|n| n.to_str()) else {
        return Ok(FfmpegAvailability::none());
    };
    let allowed = matches!(
        basename,
        "ffmpeg" | "ffmpeg.exe" | "ffprobe" | "ffprobe.exe"
    );
    if !allowed || !p.is_file() {
        return Ok(FfmpegAvailability::none());
    }
    match probe_one(&p) {
        Some(version) => Ok(FfmpegAvailability {
            source: "user".into(),
            path: p.to_string_lossy().into_owned(),
            version_line: version,
        }),
        None => Ok(FfmpegAvailability::none()),
    }
}

/// Shared probe helper (also used by the locator internals in tests).
fn probe_one(path: &std::path::Path) -> Option<String> {
    let out = crate::generation::ffmpeg::silent_command(path)
        .arg("-version")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_preserves_sanitized_api_keys_by_preset_accounts() {
        // S18: sanitized blobs carry empty VALUES with map KEYS retained
        // (keychain account discovery). Rust normalize must pass both maps
        // through verbatim — filtering empties here would orphan keys.
        let raw = serde_json::json!({
            "providers": {
                "image": {
                    "preset": "agnes",
                    "apiKey": "",
                    "apiKeysByPreset": { "agnes": "", "openai": "" },
                    "baseUrlsByPreset": { "agnes": "https://example.invalid" }
                }
            }
        });
        let out = normalize_settings(&raw);
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(
            v["providers"]["image"]["apiKeysByPreset"],
            serde_json::json!({ "agnes": "", "openai": "" })
        );
        assert_eq!(
            v["providers"]["image"]["baseUrlsByPreset"],
            serde_json::json!({ "agnes": "https://example.invalid" })
        );
    }

    #[test]
    fn normalize_settings_preserves_verified_carousel_and_experimental() {
        // Same defect class as the TS normalize layers: a field absent from
        // the serde struct is erased on the next save/load and compiles clean.
        // Pin all three through a save → serialize → reload cycle.
        let raw = serde_json::json!({
            "providers": {
                "video": {
                    "preset": "custom",
                    "baseUrl": "https://api.openai.com/v1",
                    "model": "custom-video",
                    "verified": ["custom-video", "another-pending-id"]
                }
            },
            "carousel": { "immersiveSnaps": false, "autoScroll": "fast" },
            "experimental": { "composePipes": true }
        });
        let out = normalize_settings(&raw);
        assert_eq!(
            out.providers.video.verified,
            Some(vec!["custom-video".to_string(), "another-pending-id".to_string()])
        );
        assert!(!out.carousel.immersive_snaps);
        assert_eq!(out.carousel.auto_scroll, "fast");
        assert!(out.experimental.compose_pipes);

        // The exact blob save_settings persists must carry all three fields.
        let saved = serde_json::to_value(&out).unwrap();
        assert_eq!(
            saved["providers"]["video"]["verified"],
            json!(["custom-video", "another-pending-id"])
        );
        assert_eq!(saved["carousel"]["immersiveSnaps"], false);
        assert_eq!(saved["carousel"]["autoScroll"], "fast");
        assert_eq!(saved["experimental"]["composePipes"], true);

        // get_settings normalizes again on load — no field may be dropped.
        let reloaded = normalize_settings(&saved);
        assert_eq!(reloaded, out);
    }

    #[test]
    fn defaults_seed_carousel_and_experimental_blocks() {
        // Legacy blob without the blocks reseeds the frontend defaults:
        // carousel.immersiveSnaps=true / autoScroll=off, composePipes=false.
        let out = normalize_settings(&serde_json::json!({}));
        assert!(out.carousel.immersive_snaps);
        assert_eq!(out.carousel.auto_scroll, "off");
        assert!(!out.experimental.compose_pipes);
        // Unknown autoScroll values reseed to 'off' (mirrors guards.ts).
        let junk = normalize_settings(&serde_json::json!({
            "carousel": { "autoScroll": "nope" }
        }));
        assert_eq!(junk.carousel.auto_scroll, "off");
        // Serialize → absent fields stay absent (no phantom verified arrays).
        let json = serde_json::to_value(&Settings::default()).unwrap();
        assert!(json["providers"]["text"].get("verified").is_none());
    }

    #[test]
    fn default_settings_match_frontend_seed() {
        let json = serde_json::to_value(&Settings::default()).unwrap();
        assert_eq!(json["generationDefaults"]["fps"], 24.0);
        assert_eq!(json["generationDefaults"]["resolution"], "720p");
        assert_eq!(json["generationDefaults"]["orientation"], "horizontal");
        assert_eq!(json["generationDefaults"]["qValue"], 18.0);
        assert_eq!(json["generationDefaults"]["cValue"], 7.0);
        assert_eq!(json["generationDefaults"]["concurrency"], "sequential");
        assert_eq!(json["generationDefaults"]["alwaysNewSeed"], true);
        assert_eq!(json["providers"]["text"]["preset"], "agnes");
        assert_eq!(json["providers"]["text"]["model"], "agnes-2.5-flash");
        assert_eq!(json["providers"]["image"]["model"], "agnes-image-2.5-flash");
        assert_eq!(json["providers"]["video"]["model"], "agnes-video-2.5-flash");
        assert_eq!(json["providers"]["video"]["apiKey"], "");
        assert_eq!(
            json["providers"]["video"]["baseUrl"],
            "https://apihub.agnes-ai.com"
        );
    }

    #[test]
    fn legacy_generation_defaults_default_to_new_seed() {
        // Pre-seed row without alwaysNewSeed → defaults to true.
        let d: GenerationDefaults = serde_json::from_value(serde_json::json!({
            "fps": 24, "resolution": "720p", "orientation": "horizontal",
            "qValue": 18, "cValue": 7, "concurrency": "sequential"
        }))
        .unwrap();
        assert!(d.always_new_seed);
        // Explicit false is honored.
        let d2: GenerationDefaults =
            serde_json::from_value(serde_json::json!({ "alwaysNewSeed": false })).unwrap();
        assert!(!d2.always_new_seed);
    }

    #[test]
    fn normalize_sanitize_out_of_range_scalars() {
        let raw = serde_json::json!({
            "generationDefaults": { "fps": 0.0, "qValue": 99.0, "concurrency": "sometimes" },
            "providers": { "video": { "preset": "custom", "model": "custom-video" } },
        });
        let out = normalize_settings(&raw);
        assert_eq!(out.generation_defaults.fps, 24.0);
        assert_eq!(out.generation_defaults.concurrency, "sequential");
        // Item 3 (RC4): out-of-range scalars are CLAMPED to the Q/C range
        // (was: any finite value survived, seeding unrepresentable pipes).
        assert_eq!(out.generation_defaults.q_value, 30.0);
        assert_eq!(out.providers.video.model, "custom-video");
        // Missing slots reseed
        assert_eq!(out.providers.text.model, "agnes-2.5-flash");
    }

    #[test]
    fn normalize_rejects_garbage_to_defaults() {
        let out = normalize_settings(&Value::String("garbage".into()));
        assert_eq!(out, Settings::default());
    }

    #[test]
    fn provider_status_classification() {
        let ok = describe_provider_status(Some(200), "https://x.example");
        assert!(ok.reachable && ok.status == Some(200));
        assert!(ok.message.contains("HTTP 200"));

        let auth = describe_provider_status(Some(401), "https://x.example");
        assert!(auth.reachable && auth.status == Some(401));
        assert!(auth.message.contains("API key"));

        let bad_url = describe_provider_status(Some(404), "https://x.example");
        assert!(bad_url.reachable && bad_url.message.contains("check the URL"));

        let server = describe_provider_status(Some(500), "https://x.example");
        assert!(server.reachable && server.message.contains("server error"));

        let down = describe_provider_status(None, "https://x.example");
        assert!(!down.reachable && down.status.is_none());
        assert!(down.message.contains("x.example"));

        // Keys never leak into messages (P6)
        for r in [ok, auth, bad_url, server, down] {
            assert!(!r.message.contains("sk-"));
        }
    }

    /// B3 — keyless local health probe plan (ComfyUI /system_stats). Pure,
    /// so it proves the probe wiring WITHOUT a live engine: the keyless
    /// `local-video` preset (`auth: "none"` + empty key + `/system_stats`
    /// pingPath) resolves to a BARE GET on the joined URL with NO key header
    /// (send_key=false) — a key must never leak onto a keyless local route.
    /// The reachable/offline split is already in `describe_provider_status`
    /// (Some(code)=up incl. a server 5xx; None=transport offline); this pins
    /// that the PLAN the probe builds is correct so that split is meaningful.
    #[test]
    fn keyless_local_probe_plan_is_a_bare_get_with_no_key() {
        // ComfyUI-class local video engine: keyless, /system_stats health route.
        let plan = resolve_probe_plan(
            "http://localhost:8188",
            Some("/system_stats"),
            Some("none"),
            "", // no key
        );
        assert_eq!(plan.url, "http://localhost:8188/system_stats");
        assert!(!plan.send_key, "a keyless local route must not send any key header");

        // A key with a `none` scheme is STILL a bare GET (the scheme is the
        // authority, not the key's mere presence) — no silent Bearer leak.
        let none_scheme = resolve_probe_plan(
            "http://localhost:8188",
            None, Some("none"), "sk-leak-me-not",
        );
        assert!(!none_scheme.send_key, "`none` scheme must not send the key even if present");
        assert_eq!(none_scheme.url, "http://localhost:8188");

        // A cloud preset with a key rides its scheme: bearer + pingPath join.
        let bearer = resolve_probe_plan(
            "https://api.vendor.test/v1",
            Some("/models"),
            None, // auth: None -> default "bearer"
            "sk-live-key",
        );
        assert!(bearer.send_key);
        assert_eq!(bearer.scheme, "bearer");
        assert_eq!(bearer.url, "https://api.vendor.test/v1/models");

        // key-header + x-api-key schemes are preserved verbatim.
        let kh = resolve_probe_plan(
            "https://api.test", None, Some("key-header"), "k1",
        );
        assert!(kh.send_key && kh.scheme == "key-header");
        let xak = resolve_probe_plan(
            "https://api.test", None, Some("x-api-key"), "k2",
        );
        assert!(xak.send_key && xak.scheme == "x-api-key");

        // Trailing-slash base is trimmed before the pingPath join (no "//").
        let slashy = resolve_probe_plan("http://localhost:8188/", Some("/system_stats"), None, "");
        assert_eq!(slashy.url, "http://localhost:8188/system_stats");
    }

    #[test]
    fn url_host_strips_path_keeps_scheme() {
        assert_eq!(
            url_host("https://api.agnes.example/v1"),
            "https://api.agnes.example"
        );
        assert_eq!(url_host("http://localhost:8000"), "http://localhost:8000");
        assert_eq!(url_host("  https://x.example/a/b  "), "https://x.example");
    }

    // ── Expanded provider system: listing + estimate ──

    #[test]
    fn model_listing_parses_openai_and_ollama_shapes() {
        let openai = json!({ "data": [
            { "id": "gpt-4.1" },
            { "id": "anthropic/claude-sonnet-4.5", "pricing": { "prompt": "0.000003", "completion": "0.000015" } }
        ]});
        let list = parse_model_listing(&openai, "openai");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "gpt-4.1");
        assert!(list[0].pricing.is_none());
        assert_eq!(list[1].pricing.as_ref().unwrap()["prompt"], "0.000003");
        let ollama = json!({ "models": [{ "name": "llama3.1:8b" }, { "name": "qwen2.5:14b" }] });
        let list = parse_model_listing(&ollama, "ollama");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "llama3.1:8b");
        assert!(parse_model_listing(&json!({}), "openai").is_empty());
    }

    #[test]
    fn cost_estimate_is_honest_about_unknowns() {
        // No pricing data → unknown, never a fabricated number.
        let est = estimate_cost_pure(&json!({ "id": "m" }), 5.0, "720p");
        assert_eq!(est["known"], false);
        // Unverified rates → unknown even when rates exist.
        let unverified = json!({ "pricing": { "unit": "per-video-second", "currency": "USD",
                                              "rates": { "base": 0.05 }, "verifiedAt": null } });
        assert_eq!(estimate_cost_pure(&unverified, 5.0, "720p")["known"], false);
        // Verified per-second rate → known estimate (resolution-tiered).
        let verified = json!({ "pricing": { "unit": "per-video-second", "currency": "USD",
                                            "rates": { "base": 0.05, "1080p": 0.10 },
                                            "verifiedAt": "2026-11-21", "source": "https://x" } });
        let est = estimate_cost_pure(&verified, 6.0, "720p");
        assert_eq!(est["known"], true);
        assert_eq!(est["estimatedUsd"], json!(0.30));
        let est = estimate_cost_pure(&verified, 6.0, "1080p");
        assert_eq!(est["estimatedUsd"], json!(0.60));
        // Local = $0 marginal, known.
        let local = json!({ "pricing": { "unit": "free-local", "currency": "USD",
                                         "rates": { "base": 0 }, "verifiedAt": "2026-11-21" } });
        let est = estimate_cost_pure(&local, 6.0, "720p");
        assert_eq!(est["known"], true);
        assert_eq!(est["estimatedUsd"], json!(0.0));
        // Token pricing is post-run (usage counts), credits post-run (units).
        let tokens = json!({ "pricing": { "unit": "per-token", "currency": "USD",
                                          "rates": { "base": 0.000003 }, "verifiedAt": "2026-11-21" } });
        assert_eq!(estimate_cost_pure(&tokens, 0.0, "720p")["known"], false);
    }

    #[test]
    fn cost_estimate_per_video_combo_rates() {
        // Per-clip: rates keyed '<resolution>-<seconds>' with a 'base' fallback.
        let pv = json!({ "pricing": { "unit": "per-video", "currency": "USD",
                                      "rates": { "720p-6": 0.15, "720p-10": 0.25, "base": 0.20 },
                                      "verifiedAt": "2026-11-21", "source": "https://x" } });
        let est = estimate_cost_pure(&pv, 6.0, "720p");
        assert_eq!(est["known"], true);
        assert_eq!(est["estimatedUsd"], json!(0.15));
        assert_eq!(est["basis"], "0.15 USD/video (720p-6)");
        let est = estimate_cost_pure(&pv, 10.0, "720p");
        assert_eq!(est["estimatedUsd"], json!(0.25));
        // Unlisted combo → 'base' fallback, still known.
        let est = estimate_cost_pure(&pv, 6.0, "1080p");
        assert_eq!(est["known"], true);
        assert_eq!(est["estimatedUsd"], json!(0.20));
        assert_eq!(est["basis"], "0.2 USD/video (base)");
        // Fractional seconds round to the nearest whole-clip length.
        assert_eq!(estimate_cost_pure(&pv, 6.4, "720p")["estimatedUsd"], json!(0.15));
        // Combo rate missing AND no base → unknown, never a fabricated number.
        let no_base = json!({ "pricing": { "unit": "per-video", "currency": "USD",
                                           "rates": { "720p-6": 0.15 },
                                           "verifiedAt": "2026-11-21" } });
        let est = estimate_cost_pure(&no_base, 10.0, "720p");
        assert_eq!(est["known"], false);
        assert!(est["basis"].as_str().unwrap().contains("combo"));
        // Unverified rates → unknown even when a combo rate exists.
        let unverified = json!({ "pricing": { "unit": "per-video", "currency": "USD",
                                              "rates": { "base": 0.2 }, "verifiedAt": null } });
        assert_eq!(estimate_cost_pure(&unverified, 6.0, "720p")["known"], false);
    }
}
