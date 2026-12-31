# Cut Audio — FE/BE Contract (T5.2)

Статус: черновик для утверждения. Фиксирует границу данных и вызовов между
frontend (CutPanel, cutStore) и backend (final_cut.rs, dsp.rs) ДО начала
UI-реализации. После утверждения UI строится строго по этому контракту.

---

## 1. Кардинальное правило

**`tracks[]` не является параллельной системой.** FE **никогда не пишет**
`tracks[]` в sidecar после T5.2. Единственное место, где `tracks[]`
встречается на бэкенде: `migrate_legacy_composition` (P5, render fallback) —
это входная миграция, не модель данных.

Все операции в UI работают с `SessionAudioComposition` (v1+) напрямую:

```ts
interface SessionAudioComposition {
  version: 1;
  sources: AudioSource[];
  lanes: AudioLane[];
  groups: AudioGroup[];
  placements: AudioPlacement[];
  originalAudio: OriginalAudioSettings;
}
```

(Точные TS-интерфейсы уже в `src/types/app.ts` L618–688.)

---

## 2. Источники (sources)

### Создание
- FE собирает новый `AudioSource` из import-события (drag-and-drop, voice
  sample, file picker).
- Поля: `{ id, name, kind: "file" | "voice", assetPath, durationSec,
  sampleRate, channels, voice?, metadata? }`.
- `id` генерируется FE (`crypto.randomUUID()` или `src-<n>`).
- При сохранении sidecar (debounced `save_final_cut`) source уходит в
  `audioComposition.sources[]`.

### Переиспользование
- Один `AudioSource` может ссылаться N `AudioPlacement` (по
  `placement.sourceId`). FE не дублирует source при создании второго
  placement на тот же файл — `sourceId` общий.
- Бэкенд дедуплицирует входы ffmpeg по `assetPath` (в
  `build_composition_audio_graph`: `source_input` — `(source_id, idx)`).

### Удаление
- Source удаляется только вместе со всеми его placements. FE не удаляет
  source с живыми placements без подтверждения.
- Бэкенд: при отсутствии source в `sources[]` для существующего
  `placement.sourceId` → `AUDIO_SOURCE_MISSING` (fatal, validation).

### Voice-источники
- `kind: "voice"`, `voice: VoiceLane { mode, text, profile, speed,
  pitchSemitones }` (TS-форма в `types/app.ts` L600–611 — БЕЗ `engine`).
  - Rust-`VoiceLane` имеет дополнительно опциональный `engine`
    (`#[serde(default)]`, piper/rvc pin). FE его не пишет; UI-пин под
    движок — это расширение контракта, а не часть T5.2.
- `assetPath` = путь к сгенерированному wav (заполняется
  `generate_voice_sample` command). До генерации `assetPath` пуст →
  placement disabled (P5: `missingAsset` metadata, placement `enabled=false`).

---

## 3. Placements

### Создание
- Новый placement: `{ id, sourceId, laneId, startFrame, durationFrames,
  sourceInSec, sourceOutSec, gainDb, fadeInSec, fadeOutSec, loop, enabled }`.
- `startFrame` / `durationFrames` — целые кадры master-таймлайна (в
  session-fps), НЕ секунды.
- FE переводит секунды из UI-слайдера в кадры: `frames = Math.round(sec *
  sessionFps)`.
- `sourceInSec` / `sourceOutSec` = трим исходного файла (0,0 = весь файл).

### Редактирование
- Drag на timeline: изменение `startFrame` / `durationFrames`.
- Фейды/гейн: слайдеры → `fadeInSec`, `fadeOutSec`, `gainDb`.
- Loop: чекбокс → `loop: true` (aloop в графе; обрезка по
  `durationFrames` через atrim после loop — T0.3).

### Валидация (BE)
- `validate_final_cut_audio(cut, fps) -> Vec<AudioGraphIssue>`:
  - `AUDIO_PLACEMENT_INVALID_RANGE` — startFrame/durationFrames вне
    totalFrames (fatal).
  - `AUDIO_PLACEMENT_OUTSIDE_FILM` — вылет за конец фильма (warning, не
    fatal).
  - `AUDIO_SOURCE_MISSING` — sourceId не в sources[] (fatal).
  - `AUDIO_LANE_MISSING` — laneId не в lanes[] (fatal).
- FE вызывает ДО compose; отображает issues в panel.

---

## 4. Lanes / Groups

### Lanes
- `AudioLane { id, name, groupId, orderIndex, gainDb, muted, solo,
  enabled }`.
- Muted/solo: глобальный solo глушит все non-solo lanes до `-96 dB`
  (`SILENCE_DB`), muted всегда wins.
- Lane = mix bus: все placements lane-а amix'ятся в `[L{orderIndex}]`,
  затем в bus.

### Groups
- `AudioGroup { id, name }` — организационный, никакого signal-path
  эффекта. FE может группировать lanes визуально (drag-to-group), backend
  игнорирует `groupId` при построении графа.

### Операции FE
- Create lane → новый lane в `lanes[]`, `orderIndex` = max+1.
- Delete lane → удалить lane + все его placements.
- Reorder → пересчёт `orderIndex` (sequential 0..N-1).

---

## 5. Waveform data

### Команда
- `read_audio_peaks(input: { path, buckets, startSec?, endSec? }) →
  { peaks: number[], duration: number }` (wire: `AudioPeaksInput` /
  `AudioPeaks` в `media_audio.rs`).
  - `path` — полный путь к аудиофайлу (НЕ сокращение `assetPath`; FE
    передаёт реальный путь, как уже делает CutPanel L71–73).
  - `buckets` — число пик-баров (CutPanel сейчас шлёт `128`; FE
    масштабирует под ширину lane-секции).
  - `startSec`/`endSec` (T4.2) — опциональное viewport-окно: декодируется
    только этот срез, а не весь файл. Абсент = весь файл (legacy).
- `peaks` нормализованы [0..1] (самый громкий bucket = 1.0 = полный
  рост). FE рисует waveform source-а на lane-подложке.

### Кэширование
- FE кэширует peaks по `assetPath` (Map). При создании/замене файла —
  cache invalidate.
- Backend не кэширует (каждый вызов = decode через ffmpeg).

### Stem (P4)
- Для sidechain stem lane waveform = тот же source, но отображается с
  маркером "STEM" (визуальная подсказка что это control, не обычный lane).
- Стратегия отображения на UI-стороне (T5.2), бэкенд не знает.

---

## 6. Timeline mapping

### Единый таймлайн
- Все 5 путей (get_pipe_timeline, compose, validate, preview, FE mirror)
  используют sequential-concat backbone БЕЗ xfade cuts (P1+P2).
- FE `buildPipeTimeline(pipes, sessionFps, _transitions)` — чистая
  функция, возвращает per-pipe windows + total. `transitions`
  игнорируется (принят для call-site compat).

### Команда
- `get_pipe_timeline(ranges: Vec<FinalCutRange>, _transitions:
  Vec<FinalCutTransition>, fps: u32) -> serde_json::Value`:
  - `{ windows: [{ pipeId, startFrame, frames, sourceLenFrames }], totalFrames }`
  - FE использует для отображения ruler + clip positions.

### Кадры → пиксели (FE)
- `pxPerFrame = containerWidth / totalFrames` (zoom-dependent).
- Placement `startFrame * pxPerFrame` = x-позиция; `durationFrames *
  pxPerFrame` = ширина.

---

## 7. Preview

### Команда
- `preview_composition_audio(input: SessionFinalCut, mastering:
  Option<MasteringPreset>, fps: u32, startSec: f64, endSec: f64,
  sessionId: Option<String>, state) -> Result<serde_json::Value, String>`.
- Возвращает `{ wavPath, duration, sr, channels }` (temp-файл, FE играет
  через `<audio>`).
- P3: input 0 = реальный backbone-аудио (session.mp4) или anullsrc
  fallback.
- Cache key: `v{version}|{inputs}|{start}|{end}|{busLen}` — повторный
  запрос на тот же интервал не ре-рендерит.

### Интервал
- FE просит preview на видимый viewport (`startSec`, `endSec` из
  scroll/zoom state), НЕ на весь фильм.

---

## 8. Persist (save_final_cut)

- FE debounces (500ms) и шлёт `save_final_cut(sessionId, cut:
  SessionFinalCut)`.
- `SessionFinalCut` = полный sidecar: `ranges`, `transitions`,
  `originalGainDb`, `includeOriginalAudio`, `audioComposition` (v1+),
  `voiceDraft`.
- **После T5.2 `tracks` в sidecar НЕ записывается FE.** Поле
  `tracks: Option<Vec<FinalCutTrack>>` остаётся в struct для
  deserialization legacy-файлов (P5 migrates on read), но FE его не
  заполняет.

### P5 migration on read
- При `get_final_cut` → если `audioComposition` отсутствует/`version: 0`
  и `tracks[]` есть → FE может опционально локально прогнать миграцию
  (или оставить бэкенду на compose). Решение: **бэкенд** (P5
  auto-migrates in `compose_final_cut` + persists back). FE просто
  отображает v1-документ после первого compose legacy-сессии.

---

## 9. Validate (pre-compose)

- FE вызывает `validate_final_cut_audio(cut, fps)` при каждом изменении
  composition (debounced 300ms).
- Отображение:
  - Fatal issues → red banner в CutPanel, compose кнопка disabled.
  - Warnings → amber badge, compose разрешён.
- `AudioGraphIssue { code, fatal, subject, detail }`.

---

## 10. Mastering / DSP (P4)

### Sidechain stem lane (P4)
- `MasteringPreset.dsp_sidechain_stem_lane: Option<String>` = `lane.id`.
- Когда задано И `dsp_sidechain_enabled = true`:
  - BE: этот lane исключается из bus amix, рендерится как `[stemout]`
    (mono 44100 WAV), DSP post-pass duck'ит остальные каналы по его
    огибающей и re-adds stem на полную громкость.
  - FE: lane с этим `id` визуально помечается (иконка / цвет) как
    "control stem" — duck'ится ОСТАЛЬНОЕ, не он.
- Когда lane отсутствует/не активен → fallback channel-0 (legacy).

---

## 11. Граница ответственности

| Что | Владельец |
|---|---|
| Модель данных (struct) | BE (Rust), FE mirror в `types/app.ts` |
| Wire shape (camelCase JSON) | BE owns; FE deserializes |
| Graph construction | BE only |
| DSP post-pass | BE only |
| Timeline math (frames) | BE (canonical), FE mirror for display |
| UI state (selection, zoom, scroll) | FE only |
| Sidecar save/load | FE (debounced save), BE (migration on compose) |
| Waveform decode | BE (`read_audio_peaks`), FE caches + renders |
| Preview render | BE (`preview_composition_audio`), FE plays |

---

## 12. Открытые решения для утверждения

1. **Lane delete confirmation**: hard delete vs soft-delete (enabled=false)?
   Рекомендация: soft-delete (enabled=false) + explicit "remove lane"
   (hard delete, подтверждение).

2. **Source dedup UI**: при drag файла, уже имеющегося в sources —
   авто-привязка к существующему source (без создания дубля) vs
   показывать выбор. Рекомендация: auto-dedup по `assetPath` + toast.

3. **Timeline ruler zoom**: min/max zoom levels? Рекомендация: 1fps
   (1 frame = 4px) до 10fps (1 frame = 1px) — 4:1 range.

4. **Preview cache eviction**: LRU 5 entries vs unbounded? Рекомендация:
   unbounded (temp-файлы чистятся при app close), повторный запрос
   на тот же interval = hit.

5. **Stem lane visual**: иконка (lock/duck symbol) vs цветовой highlight
   vs both? Рекомендация: both (цвет lane-подложки + lock-иконка).

---

## 13. Что НЕ в этом контракте

- Мастеринг-панель (уже существует: `CompositionPreset` /
  `composition_preset_json` — отдельный save piece, T5.2 не трогает).
- Voice modal (SAPI/Piper — `generate_voice_sample` command, отдельная
  feature).
- Cut transitions (xfade) — P1/P2: НЕ в audio timeline, video-only.
- Portability (export/import) — `final_cuts` table slice, отдельная
  команда.
