# OpenGear architecture

OpenGear is a single Rust binary: a GTK 4 / libadwaita desktop application with a
pure protocol library underneath it. There is no daemon, no D-Bus service and no
kernel component. This document describes the module map, the threading model, the
persistence formats, the firmware-updater subsystem and the test strategy.

> **Note on status (0.1.6):** all modules below are implemented and covered by the
> offline test suite; the GTK UI and the simulated firmware flow are additionally
> exercised by the scripted self-tests described in [testing.md](testing.md).
> Real-hardware writes and the firmware flash are manual validation steps that
> require explicit maintainer approval (see [firmware-update.md](firmware-update.md)).

## 1. Design goals and constraints

1. **Pure protocol core.** Wire encoding/decoding never performs I/O and is fully
   unit-testable, so the risky bits can be tested on CI without a mouse.
2. **No input grab.** The application never touches the standard mouse interface;
   only the vendor HID configuration collection is used.
3. **Read-modify-write for device configuration.** The firmware understands one
   active 1024-byte configuration; unknown/reserved bytes are preserved.
4. **Safe by default for firmware.** Bootloader support is compiled in only with
   the `firmware-updater` feature.
5. **Hardware-free development.** A simulator implements the same transport trait
   as hidraw, so the UI and worker logic run without hardware (`--simulate`).
6. **Responsive UI.** All blocking device I/O and timing sleeps happen on a worker
   thread; the GTK main loop never blocks.

## 2. Module map

| Path | Responsibility |
|---|---|
| `src/main.rs` | Process entry point: CLI parsing (`--simulate`), logging (env_logger), GTK application start. |
| `src/lib.rs` | Crate root; public module map and re-exports. |
| `src/app/mod.rs` | Application wiring: global state, message pump, persistence, UI lifecycle and the firmware update actions. |
| `src/app/worker.rs` | Device worker thread: owns the transport, serialises commands, polls hardware events and reports typed messages. |
| `src/app/flash.rs` | Feature-gated device providers for the updater: real hidraw provider (working/bootloader PIDs) and the in-process simulated provider. |
| `src/protocol/constants.rs` | All wire constants: VID/PIDs, HID usage pages, report IDs and sizes, command/status bytes, timings, payload offsets, flag bits, CPI/LOD/polling tables, observed report descriptors. Mirrors the reverse-engineering reference implementation. |
| `src/protocol/model.rs` | User-facing data model: `MouseConfig`, `CpiStage`, `ButtonBinding`, `ButtonAction`, `Debounce`, `SmoothingMode`, `DownshiftMode`, CPI quantization, LOD conversion and validation. |
| `src/protocol/codec.rs` | Encoders/decoders for the feature-report commands, the 1024-byte payload, firmware-version and event reports; `patch_payload` implements read-modify-write. |
| `src/protocol/buttons.rs` | Action catalogs, per-slot defaults, HID key table, preservation of unknown wire actions. |
| `src/device/mod.rs` | Device layer public API (`DeviceInfo`, discovery, controller, transport trait, simulator). |
| `src/device/discovery.rs` | Read-only `sysfs` enumeration of hidraw devices, HID report-descriptor parsing, selection of the vendor interface. |
| `src/device/hidraw.rs` | `hidraw` transport: `open`/`ioctl`/`poll`/`read` via libc, `HIDIOCSFEATURE`/`HIDIOCGFEATURE`, non-exclusive access. |
| `src/device/transport.rs` | Transport abstraction and the official retry/busy-wait semantics around feature transfers. |
| `src/device/sim.rs` | In-process simulated OP1 8k v2 implementing the same transport contract (firmware V1.10, factory payload, injectable errors/events). |
| `src/profiles.rs` | Multi-profile store, profile CRUD, atomic JSON persistence, corruption recovery, XDG paths. |
| `src/settings.rs` | App settings (theme, language, polling interval, window geometry), atomic persistence. |
| `src/firmware/pe.rs` | Minimal PE resource parser: locate and extract the `FWFILE` resource with id `140` (`0x8C`) from the official updater executable. |
| `src/firmware/image.rs` | Firmware image validation: exact 66,560-byte size, 65 × 1 KiB blocks, checksum helpers, SHA-256 fingerprint for display/logging. |
| `src/firmware/release.rs` | Download-page parsing, archive download (curl), ZIP extraction of the Windows updater executable. Network only; tested offline with saved HTML. |
| `src/firmware/bootloader.rs` | ISP flashing state machine, progress reporting, cancellation, recovery messages; transport-agnostic through traits so it can be tested against fakes. |
| `src/ui/` | GTK4/libadwaita pages and widgets (overview, sensor, buttons, profiles, settings, firmware), the main window shell and the modal firmware progress dialog. All GTK objects are touched only from the main thread. |
| `src/i18n.rs` | Message catalog and language selection (System / English / Simplified Chinese). |
| `tests/fixtures/` | Golden protocol fixtures (e.g. the factory payload). |
| `src/firmware/testdata/` | Saved copy of the official downloads page for offline release-parser tests. |
| `assets/`, `data/`, `scripts/` | Icon and illustration, desktop entry/AppStream/udev rule, installer scripts. |

## 3. Runtime architecture and threading

```
┌────────────────────────────┐   command channel    ┌─────────────────────────────┐
│ GTK main thread            │ ───────────────────► │ Device worker thread        │
│  ui/pages, ui/widgets      │   (std mpsc)         │  owns the active transport  │
│  app/mod.rs state          │ ◄─────────────────── │  DeviceController<T>        │
│  glib MainContext          │   result/event msgs  │  blocking ioctls + delays   │
└────────────────────────────┘   (async-channel)    └──────────────┬──────────────┘
                                                                   │ HIDIOCSFEATURE /
                                                                   │ HIDIOCGFEATURE /
                                                                   │ poll() + read()
                                                                   ▼
                                                        /dev/hidrawN (vendor iface)
```

**GTK main thread**

- Runs the libadwaita application and the GTK main context.
- Owns every GTK object; no GTK API is called from other threads.
- Submits requests (`Refresh`, `Apply`, `FactoryReset`, `Reconnect`,
  `SetScanInterval`, and `FlashFirmware` in updater builds) to the worker over a
  `std::sync::mpsc` channel, and awaits typed results on the main context through
  an `async-channel` + `glib::spawn_future_local`.
- Rendering is centralised in `ui::refresh()`: callbacks mutate `AppState`, then
  the UI re-renders widget values from that state, with a re-entrancy guard.

**Device worker thread**

- Owns the transport and serialises all control transfers, matching the
  firmware's command/ack model (one outstanding command at a time).
- Performs blocking `ioctl` calls and the protocol's timing sleeps (`50 ms` after
  version reads, `80 ms` before configuration readback, `300 ms` after a
  configuration write, `1100 ms` after a factory reset, busy-wait polling up to
  `1000 ms`, and retries). None of this runs on the main thread.
- Polls the vendor event interface between commands (`poll()` with a zero
  timeout) and turns report `0x03` into `DeviceEvent`s; hardware CPI/polling
  button presses therefore update the UI without blocking it.
- Scans `sysfs` for hot-plug at the configured interval and supervises the
  connection; a panic inside one command is caught and reported instead of
  killing the process.
- Reports typed errors back to the UI; permission errors include a hint that
  points at the udev rule.

**Simulator**

`SimulatedTransport` implements the same `FeatureTransport` trait as the hidraw
transport, so the worker, controller, UI and tests run unchanged with
`--simulate`. It models the factory configuration, write/read/factory-reset
semantics, busy/error injection and event injection, with configurable latency.
The firmware self-test additionally runs the real flash state machine against a
simulated bootloader that answers the ISP protocol.

There is no async runtime: `async-channel` plus the GLib main loop is enough for
this command/response workload, and avoids pulling an executor into a GTK app.

## 4. Protocol layer

The protocol module is a faithful, pure-Rust port of the reverse-engineered
reference implementation:

- **Feature report commands:** 64-byte `0xA1` short reports (`0x02` read version,
  `0x12` stage configuration read, `0x13` factory reset, `0x3A` enter bootloader)
  and the 1041-byte `0xA0` long report (`0x11` write configuration). The long
  report is a 16-byte command header followed by the 1024-byte payload, plus a
  trailing zero byte.
- **Status handling:** `byte[1] == 0x01` means success, `0x03` means busy in
  working mode; transient ioctl errors are retried with the official delays.
- **Configuration payload:** all offsets are defined in `protocol::constants`
  and mapped by `decode_config_payload` / `patch_payload`. Reserved regions
  (`0x01..0x04`, `0x07`, `0x0F..0x22`, `0x73..0x3FF`) are never interpreted and
  are copied back unchanged.
- **Button slots:** eight 7-byte entries (`0x37..0x6E`), with unknown actions
  represented as `ButtonAction::Raw` so they round-trip safely.
- **Events:** input report `0x03`, event code `0x02` (CPI stage), `0x06`
  (polling-rate code), `0xB4` (diagnostic); unknown codes are surfaced rather
  than dropped.
- **Firmware version:** BCD-ish 16-bit value formatted exactly like the official
  tool (`0x0110` → `V1.10`).

Validation lives next to the model: `MouseConfig::validate` checks polling-rate
codes, CPI-stage consistency, LOD against the current sensor mode, angle range and
debounce/SPDT slot rules before anything is sent to the device.

### Linux report-ID framing (hardware-verified)

The official Windows tool requests the long configuration read-back with report
ID `0xA0`, and the reverse-engineering notes describe the response as `0xA0`.
On Linux, raw `hidraw` `GET_FEATURE` does not rewrite the report-ID byte, and the
firmware actually frames the long configuration response as report ID **`0xA1`**:
a `GET_FEATURE(0xA1)` with a large buffer returns the 16-byte header plus the
1024-byte payload. This was observed on real hardware (`0xA1` response where
`0xA0` was expected) and matches independent Linux implementations of this
mouse. The transport therefore:

- writes the configuration with a 1041-byte `SET_FEATURE` report ID `0xA0`
  (verified by independent implementations),
- reads it with `GET_FEATURE` report ID `0xA1` and a 1038-byte buffer, retrying
  the staged read up to 5 times and rejecting implausible payloads,
- accepts either `0xA0` or `0xA1` framing when parsing, so the simulator and
  future firmware revisions keep working,
- for the bootloader block read-back, accepts both framings and retries a
  failed `0xA0` read with report ID `0xA1`.

The reverse-engineering document is intentionally left untouched; this
correction is recorded here and covered by regression tests
(`read_config_requests_long_a1_report_and_decodes_payload`,
`read_config_retries_implausible_responses`,
`block_readback_accepts_a1_framing`). `opengear --probe-config` prints the raw
framing of each request for further diagnostics.

## 5. Persistence

OpenGear follows the XDG base directory specification:

- `config_dir()` = `$XDG_CONFIG_HOME/opengear` or `~/.config/opengear`.
- `profiles_path()` = `<config_dir>/profiles.json`.
- `settings_path()` = `<config_dir>/settings.json`.

### profiles.json

The mouse firmware stores exactly one configuration. OpenGear stores any number of
named profiles locally and applies the selected one to the device.

```json
{
  "version": 1,
  "active_id": "p-1721123456789-0",
  "profiles": [
    {
      "id": "p-1721123456789-0",
      "name": "Default",
      "notes": "",
      "created_unix": 1721123456,
      "updated_unix": 1721123456,
      "config": {
        "polling_hz": 8000,
        "slamclick_filter": true,
        "force_max_fps": false,
        "led_on_liftoff": true,
        "lod": 3,
        "angle_snapping": false,
        "smoothing": "ripple_off",
        "cpi_downshift": "default",
        "motion_sync": false,
        "active_cpi_stage": 1,
        "cpi_stage_count": 4,
        "cpi_stages": [
          { "cpi_x": 400 },
          { "cpi_x": 800 },
          { "cpi_x": 1600 },
          { "cpi_x": 3200 }
        ],
        "buttons": [
          { "action": { "type": "left_click" }, "debounce": { "ms": 8 } },
          { "action": { "type": "right_click" }, "debounce": { "ms": 8 } },
          { "action": { "type": "middle_click" }, "debounce": { "ms": 8 } },
          { "action": { "type": "forward" }, "debounce": { "ms": 8 } },
          { "action": { "type": "back" }, "debounce": { "ms": 8 } },
          { "action": { "type": "cpi_loop" }, "debounce": { "ms": 8 } },
          { "action": { "type": "scroll_up" }, "debounce": { "ms": 8 } },
          { "action": { "type": "scroll_down" }, "debounce": { "ms": 8 } }
        ],
        "glass_mode": false,
        "sensor_angle_deg": 0,
        "motion_jitter_filter": false,
        "mcf_unlock": false
      }
    }
  ]
}
```

- `config` is the serde representation of `protocol::MouseConfig` (snake_case
  enums; `cpi_y` is omitted when X and Y are equal; `buttons` always holds eight
  slots).
- Missing fields fall back to defaults (`#[serde(default)]`); unknown fields are
  ignored so a newer profile file does not break an older build.
- A profile that loads but no longer validates is kept (not deleted) and can be
  surfaced as an error in the UI.

### settings.json

```json
{
  "theme": "system",
  "language": "system",
  "apply_profile_immediately": true,
  "device_poll_interval_ms": 1500,
  "restore_last_page": true,
  "window_width": 1100,
  "window_height": 760
}
```

- `theme`: `system` | `light` | `dark`.
- `language`: `system` | `english` | `chinese`.
- Numeric values are clamped on load (e.g. poll interval `500..=10000` ms); load
  errors never panic.

### Durable writes

Both files are written the same way:

1. Create the config directory (`0700`) if missing.
2. Write the JSON to a temporary file in the same directory (`0600`), `fsync` it.
3. `rename` over the target path, then `fsync` the directory.
4. If the existing file is corrupt on load: rename it to
   `<name>.corrupt-<unix-timestamp>` and continue with defaults.

Profiles are the user's data: deleting a profile never deletes the last one, and
an uninstall leaves the config directory in place.

## 6. Firmware updater subsystem

The updater is a pipeline of separately testable pieces, compiled into the
application only with the `firmware-updater` feature:

```
check/download          extract                    verify                 flash
release.rs              pe.rs + zip               image.rs               bootloader.rs
──────────────          ─────────────────         ─────────────          ─────────────────────
GET downloads page  →   open Windows updater  →   size == 66,560 B   →   enter bootloader
parse newest ZIP        EXE from ZIP              block count 65         BLDR_START + erase
download archive        PE .rsrc FWFILE #140      checksum helpers       write 65 × 1 KiB
                        extract 66,560 bytes      SHA-256 fingerprint    read back and verify
                                                                         full checksum
                                                                         BLDR_COMPLETE
                                                                         verify version
                                                                         factory reset
```

- `release.rs` is the only module that performs network I/O (via the `curl`
  crate). Network tests are `#[ignore]`d; page parsing is tested against saved
  HTML fixtures.
- `bootloader.rs` is hardware-agnostic: `DeviceProvider` opens working/bootloader
  transports and waits for re-enumeration, `FlashTransport` performs feature
  transfers. Tests drive the state machine with a fake device, so the exact
  command sequence, block addresses, checksums, retry and cancel behaviour are
  verified without hardware.
- The UI layer owns the explicit confirmation dialog and only then calls into the
  flashing state machine; progress and phase changes are emitted through a
  callback. There is no automatic update check at startup.
- In a default build the bootloader code is not reachable: the UI never exposes
  the page and application wiring does not call the subsystem.

See [firmware-update.md](firmware-update.md) for the protocol-level flow and the
hard rules around firmware sources.

## 7. Error handling and logging

- Typed errors via `thiserror`: `ProtocolError` for malformed reports or invalid
  configuration, `TransportError`/`DeviceError` for I/O and permission problems,
  `FirmwareError` for the updater pipeline.
- Permission failures carry an actionable hint (install the udev rule, re-login)
  instead of a raw `EACCES`.
- User data never panics the app: corrupt JSON is quarantined, out-of-range values
  are clamped or rejected before any device write.
- Logging uses the `log` crate with `env_logger`; set `RUST_LOG=debug` for
  protocol-level tracing. Logs contain no mouse input data (none is read).

## 8. Test strategy

| Layer | What is tested | How it is isolated |
|---|---|---|
| `protocol` | Golden payload (factory configuration), encode/decode round-trips, CPI quantization boundaries, LOD tables, button actions, BCD formatting, event parsing | Pure functions; committed fixture in `tests/fixtures/` |
| `device` | Report-descriptor parsing for the two known 156 B / 69 B descriptors, vendor-interface selection, hidraw ioctl constants, retry/busy semantics, simulator round-trips, sysfs discovery | Synthetic descriptors/sysfs trees and the simulator; no `/dev` access |
| `profiles` / `settings` | Defaults, atomic save/load, corrupt-file recovery, unknown fields, profile CRUD, active-id handling, clamping | `tempfile` directories with explicit `*_from`/`*_to` paths |
| `firmware` | PE resource extraction (against a synthetic PE fixture and, when present, the local official updater exe), image validation, download-page parsing, complete flashing state machine, block-readback mismatch retry, final-checksum failure, cancellation | Fake transports/providers; no network, no hardware |
| UI | Pages are exercised through the simulator (`--simulate`) during development | No automated GTK UI tests in CI yet |

Hardware-in-the-loop testing is manual and opt-in: build, install the udev rule,
connect the mouse and exercise read/apply/factory-reset (and, only with the
updater feature and explicit consent, a firmware update).

## 9. Internationalization

- `settings::Language` = `System`, `English`, `Chinese` (serialized as
  `system` / `english` / `chinese`).
- `i18n.rs` holds the message catalog and resolves strings by message id;
  `System` inspects `LC_ALL`, `LC_MESSAGES` and `LANG` and falls back to English.
- There is no gettext/ICU dependency: the catalogs are compiled into the binary,
  which keeps the flatpak-less build simple. English and Simplified Chinese are
  the supported languages; adding a language means adding one catalog table.
- User-facing error/hint strings are part of the same catalog so device
  permission hints can be localized.

## 10. Packaging and identity

The application identity is consistent across all packaging assets:

| Asset | Value |
|---|---|
| GTK application id | `io.github.opengear.OpenGear` |
| Desktop file | `data/io.github.opengear.OpenGear.desktop` (`Exec=opengear`) |
| Icon name/file | `io.github.opengear.OpenGear` / `assets/io.github.opengear.OpenGear.svg` |
| AppStream component id | `io.github.opengear.OpenGear` |
| Binary | `opengear` |

`scripts/install.sh` and `scripts/uninstall.sh` install/remove the binary, icon,
desktop entry, AppStream metadata and udev rule under `PREFIX` (default
`/usr/local`), and refresh the icon/desktop caches when the tools are available.
See [safety.md](safety.md) for the udev rule and least-privilege rationale.
