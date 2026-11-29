# Changelog

## 0.1.6 — 2026-11-29

- Stability: GApplication activation can be delivered to an already-running
  instance; it now only presents the existing window instead of rebuilding the
  application state and widgets (the latter could abort inside GTK widget
  construction).
- Software update restart uses a delayed relaunch (`sleep 1; exec …`) instead of
  the GApplication REPLACE flag, which forwarded activation rather than replacing
  the process on several desktop/DBus setups. The ineffective `--replace` option
  was removed.
- Unknown vendor hardware events are logged only (no toast, no UI refresh).

## 0.1.5 — 2026-11-29

- Add `--install-app-update` development helper: downloads the newest published
  GitHub release, verifies its SHA-256 and atomically re-installs it into the
  running executable. This exercises the same code path as the GUI updater
  end-to-end (`v0.1.4` release assets were verified this way).
- Documentation: update repository/release links for `Betlund/opengear`.

## 0.1.4 — 2026-11-29

- Add **Settings → Software update**: user-initiated check of
  `Betlund/opengear` GitHub Releases, SHA-256 + ELF validation of the downloaded
  binary, atomic in-place replacement for writable installs, and a verified
  manual install command for root-owned installs. No background checks, no
  telemetry, no privilege escalation.
- Add `.github/workflows/release.yml`: pushing a `v*` tag builds the
  `firmware-updater` binary, writes `SHA256SUMS` and publishes a GitHub Release.
- Add `--check-app-update` console helper and `scripts/package-release.sh`.

## 0.1.3 — 2026-11-29

- Fix the polling-rate dropdown becoming unresponsive on real hardware: unknown
  vendor hardware events no longer trigger a full UI refresh, and the combo model
  is built once after the page is visible instead of being rebuilt on every
  state change (which closed the open popover).
- Scripted UI interaction test: selects 4000 Hz in the Performance page, verifies
  the draft, the Apply button and the device follow. Part of `preflight.sh`.
- Bootloader read-back keeps the defensive 0xA1 fallback from 0.1.1.

## 0.1.2 — 2026-11-29

- Undocumented vendor hardware events (e.g. code `0x50`) are now logged instead
  of shown as an alarming "unknown hardware event" toast. Known CPI/polling
  switch events still update the UI.
- Add read-only `--probe-events` to dump raw vendor input reports for eight
  seconds (useful for decoding further firmware notifications).

## 0.1.1 — 2026-11-29

- **Fix real-hardware configuration read-back on Linux.** The firmware frames the
  long configuration response as HID report ID `0xA1`; the Windows HID wrapper
  masks this (the reference tool requests `0xA0`). OpenGear now reads with
  `GET_FEATURE(0xA1)`, retries the staged read up to five times, validates the
  payload, and accepts both framings when parsing. Configuration writes still use
  the 1041-byte `0xA0` report.
- Bootloader block read-back: retry with report ID `0xA1` if the `0xA0` read-back
  fails verification (defensive; firmware flashing remains opt-in and gated).
- Add read-only diagnostics: `--probe-config` dumps the raw feature-report
  exchange; `--diagnose` now exercises the fixed read path.
- Add `--replace` to replace a running instance after rebuilding (single-instance
  applications otherwise keep the old process).
- Development modes run as non-unique instances so simulated self-tests never
  activate a real running window.

## 0.1.0 — 2026-11-28

- First public preview: profiles, performance/sensor/button configuration,
  light/dark system theme support, firmware updater behind the
  `firmware-updater` feature, simulator and offline test suite.
