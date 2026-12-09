# Native operations: verified candidate

## Inputs and method

The baseline is the installed `ecdbe01832fee56fd57fff218c98812c87143009` accelerator, SHA-256
`48b481ccfc64874eb8f7c2da9877cd4453c621d82579ebadd55933c8d3847e01`, with the base adapter tree archived before editing.
The candidate was built with `cargo build --offline --release --workspace -j 3`, using the existing Cargo target and
Rust 1.100.1. Its SHA-256 is `b531d6b416e2c26682f04fda4541513b7761a3daad64443e40ee6d6e0114dfa3`.
The host is an AMD Ryzen 7 5700G (8 cores, 16 threads), running Linux 7.3.7-2-cachyos.
The executable is 9,967,968 bytes, 541,528 bytes larger than the baseline. The QML plugin also builds optimized.
The installed binary and activation link were not changed.

Fixtures have private HOME/XDG roots. Application configuration and reload commands are stubbed where a real command
could affect the owner's session. Real Accel generators, FFmpeg, ImageMagick, the LiMusic bridge compiler and the existing
Qt/QML test runtime are used. Timings include process startup, alternate native/legacy order, and repeat five times for
individual targets/media and seven times for combined editors/palette extraction. These runs share a working desktop;
they are local measurements, not a latency guarantee for every installation. Process counts use two separate strace
`execve,execveat` runs, count successful execs including the initial command, and agree between repetitions.

## Repeated unchanged application requests

Each target was primed before measurement. Values are median milliseconds per direct target invocation. The editor row
includes `editors`, `zed` and `claude-code`; the native dispatcher can call these writers in its existing process.

| Workload | Previous adapters | Native |
| --- | ---: | ---: |
| Editors, Zed and Claude | 92.31 | 9.48 |
| Twelve terminal formats | 60.36 | 3.59 |
| GTK/Qt | 164.17 | 8.52 |
| Umbriel | 18.99 | 1.42 |
| Rin with isolated RPC stub | 40.45 | 22.32 |
| Hyprland | 10.14 | 1.57 |
| Chromium user Flatpak policies/preferences | 29.41 | 1.35 |
| Cava, theme gradient | 64.93 | 5.43 |
| Spicetify with already patched private xpui | 183.08 | 26.25 |
| Pear | 59.96 | 4.31 |
| LiMusic with current compiled bridge | 64.63 | 1.26 |
| Steam with installed private Material Theme | 273.42 | 2.00 |

| Warm target invocation | Previous successful execs | Native successful execs |
| --- | ---: | ---: |
| Editors | 34 | 1 |
| GTK/Qt | 126 | 8 |
| Spicetify | 93 | 3 |

The fixture stubs are included in these counts and timings. They establish reduced orchestration work, not application
startup time, compositor FPS or visual quality. File-content/inode/mtime assertions independently verify no repeated writes
to unchanged owned outputs.

## Palette extraction

A 2560×1440 PNG produces a light shell palette and a forced-dark terminal palette in the same publication. All six files
match the baseline byte for byte. Five parity scenarios also cover ordinary light/dark publication, transparent input,
independent surface/accent seeds and six simultaneous publication requests. Strace measures two source opens before the
change and one afterward.

| Metric, seven alternating repetitions | Baseline median | Candidate median |
| --- | ---: | ---: |
| Wall time | 108.17 ms | 57.36 ms |
| Child CPU time | 106.18 ms | 55.06 ms |
| Peak RSS | 38,520 KiB | 38,296 KiB |

CPU time and per-process peak RSS come from `wait4`. The RSS difference is small; this result supports a substantial
reduction in duplicate computation, not a meaningful memory reduction.

## Media cache and Glyph

The real-video fixture is a 320×180, 61/2 FPS, 1.8-second clip. The Glyph copy is capped at height 120 and 15 FPS. A cache
miss means the output is absent; it does not mean the OS file cache has been cleared. Five alternating repetitions give:

| Request | Baseline median | Candidate median |
| --- | ---: | ---: |
| Representative JPEG, cache hit | 0.91 ms | 1.06 ms |
| Representative JPEG, output cache miss | 54.66 ms | 53.70 ms |
| Playback copy, cache hit | 5.55 ms | 3.80 ms |
| Playback copy, output cache miss | 240.68 ms | 228.97 ms |

A single representative-frame extraction has no substantial speedup, and its warm check pays a small lock cost. The
concurrency improvement is distinct: eight simultaneous requests start eight baseline still decoders versus one native
decoder. Eight thumbnail requests also start one decoder. Eight playback requests perform one probe and two encoding
attempts on this host because the existing VAAPI attempt falls back to CPU. An explicit one-worker batch peaks at one
decoder. Native decoder waits use pidfd readiness, avoiding the measured completion delay of periodic polling.

Generated GIF/video representative JPEGs are byte-identical. Playback decoded-frame hashes match the old Bash output.
Both implementations accept each other's cache records. Tests cover source replacement with an older timestamp,
self/hard-link aliases, failed or source-mutated encodes, concurrent cache requests, directory cycles and twelve-entry
eviction without deleting unrelated files. The Qt Glyph regression passes fine grids, source looks, transparency, MP4/GIF
and frame pacing; it does not establish a desktop rendering FPS improvement.

## Validation status

- Workspace Rust tests: 58 passed, zero failures, one pre-existing ignored `gojsonv::tests::corpus` test.
- Optimized workspace build, including the QML plugin: passed.
- Five new DevKit suites: application targets, multimedia targets, desktop targets, media cache and palette reuse: passed.
- Native Firefox suite, extended with six concurrent writers: passed.
- Existing dispatcher, palette coordinator, independent iRiS roles, terminal palette, wallpaper video, thumbnails,
  folder navigation and Glyph regressions: passed. Video and thumbnail QML regressions were repeated after the final
  decoder-wait change.
- Current adapters with an older binary still match archived adapter output in the shared-template parity cases.
- `bin/check` and whitespace validation passed for the owned changes.

The application matrices cover six mode/seed palettes, fourteen VSCode forks, twelve terminal formats, personal JSONC/INI
settings, corrupt input, symlinks, disable/restore behavior, unchanged timestamps and concurrent calls. SDDM config repair,
permission retention, failure propagation and preservation of invalid originals are exercised in Rust fixtures. No system
SDDM theme or privileged Chromium policy directory was used for these tests.

### Historical parity limits

The old Python virtualenv is no longer present. A private interpreter using installed system packages allowed the Go
generator and available Python suites to run. Washi (71), OpenCode (42), VSCode (33), Zed (48) and System24 (30) pass every
quick case. The terminal suite passes 29/30: the sole new difference is the removed redundant Lazygit blank line, covered
by repeated-write idempotence checks in the new suite.

The historical suite as a whole is not green: Claude's old Python code lacks `materialyoucolor`; cover is 2/20 and
niri-config is 215/222 against the historical scripts. Repeating those suites with the installed baseline reproduces the
same counts and failure categories. The baseline terminal suite is 30/30. These historical gaps were not hidden by
changing the reference algorithms or loosening assertions. Material/region/findregions historical Python suites require
the removed environment and were not run. Current palette outputs are instead checked against the installed binary and
the existing coordinator/role regressions.

### Integration still outside this candidate

- The original candidate required the shell-side thumbnail failure boundary. Base 065378076 and DevKit 31927be
  subsequently integrated and verified it with current and older runtime/accel fixtures: native failure is not replayed
  through Magick, completed thumbnails are preserved, and queued work continues.
- Live application screenshots, a real SDDM login, privilege provisioning, initial network downloads and hardware-specific
  encoding need integration validation separate from private fixtures. SDDM's existing first-frame/asset cache is retained;
  it is not part of the new shared wallpaper/playback cache work.
- The original candidate was not activated during its build session. Local activation followed, without publication or
  pin changes. The candidate and raw logs remain in
  `/run/media/snowf2/8682c2e6-e9d6-4886-925e-b3acbe35dd74/offload/inir-local-runtime/accel-native.3nr1xbq3/`.

## Follow-up: native font reconciliation (9fb5af2)

The desktop font writer reuses the shared theme lock and native application writers. Seven alternating warm runs in a
private fixture (real CLI bundled-font provider, stub GSettings/KConfig/fontconfig commands) give a median of 58.394 ms
for the previous adapter and 34.256 ms for the native path (41.3% less elapsed time). The three unchanged settings files
are no longer rewritten, and their bytes match. This is a scoped reconciliation measurement, not a shell frame-rate or
desktop startup claim.

Rust workspace tests: 59 passed, one previously ignored. The optimized workspace build passes. DevKit 73ffe88 verifies
native and older binary compatibility, exact output, unchanged inode/mtime, modes, personal settings, symlink refusal,
native failure propagation and retry after a deliberately corrupt Pear configuration. An isolated real GSettings keyfile
and KConfig test covers desktop settings publication, including a font name containing an apostrophe.

The locally activated optimized binary (SHA-256
`2b28799dc830b0ecf2e41891546f39401c6f048ca63f5972cc4362004ade319f`) reports all sixteen application capabilities and
native font synchronization. Prior local Accel b74c115 remains available for rollback. Scoped Doctor checks pass;
the owner's configuration, public pins and running shell PID were unchanged by activation. No physical application UI
or new published release is claimed.
