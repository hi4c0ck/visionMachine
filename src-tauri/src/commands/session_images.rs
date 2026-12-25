//! Session image browsing + user/remote image ingest (R7 decomposed out of
//! the commands/generation.rs god file). Same Tauri-command layer.
//!
//! Three commands:
//! - list_session_images: read-only bounded walk of the session image tree
//! - read_user_image: read a picked image, D4 downscale, data URI + persist
//! - download_remote_image: keyless GET of a remote still, cap + signature
//!
//! Cross-module refs (arch_gate-legal: same-layer or downward):
//! - crate::commands::generation::resolve_media_root (sibling, pub(crate))
//! - crate::generation::{now_unix_ms, safe_session_name, ...} (downward)

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::AppState;
use crate::commands::generation::resolve_media_root;
use crate::generation::{now_unix_ms, safe_session_name};

/// Input for `list_session_images`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSessionImagesInput {
    pub session_id: String,
}

/// One enumerable image artifact in a session, classified for the browser.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImageEntry {
    /// Absolute on-disk path (read back through the media-root guards).
    pub local_path: String,
    /// Human pipe name ("" for a session-level file with no pipe owner).
    pub pipe_name: String,
    /// Owning pipe id ("" when unknown / session-level).
    pub pipe_id: String,
    /// "piece" | "user" | "task" | "other".
    pub source_kind: String,
    /// Human label of the owning piece ("Keyframe slot 2 · txt2img",
    /// "Subject 3 · img2img", …) or the raw file name for non-piece kinds.
    pub label: String,
    /// 1-based generation ordinal within a piece's history dir (newest = the
    /// largest filename; 0 for non-piece kinds).
    pub generation_no: u32,
    pub mtime_ms: i64,
    pub size_bytes: u64,
}

/// Bound on the walk — a session's image tree is small in practice; this
/// protects a pathological tree from an unbounded recursive read.
const SESSION_IMAGE_MAX: usize = 500;

/// Enumerate the session's image artifacts, newest-first.
#[tauri::command]
pub async fn list_session_images(
    input: ListSessionImagesInput,
    state: State<'_, AppState>,
) -> Result<Vec<SessionImageEntry>, String> {
    let media_root = {
        let db = &state.db.lock().await;
        match resolve_media_root(db, &input.session_id).await {
            Some(r) if !r.trim().is_empty() => r,
            _ => return Ok(Vec::new()),
        }
    };
    let (session_name, pipes) = {
        let db = &state.db.lock().await;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;
        (composer.name, composer.pipes)
    };
    let session_root = std::path::Path::new(&media_root).join(safe_session_name(&session_name));
    if !session_root.is_dir() {
        return Ok(Vec::new());
    }
    Ok(collect_session_images(&session_root, &pipes))
}

/// Pure, filesystem-only scan of a session root (no DB): walk the image tree,
/// classify every artifact by the writer's layout, and number piece-history
/// generations. Extracted from `list_session_images` so the edge cases are
/// unit-testable against a temp dir without a live composer.
pub fn collect_session_images(
    session_root: &std::path::Path,
    pipes: &[crate::models::composer::Pipe],
) -> Vec<SessionImageEntry> {
    // Map sanitized pipe dir → (pipe_name, pipe_id) and the on-disk piece dir
    // (pipe_dir/pieces/<kind>/<refDir>) → human label, so a discovered file
    // can be annotated without re-opening the composer per file.
    let mut pipe_dir_to_pipe: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    let mut piece_labels: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for p in pipes {
        let dir = crate::generation::safe_dir_name(&p.name);
        pipe_dir_to_pipe
            .entry(dir.clone())
            .or_insert((p.name.clone(), p.id.clone()));
        for (i, kf) in p.keyframes.iter().enumerate() {
            let refd = crate::generation::safe_dir_name(&kf.id);
            let kind = if kf.kind.is_empty() {
                "url"
            } else {
                kf.kind.as_str()
            };
            piece_labels.insert(
                format!("{dir}/pieces/keyframes/{refd}"),
                format!("Keyframe slot {} · frame {} · {kind}", i + 1, kf.frame),
            );
        }
        for (i, sr) in p.subject_references.iter().enumerate() {
            let refd = crate::generation::safe_dir_name(&sr.id);
            let kind = if sr.kind.is_empty() {
                "url"
            } else {
                sr.kind.as_str()
            };
            piece_labels.insert(
                format!("{dir}/pieces/subjects/{refd}"),
                format!("Subject {} · {kind}", i + 1),
            );
        }
    }

    // Recursive, bounded walk collecting image files (newest mtime last;
    // sorting happens at the end).
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    fn is_image(p: &std::path::Path) -> bool {
        match p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
        {
            Some(ext) => matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp"),
            None => false,
        }
    }
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) -> bool {
        let iter = match std::fs::read_dir(dir) {
            Ok(i) => i,
            Err(_) => return true,
        };
        for entry in iter.flatten() {
            if out.len() >= SESSION_IMAGE_MAX {
                return false; // stop the whole walk
            }
            let path = entry.path();
            if path.is_dir() {
                if !walk(&path, out) {
                    return false;
                }
            } else if is_image(&path) {
                out.push(path);
            }
        }
        true
    }
    walk(session_root, &mut files);

    // Pre-number each piece-history dir's generations (filename ascending →
    // a stable 1..N ordinal). Group the walked piece files by their owning
    // ref dir, then read + sort each dir once.
    let mut piece_files_by_dir: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for f in &files {
        let rel = f
            .strip_prefix(session_root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        let segs: Vec<&str> = rel.split('/').collect();
        if segs.len() >= 4 && segs[1] == "pieces" {
            let key = format!("{}/{}/{}/{}", segs[0], segs[1], segs[2], segs[3]);
            if let Some(name) = f.file_name().map(|n| n.to_string_lossy().to_string()) {
                piece_files_by_dir.entry(key).or_default().push(name);
            }
        }
    }
    // Per-file ordinal: within a ref dir, `<unixMs>.png` names sort
    // ascending == generation order, so a file's 1-based rank is its
    // position in the sorted list (newest = the largest).
    let mut gen_no: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for (key, names) in &piece_files_by_dir {
        let mut sorted = names.clone();
        sorted.sort();
        for (idx, name) in sorted.iter().enumerate() {
            // key is `<pipe>/pieces/<kind>/<ref>`; the file key appends the name.
            gen_no.insert(format!("{key}/{name}"), (idx + 1) as u32);
        }
    }

    let mut out: Vec<SessionImageEntry> = files
        .iter()
        .filter_map(|path| {
            let meta = std::fs::metadata(path).ok()?;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            // Relative-to-session-root path, forward-slashed for matching.
            let rel = path
                .strip_prefix(session_root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let segs: Vec<&str> = rel.split('/').collect();
            // segs[0] = pipe dir; the remainder shapes the classification.
            let pipe_dir = segs[0];
            let (pipe_name, pipe_id) = pipe_dir_to_pipe.get(pipe_dir).cloned().unwrap_or_default();

            let (source_kind, label, generation_no): (&str, String, u32) =
                if segs.len() >= 4 && segs[1] == "pieces" {
                    // <pipe>/pieces/<kind>/<ref>/<file>
                    let key = format!("{pipe_dir}/pieces/{}/{}", segs[2], segs[3]);
                    let file_name = segs[4];
                    let gen = gen_no
                        .get(&format!("{key}/{file_name}"))
                        .copied()
                        .unwrap_or(0);
                    let label = piece_labels
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| format!("piece · {}", segs[3]));
                    ("piece", label, gen)
                } else if segs.len() >= 2 && segs[1] == "user-images" {
                    ("user", rel.rsplit('/').next().unwrap_or("").to_string(), 0)
                } else if segs.len() >= 3 && segs[2] == "images" {
                    // <pipe>/<taskId>/images/<file> → task-scoped output.
                    ("task", format!("generation · task {}", segs[1]), 0)
                } else {
                    ("other", rel.rsplit('/').next().unwrap_or("").to_string(), 0)
                };

            Some(SessionImageEntry {
                local_path: path.to_string_lossy().into_owned(),
                pipe_name,
                pipe_id,
                source_kind: source_kind.to_string(),
                label,
                generation_no,
                mtime_ms: mtime,
                size_bytes: meta.len(),
            })
        })
        .collect();

    // Newest-first (stable: ties keep walk order).
    out.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms));
    out
}

// ── User-sourced image assets (extracted last frames + local img2img bases) ──
//
// Both features surface a base64 `data:` URI to the modal, which stores it in
// the existing image fields (`imageSrc` / `referenceUrl` / `imageUrl`). The
// provider engine already accepts `data:` URIs (`assert_media_fetchable`),
// so these are provider-ready with zero engine/shaper changes. The extracted
// frame is ALSO persisted as a PNG under the owning pipe's `user-images/`
// dir (append-only, keyed by task id) so a re-extract never overwrites the
// prior snapshot.

/// Input for the `read_user_image` command (a locally-picked img2img base).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadUserImageInput {
    pub session_id: String,
    pub pipe_id: String,
    /// Stable piece reference id (keyframe id / subject ref id) — scopes the
    /// persisted copy so a re-pick of the same piece never collides.
    pub ref_id: String,
    /// Absolute path returned by the Tauri dialog plugin.
    pub file_path: String,
}

/// Read a user-picked image file and expose it as a base64 `data:` URI
/// (the value stored in the img2img reference field). The file is ALSO copied
/// into the pipe's `user-images/` scratch dir so the media tree keeps a
/// durable copy independent of the source location. The source is read directly
/// (no media-root guard — this is a user-selected local file, not an artifact).
#[tauri::command]
pub async fn read_user_image(
    input: ReadUserImageInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    const MAX_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB source cap (base64 ≈ 13.3 MiB in the composer JSON)

    let src = std::path::PathBuf::from(input.file_path.trim());
    if src.as_os_str().is_empty() {
        return Err("no file selected".to_string());
    }
    let meta =
        std::fs::metadata(&src).map_err(|e| format!("cannot read {}: {e}", src.display()))?;
    if !meta.is_file() {
        return Err(format!("not a file: {}", src.display()));
    }
    if meta.len() > MAX_BYTES {
        return Err("image too large (max 25 MiB)".to_string());
    }

    let mime = mime_from_ext(src.extension().and_then(|e| e.to_str()));
    let bytes = std::fs::read(&src).map_err(|e| format!("read {}: {e}", src.display()))?;

    // 0012 D4: preemptive downscale — the API's documented input cap
    // (MAX_INPUT_IMAGE_PX per dim) is enforced BEFORE the request ever
    // leaves the app. A picked image whose larger side exceeds it is
    // rescaled (larger side only, no crop) and the RESCALED bytes are what
    // gets stored/persisted. Unknown dims / no ffmpeg / downscale failure
    // -> keep the original (safe side: the provider may still accept it,
    // and the user is never blocked).
    let source_dims = read_image_dims(&src);
    let mut notification = serde_json::json!({
        "imageWidth": source_dims.map(|(w, _)| w),
        "imageHeight": source_dims.map(|(_, h)| h),
    });
    let persist_bytes = match downscale_box(source_dims, MAX_INPUT_IMAGE_PX) {
        Some((tw, th)) => {
            let ffmpeg = crate::generation::resolve_ffmpeg();
            let tmp = src.with_extension("resize-tmp");
            let mut resized: Option<Vec<u8>> = None;
            if ffmpeg.source != "none" && downscale_image_to(&ffmpeg, &src, &tmp, tw, th).is_ok() {
                resized = std::fs::read(&tmp).ok();
            }
            let _ = std::fs::remove_file(&tmp);
            match resized {
                Some(rb) => {
                    notification["resizedToWidth"] = serde_json::json!(tw);
                    notification["resizedToHeight"] = serde_json::json!(th);
                    rb
                }
                None => bytes.clone(),
            }
        }
        None => bytes.clone(),
    };
    let data_uri = to_data_uri(&persist_bytes, &mime);

    // Persist a copy under the pipe's user-images dir (best-effort: the data
    // URI already carries the full image, so a persistence hiccup is not fatal).
    // Write the SAME bytes that will be sent (persist_bytes) so the durable
    // copy never diverges from the data URI after a D4 downscale.
    let user_dir = {
        let db = &state.db.lock().await;
        let media_root = match resolve_media_root(db, &input.session_id).await {
            Some(r) if !r.trim().is_empty() => r,
            _ => {
                return Ok(result_with_notification(
                    &data_uri,
                    &mime,
                    None,
                    &notification,
                ))
            }
        };
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;
        let pipe_name = composer
            .pipes
            .iter()
            .find(|p| p.id == input.pipe_id)
            .map(|p| p.name.clone())
            .unwrap_or(input.pipe_id.clone());
        let session_root =
            std::path::Path::new(&media_root).join(safe_session_name(&composer.name));
        match crate::generation::user_image_dir(&session_root, &pipe_name) {
            Ok(d) => d,
            Err(_) => {
                return Ok(result_with_notification(
                    &data_uri,
                    &mime,
                    None,
                    &notification,
                ))
            }
        }
    };
    let local_path: Option<std::path::PathBuf> =
        persist_user_image(&user_dir, &input.ref_id, src.extension())
            .ok()
            .and_then(|p| std::fs::write(&p, &persist_bytes).ok().map(|_| p));

    Ok(result_with_notification(
        &data_uri,
        &mime,
        local_path.as_ref(),
        &notification,
    ))
}

/// 0012 D4: assemble the read_user_image result, always carrying the
/// notification fields (source dims + post-downscale dims when applied).
fn result_with_notification(
    data_uri: &str,
    mime: &str,
    local_path: Option<&std::path::PathBuf>,
    notification: &serde_json::Value,
) -> serde_json::Value {
    let mut v = serde_json::json!({
        "dataUri": data_uri,
        "mimeType": mime,
        "localPath": local_path.map(|p| p.to_string_lossy().into_owned()),
    });
    // Merge the notification object (imageWidth/Height + resizedTo* keys).
    if let (Some(obj), Some(ntf)) = (v.as_object_mut(), notification.as_object()) {
        for (k, val) in ntf {
            obj.insert(k.clone(), val.clone());
        }
    }
    v
}

/// Best-effort copy of the picked source into `user-images/`.
pub(crate) fn persist_user_image(
    dir: &std::path::Path,
    ref_id: &str,
    ext: Option<&std::ffi::OsStr>,
) -> Result<std::path::PathBuf, String> {
    let ext = ext
        .and_then(|e| e.to_str())
        .filter(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
        .unwrap_or("png");
    let name = format!(
        "local-{}-{ms}.{ext}",
        crate::generation::safe_dir_name(ref_id),
        ms = now_unix_ms()
    );
    Ok(dir.join(name))
}

pub(crate) fn mime_from_ext(ext: Option<&str>) -> String {
    let lower = ext.map(|e| e.to_ascii_lowercase());
    match lower.as_deref() {
        Some("jpg") | Some("jpeg") => "image/jpeg".to_string(),
        Some("webp") => "image/webp".to_string(),
        _ => "image/png".to_string(),
    }
}

// ── Remote image ingest (Wan2GP I2V fix) ────────────────────────────────────
//
// A piece/keyframe can arrive as a remote URL (e.g. the ref the upload lane
// persisted). The MCP engine can only upload a LOCAL file, so this command
// pulls the bytes into the owning pipe's `user-images/` dir — plain GET, no
// API key — and returns the local path + detected MIME.

/// Input for the `download_remote_image` command.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRemoteImageInput {
    pub session_id: String,
    pub pipe_id: String,
    pub ref_id: String,
    pub remote_url: String,
}

/// Sane upper bound for a user-sourced still (matches the 25 MiB local cap).
pub(crate) const DOWNLOAD_IMAGE_MAX_BYTES: usize = 25 * 1024 * 1024;

/// Only absolute http(s) URLs may be fetched — rejects `file:`, `data:`,
/// relative paths and malformed hosts before anything reaches the transport.
pub(crate) fn validate_remote_http_url(url: &str) -> Result<(), String> {
    let t = url.trim();
    if t.is_empty() {
        return Err("no remote image URL supplied".into());
    }
    let lower = t.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(format!("remote image URL must be http(s): '{url}'"));
    }
    let parsed = reqwest::Url::parse(t).map_err(|e| format!("invalid remote image URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(format!("remote image URL scheme '{other}' is not allowed")),
    }
}

/// Detect a supported still-image signature, returning (extension, mime).
pub(crate) fn image_signature(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("png", "image/png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

/// Plain, keyless GET with a streaming byte cap. `Response::chunk` avoids
/// buffering an unbounded body — the cap is enforced while streaming.
async fn fetch_remote_image_bytes(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::new();
    let mut resp = client
        .get(url)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("fetch remote image: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("fetch remote image HTTP {}", resp.status()));
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| format!("read remote image: {e}"))?;
        let Some(chunk) = chunk else { break };
        if bytes.len() + chunk.len() > DOWNLOAD_IMAGE_MAX_BYTES {
            return Err(format!(
                "remote image exceeds {DOWNLOAD_IMAGE_MAX_BYTES} byte cap"
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Transport-injected core: fetch -> cap -> signature -> persist -> result.
/// Kept separate from the Tauri wrapper so a stub can exercise the whole
/// path without a network (the `Fut` is boxed by the compiler per call site).
pub(crate) async fn download_remote_image_to<F, Fut>(
    user_dir: &std::path::Path,
    ref_id: &str,
    remote_url: &str,
    fetch: F,
) -> Result<serde_json::Value, String>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    validate_remote_http_url(remote_url)?;
    let bytes = fetch(remote_url.trim().to_string()).await?;
    if bytes.is_empty() {
        return Err("remote image body is empty".into());
    }
    if bytes.len() > DOWNLOAD_IMAGE_MAX_BYTES {
        return Err(format!(
            "remote image exceeds {DOWNLOAD_IMAGE_MAX_BYTES} byte cap"
        ));
    }
    let (ext, mime) = image_signature(&bytes).ok_or_else(|| {
        "remote image is not a supported PNG/JPEG/WebP (signature check failed)".to_string()
    })?;
    let path = persist_user_image(user_dir, ref_id, Some(std::ffi::OsStr::new(ext)))?;
    std::fs::write(&path, &bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(serde_json::json!({
        "localPath": path.to_string_lossy(),
        "remoteUrl": remote_url.trim(),
        "mimeType": mime,
    }))
}

/// Download a remote image into the session/pipe's `user-images/` dir so the
/// MCP engine can upload it as a local keyframe. Keyless plain GET, size-capped
/// and signature-checked; returns `{localPath, remoteUrl, mimeType}`.
#[tauri::command]
pub async fn download_remote_image(
    input: DownloadRemoteImageInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    validate_remote_http_url(&input.remote_url)?;
    let user_dir = {
        let db = &state.db.lock().await;
        let media_root = resolve_media_root(db, &input.session_id)
            .await
            .filter(|r| !r.trim().is_empty())
            .ok_or_else(|| "no media root for session; cannot store remote image".to_string())?;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;
        let pipe_name = composer
            .pipes
            .iter()
            .find(|p| p.id == input.pipe_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| input.pipe_id.clone());
        let session_root =
            std::path::Path::new(&media_root).join(safe_session_name(&composer.name));
        crate::generation::user_image_dir(&session_root, &pipe_name)
            .map_err(|e| format!("user image dir: {e}"))?
    };
    let url = input.remote_url.clone();
    download_remote_image_to(&user_dir, &input.ref_id, &url, |u| async move {
        fetch_remote_image_bytes(&u).await
    })
    .await
}

/// 0012 D4: the Agnes API's documented input-image limit (catalog, 2.5 paid
/// reference caps: "256–5760 px per dim"). A local image whose LARGER side
/// exceeds this would risk a provider 400, so we preemptively downscale the
/// larger side to it (R-4: downscale-only, no crop, no upscale, no aspect
/// change) and notify the user.
pub(crate) const MAX_INPUT_IMAGE_PX: u32 = 5760;

/// Parse (width, height) from an image file header: PNG, JPEG (SOF markers),
/// WebP (VP8 / VP8L / VP8X). `None` when the header is unrecognized — the
/// caller then skips the downscale and sends the original (safe side).
pub(crate) fn read_image_dims(path: &std::path::Path) -> Option<(u32, u32)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 24 {
        return None;
    }
    // PNG: signature + IHDR (BE u32 width/height at offsets 16/20).
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((w, h));
    }
    // WebP: RIFF....WEBP + chunk type.
    if &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" {
            // 24-bit (width-1)/(height-1) little-endian.
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            return Some((w, h));
        }
        if chunk == b"VP8L" {
            let bits = u32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
            let w = (bits & 0x3FFF) as u32 + 1;
            let h = (bits >> 14 & 0x3FFF) as u32 + 1;
            return Some((w, h));
        }
        if chunk == b"VP8 " {
            // Lossy: start code 0x9D 0x01 0x2A at 16-18; LE16 & 0x3FFF dims.
            if bytes.len() > 30 && bytes[16] == 0x9d && bytes[17] == 0x01 && bytes[18] == 0x2a {
                let w = u16::from_le_bytes([bytes[26], bytes[27]]) as u32 & 0x3FFF;
                let h = u16::from_le_bytes([bytes[28], bytes[29]]) as u32 & 0x3FFF;
                return Some((w, h));
            }
            return None;
        }
        return None;
    }
    // JPEG: SOI, then walk segments to a SOFn (0xC0..=0xCF, not C4/C8/CC).
    if &bytes[0..2] == b"\xFF\xD8" {
        let mut i = 2;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
                let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
                return Some((w, h));
            }
            let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
            if len < 2 {
                return None;
            }
            i += 2 + len;
        }
    }
    None
}

/// 0012 D4: ffmpeg-rescale `src` to the exact (tw, th) box (both even),
/// keeping the same container extension. Returns the written path.
fn downscale_image_to(
    ffmpeg: &crate::generation::FfmpegAvailability,
    src: &std::path::Path,
    out: &std::path::Path,
    tw: u32,
    th: u32,
) -> Result<(), String> {
    let status = crate::generation::ffmpeg::silent_command(&ffmpeg.path)
        .args([
            "-y",
            "-i",
            src.to_str().ok_or("bad source path")?,
            "-vf",
            &format!("scale={tw}:{th}"),
            "-frames:v",
            "1",
            out.to_str().ok_or("bad output path")?,
        ])
        .output()
        .map_err(|e| format!("spawn ffmpeg: {e}"))?;
    if !status.status.success() {
        return Err(format!(
            "ffmpeg downscale failed: {}",
            String::from_utf8_lossy(&status.stderr).trim()
        ));
    }
    Ok(())
}

/// 0012 D4: compute the downscale box when `src`'s larger side exceeds
/// `max_px`: scale the larger side to `max_px`, the other side
/// proportionally, both sides rounded to even (ffmpeg yuv/h264 parity).
/// `None` when no downscale is needed or the dims are unknown.
pub(crate) fn downscale_box(dims: Option<(u32, u32)>, max_px: u32) -> Option<(u32, u32)> {
    let (w, h) = dims?;
    let larger = w.max(h);
    if larger <= max_px {
        return None;
    }
    let scale = |v: u32| ((v as f64 * max_px as f64 / larger as f64) as f64).round();
    let even = |v: f64| {
        let r = v as u32;
        r.div_ceil(2) * 2 // div_ceil(2)*2 rounds to even like the compose path
    };
    if w >= h {
        Some((max_px, even(scale(h)).clamp(2, max_px)))
    } else {
        Some((even(scale(w)).clamp(2, max_px), max_px))
    }
}

/// base64-encode bytes into a `data:` URI (the value the provider accepts).
pub(crate) fn to_data_uri(bytes: &[u8], mime: &str) -> String {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("data:{mime};base64,{b64}")
}
