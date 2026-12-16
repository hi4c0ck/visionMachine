//! Request shapers (docs/provider-engine-tasks.md, Phase C).
//!
//! One pure payload builder per `requestFormat`. (spec, stage data) ->
//! `serde_json::Value`. No HTTP, no IO — fully unit-testable.
//!
//! The "stage data" is a per-stage context built by the registry from the
//! pipe media snapshot (keyframes + subjects + media mode), plus the
//! finished image outputs feeding the video stage.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::generation::specs::ModelSpecWire;

/// One upstream image output feeding the video stage, in stable order:
/// keyframes (slot order) then subjects (pipe order). The `<Picture N>`
/// numbering (O5) is defined by this order.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamOutput {
    /// keyframe id / subject ref id.
    pub source_id: String,
    /// "keyframe" | "subject".
    pub kind: String,
    /// Primary source for the video API: a fetchable remote URL when the
    /// provider returned one; the local media-tree path otherwise. The
    /// shaper sends this value to the provider.
    #[serde(default, alias = "local_path")]
    pub primary: String,
    /// Fallback source (local media-tree file). The provider engine can
    /// base64-encode this if the remote primary is unreachable. Always
    /// present for generated pieces; mirrors `primary` for `url` pieces.
    #[serde(default)]
    pub local_path: String,
}

/// Per-stage context the shapers consume. One instance is built by the
/// registry for each engine stage before the shaper runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageContext {
    /// The final prompt string (video stage) or the piece's own prompt
    /// (image stages — O1: no pipe-prompt fallback).
    pub prompt: String,
    /// Pipe-level frame count (8n+1, guaranteed by the pre-check; E6).
    #[serde(default)]
    pub length_frames: u32,
    /// Pipe-level fps.
    pub fps: u32,
    pub resolution: String,
    pub orientation: String,
    /// 0012: the session target size (round-even'd W x H) the run is pinned to.
    /// Used by `resolve_target_size` for the nearest-ratio request hint when a
    /// custom target overrides the orientation's preset aspect. 0 = absent ->
    /// fall back to the orientation's ratio map (today's behavior).
    #[serde(default)]
    pub target_w: u32,
    #[serde(default)]
    pub target_h: u32,
    /// 0012 Phase 4: per-piece explicit image-generation size override
    /// (provider tier, e.g. "2K"). `None` = use the session default
    /// (`resolve_target_size`). Image stages only; R-3: request tier/ratio
    /// only, never the image bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_size: Option<String>,
    /// 0012 Phase 4: per-piece explicit image-generation ratio override
    /// (e.g. "1:1"). `None` = use the session default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_ratio: Option<String>,
    /// 0012: explicit session video aspect-ratio override (a `limits.ratios`
    /// entry, e.g. "21:9"). When set, the VIDEO shaper uses it directly as
    /// the `aspect_ratio` request param instead of the orientation→ratio_map
    /// derivation. `None` = legacy behavior (orientation drives the ratio).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_ratio: Option<String>,
    /// Pipe cValue; the shaper sends it under the spec's `guidance` param
    /// name only when set (E7).
    pub c_value: f32,
    /// Pipe qValue (inference steps). Logged only for Agnes video (Q4).
    #[serde(default)]
    pub q_value: u32,
    /// Reproducibility seed; sent only when the spec `supports_seed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    /// Stage kind: "keyframe" | "subject" | "video".
    pub source_kind: String,
    /// keyframe slot index / subject ordinal / pipe id.
    pub source_id: String,
    /// Piece's image type: "url" | "txt2img" | "img2img" (image stages only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_type: Option<String>,
    /// img2img reference URL (image stages only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_url: Option<String>,
    /// Pipe media mode: "keyframes" | "reference" (video stage).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_mode: Option<String>,
    /// Finished image-stage outputs feeding the video stage, in stable order
    /// (keyframes slot order then subjects pipe order). `<Picture N>` = the
    /// Nth subject's position in this list (O5).
    #[serde(default)]
    pub upstream: Vec<UpstreamOutput>,
}

/// Dispatch on the spec's `requestFormat` and build the wire payload.
/// `None` (unknown format / pending) → `Err` with a concrete message.
pub fn shape_request(spec: &ModelSpecWire, ctx: &StageContext) -> Result<Value, String> {
    match spec.request_format.as_str() {
        "image-gen" => Ok(shape_image_gen(spec, ctx)),
        // `video-job-frames` (V2.0 fps-native) was removed with the legacy
        // V2.0 model (P1-7, 2026-11-11): no catalog model declares it — the
        // V2.5-series is the only video engine. An old payload naming it now
        // surfaces a concrete "unsupported request format" error instead of
        // silently shaping a retired route.
        "video-job-seconds" => Ok(shape_video_job_seconds(spec, ctx)),
        "video-job" => Ok(shape_video_job_generic(spec, ctx)),
        "chat" => Ok(shape_chat(spec, ctx)),
        other => Err(format!(
            "unsupported request format '{}' (model {})",
            other, spec.id
        )),
    }
}

// ── Shared helpers ───────────────────────────────────────────────────────────

/// E5/E6: round to 1 decimal, clamp to `[lo, hi]`, return as a fixed-1-decimal
/// string (seconds-based video models take a STRING like `"5.0"`).
pub fn format_seconds(frames: u32, fps: u32, range: Option<[f64; 2]>) -> String {
    let raw = frames as f64 / fps.max(1) as f64;
    let clamped = match range {
        Some([lo, hi]) => raw.clamp(lo, hi),
        None => raw,
    };
    // 1 decimal, always shown (e.g. 5 -> "5.0").
    format!("{:.1}", clamped)
}

/// E2/catalog URL option (a): substitute `{videoId}` / `{model}` in the
/// poll template.
pub fn substitute_poll_template(template: &str, video_id: &str, model: &str) -> String {
    template
        .replace("{videoId}", video_id)
        .replace("{model}", model)
}

/// Clamp a value into a `[lo, hi]` range.
pub fn clamp_to_range<T: PartialOrd + Copy>(v: T, lo: T, hi: T) -> T {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// E8: read `limits.size_map[resolution]`; `None` → omit the param.
pub fn pick_image_size(spec: &ModelSpecWire, resolution: &str) -> Option<String> {
    spec.limits
        .size_map
        .as_ref()
        .and_then(|m| m.get(resolution))
        .cloned()
}

/// E8: read `limits.ratio_map[orientation]`; `None` → omit the param.
pub fn pick_ratio(spec: &ModelSpecWire, orientation: &str) -> Option<String> {
    spec.limits
        .ratio_map
        .as_ref()
        .and_then(|m| m.get(orientation))
        .cloned()
}

/// 0012 D1 / R-1..R-2: clamp a resolved (tier, ratio) pair to the model's
/// DECLARED allowed lists so a catalog drift or an unsupported combo (e.g. a
/// square `1:1` a specific model doesn't offer) can never be sent and 400.
///
/// - `tier`: when `spec.limits.resolutions` is present and non-empty, a tier
///   that is not in that list is dropped (`None` → the provider's implicit
///   default applies) instead of risking a live 400.
/// - `ratio`: when `spec.limits.ratios` is present and non-empty, a ratio not
///   in that list is dropped the same way.
///
/// This is the "effective application" guard: it runs on BOTH the
/// session-default path and the per-piece override path, so a user-picked
/// custom size that the current model actually rejects is also neutralized
/// before the request is built.
pub fn guard_supported(
    spec: &ModelSpecWire,
    tier: Option<String>,
    ratio: Option<String>,
) -> (Option<String>, Option<String>) {
    let in_list = |val: &str, list: &Option<Vec<String>>| match list {
        Some(list) if !list.is_empty() => list.iter().any(|x| x == val),
        _ => true, // no declared list -> trust the value
    };
    let tier = match tier {
        Some(t) if in_list(&t, &spec.limits.resolutions) => Some(t),
        Some(_) => None,
        None => None,
    };
    let ratio = match ratio {
        Some(r) if in_list(&r, &spec.limits.ratios) => Some(r),
        Some(_) => None,
        None => None,
    };
    (tier, ratio)
}

/// 0012 / R-1..R-2: resolve the (tier, ratio) request params for a model from
/// the session resolution + orientation + the pinned session target size.
///
/// - `tier` comes from `limits.size_map[resolution]` — a custom W x H target
///   does NOT change the provider tier (the provider renders its own size;
///   the compose step normalizes to the target, so the tier is only a hint).
/// - `ratio`: the orientation's `ratio_map` entry is the default. A custom
///   target whose aspect genuinely differs from the map's aspect overrides
///   it with the nearest supported ratio (edges 2.3/2.4/2.5). `target_w`/
///   `target_h` of 0 = "no target" -> the map value is used verbatim
///   (today's behavior, legacy callers).
pub fn resolve_target_size(
    spec: &ModelSpecWire,
    resolution: &str,
    orientation: &str,
    target_w: u32,
    target_h: u32,
) -> (Option<String>, Option<String>) {
    let tier = spec
        .limits
        .size_map
        .as_ref()
        .and_then(|m| m.get(resolution))
        .cloned();
    let ratio = pick_ratio(spec, orientation);
    if target_w == 0 || target_h == 0 {
        return (tier, ratio);
    }
    // A concrete target: keep the orientation's map ratio unless the target's
    // aspect is materially different, in which case pick the nearest one.
    let target_aspect = target_w as f64 / target_h.max(1) as f64;
    let differs = ratio
        .as_ref()
        .and_then(|r| parse_ratio_aspect(r))
        .map(|a| (a - target_aspect).abs() > 0.05)
        .unwrap_or(true); // no map entry -> let nearest_ratio decide
    let ratio = if differs {
        nearest_ratio(spec, target_w, target_h).or(ratio)
    } else {
        ratio
    };
    (tier, ratio)
}

fn parse_ratio_aspect(ratio: &str) -> Option<f64> {
    let (a, b) = ratio.split_once(':')?;
    let n = a.parse::<f64>().ok()?;
    let d = b.parse::<f64>().ok()?;
    if d == 0.0 {
        None
    } else {
        Some(n / d)
    }
}

/// 0012: is an explicit `video_ratio` compatible with the session's
/// orientation? Orientation is a FILTER over the model's supported sizes, so
/// a stored ratio that contradicts the current orientation must not be sent
/// (it would generate, e.g., a landscape clip into a vertical session).
///
/// - `vertical`  -> only portrait ratios (aspect < 1)
/// - `square`    -> only square ratios  (aspect == 1)
/// - `horizontal` / anything else -> landscape ratios (aspect > 1)
///
/// A ratio that can't be parsed is treated as compatible (the guard layer
/// still clamps it to the model's declared lists), so a malformed value is
/// not silently forced onto the wrong shape.
pub(crate) fn ratio_compatible_with_orientation(ratio: &str, orientation: &str) -> bool {
    let Some(a) = parse_ratio_aspect(ratio) else {
        return true;
    };
    match orientation {
        "vertical" => a < 1.0,
        "square" => (a - 1.0).abs() < f64::EPSILON,
        _ => a > 1.0, // horizontal / unknown -> wide
    }
}

/// Pick the supported ratio (from `limits.ratios`) closest to the target
/// aspect `w / h`. Tie-break: the smaller denominator (edge 2.5). `None` when
/// the spec lists no ratios.
fn nearest_ratio(spec: &ModelSpecWire, w: u32, h: u32) -> Option<String> {
    let target_aspect = w as f64 / h.max(1) as f64;
    let mut best: Option<(f64, i64, String)> = None; // (dist, den, ratio)
    for ratio in spec.limits.ratios.iter().flatten() {
        let (num, den) = match ratio.split_once(':') {
            Some((a, b)) => match (a.parse::<f64>(), b.parse::<i64>()) {
                (Ok(n), Ok(d)) if d != 0 => (n, d),
                _ => continue,
            },
            None => continue,
        };
        let dist = (num / den as f64 - target_aspect).abs();
        let better = match &best {
            None => true,
            Some((bd, _, _)) if dist < *bd => true,
            Some((bd, bden, _)) if dist == *bd && den < *bden => true,
            _ => false,
        };
        if better {
            best = Some((dist, den, ratio.clone()));
        }
    }
    best.map(|(_, _, r)| r)
}

/// Seed only when the spec supports it AND a value was provided (E-seed).
fn seed_value(spec: &ModelSpecWire, ctx: &StageContext) -> Option<i64> {
    spec.supports_seed().then(|| ctx.seed).flatten()
}

/// cValue under the spec's `guidance` param name, only when the flag is set
/// (E7). Absent → the value is logged only, never sent.
///
/// Item 8 (live-probed 2026-11-19): two refinements at this SINGLE wire
/// chokepoint —
/// 1. img2img-only gate: the Agnes TEXT-image queue 400s on guidance_scale;
///    the IMG2IMG queue accepts it. When the spec declares img2img_only,
///    the knob rides only requests carrying a reference image.
/// 2. INVERSION: product semantics are higher C = more dreaming; provider
///    CFG semantics are higher guidance = stronger prompt adherence = less
///    dreaming. With a declared guidanceRange [lo, hi] (product units),
///    wire = (lo + hi) − cValue. UI/store/log values stay in PRODUCT units —
///    the inversion lives HERE only. No range → verbatim (a provider whose
///    semantics already match the product).
fn guidance_value(spec: &ModelSpecWire, ctx: &StageContext) -> Option<(String, f32)> {
    let name = spec.guidance.clone()?;
    if spec.img2img_only() && ctx.reference_url.is_none() {
        return None;
    }
    let val = match spec.guidance_range {
        Some([lo, hi]) => (lo + hi) - ctx.c_value,
        None => ctx.c_value,
    };
    Some((name, val))
}

/// Item 8: qValue under the spec's `steps` param name (inference steps),
/// same img2img gate as guidance. Steps direction matches the product Q
/// (more steps = more quality) — sent verbatim, no inversion.
fn steps_value(spec: &ModelSpecWire, ctx: &StageContext) -> Option<(String, u32)> {
    let name = spec.steps.clone()?;
    if spec.img2img_only() && ctx.reference_url.is_none() {
        return None;
    }
    Some((name, ctx.q_value))
}

// ── `image-gen` (agnes image 2.5-flash / 2.1-flash) ────────────────────────

fn shape_image_gen(spec: &ModelSpecWire, ctx: &StageContext) -> Value {
    // Ask for the image as a remote CDN `url` — the FLUENT chain. The image
    // stage's CDN URL becomes `UpstreamOutput.primary`, so the video stage's
    // `first_frame`/`last_frame` carry a fetchable URL that the Agnes video
    // backend retrieves SERVER-SIDE (their infra, un-gated). That is how the
    // i2v route has always worked.
    //
    // The 403 is client-egress-only: our desktop client cannot download the
    // CDN url (live-verified 2026-11-09 — fresh AND stale urls, plain GET,
    // Bearer GET, and Chrome/reqwest/curl UAs all 403 from our IP, while the
    // provider's own video backend fetches it fine server-side). So the
    // image stage treats the local materialization as BEST-EFFORT: a failed
    // CDN download degrades the local preview cache, never the task — the
    // fluent remote chain (url → video API) is what carries the i2v route.
    //
    // Live-verified 2026-11-09: the image API returns `url` XOR `b64_json`
    // per response in every request shape we can build (response_format=url
    // → url only; =b64_json → b64 only; return_base64 does not stack).
    // `url` mode keeps `remote_url` populated, which is what the video stage
    // needs.
    let mut extra_body = json!({ "response_format": "url" });
    // PITFALL (catalog-locked): response_format lives INSIDE extra_body,
    // never top-level (top-level → HTTP 400).
    // img2img: extra_body.image = [referenceUrl] (public URL; Data-URI
    // deferred per Q8).
    if let Some(ref_url) = &ctx.reference_url {
        extra_body["image"] = json!([ref_url]);
    }
    let mut payload = json!({
        "model": spec.id,
        "prompt": ctx.prompt,
        "extra_body": extra_body,
    });
    // 0012 / R-1..R-2: tier + ratio resolved from the spec's maps and the
    // pinned session target (custom aspect -> nearest supported ratio).
    let (mut size, mut ratio) =
        resolve_target_size(spec, &ctx.resolution, &ctx.orientation, ctx.target_w, ctx.target_h);
    // 0012 Phase 4 (4.1/4.2): a per-piece explicit override wins over the
    // session default. Only the image stage carries these; R-3 — they change
    // the request tier/ratio, never the image bytes.
    if let Some(s) = ctx.image_size.clone() {
        size = Some(s);
    }
    if let Some(r) = ctx.image_ratio.clone() {
        ratio = Some(r);
    }
    // 0012 D1: clamp to the model's declared lists (a rejected square/ratio is
    // dropped, not sent) so a catalog drift can't 400 the request.
    let (size, ratio) = guard_supported(spec, size, ratio);
    if let Some(size) = size {
        payload["size"] = json!(size);
    }
    if let Some(ratio) = ratio {
        payload["ratio"] = json!(ratio);
    }
    if let Some((name, val)) = guidance_value(spec, ctx) {
        payload[name] = json!(val);
    }
    // Item 8: quality (inference steps) rides the same img2img gate.
    if let Some((name, val)) = steps_value(spec, ctx) {
        payload[name] = json!(val);
    }
    payload
}

// ── `video-job-seconds` (agnes-video-2.5-flash, and 2.5 paid later) ───────

/// Resolve the wire `mode` for seconds-based video models. Model-agnostic:
/// driven by `spec.media` (modes / max caps / dual), the pipe's `media_mode`
/// flag, and which upstream media kinds actually carry content.
///
/// Rule (catalog "Mode rules" + Q7):
/// 1. Flag wins when present: `"keyframes"` -> `"keyframe"`,
///    `"reference"` -> `"reference"`, `"text"` -> `"text"` (an explicit
///    text lock — S9 — is a first-class flag value).
/// 2. Absent / unknown flag -> derive from content: subjects with content ->
///    `"reference"`; else keyframes with content -> `"keyframe"`; else
///    `"text"`.
/// 3. Gate on `spec.media.modes` when it is present and non-empty: an
///    unsupported preferred mode falls back (reference -> keyframe -> text;
///    text -> keyframe -> reference -> text).
/// 4. Downgrade when the mode's media kind has no content: before dropping
///    to `"text"`, cross-fall to the OTHER media kind when it has content
///    AND the model supports it (keyframe + no frames + settled subjects ->
///    reference, and vice versa); only then fall to `"text"`. The provider
///    rejects a keyframe-mode request without frames, and a reference-mode
///    request without images, but throwing away available content of the
///    other kind would silently lose the user's settled media.
fn seconds_mode_wire(spec: &ModelSpecWire, ctx: &StageContext) -> &'static str {
    let has_keyframes = ctx
        .upstream
        .iter()
        .any(|u| u.kind == "keyframe" && !u.primary.is_empty());
    let has_subjects = ctx
        .upstream
        .iter()
        .any(|u| u.kind == "subject" && !u.primary.is_empty());

    // 1. Flag wins; 2. content is the fallback. An explicit "text" lock
    // (S9) is a first-class flag value, like the media kinds.
    let preferred = match ctx.media_mode.as_deref() {
        Some("keyframes") => "keyframe",
        Some("reference") => "reference",
        Some("text") => "text",
        _ => {
            if has_subjects {
                "reference"
            } else if has_keyframes {
                "keyframe"
            } else {
                "text"
            }
        }
    };

    // 3. Gate on the model's supported modes (frontend names: "keyframes" /
    //    "reference" / "text").
    let supported = |wire: &str| {
        spec.media.as_ref().is_none_or(|m| {
            m.modes.is_empty() || {
                m.modes.iter().any(|s| {
                    (s == "keyframes" && wire == "keyframe")
                        || (s == "reference" && wire == "reference")
                        || (s == "text" && wire == "text")
                })
            }
        })
    };
    let mut mode = preferred;
    if !supported(mode) {
        // reference unsupported -> try keyframe -> text; keyframe
        // unsupported -> text (keyframe content is not silently re-cast);
        // text unsupported -> keyframe -> reference -> text.
        mode = match preferred {
            "reference" if supported("keyframe") => "keyframe",
            "text" if supported("keyframe") => "keyframe",
            "text" if supported("reference") => "reference",
            _ => "text",
        };
    }

    // 4. Downgrade when the mode's media kind has no content — but cross-fall
    //    to the other kind first when it carries content AND the model
    //    supports it, so settled media is never silently dropped.
    if mode == "keyframe" && !has_keyframes {
        mode = if supported("reference") && has_subjects {
            "reference"
        } else {
            "text"
        };
    } else if mode == "reference" && !has_subjects {
        mode = if supported("keyframe") && has_keyframes {
            "keyframe"
        } else {
            "text"
        };
    }
    mode
}

/// Cap for a media kind, read from `spec.media` (model-agnostic; defaults
/// match the catalog: 2 keyframes, 5 refs).
fn media_cap(spec: &ModelSpecWire, keyframes: bool) -> usize {
    let m = spec.media.as_ref();
    if keyframes {
        m.and_then(|m| m.max_keyframes).unwrap_or(2) as usize
    } else {
        m.and_then(|m| m.max_refs).unwrap_or(5) as usize
    }
}

/// Translate a logical wire name ("keyframe"/"reference"/"text") to the
/// model-specific `mode` value the provider route expects (catalog
/// `media.wireModes`, keyed by the frontend mode names — logical
/// "keyframe" maps to the "keyframes" key). Absent mapping → the logical
/// name itself, which is exactly the 2.5-route wire vocabulary.
fn wire_mode_value<'a>(spec: &'a ModelSpecWire, logical: &'a str) -> &'a str {
    let key = if logical == "keyframe" {
        "keyframes"
    } else {
        logical
    };
    spec.media
        .as_ref()
        .and_then(|m| m.wire_modes.as_ref())
        .and_then(|w| w.get(key))
        .map(|s| s.as_str())
        .unwrap_or(logical)
}

fn shape_video_job_seconds(spec: &ModelSpecWire, ctx: &StageContext) -> Value {
    let mode_wire = seconds_mode_wire(spec, ctx);
    // Model-specific wire value (V2.0 legacy route: ti2vid/keyframes/
    // multi_reference); absent mapping keeps the 2.5-route names.
    let mode = wire_mode_value(spec, mode_wire);
    // Dual mode (paid 2.5 family): keyframe AND reference media are sent
    // simultaneously; the wire `mode` still comes from the flag/content rule.
    let dual = spec.media.as_ref().and_then(|m| m.dual).unwrap_or(false);
    // V2.0 legacy-route wire contract (live probes 2026-10-04): the media
    // image list rides the top-level `image` field (string when one,
    // array when many) — NOT `images[]`, which the legacy validator
    // ignores (400 "param: image"). Floors: below `min_refs` the
    // multi_reference wire value is unusable, below `min_keyframes` the
    // keyframes wire value is unusable — both fall back to the text-mode
    // wire value; a single image/keyframe (if any) rides the field as a
    // string.
    let legacy = spec.media.as_ref().and_then(|m| m.image_field.as_deref()) == Some("image");
    let field = if legacy { "image" } else { "images" };
    let min_refs = spec.media.as_ref().and_then(|m| m.min_refs).unwrap_or(0);
    let min_keyframes = spec
        .media
        .as_ref()
        .and_then(|m| m.min_keyframes)
        .unwrap_or(0);

    let mut payload = json!({
        "model": spec.id,
        "prompt": ctx.prompt,
        "mode": mode,
        "seconds": format_seconds(ctx.length_frames, ctx.fps, spec.limits.seconds),
        "n": 1,
    });

    // 0012 / R-1..R-2: tier + ratio from the spec's maps and the pinned
    // session target (custom aspect -> nearest supported ratio). 2.5-flash
    // only accepts "720P" (catalog sizeMap maps every session resolution to
    // it); other seconds models use their own tiers.
    let (mut size, mut ratio) =
        resolve_target_size(spec, &ctx.resolution, &ctx.orientation, ctx.target_w, ctx.target_h);
    // 0012: an explicit session video aspect-ratio override (a `limits.ratios`
    // entry, e.g. "21:9" / "4:3") wins over the orientation-derived ratio ONLY
    // when it's compatible with the current orientation (a landscape ratio must
    // not override a vertical session's portrait default, and vice versa).
    // Incompatible → fall back to the orientation map (the ratio is a filter,
    // not a free parameter).
    if let Some(r) = ctx.video_ratio.clone() {
        if ratio_compatible_with_orientation(&r, &ctx.orientation) {
            ratio = Some(r);
        }
    }
    // 0012 D1: clamp to the model's declared lists (a rejected square/ratio is
    // dropped, not sent) so a catalog drift can't 400 the request.
    (size, ratio) = guard_supported(spec, size, ratio);
    if let Some(size) = size {
        payload["size"] = json!(size);
    }
    // Agnes keyframe contract (live 400 2026-12-10): `aspect_ratio` is
    // REJECTED in keyframe mode — the output follows the input image.
    // Suppress the ratio hint whenever keyframe media rides the request
    // (keyframe wire mode, or the dual keyframe+reference family).
    let send_keyframes = matches!(mode_wire, "keyframe") || dual;
    if let Some(ratio) = ratio {
        if !send_keyframes {
            payload["aspect_ratio"] = json!(ratio);
        }
    }

    // Mode-specific media fields (catalog mode rules): `keyframe` ->
    // first_frame/last_frame from keyframe upstream only (no
    // images/audios/videos fields — 400 if present); `reference` ->
    // images[] from subject upstream only (cap maxRefs); `text` -> none.
    let send_reference = matches!(mode_wire, "reference") || dual;
    if send_keyframes {
        let cap = media_cap(spec, true);
        let kfs: Vec<&String> = ctx
            .upstream
            .iter()
            .filter(|u| u.kind == "keyframe" && !u.primary.is_empty())
            .map(|u| &u.primary)
            .take(cap)
            .collect();
        if legacy && !dual && mode_wire == "keyframe" {
            // Legacy keyframes wire contract: `mode=keyframes` needs the
            // `image` list at/above the floor (v2.0: ≥2 — live 400
            // 2026-10-04 "requires image as a list of at least 2 items");
            // below it, downgrade to the text-mode wire value and let a
            // single keyframe (if any) ride the field as a string.
            if (kfs.len() as u32) < min_keyframes {
                if let Some(single) = kfs.first() {
                    payload[field] = json!(single);
                }
                payload["mode"] = json!(wire_mode_value(spec, "text"));
            } else if kfs.len() == 1 {
                payload[field] = json!(kfs[0]);
            } else if !kfs.is_empty() {
                payload[field] = json!(kfs);
            }
        } else {
            if !kfs.is_empty() {
                payload["first_frame"] = json!(kfs[0]);
            }
            if kfs.len() > 1 {
                payload["last_frame"] = json!(kfs[1]);
            }
        }
    }
    if send_reference {
        let cap = media_cap(spec, false);
        let imgs: Vec<String> = ctx
            .upstream
            .iter()
            .filter(|u| u.kind == "subject" && !u.primary.is_empty())
            .take(cap)
            .map(|u| u.primary.clone())
            .collect();
        if !dual && mode_wire == "reference" && (imgs.len() as u32) < min_refs {
            // Single (or no) settled reference: text-mode wire value; the
            // one image (if any) rides the field as a string.
            if let Some(single) = imgs.first().cloned() {
                payload[field] = json!(single);
            }
            payload["mode"] = json!(wire_mode_value(spec, "text"));
        } else if legacy && imgs.len() == 1 {
            payload[field] = json!(&imgs[0]);
        } else if !imgs.is_empty() {
            payload[field] = json!(imgs);
        }
    }

    if let Some((name, val)) = guidance_value(spec, ctx) {
        payload[name] = json!(val);
    }
    if let Some(seed) = seed_value(spec, ctx) {
        payload["seed"] = json!(seed);
    }
    payload
}

// ── `video-job` (custom OpenAI-shape) & `chat` ─────────────────────────────

fn shape_video_job_generic(spec: &ModelSpecWire, ctx: &StageContext) -> Value {
    // Best-effort generic; stays `pending` in the catalog until a concrete
    // model lands.
    json!({
        "model": spec.id,
        "prompt": ctx.prompt,
        "num_frames": ctx.length_frames,
        "frame_rate": ctx.fps,
    })
}

/// Inert container for the future prompt-summarizer engine (Q9). Not wired
/// into generation.
fn shape_chat(spec: &ModelSpecWire, ctx: &StageContext) -> Value {
    json!({
        "model": spec.id,
        "messages": [{ "role": "user", "content": ctx.prompt }]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::specs::{ModelSpecLimits, ModelSpecMedia, ModelSpecWire};

    fn spec(fmt: &str, extra: fn(&mut ModelSpecWire)) -> ModelSpecWire {
        let mut s = ModelSpecWire {
            id: "m".into(),
            kind: "video".into(),
            endpoint: "/e".into(),
            sync: false,
            poll_endpoint: None,
            request_format: fmt.into(),
            limits: ModelSpecLimits::default(),
            pending: None,
            owner_verified: None,
            label: None,
            read_only: None,
            supports_seed: None,
            guidance: None,
            steps: None,
            guidance_range: None,
            img2img_only: None,
            media: None,
            auth: None,
            adapter: None,
            mcp: None,
            media_input: None,
            structured_output: None,
            thinking_toggle: None,
            pricing: None,
            prompt_style: None,
        };
        extra(&mut s);
        s
    }

    fn ctx(mut f: impl FnMut(&mut StageContext)) -> StageContext {
        let mut c = StageContext {
            prompt: "p".into(),
            length_frames: 121,
            fps: 24,
            resolution: "720p".into(),
            orientation: "horizontal".into(),
            target_w: 0,
            target_h: 0,
            c_value: 7.0,
            q_value: 18,
            seed: None,
            source_kind: "video".into(),
            source_id: "p1".into(),
            image_type: None,
            reference_url: None,
            media_mode: None,
            upstream: Vec::new(),
            image_size: None,
            image_ratio: None,
            video_ratio: None,
        };
        f(&mut c);
        c
    }

    fn up(kind: &str, source_id: &str, path: &str) -> UpstreamOutput {
        UpstreamOutput {
            source_id: source_id.into(),
            kind: kind.into(),
            primary: path.into(),
            local_path: String::new(),
        }
    }

    // ── image-gen ─────────────────────────────────────────────────────────

    #[test]
    fn image_gen_response_format_inside_extra_body_with_maps() {
        let s = spec("image-gen", |m| {
            m.id = "agnes-image-2.5-flash".into();
            m.limits.size_map = Some(std::collections::HashMap::from([(
                "720p".to_string(),
                "1K".to_string(),
            )]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([(
                "horizontal".to_string(),
                "16:9".to_string(),
            )]));
        });
        let p = shape_request(&s, &ctx(|_| {})).unwrap();
        assert_eq!(p["model"], "agnes-image-2.5-flash");
        // url mode: the CDN url feeds the fluent video chain (first_frame).
        // (Live-verified 2026-11-09: the image API returns url XOR b64_json;
        // url mode keeps remote_url populated so the video stage can use it.)
        assert_eq!(p["extra_body"]["response_format"], "url");
        // PITFALL: response_format is NEVER top-level.
        assert!(p.get("response_format").is_none());
        assert_eq!(p["size"], "1K");
        assert_eq!(p["ratio"], "16:9");
    }

    #[test]
    fn image_gen_omits_size_ratio_when_maps_absent() {
        let s = spec("image-gen", |m| {
            m.id = "img".into();
        });
        let p = shape_request(&s, &ctx(|_| {})).unwrap();
        assert!(p.get("size").is_none());
        assert!(p.get("ratio").is_none());
    }

    #[test]
    fn image_gen_img2img_reference_url_in_extra_body() {
        let s = spec("image-gen", |m| m.id = "img".into());
        let c = ctx(|c| c.reference_url = Some("https://a.com/ref.png".into()));
        let p = shape_request(&s, &c).unwrap();
        assert_eq!(p["extra_body"]["image"][0], "https://a.com/ref.png");
        // url mode: the CDN url feeds the fluent video chain.
        assert_eq!(p["extra_body"]["response_format"], "url");
    }

    #[test]
    fn image_gen_guidance_gated_by_spec_flag() {
        // No guidance declared → omitted (logged only).
        let without = spec("image-gen", |m| m.id = "img".into());
        assert!(shape_request(&without, &ctx(|_| {}))
            .unwrap()
            .get("guidance_scale")
            .is_none());

        // Guidance declared, no range, no img2img gate → verbatim (custom
        // providers whose semantics already match the product).
        let with = spec("image-gen", |m| {
            m.id = "img".into();
            m.guidance = Some("guidance_scale".into());
        });
        let p = shape_request(&with, &ctx(|_| {})).unwrap();
        assert_eq!(p["guidance_scale"], 7.0);
    }

    /// Item 8 (live-probed 2026-11-19): the Agnes img2img queue accepts
    /// guidance_scale + num_inference_steps; the txt2img queue 400s on both.
    /// The shaper gates on the reference image and INVERTS guidance at the
    /// wire (product higher C = more dreaming → lower CFG guidance).
    #[test]
    fn image_gen_qc_knobs_img2img_gated_and_guidance_inverted() {
        let agnes = spec("image-gen", |m| {
            m.id = "agnes-image-2.5-flash".into();
            m.guidance = Some("guidance_scale".into());
            m.steps = Some("num_inference_steps".into());
            m.guidance_range = Some([0.5, 15.0]);
            m.img2img_only = Some(true);
        });

        // txt2img (no reference): BOTH knobs omitted — the queue rejects them.
        let t2i = shape_request(&agnes, &ctx(|_| {})).unwrap();
        assert!(t2i.get("guidance_scale").is_none(), "txt2img omits guidance");
        assert!(t2i.get("num_inference_steps").is_none(), "txt2img omits steps");

        // img2img (reference present): guidance INVERTED (c=7 → 15.5−7=8.5),
        // steps verbatim (q=18).
        let i2i = shape_request(
            &agnes,
            &ctx(|c| c.reference_url = Some("https://a.com/ref.png".into())),
        )
        .unwrap();
        assert_eq!(i2i["guidance_scale"], 8.5, "wire = (0.5+15) − cValue");
        assert_eq!(i2i["num_inference_steps"], 18, "steps direction matches Q");

        // Inversion endpoints: product C 0.5 → wire 15; C 15 → wire 0.5.
        let lo = shape_request(
            &agnes,
            &ctx(|c| {
                c.c_value = 0.5;
                c.reference_url = Some("https://a.com/ref.png".into());
            }),
        )
        .unwrap();
        assert_eq!(lo["guidance_scale"], 15.0);
        let hi = shape_request(
            &agnes,
            &ctx(|c| {
                c.c_value = 15.0;
                c.reference_url = Some("https://a.com/ref.png".into());
            }),
        )
        .unwrap();
        assert_eq!(hi["guidance_scale"], 0.5);
    }

    // `video-job-frames` (the legacy V2.0 fps-native route) was removed with
    // the V2.0 model (P1-7, 2026-11-11): the V2.5-series is the only video
    // engine, so the frames shaper + its tests are gone. A payload naming
    // the retired format now gets the concrete "unsupported request format"
    // error instead of a silently-shaped legacy request.

    // ── video-job-seconds (mode field-exclusion + 1-dec + 720P) ──────────

    fn seconds_spec() -> ModelSpecWire {
        spec("video-job-seconds", |m| {
            m.id = "agnes-video-2.5-flash".into();
            m.limits.seconds = Some([4.0, 12.0]);
            m.limits.size_map = Some(std::collections::HashMap::from([
                ("480p".to_string(), "720P".to_string()),
                ("720p".to_string(), "720P".to_string()),
                ("1080p".to_string(), "720P".to_string()),
            ]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([(
                "horizontal".to_string(),
                "16:9".to_string(),
            )]));
            m.supports_seed = Some(true);
            m.media = Some(ModelSpecMedia {
                modes: vec!["keyframes".into(), "reference".into()],
                dual: None,
                shared_array: None,
                max_keyframes: Some(2),
                max_refs: Some(5),
                max_audios: Some(3),
                max_videos: None,
                wire_modes: None,
                min_refs: None,
                min_keyframes: None,
                image_field: None,
            });
        })
    }

    #[test]
    fn seconds_keyframe_mode_first_last_no_images() {
        let c = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("keyframe", "k2", "https://a.com/k2.png"),
            ];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "keyframe");
        assert_eq!(p["first_frame"], "https://a.com/k1.png");
        assert_eq!(p["last_frame"], "https://a.com/k2.png");
        // keyframe mode forbids images/audios/videos fields.
        assert!(p.get("images").is_none());
        assert_eq!(p["size"], "720P");
        // Agnes rejects aspect_ratio in keyframe mode (live 400) — the
        // output follows the input image, so the hint is suppressed.
        assert!(p.get("aspect_ratio").is_none());
        assert_eq!(p["n"], 1);
    }

    #[test]
    fn seconds_reference_mode_images_only() {
        let c = ctx(|c| {
            c.media_mode = Some("reference".into());
            c.upstream = vec![
                up("subject", "s1", "https://a.com/s1.png"),
                up("subject", "s2", "https://a.com/s2.png"),
            ];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "reference");
        assert_eq!(p["images"].as_array().unwrap().len(), 2);
        assert!(p.get("first_frame").is_none());
        assert!(p.get("last_frame").is_none());
        // aspect_ratio stays legal outside keyframe mode.
        assert_eq!(p["aspect_ratio"], "16:9");
    }

    #[test]
    fn seconds_text_mode_no_media_fields() {
        // Flag says keyframes but there is no keyframe content: the shaper
        // downgrades to text mode (no media fields), not keyframe-without-
        // frames (catalog: keyframe mode requires >=1 frame).
        let c = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.upstream = vec![]; // no media -> text
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "text");
        assert!(p.get("first_frame").is_none());
        assert!(p.get("last_frame").is_none());
    }

    #[test]
    fn seconds_text_lock_sends_text_even_with_content() {
        // S9: an explicit "text" lock is a first-class flag — even with
        // keyframe/subject content settled upstream, the wire mode stays
        // text and no media fields are emitted.
        let mut spec = seconds_spec();
        spec.media.as_mut().unwrap().modes = vec!["text".into()];
        let c = ctx(|c| {
            c.media_mode = Some("text".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("subject", "s1", "https://a.com/s1.png"),
            ];
        });
        let p = shape_request(&spec, &c).unwrap();
        assert_eq!(p["mode"], "text");
        assert!(p.get("first_frame").is_none());
        assert!(p.get("images").is_none());
    }

    #[test]
    fn seconds_text_lock_falls_back_to_keyframe_when_unsupported() {
        // S9 gate: text lock on a keyframes/reference-only model falls
        // back to keyframe (the seconds_spec default modes), not to an
        // unsupported text wire.
        let c = ctx(|c| {
            c.media_mode = Some("text".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("keyframe", "k2", "https://a.com/k2.png"),
            ];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "keyframe");
        assert_eq!(p["first_frame"], "https://a.com/k1.png");
    }

    #[test]
    fn seconds_text_lock_falls_back_to_reference_when_keyframe_unsupported() {
        let mut spec = seconds_spec();
        spec.media.as_mut().unwrap().modes = vec!["reference".into()];
        let c = ctx(|c| {
            c.media_mode = Some("text".into());
            c.upstream = vec![up("subject", "s1", "https://a.com/s1.png")];
        });
        let p = shape_request(&spec, &c).unwrap();
        assert_eq!(p["mode"], "reference");
        assert_eq!(p["images"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn seconds_text_lock_no_media_rules_sends_text() {
        // Unknown model (no media rules): the stored flag is the whole
        // story — a text lock sends text.
        let mut spec = seconds_spec();
        spec.media = None;
        let c = ctx(|c| {
            c.media_mode = Some("text".into());
            c.upstream = vec![];
        });
        let p = shape_request(&spec, &c).unwrap();
        assert_eq!(p["mode"], "text");
    }

    #[test]
    fn seconds_reference_flag_with_subjects_emits_images() {
        // Pipe flag = reference: subjects are the media source; keyframe
        // upstream (still generated by the image stages) is NOT in images[].
        let c = ctx(|c| {
            c.media_mode = Some("reference".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("subject", "s1", "https://a.com/s1.png"),
                up("subject", "s2", "https://a.com/s2.png"),
                up("subject", "s3", "https://a.com/s3.png"),
                up("subject", "s4", "https://a.com/s4.png"),
                up("subject", "s5", "https://a.com/s5.png"),
                up("subject", "s6", "https://a.com/s6.png"), // over maxRefs=5
            ];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "reference");
        let imgs = p["images"].as_array().unwrap();
        assert_eq!(imgs.len(), 5); // cap maxRefs
        assert_eq!(imgs[0], "https://a.com/s1.png");
        assert!(p.get("first_frame").is_none());
        assert!(p.get("last_frame").is_none());
    }

    #[test]
    fn seconds_keyframe_flag_uses_keyframe_upstream_only() {
        // Pipe flag = keyframes: first/last_frame come from keyframe
        // upstream only; subjects are inert in keyframes mode.
        let c = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("keyframe", "k2", "https://a.com/k2.png"),
                up("keyframe", "k3", "https://a.com/k3.png"), // over cap 2
                up("subject", "s1", "https://a.com/s1.png"),
            ];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "keyframe");
        assert_eq!(p["first_frame"], "https://a.com/k1.png");
        assert_eq!(p["last_frame"], "https://a.com/k2.png");
        assert!(p.get("images").is_none());
    }

    #[test]
    fn seconds_flag_absent_derives_mode_from_content() {
        // No mediaMode flag (legacy pipe / default EngineStage): content is
        // the fallback — subjects present -> reference mode + images[].
        let c = ctx(|c| {
            c.upstream = vec![
                up("subject", "s1", "https://a.com/s1.png"),
                up("subject", "s2", "https://a.com/s2.png"),
            ];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "reference");
        assert_eq!(p["images"].as_array().unwrap().len(), 2);

        // Keyframes only -> keyframe mode.
        let c2 = ctx(|c| {
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("keyframe", "k2", "https://a.com/k2.png"),
            ]
        });
        let p2 = shape_request(&seconds_spec(), &c2).unwrap();
        assert_eq!(p2["mode"], "keyframe");
        assert_eq!(p2["first_frame"], "https://a.com/k1.png");
        assert_eq!(p2["last_frame"], "https://a.com/k2.png");

        // No content at all -> text.
        let p3 = shape_request(&seconds_spec(), &ctx(|_| {})).unwrap();
        assert_eq!(p3["mode"], "text");
        assert!(p3.get("images").is_none());
        assert!(p3.get("first_frame").is_none());
    }

    #[test]
    fn seconds_flag_reference_downgrades_to_text_without_subjects() {
        // Flag = reference, keyframe content exists, model supports keyframe:
        // cross-fall to keyframe mode so the settled keyframes are not
        // dropped. (Pre-A behavior: blind downgrade to text.)
        let c = ctx(|c| {
            c.media_mode = Some("reference".into());
            c.upstream = vec![up("keyframe", "k1", "https://a.com/k1.png")];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "keyframe");
        assert_eq!(p["first_frame"], "https://a.com/k1.png");
        assert!(p.get("images").is_none());
    }

    #[test]
    fn seconds_flag_keyframes_cross_falls_to_reference_with_settled_subjects() {
        // The user's exact case: pipe flag = keyframes but no keyframe
        // content, settled subjects present -> reference mode with images[],
        // not a silent drop to text.
        let c = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.upstream = vec![up("subject", "s1", "https://a.com/s1.png")];
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        assert_eq!(p["mode"], "reference");
        let imgs = p["images"].as_array().unwrap();
        assert_eq!(imgs, &vec!["https://a.com/s1.png".to_string()]);
        assert!(p.get("first_frame").is_none());
        assert!(p.get("last_frame").is_none());

        // Gated: a keyframes-only spec cannot cross-fall to reference —
        // no content of its own kind, unsupported other kind -> text.
        let kf_only = spec("video-job-seconds", |m| {
            m.id = "agnes-video-2.5-flash".into();
            m.media = Some(ModelSpecMedia {
                modes: vec!["keyframes".into()],
                dual: None,
                shared_array: None,
                max_keyframes: Some(2),
                max_refs: None,
                max_audios: None,
                max_videos: None,
                wire_modes: None,
                min_refs: None,
                min_keyframes: None,
                image_field: None,
            });
        });
        let p2 = shape_request(&kf_only, &c).unwrap();
        assert_eq!(p2["mode"], "text");
        assert!(p2.get("images").is_none());

        // No content at all -> still text.
        let c3 = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.upstream = vec![];
        });
        assert_eq!(shape_request(&seconds_spec(), &c3).unwrap()["mode"], "text");
    }

    #[test]
    fn seconds_spec_modes_gate_unsupported_mode() {
        // A spec offering only keyframes: a reference flag falls back to
        // keyframe when keyframe content exists.
        let kf_only = spec("video-job-seconds", |m| {
            m.id = "agnes-video-2.5-flash".into();
            m.media = Some(ModelSpecMedia {
                modes: vec!["keyframes".into()],
                dual: None,
                shared_array: None,
                max_keyframes: Some(2),
                max_refs: None,
                max_audios: None,
                max_videos: None,
                wire_modes: None,
                min_refs: None,
                min_keyframes: None,
                image_field: None,
            });
        });
        let c = ctx(|c| {
            c.media_mode = Some("reference".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("subject", "s1", "https://a.com/s1.png"),
            ];
        });
        let p = shape_request(&kf_only, &c).unwrap();
        assert_eq!(p["mode"], "keyframe");
        assert_eq!(p["first_frame"], "https://a.com/k1.png");
        assert!(p.get("images").is_none());

        // Same spec, no keyframe content -> text (keyframe content is not
        // silently re-cast into reference).
        let c2 = ctx(|c| {
            c.media_mode = Some("reference".into());
            c.upstream = vec![up("subject", "s1", "https://a.com/s1.png")];
        });
        assert_eq!(shape_request(&kf_only, &c2).unwrap()["mode"], "text");
    }

    #[test]
    fn seconds_dual_mode_sends_keyframe_and_reference_media() {
        // Dual (paid 2.5 family): first/last_frame AND images[] ride the
        // same request, each capped by its own spec limit.
        let dual = spec("video-job-seconds", |m| {
            m.id = "agnes-video-2.5".into();
            m.media = Some(ModelSpecMedia {
                modes: vec!["keyframes".into(), "reference".into()],
                dual: Some(true),
                shared_array: None,
                max_keyframes: Some(2),
                max_refs: Some(8),
                max_audios: Some(3),
                max_videos: Some(1),
                wire_modes: None,
                min_refs: None,
                min_keyframes: None,
                image_field: None,
            });
        });
        let c = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("keyframe", "k2", "https://a.com/k2.png"),
                up("subject", "s1", "https://a.com/s1.png"),
                up("subject", "s2", "https://a.com/s2.png"),
            ];
        });
        let p = shape_request(&dual, &c).unwrap();
        assert_eq!(p["mode"], "keyframe");
        assert_eq!(p["first_frame"], "https://a.com/k1.png");
        assert_eq!(p["last_frame"], "https://a.com/k2.png");
        assert_eq!(p["images"].as_array().unwrap().len(), 2);

        // Dual + reference flag -> wire mode reference, still carries both.
        let c2 = ctx(|c| {
            c.media_mode = Some("reference".into());
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("keyframe", "k2", "https://a.com/k2.png"),
                up("subject", "s1", "https://a.com/s1.png"),
                up("subject", "s2", "https://a.com/s2.png"),
            ];
        });
        let p2 = shape_request(&dual, &c2).unwrap();
        assert_eq!(p2["mode"], "reference");
        assert_eq!(p2["first_frame"], "https://a.com/k1.png");
        assert_eq!(p2["images"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn seconds_v2_wire_modes_translate_logical_names() {
        // V2.0 legacy route: same seconds shape, different mode-name family
        // (live 400 repro: the shaper emitted "text"/"keyframe"/"reference",
        // the route wants ti2vid/keyframes/multi_reference).
        let v2 = spec("video-job-seconds", |m| {
            m.id = "agnes-video-v2.0".into();
            m.limits.seconds = Some([4.0, 12.0]);
            m.supports_seed = Some(true);
            let mut wire = std::collections::HashMap::new();
            wire.insert("keyframes".to_string(), "keyframes".to_string());
            wire.insert("reference".to_string(), "multi_reference".to_string());
            wire.insert("text".to_string(), "ti2vid".to_string());
            m.media = Some(ModelSpecMedia {
                modes: vec!["keyframes".into(), "reference".into()],
                dual: None,
                shared_array: None,
                max_keyframes: Some(2),
                max_refs: Some(5),
                max_audios: Some(3),
                max_videos: None,
                wire_modes: Some(wire),
                min_refs: Some(2),
                min_keyframes: Some(2),
                image_field: Some("image".into()),
            });
        });
        // Text-only -> ti2vid (the exact 400 repro), no media fields.
        let p = shape_request(&v2, &ctx(|_| {})).unwrap();
        assert_eq!(p["mode"], "ti2vid");
        assert!(p.get("first_frame").is_none());
        assert!(p.get("images").is_none());

        // 2 keyframes: at the keyframes floor -> `keyframes`; the legacy
        // route carries them under `image` (array), NOT `images[]` or
        // first/last_frame.
        let c = ctx(|c| {
            c.upstream = vec![
                up("keyframe", "k1", "https://a.com/k1.png"),
                up("keyframe", "k2", "https://a.com/k2.png"),
            ];
        });
        let p2 = shape_request(&v2, &c).unwrap();
        assert_eq!(p2["mode"], "keyframes");
        assert_eq!(p2["image"].as_array().unwrap().len(), 2);
        assert_eq!(p2["image"][0], "https://a.com/k1.png");
        assert_eq!(p2["image"][1], "https://a.com/k2.png");
        assert!(p2.get("images").is_none());
        assert!(p2.get("first_frame").is_none());
        assert!(p2.get("last_frame").is_none());

        // 1 subject: below the multi_reference floor (minRefs 2, live 400
        // repro) -> fall back to ti2vid; the image rides `image` as a
        // string, `images[]` stays absent.
        let c3 = ctx(|c| c.upstream = vec![up("subject", "s1", "https://a.com/s1.png")]);
        let p3 = shape_request(&v2, &c3).unwrap();
        assert_eq!(p3["mode"], "ti2vid");
        assert_eq!(p3["image"], "https://a.com/s1.png");
        assert!(p3.get("images").is_none());
        assert!(p3.get("first_frame").is_none());

        // 2 subjects: at the floor -> multi_reference; the legacy route
        // carries the list under `image` (array), NOT `images[]` (live
        // probe 2026-10-04: 200 on `image`, 400 on `images`).
        let c4 = ctx(|c| {
            c.upstream = vec![
                up("subject", "s1", "https://a.com/s1.png"),
                up("subject", "s2", "https://a.com/s2.png"),
            ];
        });
        let p4 = shape_request(&v2, &c4).unwrap();
        assert_eq!(p4["mode"], "multi_reference");
        assert_eq!(p4["image"].as_array().unwrap().len(), 2);
        assert!(p4.get("images").is_none());

        // 1 keyframe: below the keyframes floor (minKeyframes 2, live 400
        // repro 2026-10-04) -> fall back to ti2vid; the keyframe rides
        // `image` as a string.
        let c5 = ctx(|c| c.upstream = vec![up("keyframe", "k1", "https://a.com/k1.png")]);
        let p5 = shape_request(&v2, &c5).unwrap();
        assert_eq!(p5["mode"], "ti2vid");
        assert_eq!(p5["image"], "https://a.com/k1.png");
        assert!(p5.get("images").is_none());
        assert!(p5.get("first_frame").is_none());
        assert!(p5.get("last_frame").is_none());

        // Keyframes flag with no keyframe content -> text wire value
        // (ti2vid), no media fields at all.
        let c6 = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.upstream = vec![];
        });
        let p6 = shape_request(&v2, &c6).unwrap();
        assert_eq!(p6["mode"], "ti2vid");
        assert!(p6.get("image").is_none());
        assert!(p6.get("first_frame").is_none());
    }

    #[test]
    fn seconds_one_decimal_clamped() {
        let c = ctx(|c| {
            c.length_frames = 61;
            c.fps = 24;
            c.media_mode = Some("keyframes".into());
        });
        let p = shape_request(&seconds_spec(), &c).unwrap();
        // 61/24 = 2.54 -> clamped to 4.0
        assert_eq!(p["seconds"], "4.0");

        let c2 = ctx(|c| {
            c.length_frames = 300;
            c.fps = 24;
            c.media_mode = Some("keyframes".into());
        });
        assert_eq!(
            shape_request(&seconds_spec(), &c2).unwrap()["seconds"],
            "12.0"
        );
    }

    #[test]
    fn seconds_seed_gated() {
        let noseed = seconds_spec();
        let c = ctx(|c| c.media_mode = Some("keyframes".into()));
        assert!(shape_request(&noseed, &c).unwrap().get("seed").is_none());

        let c2 = ctx(|c| {
            c.media_mode = Some("keyframes".into());
            c.seed = Some(7);
        });
        assert_eq!(shape_request(&noseed, &c2).unwrap()["seed"], 7);
    }

    // ── generic + chat ─────────────────────────────────────────────────────

    #[test]
    fn generic_video_job_minimal() {
        let s = spec("video-job", |m| m.id = "custom-video".into());
        let p = shape_request(&s, &ctx(|_| {})).unwrap();
        assert_eq!(p["model"], "custom-video");
        assert_eq!(p["num_frames"], 121);
    }

    #[test]
    fn chat_inert_container() {
        let s = spec("chat", |m| m.id = "agnes-2.5-flash".into());
        let p = shape_request(&s, &ctx(|_| {})).unwrap();
        assert_eq!(p["messages"][0]["role"], "user");
        assert_eq!(p["messages"][0]["content"], "p");
    }

    // ── shared helper unit tests ──────────────────────────────────────────

    #[test]
    fn helper_format_seconds_one_decimal() {
        assert_eq!(format_seconds(121, 24, None), "5.0");
        assert_eq!(format_seconds(61, 24, Some([4.0, 12.0])), "4.0");
        assert_eq!(format_seconds(300, 24, Some([4.0, 12.0])), "12.0");
    }

    #[test]
    fn helper_substitute_poll_template() {
        assert_eq!(
            substitute_poll_template(
                "/agnesapi?video_id={videoId}&model_name={model}",
                "vid-1",
                "agnes-video-2.5-flash"
            ),
            "/agnesapi?video_id=vid-1&model_name=agnes-video-2.5-flash"
        );
    }

    #[test]
    fn helper_clamp_to_range() {
        assert_eq!(clamp_to_range(2f64, 4.0, 12.0), 4.0);
        assert_eq!(clamp_to_range(15f64, 4.0, 12.0), 12.0);
        assert_eq!(clamp_to_range(8f64, 4.0, 12.0), 8.0);
    }

    // ── 0012: resolve_target_size / nearest_ratio ──────────────────────────

    fn spec_with_ratios() -> ModelSpecWire {
        spec("video-job-seconds", |m| {
            m.id = "agnes-video-2.5-flash".into();
            m.limits.size_map = Some(std::collections::HashMap::from([
                ("480p".to_string(), "720P".to_string()),
                ("720p".to_string(), "720P".to_string()),
                ("1080p".to_string(), "720P".to_string()),
            ]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([
                ("horizontal".to_string(), "16:9".to_string()),
                ("vertical".to_string(), "9:16".to_string()),
                ("square".to_string(), "1:1".to_string()),
            ]));
            m.limits.ratios = Some(vec![
                "21:9".into(),
                "16:9".into(),
                "4:3".into(),
                "1:1".into(),
                "3:4".into(),
                "9:16".into(),
            ]);
        })
    }

    #[test]
    fn resolve_no_target_uses_orientation_ratio() {
        // target 0/0 -> the orientation's ratio_map entry verbatim (R-5 /
        // today's behavior).
        let (tier, ratio) = resolve_target_size(&spec_with_ratios(), "720p", "vertical", 0, 0);
        assert_eq!(tier.as_deref(), Some("720P"));
        assert_eq!(ratio.as_deref(), Some("9:16"));
    }

    #[test]
    fn resolve_square_uses_map_when_close() {
        // A square target matches the map's 1:1 within tolerance -> keep 1:1.
        let (tier, ratio) = resolve_target_size(&spec_with_ratios(), "720p", "square", 1080, 1080);
        assert_eq!(tier.as_deref(), Some("720P"));
        assert_eq!(ratio.as_deref(), Some("1:1"));
    }

    #[test]
    fn resolve_custom_43_overrides_to_nearest_ratio() {
        // 1600x1200 = 4:3, materially different from the vertical 9:16 map
        // entry -> nearest supported = "4:3".
        let (_t, ratio) = resolve_target_size(&spec_with_ratios(), "720p", "vertical", 1600, 1200);
        assert_eq!(ratio.as_deref(), Some("4:3"));
    }

    #[test]
    fn resolve_custom_32_maps_to_43() {
        // 1500x1000 = 3:2. Nearest: 4:3 (|1.333-1.5|=0.167) < 16:9
        // (|1.778-1.5|=0.278) -> "4:3".
        let (_t, ratio) = resolve_target_size(&spec_with_ratios(), "1080p", "horizontal", 1500, 1000);
        assert_eq!(ratio.as_deref(), Some("4:3"));
    }

    #[test]
    fn nearest_ratio_tie_breaks_smaller_denominator() {
        // 500x400 = 1.25. Distances: 4:3 (1.333)=0.083, 1:1 (1.0)=0.25 ->
        // "4:3". (Also exercises the denominator tie-break ordering.)
        let s = spec_with_ratios();
        assert_eq!(nearest_ratio(&s, 500, 400).as_deref(), Some("4:3"));
    }

    #[test]
    fn resolve_no_ratios_list_falls_back_to_map() {
        let s = spec("video-job-seconds", |m| {
            m.id = "x".into();
            m.limits.size_map = Some(std::collections::HashMap::from([(
                "720p".to_string(),
                "720P".to_string(),
            )]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([(
                "horizontal".to_string(),
                "16:9".to_string(),
            )]));
            // NOTE: no `ratios` list.
        });
        // No ratios list -> nearest_ratio returns None -> fall back to map.
        let (_t, ratio) = resolve_target_size(&s, "720p", "horizontal", 1600, 900);
        assert_eq!(ratio.as_deref(), Some("16:9"));
    }

    #[test]
    fn video_secs_explicit_ratio_override_beats_orientation() {
        // 0012: an explicit session video_ratio (a `limits.ratios` entry) that
        // is COMPATIBLE with the orientation is sent as `aspect_ratio` instead
        // of the orientation-derived ratio.
        let s = spec("video-job-seconds", |m| {
            m.id = "agnes-video-2.5-flash".into();
            m.limits.ratios = Some(vec!["21:9".into(), "16:9".into(), "4:3".into(), "1:1".into(), "3:4".into(), "9:16".into()]);
            m.limits.size_map = Some(std::collections::HashMap::from([("720p".to_string(), "720P".to_string())]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([
                ("horizontal".to_string(), "16:9".to_string()),
                ("vertical".to_string(), "9:16".to_string()),
            ]));
        });
        // No override -> orientation vertical -> 9:16.
        let p = shape_request(&s, &ctx(|c| { c.orientation = "vertical".into(); })).unwrap();
        assert_eq!(p["aspect_ratio"], "9:16");
        // Compatible portrait override -> 3:4 wins over the vertical default 9:16.
        let p = shape_request(&s, &ctx(|c| { c.orientation = "vertical".into(); c.video_ratio = Some("3:4".into()); })).unwrap();
        assert_eq!(p["aspect_ratio"], "3:4");
        // INCOMPATIBLE landscape override (21:9) is rejected by the
        // orientation filter -> falls back to the vertical default 9:16.
        let p = shape_request(&s, &ctx(|c| { c.orientation = "vertical".into(); c.video_ratio = Some("21:9".into()); })).unwrap();
        assert_eq!(p["aspect_ratio"], "9:16");
    }

    #[test]
    fn video_secs_explicit_ratio_guarded_to_declared_list() {
        // 0012 D1: an explicit video_ratio that the model does NOT offer is
        // dropped (guard_supported), not sent -> provider default applies.
        let s = spec("video-job-seconds", |m| {
            m.id = "x".into();
            m.limits.ratios = Some(vec!["16:9".into(), "9:16".into()]);
            m.limits.size_map = Some(std::collections::HashMap::from([("720p".to_string(), "720P".to_string())]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([("horizontal".to_string(), "16:9".to_string())]));
        });
        // 21:9 is not in the declared list -> guard drops it (no 400), so the
        // param is OMITTED and the provider applies its own default.
        let p = shape_request(&s, &ctx(|c| { c.video_ratio = Some("21:9".into()); })).unwrap();
        assert!(p.get("aspect_ratio").is_none());
    }

    #[test]
    fn image_gen_no_maps_omits_size_ratio() {
        // A spec with no size/ratio data sends neither param (edge 2.1/2.2).
        let s = spec("image-gen", |m| {
            m.id = "plain".into();
        });
        let p = shape_request(&s, &ctx(|c| { c.target_w = 1600; c.target_h = 900; })).unwrap();
        assert!(p.get("size").is_none());
        assert!(p.get("ratio").is_none());
    }

    #[test]
    fn image_gen_piece_override_wins_over_session_default() {
        // 0012 Phase 4 (4.1/4.2): an explicit per-piece size/ratio override
        // replaces the session-default tier/ratio the shaper would otherwise
        // resolve. R-3: only the request params change.
        let s = spec("image-gen", |m| {
            m.id = "agnes-image-2.5-flash".into();
            m.limits.size_map = Some(std::collections::HashMap::from([
                ("720p".to_string(), "1K".to_string()),
                ("1080p".to_string(), "2K".to_string()),
            ]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([
                ("horizontal".to_string(), "16:9".to_string()),
            ]));
        });
        // Session default would be 1K / 16:9. The piece overrides to 2K / 1:1.
        let p = shape_request(
            &s,
            &ctx(|c| {
                c.image_size = Some("2K".into());
                c.image_ratio = Some("1:1".into());
            }),
        )
        .unwrap();
        assert_eq!(p["size"], "2K");
        assert_eq!(p["ratio"], "1:1");
    }

    #[test]
    fn image_gen_no_override_uses_session_default() {
        // Absent override -> the session default (1K / 16:9 here) is used.
        let s = spec("image-gen", |m| {
            m.id = "agnes-image-2.5-flash".into();
            m.limits.size_map = Some(std::collections::HashMap::from([
                ("720p".to_string(), "1K".to_string()),
            ]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([
                ("horizontal".to_string(), "16:9".to_string()),
            ]));
        });
        let p = shape_request(&s, &ctx(|_| {})).unwrap();
        assert_eq!(p["size"], "1K");
        assert_eq!(p["ratio"], "16:9");
    }

    // ── 0012 D1: guard_supported clamps to declared lists ─────────────────

    #[test]
    fn guard_keeps_values_in_declared_lists() {
        let s = spec("image-gen", |m| {
            m.limits.resolutions = Some(vec!["1K".into(), "2K".into()]);
            m.limits.ratios = Some(vec!["1:1".into(), "16:9".into()]);
        });
        assert_eq!(guard_supported(&s, Some("2K".into()), Some("1:1".into())),
            (Some("2K".into()), Some("1:1".into())));
    }

    #[test]
    fn guard_drops_undeclared_square_1_to_1() {
        // A model that offers only 2:3 / 3:2 ratios: a square 1:1 request
        // (from orientation/ratio_map) is dropped instead of being sent.
        let s = spec("image-gen", |m| {
            m.limits.ratios = Some(vec!["2:3".into(), "3:2".into()]);
        });
        let (tier, ratio) = guard_supported(&s, Some("1K".into()), Some("1:1".into()));
        assert_eq!(tier, Some("1K".into())); // no declared resolutions list -> trust
        assert_eq!(ratio, None); // 1:1 not in the declared list -> dropped
    }

    #[test]
    fn guard_drops_undeclared_tier() {
        let s = spec("video-job-seconds", |m| {
            m.limits.resolutions = Some(vec!["720P".into(), "1080P".into()]);
        });
        assert_eq!(guard_supported(&s, Some("4K".into()), None), (None, None));
        assert_eq!(guard_supported(&s, Some("720P".into()), None),
            (Some("720P".into()), None));
    }

    #[test]
    fn guard_trusts_values_when_no_lists() {
        // No declared lists at all -> the value is passed through verbatim.
        let s = spec("image-gen", |_m| {});
        assert_eq!(guard_supported(&s, Some("5K".into()), Some("7:4".into())),
            (Some("5K".into()), Some("7:4".into())));
    }

    #[test]
    fn guard_applies_to_piece_override_in_image_path() {
        // A per-piece custom override the model rejects is neutralized: the
        // 1:1 ratio is dropped, the 2K tier (which the model declares) stays.
        let s = spec("image-gen", |m| {
            m.id = "agnes-image-2.5-flash".into();
            m.limits.resolutions = Some(vec!["1K".into(), "2K".into()]);
            m.limits.ratios = Some(vec!["16:9".into()]); // no 1:1
            m.limits.size_map = Some(std::collections::HashMap::from([
                ("720p".to_string(), "1K".to_string()),
            ]));
            m.limits.ratio_map = Some(std::collections::HashMap::from([
                ("horizontal".to_string(), "16:9".to_string()),
            ]));
        });
        let p = shape_request(
            &s,
            &ctx(|c| {
                c.image_size = Some("2K".into());
                c.image_ratio = Some("1:1".into()); // unsupported by this model
            }),
        )
        .unwrap();
        assert_eq!(p["size"], "2K"); // declared -> kept
        assert!(p.get("ratio").is_none()); // 1:1 not declared -> omitted
    }
}
