# Testing and verification

OpenGear is developed and verified **without touching real hardware**. All
protocol logic, the device layer, profile/settings persistence, the firmware
updater state machine, the worker, the GTK UI and the complete firmware update
flow are exercised against in-process simulators. Hardware validation is a
separate, manual step (see §6) and is deliberately gated for the firmware
updater.

## 1. Unit and integration tests

```bash
cargo test                               # 198 tests, 2 ignored (network)
cargo test --features firmware-updater   # same suite, updater code paths included
```

| Area | Tests | Highlights |
|---|---:|---|
| `protocol::` | 20 | factory payload byte-for-byte against the reference implementation fixture, CPI quantisation boundaries, BCD version formatting, LOD tables, button action round-tripping, reserved-byte preservation, report framing, event decoding, malformed-report rejection |
| `device::` | 65 | HID report-descriptor parser (both known descriptors), `_IOC` ioctl numbers (`0xC0404806` / `0xC4114807`), sysfs discovery from a temporary tree, retry/busy-poll semantics against scripted mocks, simulator contract |
| `profiles::` | 23 | defaults, round-trip, atomic overwrite/leftover-temp check, corrupt/wrong-shape/non-UTF-8 recovery with backup, unknown fields, CRUD, delete-last refusal, active-id repair, weird ids, export/import, `0600`/`0700` permissions, XDG resolution |
| `settings::` | 15 | defaults, clamping, corrupt-file recovery, atomic save, path overrides |
| `firmware::` | 61 (+2 ignored) | image size/checksum/SHA-256 validation, PE `FWFILE #140` extraction from the real official updater, downloads-page HTML parsing (saved real page fixture), ZIP extraction, full ISP state machine against a fake bootloader (65-block sequence, block-retry, final checksum, 10× commit retry, cancellation, timeouts), version comparison |
| `i18n::` | 4 | catalog key uniqueness/non-empty strings, language switching, placeholder formatting, **source-tree audit that every literal `t()`/`tf()` key exists** |
| `app_update::` | 7 | GitHub release JSON parsing, version comparison, SHA-256 listing parsing, ELF validation, atomic in-place install, manual-install command |
| `app::` | 3 | worker configuration-verification tolerance (hardware CPI/polling changes), mismatch detection and a full headless worker round-trip (connect → refresh → apply → factory reset) |
| `ui::` / widgets | — | covered through the simulator and the scripted self-tests below; the GTK widgets themselves are additionally verified visually through the screenshot pipeline |

The two `#[ignore]`d tests perform live HTTPS requests (downloads page, official
ZIP → EXE → `FWFILE #140`). Run them explicitly when the network is available:

```bash
cargo test --features firmware-updater -- --ignored firmware::release::tests::live
```

## 2. Scripted end-to-end self-tests

All three use the same `DeviceWorker` and UI state machine as normal operation;
only the transport implementation is replaced by the simulator.

```bash
# Core flows (any build):
cargo run -- --simulate --self-test
```

Observed output (all checks pass):

```
SELFTEST OK: device connects and config is read
SELFTEST OK: factory polling rate is 8000 Hz
SELFTEST OK: editing marks draft dirty
SELFTEST OK: apply writes config to the device
SELFTEST OK: device matches draft after apply
SELFTEST OK: new profile is created and activated
SELFTEST OK: second profile applied with split CPI
SELFTEST OK: quick profile switch applies the stored config
SELFTEST OK: factory reset restores default device config
SELFTEST OK: button remapping applies and verifies
SELFTEST OK: language switch rebuilds the window
SELFTEST OK: switching back restores the English UI
SELFTEST OK: theme override reaches the style manager
SELFTEST OK: profiles.json is valid JSON
SELFTEST OK: settings.json is valid JSON
SELFTEST PASS (15 checks)
```

```bash
# Complete firmware update flow (opt-in build):
cargo run --features firmware-updater -- --simulate --firmware-self-test
```

```
SELFTEST OK: device connects before firmware test
SELFTEST OK: flash progress is reported to the UI
SELFTEST OK: simulated flash completes
SELFTEST OK: simulated flash reports success
SELFTEST OK: modal progress dialog stays open until acknowledged
SELFTEST OK: mouse reconnects and reports the new firmware
SELFTEST OK: main window is re-enabled after acknowledging
SELFTEST PASS (firmware)
```

```bash
# Failure path (simulated wrong final checksum):
cargo run --features firmware-updater -- --simulate --firmware-failure-test
```

```
SELFTEST OK: device connects before failure test
SELFTEST OK: simulated checksum failure is reported
SELFTEST OK: failure message is not empty
SELFTEST OK: failure message mentions the checksum mismatch
SELFTEST OK: failure dialog stays open for acknowledgement
SELFTEST OK: main window is re-enabled after acknowledging failure
SELFTEST PASS (firmware failure)
```

The failure path is also captured for visual review
(`docs/screenshots/firmware-failure.png`): the modal dialog shows a localised
"firmware update failed" heading, a localised recovery paragraph (replug, retry,
fall back to the official Windows updater), the technical error text and a Close
button. The main window stays locked until the user acknowledges the result.

The firmware self-test runs the **real** `firmware::bootloader` state machine
against a simulated bootloader that speaks the ISP protocol (erase → 65 blocks
written and read back → checksum → commit → re-enumeration → version check →
factory reset). It also verifies that the main window stays insensitive while
the dialog is open and is re-enabled only after the result is acknowledged.

### UI stress and memory bound

```bash
OPGEAR_STRESS_ROUNDS=48 cargo run --features firmware-updater -- --simulate --stress-test
```

Cycles every page, light/dark theme changes, English/Chinese window rebuilds,
profile switches and configuration applies (7 checks). It verifies that exactly
one application window remains (window rebuilds do not leak windows), that the
worker settles, that the UI is still usable afterwards, and that memory growth
stays bounded. The self-tests print failures and exit non-zero so
`./scripts/preflight.sh` fails loudly instead of continuing. Measured on this
machine (release build, X11 + `GSK_RENDERER=cairo`):

| Rounds | Language rebuilds | RSS growth |
|---:|---:|---:|
| 6 | 1 | ~57 MiB |
| 12 | 2 | ~68 MiB |
| 24 | 4 | ~88 MiB |
| 48 | 8 | ~130 MiB |

The growth is GTK/libadwaita cache warm-up plus bounded per-rebuild allocation,
not runaway window retention (window count stays 1). Without rebuilds the
figure is dominated by one-time caches. With the default OpenGL/EGL renderer
under `xvfb-run` (llvmpipe) the baseline is larger and noisier, so the
pre-flight script pins `GSK_RENDERER=cairo` for deterministic results; on a real
desktop the default renderer is used.

### Linux report-ID framing regression (real-hardware bug fix)

A real-hardware run exposed that the long configuration **read** response is
framed as report ID `0xA1`, not `0xA0` as assumed by the Windows-oriented
reverse-engineering notes (the Windows HID wrapper hides the difference). The
transport now reads with report ID `0xA1` (1038-byte request), retries up to five
staged reads, validates the payload before accepting it, and the parser accepts
both framings. Regression tests cover the A1 framing, implausible-response
retries and the bootloader's A1 read-back fallback. The raw exchange can be
dumped without writing anything:

```bash
./target/release/opengear --probe-config
```

`--diagnose` also exercises the fixed read path and prints the decoded
configuration.

### GitHub software updates

`Settings → Software update` is covered by offline tests for the whole trust
chain (`src/app_update`): version comparison, release JSON parsing, `SHA256SUMS`
parsing, ELF header validation and atomic installation into a temporary
directory. The network call itself is deliberately not part of the automated
suite; it can be exercised explicitly with:

```bash
./target/release/opengear --check-app-update
```

This prints the newest published release found for `Betlund/opengear` (or that
none is published yet) and exits. Installation only happens in the GUI after
the user presses **Download & install**.

### Degraded persistence environments

`scripts/preflight.sh` also starts the real release binary in two hostile
environments (headless Xvfb):

- `profiles.json` replaced with invalid JSON → the file is renamed to
  `profiles.json.corrupt-<timestamp>`, the app starts with defaults and exits
  with status 0 (asserted by the script).
- `XDG_CONFIG_HOME` pointing at a directory the user cannot write → the app
  starts, logs the failed save and exits cleanly instead of crashing.

### System light/dark following

The application leaves colour-scheme selection to libadwaita's
`AdwStyleManager`, which reads the XDG desktop portal setting
`org.freedesktop.appearance color-scheme`. On this machine the portal reports
`color-scheme = 1` (prefer-dark) and the app renders dark in system mode; with
`ADW_DEBUG_COLOR_SCHEME=prefer-light` the very same build renders light,
confirming that no code path forces a fixed theme. The settings page additionally
offers a manual System / Light / Dark override.

### X11 and Wayland

The screenshot pipeline was run on both display stacks:

- X11: `Xvfb :99 -screen 0 1600x1200x24`
- Wayland: `weston --backend=headless-backend.so --socket=wayland-opengear`
  with `GDK_BACKEND=wayland`

Both produced the same 12 page screenshots and identical layouts; startup was
121 ms under Wayland (release, simulator). This matches the KDE Wayland session
the application is primarily developed for.

## 3. Visual verification (never captures the user's screen)

The GTK UI is rendered off-screen by the app itself through GTK's snapshot API
and saved as PNG, so no desktop screenshot is ever taken:

```bash
# All pages, light and dark (firmware page included in an updater build):
cargo run --features firmware-updater -- --simulate --screenshot docs/screenshots

# Modal update dialog during a simulated update:
mkdir -p /tmp/opengear-shots
cargo run --features firmware-updater -- --simulate --firmware-self-test --screenshot /tmp/opengear-shots
```

Modal dialogs and transient menus are captured through the `--dialog-preview`
development flag (it opens and screenshots the rename dialog, the About window,
the profile quick-switch popover and — in an updater build — the firmware
confirmation gate, then closes them again):

```bash
mkdir -p /tmp/opengear-dialogs
cargo run --features firmware-updater -- --simulate --dialog-preview --screenshot /tmp/opengear-dialogs
```

Icon-theme portability is checked by rendering the whole UI with a different
icon theme (the app resolves each sidebar icon against a fallback list, so no
broken-image icons appear when a theme lacks a GNOME-specific symbol):

```bash
OPGEAR_ICON_THEME=Adwaita cargo run --features firmware-updater -- --simulate --screenshot /tmp/opengear-adwaita
OPGEAR_ICON_THEME=breeze-dark cargo run --features firmware-updater -- --simulate --screenshot /tmp/opengear-breeze
```

Narrow-window and HiDPI layouts are checked with:

```bash
OPGEAR_WINDOW_SIZE=820x620 cargo run -- --simulate --screenshot /tmp/opengear-narrow
GDK_SCALE=2 cargo run -- --simulate --screenshot /tmp/opengear-hidpi
```

The committed screenshots in `docs/screenshots/` are produced this way.

### Live update check from the built application

In addition to the offline parser tests, the built app was verified end-to-end
against the real vendor page (UI wiring, network thread, version comparison,
result rendering):

```bash
mkdir -p /tmp/opengear-check
cargo run --features firmware-updater -- --simulate --firmware-check-test --screenshot /tmp/opengear-check
# UPDATE_CHECK: finished=true status=UpToDate version=None error=None
```

The resulting screenshot is committed as `docs/screenshots/firmware-check.png`;
it shows the installed firmware (`V1.10`), the "up to date" result and the
**Reinstall current firmware** action, which fetches the official updater again
and runs the same verified, explicitly confirmed flow. This is the path used for
hardware validation when the mouse already runs the newest firmware.

### Firmware update: progress dialog, signal safety, recovery UX

- **In-progress dialog:** the simulated flash can be slowed down with
  `OPGEAR_SLOW_FLASH=1` (same protocol schedule, brief real delays). The self-test
  then captures the live progress dialog
  (`docs/screenshots/firmware-progress.png`): spinner, target version,
  localised phase (`Verifying blocks…`), percentage, block counter
  (`Block 14 / 65 (22%)`) and the "do not unplug" warning. Phase names and the
  block counter are localised; raw protocol messages are kept in the log only.
- **Failure UX (simulated):** a wrong whole-image checksum makes the state machine
  fail after all 65 blocks were verified but before commit. The self-test checks
  that the failure is reported, the dialog cannot be closed until acknowledged,
  the recovery text is localised, and the main window is re-enabled afterwards.
- **Signal safety:** `SIGINT`/`SIGTERM` are handled through an async-signal-safe
  flag. A normal run quits gracefully (verified: `kill -INT` → exit code 0,
  settings/profiles saved). During a flash the signal is **ignored** —
  verified end-to-end: `SIGINT` sent 2.5 s into a slowed simulated flash did not
  abort it, and the update still finished with `SELFTEST PASS (firmware)`.
- **Verification tolerance:** after a configuration write the read-back is
  compared field-by-field, but the active CPI stage and polling rate are allowed
  to differ because the physical CPI / polling buttons can change them between
  the write and the read. All other fields must match exactly (unit-tested).
- **Bootloader recovery hint:** if only the bootloader PID (`3367:1977`) is
  enumerated (e.g. after a failed flash), the sidebar, overview banner and
  firmware page show a dedicated "mouse is in bootloader mode, re-run the
  update" hint instead of a generic "no device". This path is code-reviewed and
  covered by the state model; it cannot be exercised without real hardware that
  was intentionally left in bootloader mode.

### UI initialisation regression

An early self-test exposed that a plain `GtkApplication` does not load
libadwaita's stylesheet until `AdwStyleManager` is touched, which left the first
window partially unstyled. The application now calls `libadwaita::init()`
during startup explicitly; the regression is covered by the screenshot pipeline.

## 3b. Measured responsiveness (release build, simulator, Xvfb)

| Metric | Measured |
|---|---|
| Startup to first presented window | **125–160 ms** (`main window ready in … ms` log line) |
| Idle CPU (10 s sample, simulated device connected) | **0.00 %** (no animations, worker sleeps between polls) |
| Resident memory | **~141 MiB** (GTK4 + libadwaita overhead; the simulator adds negligible memory) |
| Configuration apply | One HID read + write + verify read; the protocol's official waits total ≈ 0.5 s on hardware, executed off the UI thread |

All blocking device I/O runs on the worker thread; the UI stays responsive and
shows a busy state while a write is in flight.

## 3c. One-command pre-flight

```bash
./scripts/preflight.sh
```

Runs formatting, clippy (updater feature), the full test suite, rustdoc, desktop
/ AppStream / udev / shell validation, the release build and both simulator
self-tests (through `xvfb-run` so no window appears on the desktop). It never
opens a device node and never flashes firmware.

## 4. Static checks

```bash
cargo fmt --check
cargo clippy --all-targets                 # no warnings
cargo clippy --all-targets --features firmware-updater   # no warnings
cargo doc --no-deps --features firmware-updater          # no warnings
bash -n scripts/install.sh scripts/uninstall.sh
desktop-file-validate data/io.github.opengear.OpenGear.desktop
appstreamcli validate --no-net data/io.github.opengear.OpenGear.metainfo.xml
udevadm verify data/60-opengear.rules
```

## 5. Stability and desktop-safety review

- **No input grab.** The app never opens the boot-mouse interface
  (`/dev/hidraw4` equivalent); it only opens the vendor configuration collection
  (`0xFF01:0x02`) and issues HID feature reports. The desktop keeps receiving
  mouse input normally while OpenGear runs.
- **No kernel module, no daemon, no D-Bus service, no autostart entry.**
  Closing the window terminates the process.
- **No global hotkeys / input hooks.** Keyboard bindings are written into the
  mouse firmware as HID usages; OpenGear itself does not listen to input devices.
- **Device I/O is serialised on one worker thread**; the GTK main thread never
  blocks. Busy states disable the corresponding controls.
- **Panic containment.** A panic inside a device-worker command is caught and
  reported to the UI instead of terminating the process.
- **Core dumps.** Exactly one abort occurred during development: a re-entrant
  `RefCell` borrow inside a GTK `row-selected` signal handler panicked across the
  C FFI boundary (SIGABRT) during an early screenshot run. It was diagnosed from
  the core dump (`coredumpctl info`), fixed by sharing the refresh guard between
  the window and all pages and by making refresh non-panicking, and has not
  recurred across the subsequent self-test, screenshot and release runs. The old
  dump is still in `/var/lib/systemd/coredump` and can be inspected with
  `coredumpctl info <pid>`; a system administrator can remove it with
  `coredumpctl purge`.
- **Process hygiene.** Test runs use an isolated Xvfb display and an isolated
  `XDG_CONFIG_HOME`; they do not write to the user's configuration and start no
  background services.

## 6. Manual hardware validation (operator steps)

A complete, operator-facing checklist (expected outputs, evidence to collect and
the firmware gate) lives in [hardware-validation.md](hardware-validation.md).

Not performed automatically. Requires the mouse and, for the firmware step, an
explicit approval after the code review described in
[firmware-update.md](firmware-update.md) and [review-firmware.md](review-firmware.md).

1. Install the udev rule and re-plug the mouse:
   `cargo build --release && ./scripts/install.sh --no-build` (or install only
   `data/60-opengear.rules`), then `ls -l /dev/hidraw*` should show a `+` ACL.
2. Read-only check: `./target/release/opengear --diagnose` prints the interfaces,
   firmware version and current configuration. It never writes.
3. Start the GUI normally (`./target/release/opengear`), verify values match the
   official Configuration Tool, change one harmless setting (e.g. polling rate),
   press **Apply to Mouse**, confirm the value persists after replug.
4. Only then, with explicit approval, perform the firmware update test described
   in [review-firmware.md](review-firmware.md).
