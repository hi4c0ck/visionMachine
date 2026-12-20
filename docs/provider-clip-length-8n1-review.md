# Per-model clip-length constraint patterns — full review incl. paid engines

Audit 2026-12-20: `src/lib/settings/catalog.ts`, `src/lib/frameMath.ts`,
`src/types/settings.ts`, `src-tauri/src/generation/{shaper,compose,specs}.rs`,
live Agnes docs (`agnes-ai.com/en/docs/agnes-video-30-preview`), engine docs
(Wan 2.2 / Hailuo-H3 / LTX / Hunyuan / Runway / Veo / Kling / Luma specs).

## 1. The axis of choice

Our app enforces one frame-length pattern: **`8n+1`** (`DEFAULT_FRAME_GRID
= {min:41, step:8, offset:1}`, `frameMath.ts:29`); keyframe/segment
boundaries on multiples of 8; boundary trim = one 8-frame interval
(`compose.rs BOUNDARY_TRIM_FRAMES = 8`). Wan2GP H3 broke it with native
**`5+17k`** (`frameGrid` shipped, `catalog.ts:541`).

Two structural facts decide everything:

1. **`8n+1 ⊂ 4n+1`** (41=4·10+1, 49=4·12+1…). Engines whose native frame
   constraint is `4n+1` (Wan VAE, temporal 4×: `num_frames−1 ≡ 0 mod 4`)
   accept **all** of our lengths. Only their *minimum* can reject us.
   A different stride (`5+17k`) accepts almost none of ours → its own
   `frameGrid` + `fitFramesToGrid` refit (`frameMath.ts:54`).
2. **Seconds engines carry no frame progression.** We send `frames/fps`
   clamped to `limits.seconds` (`shaper.rs:129`), never raw frames. The
   provider's output cadence (`S × fps`) need not land on 8n+1 — compose
   re-encodes to session fps and the ±25%/0.5s duration tolerance
   (`compose.rs:869`) absorbs the residual. **No `frameGrid` needed.**

⇒ A model gets its own `frameGrid` **only** when it is frame-quantized on
a stride that is not a superset of 8n+1.

## 2. Frame-quantized engines (the only grid-relevant ones)

| model | native pattern | fps | 8n+1 vs native | state |
|---|---|---|---|---|
| Wan2GP H3 FL2VA 2-step | **`5+17k`**, min 107, max 447 | 24 `[v]` | incompatible | **done** — grid shipped |
| Wan2GP `ti2v_2_2` (TI2V 2.2) | `4n+1` (Wan VAE; legal 5…81…121 `[d]`) | 24 (5B) / 16 (14B) `[d]` | **our grid accepted** (subset); min unknown | **F1**: probe server `frames_min/step/offset`; keep 8n+1, declare `frameGrid {min:M, step:8, offset:1}` + `maxFrames` + `fps` |
| ComfyUI wan-2.2-14b/5b, wan-2.1-1.3b | `4n+1` (81f@16 / 121f@24 defaults `[d]`) | 16/24 `[d]` | accepted | Tier-B: declare at executor time (D1 no-mocks) |
| ComfyUI hunyuanvideo-1.5 | **`8n+1`** (129f@24, (T−1)≡0 mod 8 `[d]`) | 24 `[d]` | **exact match** | Tier-B: none expected |
| ComfyUI ltx-video-2b | likely `8n+1`-class (25fps native `[d]`) | 25 `[d]` | unknown | Tier-B: probe |
| Replicate wan-2.2-i2v-a14b | `4n+1`, "81f≈5s@16fps best results" `[d]` | 16 `[d]` | accepted; 81f is a *quality point*, not a cap | F3: `maxFrames`/note at live-verify |

## 3. Paid engines — per-model analysis

fps: `[d]` = doc-sourced (vendor/spec page), `[?]` = must ffprobe one live
clip (F4). "Out frames @ max" = `S_max × fps`; "8n+1 residue" =
`out_max − largest 8n+1 ≤ out_max` (what compose absorbs).

### 3.1 Agnes (paid rows)

| model | fps | native pattern | out @ max | residue | verdict |
|---|---|---|---|---|---|
| agnes-video-2.5 (paid) `[v]` | `[?]` | 4–12 s continuous | 288 @24 | 7 | **grid: default 8n+1**; probe fps (F4) |
| **agnes-video-3.0-preview** (in catalog, pending) | 24 `[d]` (H3-based; whole-seconds audio-synced output) | ≤ **15 s**; studio 5/10/15 → likely enum `[5,10,15]` | 360 | 7 | **grid: default 8n+1**; shipped this pass (§5, pending); remaining: live-verify continuous-vs-enum + fps |

### 3.2 Runway (credit-billed; silent video, audio separate)

| model | fps | native pattern | out @ max | residue | verdict |
|---|---|---|---|---|---|
| gen4.5 / gen4.5-t2v `[v]` | **24 or 25** `[d]` | 2–10 s continuous | 240 / 250 | 7 / 9 | grid: default; the 24/25 dual-rate is the one real hazard — pin it per-clip on ffprobe (F4) so timeline positions don't drift 1/25 s |
| seedance2_5 `[v]` | 24 `[d]` | catalog says 2–10 s, but third-party Runway table lists **4–30 s** | 240 (or 720 @30s) | — | **discrepancy F3**: verify the real Runway cap; if 30 s, our 441f pipe max (18.4 s @24) becomes the binding cap, not the model |
| hailuo3 (Runway-hosted H3) `[v]` | 24 `[d]` | 2–10 s (hosting API truncates H3's native 4–15 s to 10) | 240 | 7 | grid: default |
| h3_max (Runway-hosted) `[v]` | 24 `[d]` | 2–10 s | 240 | 7 | grid: default |

### 3.3 Kling (unit-billed)

| model | fps | native pattern | out @ max | residue | verdict |
|---|---|---|---|---|---|
| kling-v2-6 i2v / t2v `[v]` | 30 `[d]` | enum {5, 10} s | {150, 300} | 3 / 4 | grid: default; enum snap already modeled (`{{seconds:enumstr}}`) |
| fal-ai/kling-video/v2.5-turbo/pro i2v `[v]` | 30 `[d]` | enum {5, 10} s | {150, 300} | 3 / 4 | same |

Kling note: 30 fps output into a 24 fps session — compose re-times;
keyframe-landing positions shift (F4: declare `fps` for the UI timer).

### 3.4 Luma

| model | fps | native pattern | out @ max | residue | verdict |
|---|---|---|---|---|---|
| ray-2 `[v]` | 24 `[d]` | enum {5, 9} s | {120, 216} | 7 | grid: default |

### 3.5 fal.ai (aggregator; key-header auth)

| model | fps | native pattern | out @ max | residue | verdict |
|---|---|---|---|---|---|
| minimax/h3-max t2v+i2v `[v]` | 24 `[d]` | 5–15 s continuous | 360 | 7 | grid: default (limits already declared) |
| minimax/h3-max-turbo i2v | `[?]` | **no limits declared** | unclamped 441f | — | **F3**: fill `seconds` `[?]` |
| fal-ai/wan/v2.2-5b i2v / v2.2-a14b t2v+i2v | 16/24 `[d]` | **fixed native default ≈5 s** (payload sends NO duration param) | 81@16 / 121@24 | **0 / 0 — both are 8n+1 (8·10+1, 8·15+1)** | no grid, no seconds needed — the model itself is 4n+1-quantized and its default lengths already align with our timeline |
| fal-ai/veo3.1/fast i2v | 24 `[d]` | **fixed {4, 6, 8} s** `[d]` | {96, 144, 192} | 7 | **F3**: declare `seconds: [4,8], secondsEnum: [4,6,8]` + add `duration: '{{seconds:enum}}'` to the payload (today none is sent → native default, uncontrollable) |

### 3.6 Replicate

| model | fps | native pattern | out @ max | residue | verdict |
|---|---|---|---|---|---|
| minimax/video-01 | `[?]` | **no limits** | unclamped | — | **F3** |
| wan-2.2-i2v-a14b | 16 `[d]` | `4n+1`, 81f "best" `[d]` | 81 | 0 | **F3**: `maxFrames: 81` + note (quality point, not hard cap) |

### 3.7 MiniMax direct (platform API; per-second billing)

| model | fps | native pattern | out @ max | residue | verdict |
|---|---|---|---|---|---|
| Hailuo 2.3 / 02 / 2.3-i2v `[v]` | 24 `[d]` | enum {6, 10} s | {144, 240} | 7 | grid: default |
| H3 / H3-i2v / H3-Highspeed / H3-Lite / H3-Max | 24 `[d]` | **4–15 s whole-seconds, native stereo audio** `[d]` (official H3 spec) | 360 | 7 | **F3**: all five rows send `{{seconds:int}}` with NO `seconds` bound today → fill `seconds: [4, 15]` |

### 3.8 Paid-verdict

- **No paid engine enforces a frame progression** — every one is
  seconds-based (continuous, enum, or fixed-native-default). The 8n+1
  inference-step rule therefore governs only OUR timeline; the paid
  engines' cadences are all multiples of 24/25/30 fps, i.e. `8k` — they
  never collide with `8n+1`, they simply don't end on the +1 (residue ≤ 7
  frames ≈ 0.3 s @24, absorbed by compose).
- The interesting paid-side facts are not grids but: **dual 24/25 fps
  (Runway)**, **Kling/Luma 30/24 fps vs our 24 fps timeline** (timer
  drift, F4), **seedance 30 s discrepancy** (F3), and **five MiniMax H3
  rows + 4 unbounded rows with no seconds guard at all** (F3).

## 4. Gaps & follow-ups

- **F1 — `ti2v_2_2` (Wan2GP, free-local).** Only open grid question: probe
  the MCP handler's `frames_min/step/offset` + native fps (5B=24 vs 14B=16),
  then `frameGrid {min:M, step:8, offset:1}` (8n+1 stays — it is the
  subset-safe choice against the engine's 4n+1) + `maxFrames` + `fps`.
- **F2 — add `agnes-video-3.0-preview`. DONE this pass** (catalog.ts:128–141,
  `pending:true`). Seconds-based → default grid, no `frameGrid`. Remaining
  live-verify: `seconds` continuous `[4,15]` vs enum `[5,10,15]` (min 4 is a
  family assumption, max 15 is public-confirmed) + output fps (docs silent;
  H3-based ⇒ 24 expected).
- **F3 — fill the unguarded rows.** Applied this pass from **public sources
  (no keys)**:
  - MiniMax-direct H3 family ×5: `seconds: [4, 15]` ✅ (MiniMax official
    docs: H3 = 768P/2K, 4–15 s integer-only)
  - fal veo3.1 fast i2v: `seconds: [4,8], secondsEnum: [4,6,8]` + 720p/1080p
    + 16:9/9:16 + `duration: '{{seconds:enum}}s'` ✅ (fal llms.txt input schema)
  - fal h3-max-turbo i2v: `seconds: [2,15]` + 480P/768P/1080P +
    `duration: '{{seconds:int}}'` + `resolution: '{{size}}'` + per-tier
    pricing ✅ (fal llms.txt: duration 0.92–15 s, default 5)
  - fal wan 2.2 a14b t2v+i2v: `maxFrames: 81` ✅ (Wan HF model card, "best
    results")
  - Replicate wan-2.2-i2v-a14b: `maxFrames: 81` ✅
  - **Kling 4.5 (flagship, hyped tier) — ADDED i2v + t2v rows** ✅ (this pass): the
    4.5-SPECIFIC caps/price are NOT public-verified (kling docs JS-gated, fal
    kling v4.5 endpoint 404 on 2026-12-20), so the rows ship `pending: true`
    guarded by the confirmed Kling 4.x FAMILY superset (3–30 s, ≤1080p; 4.0-flash
    $0.094/s) — D1 no mocks. Owner live-verifies → replace comment with real 4.5
    numbers + flip 🟡→🟢.
  - **Still open** (no public source yet): Replicate video-01 seconds;
    Runway seedance2_5 10 s vs 30 s cap; Kling 4.5 exact caps + rate.
- **F4 — pin output fps** (ffprobe one clip per active engine, start with
  agnes 2.5-flash / 3.0-preview / runwa gen4.5): declare `limits.fps`
  (H3-local row is the pattern). Until then all "out @ max" numbers above
  are conditional on the marked fps.

## 5. Draft catalog row — F2

```ts
{ id: 'agnes-video-3.0-preview', kind: 'video', label: 'Agnes Video 3.0 Preview (paid)',
  endpoint: '/v1/videos', sync: false,
  capabilities: { modes: ['t2v'] },   // docs: text-only now; i2v + multi-asset "for later"
  pollEndpoint: '/agnesapi?video_id={videoId}&model_name={model}',
  requestFormat: 'video-job-seconds', // byte-compatible with the 2.5 rows
  limits: { seconds: [4, 15],          // ? one probe: continuous vs enum [5,10,15]
            resolutions: ['1080P'],
            sizeMap: { '480p': '1080P', '720p': '1080P', '1080p': '1080P' },
            ratioMap: { horizontal: '16:9', vertical: '9:16', square: '1:1' } },
  supportsSeed: true,
  pending: true,                        // unverified-preview: owner live-verifies (D1 no mocks)
  media: { modes: ['text'] },           // t2v-only → content-aware S9 text mode
  pricing: { unit: 'per-video-second', currency: 'USD', rates: { base: 0.08 },
             verifiedAt: '2026-12-20', source: 'https://agnes-ai.com/en/docs/agnes-video-30-preview' } }
// No frameGrid (seconds-based engine, §3.1).
```

> The APPLIED row in `catalog.ts` matches this (minus `supportsSeed`: the
> seconds route already carries seed via the 2.5-series path).

---

## 6. Cost data (open sources, 2026-12-20)

**Color key (per owner request):**
- 🟢 **API-confirmed** — verified via a live provider API call. **NONE yet:**
  the owner constrained this pass to *open sources only, no keys*, so the
  green set is intentionally empty. It fills on the first live-verify run
  (F4 / owner keychain).
- 🟡🟠 **Open-source (list/vendor doc)** — every figure below is a vendor
  list price or public docs page, NOT an API-confirmed charge.
- free-local = `$0` (owner hardware), not a cost at all.

### 6.1 Video engines (per-second / per-clip USD, 🟡🟠 open-source)

| model (catalog id) | rate (🟡🟠 open) | source |
|---|---|---|
| agnes-video-2.5-flash | **$0** (free tier, 720P, 4–12 s) | Agnes docs |
| agnes-video-2.5 (paid) | $0.025–0.055/s (720P–2K, 4–12 s) | Agnes docs |
| **agnes-video-3.0-preview** | **$0.08/s @1080P** (≤15 s) | agnes-ai.com docs 2026-12-20 |
| Runway gen4.5 / t2v | credits, $0.01/credit | runway docs (rate/credit open) |
| Runway seedance2_5 | credits | runway docs |
| Runway hailuo3 / h3_max | $0.10/0.15 per-s (768P/2K) | runway docs |
| fal kling v2.5-turbo | per-s, rate pending research | fal llms.txt |
| fal wan 2.2 a14b | $0.04/0.06/0.08 per-s (480/580/720p @16fps) | fal public page 2026-11-22 |
| fal veo3.1 fast | $0.10/0.15 per-s (720/1080p, no-audio/audio) | fal llms.txt 2026-12-20 |
| fal h3-max | $0.05/s (480P–2K, 5–15 s) | fal pricing |
| fal h3-max-turbo | $0.025/0.04/0.08 per-s (480/768/1080P) | fal llms.txt 2026-12-20 |
| replicate minimax video-01 | per-s, rate open | replicate (open, unverified) |
| replicate wan-2.2 | per-s, rate open | replicate |
| luma ray-2 | per-s, rate pending research | luma docs (open) |
| kling v2.6 (i2v/t2v) | 1 Unit = $0.14 LIST | kling pricing (open) |
| **kling-v4-5 / -t2v (NEW)** | $0.094/s (4.0-flash 720p) — **4.5 rate unverified** | replicate kling-v4-flash 2026-12-20 |
| minimax H3/H3-i2v/H3-Highspeed/H3-Lite/H3-Max | $0.28/$0.56/$0.49 per-clip (768P-6/10, 1080P-6) | minimax pricing (open) |
| minimax Hailuo-2.3 / H3-Hailuo-02 | $0.08/0.13, $0.04/0.06 per-s | minimax pricing (open) |
| local (Wan2GP / ComfyUI-class) | **$0 free-local** | owner hardware |

> Text/image rows (OpenAI/OpenRouter/Agnes 2.5-flash etc.) are per-token or
> per-image and are **out of the clip-length scope** — left untouched.

### 6.2 What turns 🟡🟠 → 🟢

The single trigger for each row is **one live generation** that returns an
in-band cost field (Runway `cost.credits`, Kling `final_unit_deduction`,
provider `estimatedCost`). `provider.rs` already persists those to
`output.json` and the catalog's `pricing.verifiedAt`/`note` is the slot to
flip the class to 🟢. Until then every number above is honestly labeled
open-source. No green rows are fabricated.
