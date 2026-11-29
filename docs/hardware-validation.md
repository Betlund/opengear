# Hardware validation checklist (manual, operator-run)

This document is for the **human operator** validating OpenGear against the real
Endgame Gear OP1 8k v2. Everything that can be tested without hardware is
already covered by `./scripts/preflight.sh` and the simulated self-tests; this
file covers the remaining manual steps.

> Nothing here is automated, and none of these steps have been executed by the
> developer yet. Firmware flashing additionally requires an explicit approval
> after the code review described in [review-firmware.md](review-firmware.md).

## 0. Preconditions

1. Mouse: Endgame Gear OP1 8k v2 (USB `3367:1978`), wired, directly connected.
2. Build the updater-enabled release binary (recommended for the full test):
   `cargo build --release --features firmware-updater`
3. Install the udev rule once:
   `./scripts/install.sh` (or install `data/60-opengear.rules` manually and run
   `udevadm control --reload-rules && udevadm trigger`).
4. Log out and back in, or unplug/replug the mouse, so the ACL applies.

## 1. Read-only check

```
./target/release/opengear --diagnose
```

Expected:

- both interfaces are listed: `hidrawN` with descriptor 69 B (`vendor config: no`)
  and `hidrawM` with descriptor 156 B (`vendor config: yes`);
- `Using configuration interface: /dev/hidrawM`;
- `Firmware: V…`;
- `Polling rate`, `LOD`, buttons and `Reserved bytes preserved…` lines print
  without errors.

If the configuration cannot be read (only the firmware version is printed), dump
the raw feature-report framing — this is read-only:

```
./target/release/opengear --probe-config
```

Capture the output for the report: `./target/release/opengear --diagnose > diagnose.txt`.

If it prints a permission hint, the udev ACL is not active yet (see step 0).

## 2. Configuration read/write

1. Start the GUI: `./target/release/opengear`.
2. The overview should show `Connected · V…` and “Mouse matches this profile”.
3. Open **Performance**, change one harmless setting — e.g. polling rate from
   8000 Hz to 4000 Hz.
4. Header shows “Apply to Mouse” enabled (there are unapplied changes). Click it.
5. Expect: short busy state, toast “Configuration written to the mouse”, and the
   Apply button disables again.
6. Open the official Configuration Tool on Windows (or unplug/replug and reopen
   OpenGear) and confirm the same value is persisted on the device. Re-plug and
   run `--diagnose` again — it should report the new polling rate.
7. Restore the original value the same way.

Safety notes:

- Only the vendor configuration interface is opened; the desktop keeps receiving
  pointer input normally while OpenGear runs.
- Reserved/unknown payload bytes are preserved by read-modify-write; verify with
  `--diagnose` that the firmware version and configuration remain readable.

## 3. Profiles and quick switching

1. Open **Profiles**, create two profiles (“Gaming”, “Desktop”) with distinct
   polling/CPI settings (duplicate the current one and edit it).
2. Use the header profile menu to switch between them; verify the mouse follows
   each switch (apply is immediate by default).
3. Change one value in the selected profile and switch away/back; the profile
   retains the edit (saved atomically under `~/.config/opengear/profiles.json`).
4. Check the device after a switch with `--diagnose` or the official tool.

## 4. System theme following

1. With the settings theme set to “Follow system”, change KDE’s colour scheme
   between light and dark. The window should switch automatically (no restart).
2. The settings page override (System / Light / Dark) must win over the system
   preference and persist across restarts.

## 5. Firmware update (gated)

Do **not** start this step until the code review is complete and the maintainer
has explicitly written **“代码无问题可以进行鼠标固件更新测试”**. The full procedure,
risk assessment and recovery path are in [review-firmware.md](review-firmware.md)
§5. Summary:

1. On the **Firmware** page press **Check for updates** (current build shows
   “up to date” for V1.10 and offers **Reinstall current firmware**).
2. Tick the risk acknowledgement and press start.
3. Observe the modal progress dialog: entering bootloader → erase → 65 blocks
   written + read back → whole-image checksum → commit → re-enumeration →
   version verification → factory reset. The main window must stay insensitive
   the whole time.
4. On success the dialog shows the new firmware version; after pressing Close the
   main window is re-enabled and the mouse must work normally.
5. Re-run `--diagnose` and verify the firmware version and configuration are
   readable afterwards.

If anything fails, keep the mouse connected and follow the recovery text shown
in the dialog (replug / retry / official Windows updater). Do not leave the mouse
in bootloader mode.

## 6. What to report back

Please collect:

- `diagnose.txt` before and after the configuration test;
- the OpenGear terminal output (`./target/release/opengear` prints warnings/errors
  to stderr);
- for the firmware test: a screenshot/photo of the progress and result dialog,
  the reported `version_before`/`version_after` and whether the mouse kept
  working afterwards;
- exit codes / any core dump (`coredumpctl list | grep opengear`).

That is enough to close the remaining verification items and mark the project
complete.
