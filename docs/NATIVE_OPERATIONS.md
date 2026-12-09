# Native application and media operations

Measured results and verification limits: [NATIVE_OPERATIONS_RESULTS.md](NATIVE_OPERATIONS_RESULTS.md).

Accel owns the expensive work invoked by the colour and wallpaper services. The shell continues to select settings,
schedule requests and present results. No daemon, new Cargo dependency or new cache root is needed.

## Application targets

`applycolor-native COLORS_ROOT [--force]` reads one configuration snapshot, selects manifest targets, runs at most four
workers and records a successful input fingerprint only after all targets finish and the inputs still match. Set
`INIR_THEME_MAX_JOBS=1` to serialize the target workers. Invalid manifests and failed targets return failure without a
success receipt; independent targets still finish. Publication is atomic per file, not a transaction across applications.

Built-in manifests opt in with `"native": "<target id>"`. The manifest location, id and module location must also match
the built-in target. Plugin manifests cannot take over a native implementation merely by reusing its id. Old manifests
and plugin modules keep their adapter execution contract.

| Target id | Consumers and retained contract |
| --- | --- |
| `terminals` | Kitty, Alacritty, Foot, WezTerm, Ghostty, Konsole, Starship, Oh My Posh, btop, Lazygit, Yazi and Fuzzel; existing terminal palette and OSC colours |
| `editors` | All 14 VSCode forks in the existing registry, Neovim and OpenCode; one rendered theme reused across forks |
| `zed` | Existing Zed template and colour generator, with content and output receipts |
| `claude-code` | Four existing Claude themes, ownership receipts and `CLAUDE_CONFIG_DIR` |
| `firefox` | Existing native managed preferences for Firefox-family profiles, including Flatpak |
| `chrome` | Existing Chromium-family policy colours and closed-profile preferences |
| `gtk-kde` | GTK 3/4, KDE colour scheme, Qt configs and icon polarity overlay |
| `spicetify` | Existing Inir/InirTUI theme roles, CSS blocks, launcher flags and patched Spotify assets |
| `pear-desktop` | Existing CSS, theme registration and owned running-app CDP refresh |
| `limusic` | Existing CSS, native bridge and launcher; bridge rebuild only when source or built output changes |
| `steam` | Existing Millennium Material Theme CSS and configuration |
| `sddm` | Existing ii-pixel generator with the same configuration snapshot; no installation or privilege change |
| `cava` | Existing theme/vibrant/cover gradients, audio-source resolver and managed config blocks |
| `umbriel` | Existing compositor colours and material/glass policy, including an explicit policy snapshot |
| `rin` | Existing appearance settings RPC; only differing settings are sent |
| `hyprland` | Existing managed Lua colour output; now included in the manifest dispatcher |

`app-target-native --capability [TARGET]` prints `app-target-native-v1` for supported targets. Invoke a single target with
`app-target-native COLORS_ROOT TARGET [OPTIONS]`. Umbriel accepts one JSON policy snapshot, GTK retains its existing
repair/explicit-colour arguments, and Spicetify retains `--theme`. The recovered `editor-target-native` entry point remains
available. Adapters probe capability before dispatching and `exec` the native command: a native runtime error is returned,
never rerun through the legacy writer. `INIR_APP_TARGETS_LEGACY=1` selects the compatibility adapters explicitly.

The same application templates are read by native writers and the GTK/Spotify/Pear/LiMusic/Steam compatibility writers.
Substitution is one pass and treats inserted values literally. Shell colours, application roles and terminal colours keep
their existing separate inputs. Compositor outputs continue to use shell colours; application surface/accent roles retain
their established mapping. No new colour solver or style is introduced.

### File ownership and failure

Shared writers compare contents, preserve existing permissions, validate the previously read contents immediately before
publication, and replace through a sibling temporary file. Unchanged files retain their inode and timestamp. Per-target
locks serialize direct invocations as well as dispatcher invocations. Nonregular files and unexpected leaf symlinks fail
without following them. Generated GTK stylesheet links are replaced as links without modifying their former referent.

VSCode JSONC comments, personal font settings and colour overrides survive selection/restoration of the iNiR theme.
Code-OSS and VSCodium share their extension safely. KDE/Qt, Chromium, Steam, Pear and launcher updates retain unrelated
settings. Corrupt personal JSON is an error rather than an empty replacement. GTK/SDDM repair paths retain the original
invalid settings in a content-addressed backup. Claude records output hashes and its destination directory so disable does
not remove a theme edited after generation or a foreign theme in a newly selected directory. Names-only Claude receipts
from older versions remain accepted during migration.

Reload operations occur only after a relevant output changes. Terminal reload and OSC delivery reuse one lazy process
snapshot per target invocation. Direct process signals and CDP operations restrict candidates to the current UID and HOME;
an unreadable process identity is skipped. Spotify assets already patched by Spicetify are updated without another apply.

`sync-system-fonts-native COLORS_ROOT MAIN_FONT MONO_FONT SIZE` owns desktop font reconciliation under the same
`app-theme.lock` as the GTK/Qt writer. It reuses the CLI's native bundled-font integration, keeps the GTK and XSettings
files untouched when their bytes already match, and uses GSettings and KConfig's own tools for those settings.
Changed GTK font settings refresh the existing Steam, Pear and Spicetify writers directly. An interrupted or failed
refresh remains pending for the next font sync; a repeat does not rewrite the generated theme. The compatibility adapter
selects Bash only when `sync-system-fonts-native --capability` is absent or explicitly disabled. A native failure is final
for that invocation. Existing nonregular settings files and personal symlinks are preserved rather than replaced.

Chromium system policy-directory preparation still uses the existing privilege adapter when required. Steam's initial
theme download, Spotify's initial text-theme download and LiMusic's bridge compiler remain their existing external tools.
These are dependency/provisioning operations, not alternative colour generators.

## Palette and cover extraction

For a light shell with forced-dark terminal colours, `material-publish` decodes, resizes and quantizes the input image once,
then solves the two existing palettes using that same extracted seed. The handoff is read before extraction and only that
generation can be acknowledged. The six published files retain the existing bytes, staging order and publication lock.
Standalone `material-colors` retains its interface and colour math.

Cava reads one cover extraction, caches its source identity and output hash, and reuses it on unchanged requests. Cover
colours with equal histogram frequency now use an RGB tie break. Previously the hash-map iteration order produced two
different orderings for an identical balanced image. Quantization and saturation/value transforms are unchanged.

## Media and Glyph

| Command | Public result |
| --- | --- |
| `video-still-native [--again] SOURCE OUTPUT` | Existing representative JPEG and `video-still-native-v1` capability |
| `video-playback-native [--check\|--again] SOURCE OUTPUT HEIGHT [FPS] [glyph]` | Existing playback recipe and new `video-playback-native-v1` capability |
| `thumbgen-one SOURCE SIZE [--replace]` | Existing `THUMB_ONE`: exit 10 for an updated PNG, 0 for current, 20 for failure |
| `thumbgen ... --machine_progress` | Existing `THUMB_PROTOCOL 1`, `PROGRESS` and JSON-escaped `THUMB_UPDATED` records |

Representative images, playback copies and thumbnails acquire a stable lock per output, then recheck the cache before
decoding. Parallel identical requests share the first completed output. Source identity is sampled again before publication;
a failed decoder or changed source cannot replace the last complete output. Playback rejects source/output aliases,
including hard links. Directory recursion tracks device/inode pairs to stop symlink cycles. An explicit thumbnail worker
count of one is honored; separate processes retain their own worker budgets.

Playback records keep `playback-v1:HEIGHT:FPS` and `playback-glyph-v1:HEIGHT:FPS` plus source and output identities. Native
and old Bash implementations accept each other's records. The 115% direct-link threshold, even dimensions, fractional FPS
handling, VAAPI retry, CPU fallback and Glyph quantization remain unchanged. Eviction keeps twelve valid playback entries
and skips locked entries, incomplete stages and unrelated files. Small stable lock files remain to avoid unlink/relock races.

Decoder priority and deadlines are applied directly by the native parent instead of spawning `timeout`, `nice` and
`ionice` wrappers. Representative-image/thumbnail decoding is limited to 20 seconds, probing to 30 seconds, and each
playback encoding attempt to 1800 seconds. Timeout kills and reaps the owned decoder process group. Native commands
wait on a pidfd for decoder exit where supported, avoiding repeated polling and its completion delay. Older kernels retain
the bounded polling fallback. Warm playback checks
retain the legacy last-use touch on the receipt; they do not rewrite the video. No frame-rate claim follows from these
background-operation timings.

### Dependency for the shell session

No QML change is required to consume the new playback or application implementations: the existing script entry points
probe them. `Wallpapers.qml::thumbgenProc.onExited` still starts a complete Magick fallback batch for every nonzero exit.
After `THUMB_PROTOCOL 1` has identified a native batch, an execution failure should finish/report that failed batch, preserve
existing thumbnails and allow the queued batch to proceed, rather than starting a second writer. Fallback belongs to an
absent/incompatible backend. This QML change belongs to the shell session and is deliberately outside this patch.

The `Inir.Native` singleton keeps its synchronous API. The current base wallpaper service uses background `Process`
requests for these expensive operations; future direct callers must not run its image/colour invokables on the GUI thread.
The plugin's `scanPluginsJson()` bridge passes `None` to the current core scanner without changing its QML signature.

## Verification

The DevKit suites use private HOME/XDG roots and real palette/media generators. Application launch/reload tools are
stubbed when they could affect a live session. Generated editor/theme assets are compared against the pre-migration binary
and original adapter tree; shared compatibility templates are checked separately. Tests cover modes, seeds, material
policies, personal settings, invalid data, symlinks, repeated writes, concurrent requests and cache invalidation.

```sh
export INIR_TEST_ROOT=/path/to/inir
export INIR_ACCEL=/path/to/candidate/inir-accel
export INIR_ACCEL_BASELINE=/path/to/prior/inir-accel
export INIR_COLORS_BASELINE=/path/to/prior/base/scripts/colors
python3 /path/to/inir-devkit/tests/test-native-app-targets.py
python3 /path/to/inir-devkit/tests/test-native-media-targets.py
python3 /path/to/inir-devkit/tests/test-native-desktop-targets.py
python3 /path/to/inir-devkit/tests/test-native-media-cache.py
python3 /path/to/inir-devkit/tests/test-native-palette-reuse.py
cargo test --offline --workspace
cargo build --offline --release --workspace
```

`INIR_TEST_OUTPUT` selects an existing scratch/evidence directory. `INIR_TEST_SKIP_BENCH=1` skips optional timing loops.
Timing loops alternate implementations, repeat the same workload and report all samples plus medians. Palette reuse also
reports child CPU time and peak RSS; a strace check counts source opens independently of timing. Media concurrency tests
count actual decoder/probe invocations and the observed one-worker peak. Production application UI appearance, privileged
installation paths and hardware-specific playback remain separate from these isolated output/decoded-frame checks.
