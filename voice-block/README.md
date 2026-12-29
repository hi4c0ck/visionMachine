# voice-block — голосовой блок VisionMachine

Что здесь и что едет в сборку. Сайдкар `vision-voice-engine` находит этот
каталог рядом с собой (или `VM_VOICE_BLOCK_DIR`) и читает `config.json`:
`backend` (sine|cmd) + для cmd: `command`/`args` (токены `{block}{out}{in}{text}
{speed}{pitch}{profile}{engine}`).

## Что шьётся в сборку (и что НЕ шьётся)
- `build:desktop:voice/super` → `stageBlockDir()` копирует файлы этого каталога
  в `src-tauri/target/release/voice-block/` рядом со сайдкар'ом.
- **tiny-вариант сайдкар вообще не содержит** (голосовая лента остаётся
  тихой заглушкой — как и задумано, модульность).
- `voices/` (модели Piper, ~315 МБ) — **gitignored, в сборку не попадает**.
  В build-древо попадают только скрипты/конфиги; модели живут локально в репо.

## SAPI — текущий `config.json` (работает из коробки, нулевая настройка)
`backend:cmd → powershell {block}\sapi-tts.ps1`. Реальная речь Windows (Irina
ru-RU), 4 профиля различаются темпом. Ограничение: один голос по умолчанию
(на этой машине SAPI SelectVoice сломан).

## Piper — опционально (реальные нейросетевые русские голоса, оффлайн, CPU)
НЕ вшит в сборку: включается вручную, tiny остаётся чистым.
1. один раз: `pip install piper-tts` (в тот python, который резолвится как `python`);
2. один раз: `powershell -NoProfile -File fetch-piper.ps1` — качает ru_RU-голоса
   (denis/dmitri/irina/natasha/ruslan, medium ~63 МБ) в `voice-block\voices\`;
3. включить: скопировать `config.piper.json` поверх `config.json` — и в репо
   (для следующих сборок), и в `src-tauri\target\release\voice-block\` (живой);
4. после ЧИСТОЙ super-сборки восстановить junction (модели не стейджатся):
   ```
   $j = "src-tauri\target\release\voice-block\voices"
   Remove-Item $j -Recurse -Force -ErrorAction SilentlyContinue
   New-Item -ItemType Junction -Path $j -Target "D:\work\horizonsMachine\VisionMachine\voice-block\voices" | Out-Null
   ```
Профили → голоса: female-01→natasha, male-01→denis, skuf-ru→ruslan,
default (rasskazhatel-ru)→irina. Скорость → `--length-scale 1/speed`;
pitch-ось у Piper нет (скрипт честно пишет note).

Доказано: через реальный сайдкар male-01 → 274 KB pcm_s16le 22050 Hz речи
(6.2 s, mean −17 dB) — не тон.

## RVC (записанный маршрут)
Сегодня — честный pass-through (копия записи; бейдж дорожки это показывает).
Направления для самостоятельного изучения (офлайн-производитель на GPU-коробке /
облачные API / zero-shot TTS-клоны / CPU-исследование): **RVC-MENU.md**.
Любое направление приземляется в этот же шов: тулза читает env-протокол
(`VM_VOICE_IN` → `VM_VOICE_OUT`), пишет 16-bit wav, ненулевой exit = сбой в UI.
