# OpenGear

<img src="assets/io.github.opengear.OpenGear.svg" width="80" align="right" alt="OpenGear application icon">

OpenGear is an open-source Linux configuration app for the **Endgame Gear OP1 8k v2**
wired gaming mouse. It is written in Rust with GTK 4 / libadwaita and talks to the
mouse's vendor HID interface directly through `hidraw` — no kernel module, no
input-device grab and no background daemon.

[简体中文](README.zh-CN.md) · [Safety model](docs/safety.md) ·
[Architecture](docs/architecture.md) · [Firmware updates](docs/firmware-update.md) ·
[Software updates](docs/updates.md) ·
[Testing](docs/testing.md) · [Hardware validation](docs/hardware-validation.md) ·
[Firmware code review](docs/review-firmware.md)

> **Project status (0.1.4):** feature-complete and verified against a
> hardware-free simulator (198 protocol/device/profile/updater/worker/i18n/update unit tests plus
> scripted end-to-end UI self-tests). Real-hardware validation is intentionally
> manual: configuration writes and especially the **firmware update** require
> the maintainer to install the udev rule, review the firmware code and
> explicitly approve a device test — see
> [docs/firmware-update.md](docs/firmware-update.md).

## Features

**Profiles**

- The mouse firmware stores a single active configuration (a 1024-byte payload);
  OpenGear keeps any number of named profiles on disk and applies one to the mouse
  with one click.
- Quick switching, duplication, renaming and reordering of profiles.
- Applying a profile is a **read-modify-write** operation: OpenGear reads the
  current device payload first and only patches the fields it models, so reserved
  and unknown bytes survive untouched.
- Profiles and settings are written atomically to the XDG config directory.

**Sensor and polling**

- Polling rate: 125, 250, 500, 1000, 2000, 4000 and 8000 Hz in software. (The
  mouse's hardware polling button only cycles 1 / 2 / 4 / 8 kHz.)
- Four CPI stages, 10–30000 CPI, symmetric or split X/Y; step of 10 CPI up to
  10000 CPI and 50 CPI above that, exactly like the official tool.
- Lift-off distance (LOD) 0.7–1.7 mm in 0.1 mm steps; glass mode selects 1.0 mm or
  2.0 mm.
- Angle snapping, motion sync, sensor angle tuning (±127°), motion jitter filter,
  slamclick filter, "force max sensor fps", smoothing / ripple control and CPI
  downshift tuning.
- LED-on-lift-off behaviour.

**Buttons**

- Eight remappable slots: left, right, middle, forward, back, bottom CPI, wheel up
  and wheel down.
- Assign mouse clicks, scroll, media keys, browser / file-manager launch,
  arbitrary HID keyboard keys (with Ctrl/Shift/Alt/Win modifiers), CPI loop,
  fixed CPI, or disable a button.
- Multiclick filter (debounce) 0–25 ms per button; GX Speed / GX Safe optical
  switch modes for the left and right buttons.
- Left-handed mode by swapping the left/right bindings.

**Application**

- Follows the system light/dark preference (libadwaita), with a manual
  light/dark/system override in settings.
- Live detection of hardware changes: pressing the mouse's CPI or polling-rate
  button is reflected in the UI through the vendor event report.
- Optional in-app software updates from the official GitHub Releases feed
  (Settings → Software update): the check runs only on explicit request, the
  download is verified with SHA-256, writable installations are replaced
  atomically, and root-owned installations get a verified manual install
  command instead. See [docs/updates.md](docs/updates.md).
- English and Simplified Chinese UI, following the system locale, with a
  language override in settings. Changing the language rebuilds the window
  immediately.
- A hardware-free simulation mode (`--simulate`) that runs the full UI and the
  device worker against an in-process model of the mouse and performs no USB
  I/O. Scripted self-tests (`--self-test`, plus `--firmware-self-test`,
  `--firmware-failure-test` and `--stress-test` in an updater build) exercise
  profiles, applying configurations, factory reset, persistence, the complete
  simulated firmware update flow, its failure/recovery path and repeated UI
  rebuilds.

**Firmware updater (opt-in)**

- Ships **disabled** in the default build. Rebuild with the `firmware-updater`
  feature to include the updater page: `cargo build --release --features firmware-updater`.
- Only after explicit user confirmation it downloads the official Windows
  updater ZIP from the vendor's download page, extracts the embedded firmware
  image, verifies it and flashes it through the bootloader with per-block
  readback and a full-image checksum.
- No automatic updates, no background checks, no third-party firmware images.
  See [docs/firmware-update.md](docs/firmware-update.md).

**Software updates (GitHub)**

- **Settings → Software update** checks `https://github.com/Betlund/opengear/releases`
  on explicit request only; there are no background checks and no telemetry.
- The release binary and `SHA256SUMS` are downloaded over HTTPS, the checksum and
  the Linux x86-64 ELF header are verified before anything is installed.
- A writable installation (for example `target/release` or `~/.local/bin`) is
  replaced atomically and can be restarted from the UI. A root-owned
  installation such as `/usr/local/bin` gets the verified binary plus the exact
  install command; OpenGear never escalates privileges itself.
- Releases are produced by `.github/workflows/release.yml` when a `v*` tag is
  pushed. Details: [docs/updates.md](docs/updates.md).

## Screenshots

Captured from the simulator in both colour schemes (GTK 4.24, libadwaita 1.10,
Adwaita theme; the system theme is followed automatically at runtime).

| Overview (light) | Overview (dark) |
|---|---|
| ![Overview, light theme](docs/screenshots/overview-light.png) | ![Overview, dark theme](docs/screenshots/overview-dark.png) |

| Performance | Buttons |
|---|---|
| ![Performance page](docs/screenshots/performance-light.png) | ![Buttons page](docs/screenshots/buttons-light.png) |

| Profiles | Settings |
|---|---|
| ![Profiles page](docs/screenshots/profiles-light.png) | ![Settings page](docs/screenshots/settings-light.png) |

| Firmware update page | Firmware update dialog (simulated) |
|---|---|
| ![Firmware page](docs/screenshots/firmware-light.png) | ![Firmware update dialog](docs/screenshots/firmware-dialog.png) |

| Update check against the live official download page |
|---|
| ![Firmware page after a live update check](docs/screenshots/firmware-check.png) |

| Firmware confirmation gate | Update in progress (simulated) |
|---|---|
| ![Firmware update confirmation dialog](docs/screenshots/firmware-confirm.png) | ![Firmware update progress dialog](docs/screenshots/firmware-progress.png) |

| Profile quick switch |
|---|
| ![Quick profile switcher](docs/screenshots/profile-menu.png) |

How the screenshots are produced (no screen capture and no real hardware):
`cargo run --features firmware-updater -- --simulate --screenshot docs/screenshots`
renders each page light and dark through GTK's own snapshot API and
`--simulate --firmware-self-test --screenshot <dir>` captures the modal update
dialog during the simulated update.

## Supported hardware

| | |
|---|---|
| Device | Endgame Gear OP1 8k v2, wired |
| USB ID (working mode) | `3367:1978` |
| USB ID (bootloader / ISP) | `3367:1977` — only reachable with the opt-in firmware updater |
| Configuration channel | vendor HID collection, Usage Page `0xFF01`, Usage `0x02` |
| Feature reports | `0xA1` (64 bytes, commands) and `0xA0` (1041 bytes, payload) |
| Asynchronous events | input report `0x03` (8 bytes) on the same interface |
| Firmware version tested | V1.10 (`bcdDevice = 0x0110`), as shipped with Configuration Tool v1.07 |

The protocol was reconstructed from the official Windows tooling; other Endgame
Gear models (and possibly other firmware generations) use different protocols and
are **not** supported. See [Credits](#credits).

## How it works

The OP1 8k v2 exposes two USB HID interfaces. One is a standard boot-mouse
interface that the kernel drives for normal pointer input; the other is a
composite interface containing the vendor configuration collection. OpenGear
opens **only the vendor configuration interface** and exchanges HID feature
reports with it:

- 64-byte short reports (`0xA1`) for commands and status.
- 1041-byte long reports (`0xA0`) carrying the 1024-byte configuration payload.
- An 8-byte input report (`0x03`) used by the firmware to announce hardware CPI
  and polling-rate changes.

The protocol layer is pure and side-effect free; the device layer performs the
`HIDIOCSFEATURE` / `HIDIOCGFEATURE` ioctls on `/dev/hidraw*` and reproduces the
retry/busy-wait timings of the official tool. OpenGear never opens, grabs or
consumes the boot-mouse interface, so the mouse keeps working normally while the
app is open.

Application identity: app id `io.github.opengear.OpenGear`, executable
`opengear`, configuration under `~/.config/opengear`.

## Building

### Requirements

- A recent stable Rust toolchain. The pinned `gtk4` 0.11 bindings require
  **Rust 1.92 or newer** (`Cargo.toml` declares `rust-version = "1.80"` as the
  crate's own floor; `cargo build` reports a clear error if the toolchain is too
  old). Install with [rustup](https://rustup.rs).
- **GTK 4.12+** and **libadwaita 1.5+** development files. `Cargo.toml` enables
  the gtk4 `v4_12` and libadwaita `v1_4` crate features, so these are hard
  minimums.
- `pkg-config` and a C toolchain (`gcc` or `clang` plus libc headers).
- **libcurl** development files, and OpenSSL development files because the
  `curl` crate enables TLS by default. (No libusb, hidapi, libudev or libinput
  development packages are needed: the device layer talks to `hidraw` through
  plain libc ioctls.)
- Optional runtime helpers: `udevadm`, `gtk-update-icon-cache` and
  `update-desktop-database` for the system-wide install.

Distro examples (packages providing the above):

```bash
# Debian / Ubuntu
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev \
                 libcurl4-openssl-dev libssl-dev

# Fedora
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config gtk4-devel \
                 libadwaita-devel libcurl-devel openssl-devel

# Arch Linux
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita curl openssl
```

Distributions shipping GTK 4.12 / libadwaita 1.5 or newer work, for example
Ubuntu 24.04+, Fedora 40+, Debian 13+ and current Arch.

### Build commands

```bash
# Default build: firmware updater is compiled out (safe default).
cargo build --release

# Opt-in build: enables the in-app firmware updater page (still requires an
# explicit confirmation before anything is flashed).
cargo build --release --features firmware-updater
```

Run from the source tree:

```bash
cargo run --release
cargo run --release --features firmware-updater   # updater page enabled
```

The compiled binary is `target/release/opengear`.

### Simulation mode

Hardware-free simulation mode (`--simulate`) runs the full UI and device worker
against an in-process model of the mouse:

```bash
cargo run --release -- --simulate
```

It replaces the hidraw transport with an in-process simulated OP1 8k v2
(firmware V1.10, factory configuration). It lets you explore and test the UI
without the mouse and performs no USB I/O at all.

### Read-only hardware diagnostics

Every build can inspect the mouse without writing anything:

```bash
./target/release/opengear --diagnose
```

It prints the detected hidraw interfaces, firmware version and current
configuration; if the device node cannot be opened it prints the udev/permission
hint. This is the recommended first check after installing the udev rule.

## Installing system-wide

The installer copies the binary, icon, desktop entry, AppStream metadata and the
udev rule into place. It escalates to root with `sudo` itself and never touches
your personal profiles.

```bash
cargo build --release              # or build with --features firmware-updater
./scripts/install.sh --dry-run     # inspect what would happen
./scripts/install.sh
```

Useful options and overrides:

```bash
./scripts/install.sh --help
sudo ./scripts/install.sh --prefix /opt/opengear
./scripts/install.sh --binary /path/to/opengear
```

Installed files (with the default prefix):

| File | Purpose |
|---|---|
| `/usr/local/bin/opengear` | application binary |
| `/usr/local/share/icons/hicolor/scalable/apps/io.github.opengear.OpenGear.svg` | icon |
| `/usr/local/share/applications/io.github.opengear.OpenGear.desktop` | desktop entry |
| `/usr/local/share/metainfo/io.github.opengear.OpenGear.metainfo.xml` | AppStream metadata |
| `/etc/udev/rules.d/60-opengear.rules` | hidraw permissions for the mouse |

Uninstall with `sudo ./scripts/uninstall.sh`; your `~/.config/opengear` data is
kept on purpose.

## Permissions and udev

Reading and writing the vendor HID interface requires access to the mouse's
`/dev/hidraw*` node. On a default system that node is owned by root, so OpenGear
cannot talk to the mouse as an ordinary user.

The recommended fix is the single udev rule in
[`data/60-opengear.rules`](data/60-opengear.rules). It applies
`TAG+="uaccess"` and `MODE="0660"` to the hidraw nodes of the two product IDs
above, which lets systemd-logind grant the **currently active local session**
access and revoke it on logout:

```udev
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3367", ATTRS{idProduct}=="1978", TAG+="uaccess", MODE="0660"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3367", ATTRS{idProduct}=="1977", TAG+="uaccess", MODE="0660"
```

`scripts/install.sh` installs the rule and reloads udev. Afterwards log out and
back in (or unplug and replug the mouse) once.

`TAG+="uaccess"` is implemented by systemd-logind. On a system without it,
replace the tag with a static ownership assignment for your user (for example
`OWNER="your-user"` instead of `TAG+="uaccess"`); the exact node permissions are
then managed by udev instead of the login session.

Please do **not** "fix" permissions with `chmod 0666`, by adding your user to the
`input` group, or by running the whole app as root: those grant far more access
than OpenGear needs. See [docs/safety.md](docs/safety.md).

## Configuration and profiles

| Path | Contents |
|---|---|
| `$XDG_CONFIG_HOME/opengear/profiles.json` (`~/.config/opengear/profiles.json`) | named profiles plus the active profile id |
| `$XDG_CONFIG_HOME/opengear/settings.json` (`~/.config/opengear/settings.json`) | theme, language, window and behaviour settings |

- Files are written atomically (temporary file in the same directory, `fsync`,
  `rename`) with `0600` permissions in a `0700` directory.
- A corrupted file is moved aside as `*.corrupt-<unix-timestamp>` instead of
  aborting the app, so a single bad write never loses everything.
- Profiles live on your computer; the mouse itself stores one active
  configuration. Applying a profile writes that configuration to the mouse.
- Deleting a profile never deletes the last remaining one.

## Safety model

OpenGear is deliberately conservative. In short:

- **No kernel module, no daemon, no input grab.** The standard mouse interface is
  never opened; your pointer keeps working normally.
- **Only the vendor configuration interface is written**, using the same HID
  feature reports as the official Windows tool. Reads happen before writes so
  reserved bytes and unknown future fields are preserved.
- **No automatic writes.** Nothing is sent to the mouse unless you explicitly
  apply a change; a factory reset requires its own confirmation.
- **No global hotkeys and no input monitoring.** The only asynchronous data
  OpenGear reads is the vendor event report the firmware itself emits for
  hardware CPI / polling-rate switches.
- **No telemetry.** Network access happens only when you explicitly use the
  firmware update check in a `firmware-updater` build.
- **Default builds physically cannot enter the firmware bootloader**: bootloader
  support is compiled in only with the `firmware-updater` feature and only runs
  after an explicit confirmation.

The full threat model, firmware-flashing risks and recovery guidance are in
[docs/safety.md](docs/safety.md).

## Firmware updater (optional feature)

Firmware updating is the only genuinely risky operation OpenGear can perform, so
it is opt-in at build time and double-gated at runtime:

1. Rebuild with `cargo build --release --features firmware-updater`.
2. In the updater page, explicitly request a check/download and then explicitly
   confirm the flash after the risk warning.

The updater downloads the **official** Windows firmware updater ZIP from
[Endgame Gear's OP1 8k v2 download page](https://endgamegear.com/pages/op1-8k-v2-downloads),
extracts the firmware image embedded in it (PE resource `FWFILE` `#140`,
66,560 bytes), verifies size and checksums, then enters the bootloader, erases,
writes 65 blocks of 1 KiB with per-block readback, checks the full-image checksum,
commits, verifies the new firmware version and restores factory defaults.

The official updater package is the authoritative firmware source. OpenGear never
modifies the image, never accepts third-party images and never flashes anything
without an explicit confirmation. Details:
[docs/firmware-update.md](docs/firmware-update.md).

## Testing

```bash
cargo test                              # default feature set
cargo test --features firmware-updater  # includes the updater test suite
```

The test suite is fully offline and hardware-free. A convenience wrapper runs
all checks (formatting, clippy, tests, docs, packaging validation, release build
and the simulator self-tests) in one go:

```bash
./scripts/preflight.sh
```

Details and measured startup/CPU numbers are in [docs/testing.md](docs/testing.md).

- Protocol golden tests against a captured factory payload
  (`tests/fixtures/default_payload.hex`), CPI quantization, LOD and button action
  encoders/decoders.
- Report-descriptor parsing for the two known descriptors, and the hidraw ioctl
  constants used by the transport.
- Device discovery against a synthetic sysfs tree, and transport round-trips
  through the in-process simulator.
- Profile and settings round-trips in temporary directories, including corrupted
  and unknown-field JSON.
- Firmware extraction and the complete flashing state machine against a simulated
  bootloader; no test opens `/dev/hidraw*`, opens an input device or touches the
  network.

Live hardware testing is a manual, opt-in step: run the app with the mouse
connected and the udev rule in place.

## Troubleshooting

| Symptom | Likely cause / fix |
|---|---|
| "No supported device found" | Check `lsusb -d 3367:1978`. Use a direct USB port/cable; hubs are usually fine but some are not. The bootloader PID `3367:1977` is only relevant during a firmware update. |
| "Permission denied" when opening the hidraw node | The udev rule is not installed or not applied yet. Install `data/60-opengear.rules`, run `sudo udevadm control --reload-rules && sudo udevadm trigger`, then log out/in or replug the mouse. `ls -l /dev/hidraw*` should show a `+` for the ACL. |
| Icon or menu entry missing after install | Run `sudo gtk-update-icon-cache -f -t /usr/local/share/icons/hicolor` and `sudo update-desktop-database /usr/local/share/applications`, or log out/in. |
| Firmware updater page is missing | Expected in a default build. Rebuild with `--features firmware-updater`. |
| App refuses to start / GTK version error | Check that GTK 4.12+ and libadwaita 1.5+ are installed. |
| Profiles vanished after a crash | Look for `profiles.json.corrupt-<timestamp>` in `~/.config/opengear/`; the app starts with defaults instead of panicking. |

## Project layout

```
assets/            app icon and overview illustration (SVG)
data/              desktop entry, AppStream metainfo, udev rule
docs/              safety, architecture and firmware documentation
scripts/           install.sh and uninstall.sh
src/
  main.rs          entry point / CLI
  lib.rs           crate root and module map
  app.rs           application wiring and device worker
  protocol/        pure HID protocol codecs and data model
  device/          hidraw discovery, transport, controller and simulator
  profiles.rs      multi-profile store (profiles.json)
  settings.rs      app settings (settings.json)
  firmware/        firmware image handling and updater state machine
  ui/              GTK4 / libadwaita pages and widgets
  i18n.rs          message catalog / language selection
tests/             offline test suite and golden fixtures
```

See [docs/architecture.md](docs/architecture.md) for the data flow, threading
model, persistence formats and test strategy.

## License

OpenGear is released under the **MIT License** (`license = "MIT"` in
`Cargo.toml`).

## Credits

- The HID configuration and bootloader protocols were reconstructed by static
  reverse engineering of the official *Endgame Gear OP1 8k v2 Configuration Tool
  v1.07* and *Firmware Updater 1.10* Windows executables. The detailed protocol
  notes live in the project's reverse-engineering workspace
  ([HID protocol](../EndGameGear鼠标驱动逆向/docs/02-op1-8k-v2-hid-protocol.md),
  [firmware updater](../EndGameGear鼠标驱动逆向/docs/03-firmware-updater-protocol.md)).
- The Rust implementation, packaging assets and documentation are original work
  by the OpenGear contributors.
- Endgame Gear, OP1 and related names are trademarks of their respective owners.
  OpenGear is an independent community project and is **not affiliated with,
  sponsored by or endorsed by Endgame Gear**.
