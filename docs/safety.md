# OpenGear safety model

This document describes what OpenGear does, what it deliberately never does, and
the risks that remain. The defaults are intentionally conservative: the app is a
userspace HID configuration tool, not a driver that sits between the kernel and
the mouse.

## 1. Scope and threat model

### Assets protected

| Asset | Why it matters |
|---|---|
| The mouse hardware and its firmware | A bad firmware write can leave the device unusable (bricked) until it is re-flashed. |
| Normal pointer input | The mouse must keep working while OpenGear is open, and input must not be observable by the app. |
| User configuration data | Profiles represent non-trivial tuning work and should survive crashes and corrupted files. |
| System integrity | OpenGear is installed by a user with `sudo`; it must not become a privilege-escalation or persistence vector. |

### Trust boundaries

| Boundary | Considered untrusted |
|---|---|
| The USB device | A mouse can be faulty or malicious and return malformed or unexpected HID reports. All reports are parsed with bounds checks; unknown values are preserved or rejected, never trusted as memory-safe input. |
| The network | Only the vendor's HTTPS download page and archive are contacted, and only on explicit user request in a `firmware-updater` build. TLS is provided by libcurl. Downloaded data is treated as untrusted bytes. |
| Local config files | `profiles.json` / `settings.json` are plain user-owned files that may be edited or corrupted. They are validated, unknown fields are tolerated, and a corrupt file is set aside instead of crashing the app. |
| Root-owned system files | Installed only by the explicit installer script with `sudo`; the app itself never escalates privileges. |

### Out of scope

- Physical access attacks against the mouse.
- Other Endgame Gear models or other firmware protocols.
- Kernel, USB stack or firmware-level vulnerabilities. OpenGear uses the standard
  Linux `hidraw` API and does not implement its own USB stack.

## 2. What OpenGear never does

| Never | Reason |
|---|---|
| Load a kernel module or install a udev helper daemon | Everything is a normal userspace process; uninstalling the app fully removes it. |
| Open or grab the standard mouse/input interface (`/dev/input/event*`, boot-mouse hidraw node) | Input is handled by the kernel. OpenGear must not be able to see, block or inject pointer events. |
| Install global hotkeys or listen to keyboard input | No compositor hooks, no `evdev`, no `uinput`; the only async data read is the vendor event report `0x03`. |
| Write to the mouse automatically | Every device write follows a user action; applying a profile, saving a sensor setting or a factory reset is always explicit. |
| Touch reserved or unknown configuration bytes | Profiles are applied as read-modify-write: the current 1024-byte payload is read, modelled fields are patched, everything else is written back unchanged. |
| Update itself in the background | Software updates are checked only after an explicit click in Settings; nothing is downloaded or installed automatically and there is no telemetry. |
| Access the bootloader in a default build | Bootloader support is compiled in only with the `firmware-updater` Cargo feature; a default binary contains no code path that can send the enter-bootloader command. |
| Flash firmware without explicit confirmation | The updater is opt-in, requires a user-initiated check/download, shows the risk, and requires a second explicit confirmation before the erase command. |
| Send telemetry or update data anywhere | No analytics, no crash reporting, no background network access. |
| Ship or accept third-party firmware images | Only the official vendor updater archive is used, and its embedded image is extracted byte-for-byte and never modified. |
| Run as root or require root at runtime | Only the installer needs `sudo`; the app runs as the logged-in user with an ACL on the hidraw node. |

## 3. Guardrails in the implementation

**Protocol and device**

- Exact device matching: vendor ID `0x3367`, product ID `0x1978` (working mode),
  and the vendor HID collection `Usage Page 0xFF01` / `Usage 0x02`. Other
  collections on the same device are ignored.
- Every HID feature report is length-checked before decoding; short reads,
  unexpected report IDs and malformed payloads produce errors instead of panics.
- Range validation mirrors the firmware, e.g. CPI 10–30000 with the official
  quantization rules, LOD `0..10` (or `1..2` in glass mode), angle snapping,
  multisampling settings, debounce 0–25 ms, SPDT modes only on left/right.
- Unknown button actions read from the device are preserved verbatim
  (`ButtonAction::Raw`) so writing an unrelated setting cannot destroy a custom
  binding.
- Bounded retries and timeouts reproduce the official tools (transient ioctl
  errors retried at most 3 times; busy status polled for at most 1 s). There are
  no infinite loops.
- Permission failures surface an actionable error that points at the udev rule
  instead of silently degrading.

**Persistence**

- Config is written atomically (temporary file in the same directory, `fsync`,
  `rename`) and never partially overwritten.
- Files are `0600` inside a `0700` directory; nothing outside the XDG config
  directory is ever written.
- A corrupt JSON file is renamed to `*.corrupt-<timestamp>` and replaced with
  defaults; user data is not silently deleted.
- Unknown JSON fields are tolerated so newer configs do not crash older builds.

**Firmware**

- Bootloader support is behind the `firmware-updater` feature flag.
- The official updater archive is the only image source; the embedded PE resource
  `FWFILE` `#140` must be exactly 66,560 bytes before it is accepted.
- Per-block readback and a full-image checksum are verified before the commit
  command; a mismatch aborts the update.
- The user receives a plain-language warning before flashing. See
  [firmware-update.md](firmware-update.md) for the complete flow.

## 4. Permissions and least privilege

The app needs read/write access to the **vendor configuration** hidraw node. The
recommended approach is a single udev rule:

```udev
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3367", ATTRS{idProduct}=="1978", TAG+="uaccess", MODE="0660"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3367", ATTRS{idProduct}=="1977", TAG+="uaccess", MODE="0660"
```

- `TAG+="uaccess"` delegates the decision to systemd-logind: the ACL is granted
  to the user of the active local session and removed on logout or session
  switch. On systems without systemd-logind, use a static `OWNER="your-user"`
  assignment instead (the node then belongs to that user permanently, which is
  slightly broader but still device-specific).
- `MODE="0660"` keeps the node root-owned and not world-accessible.
- The rules match only hidraw nodes belonging to these two USB product IDs. They
  cannot change how the device behaves, cannot modify the boot-mouse interface,
  and cannot grant access to any other device. Node permissions are not a
  security boundary against a malicious user on the same computer — they exist so
  the *right* user gets access without running the app as root.

Do **not**:

- `chmod 0666` the hidraw node — that lets every user on the machine control the
  mouse configuration;
- add users to the `input` group — that grants access to every input device;
- run the full GUI as root — a GTK app as root is a large attack surface for no
  benefit.

Reasons to avoid running as root are not hypothetical: the app links a large GUI
stack and (in updater builds) parses network data. Running it unprivileged keeps
the blast radius of any bug limited to what the session user can already do.

## 5. Firmware flashing risk

Firmware updating is the only operation that can permanently damage the device.
The flash sequence erases and rewrites the firmware region through the vendor
bootloader, so an interruption during erase/write leaves the mouse without a
working application until it is re-flashed.

**Risks**

| Risk | Consequence | Mitigation |
|---|---|---|
| Power loss / cable pulled during erase or write | Device stuck in bootloader mode; may be recoverable by re-flashing | Keep the mouse on a stable USB port, do not unplug during the update. OpenGear reports progress and refuses to start silently. |
| Wrong or corrupted image | Device may not boot, or configuration layout may be wrong | Only the official updater archive is accepted; image size and checksums are verified before flashing. |
| Checksum mismatch after writing | Abort before commit | Per-block readback and full-image checksum are compared before `BLDR_COMPLETE`. |
| Incomplete version verification | You may not notice a partially applied update | The app re-reads the firmware version after re-enumeration and compares it with the expected version. |
| Malicious download source | Arbitrary bytes written to the device | Official HTTPS vendor page only; no user-supplied or third-party image files. |

**Residual risk**

The checksums used by the bootloader are simple byte sums, not cryptographic
signatures, and the firmware payload is opaque to the host. OpenGear cannot
independently verify the vendor's digital signature; it relies on the authenticity
of the official HTTPS download and on the bootloader's own validation inside the
MCU. A build with the `firmware-updater` feature therefore still carries a
non-zero bricking risk, which is why it is not enabled by default.

## 6. Recovery guidance

If an update fails or is interrupted:

1. **Do not unplug and replug repeatedly.** Leave the mouse connected to the same
   port.
2. Check whether it still enumerates: `lsusb -d 3367:1977` means the bootloader
   is running and the device is waiting for a firmware image. `3367:1978` means
   the application firmware is running.
3. Re-run the firmware updater (OpenGear with the `firmware-updater` feature, or
   the official Windows updater). The vendor updater is the supported recovery
   path and can usually revive a device that is still in bootloader mode.
4. If neither PID appears, try another USB port/cable and check `dmesg` for USB
   errors.
5. If the device does not recover, contact Endgame Gear support. OpenGear cannot
   guarantee recovery of a device that was damaged mid-flash.

Never interrupt a flash because a progress bar appears stuck: the several-second
erase phase and the 65-block write/verify pass are expected to take tens of
seconds.

## 7. Reporting a security issue

Please report security issues privately to the project maintainers (for example
through a private security advisory on the project repository) instead of opening
a public issue. Include the version, distribution, GTK/libadwaita versions and a
minimal reproduction. Do not include personal data from your profiles unless it is
necessary.
