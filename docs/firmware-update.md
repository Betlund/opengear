# Firmware updates

This document describes how OpenGear's optional firmware updater works, which
inputs it trusts and what the risks are. It is a companion to the protocol notes
produced during reverse engineering:

- [Firmware Updater 1.10 / bootloader protocol](../../EndGameGear鼠标驱动逆向/docs/03-firmware-updater-protocol.md)
  (authoritative command-level description)
- [HID configuration protocol](../../EndGameGear鼠标驱动逆向/docs/02-op1-8k-v2-hid-protocol.md)
  (working-mode commands, including enter-bootloader)

## 1. Hard rules

1. **The default build has no updater.** The firmware updater is compiled in only
   with `cargo build --release --features firmware-updater`. A default binary
   contains no code path that can enter the bootloader.
2. **The official vendor updater ZIP is the authoritative firmware source.**
   OpenGear downloads the official Windows *Firmware Updater* archive from
   [Endgame Gear's OP1 8k v2 download page](https://endgamegear.com/pages/op1-8k-v2-downloads),
   extracts the firmware image embedded in it, and never accepts any other image
   source — no local file picker, no third-party mirror, no hand-built images.
3. **The extracted image is treated as opaque and is never modified.** OpenGear
   does not patch, re-sign, decompress or "improve" the firmware image. It is
   copied byte-for-byte out of the official executable.
4. **Nothing is flashed without explicit user confirmation.** A user-initiated
   check and download is not enough: the flash step starts only after a separate
   confirmation that explains the bricking risk.
5. **No automatic updates.** There is no startup check, no background download
   and no scheduled flashing. The updater runs only while the user is on the
   firmware page and has confirmed the operation.
6. **No firmware is bundled or redistributed with OpenGear.** Firmware is fetched
   from the vendor at update time; no extracted images are committed to the
   repository.

## 2. Where the image comes from

At the time of writing, the vendor page offers:

- **OP1 8k v2 Firmware Updater V1.10 (Windows)** — archive
  `Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip`
- OP1 8k v2 Configuration Tool V1.07 (Windows) — *not* a firmware source; it is
  the protocol reference used for the configuration commands.

The Windows updater executable contains six PE resources of type `FWFILE`
(`#133`, `#135`, `#137`, `#140`, `#142`, `#143`), each exactly 66,560 bytes
(65 × 1024). Static analysis shows that the updater only ever loads `#140`
(`0x8C`); the other resources are unused leftovers of the same tool template.
OpenGear therefore extracts `FWFILE` `#140` and ignores the rest.

The resource is a high-entropy, opaque payload: the Windows tool does not decrypt
it on the host — it writes the bytes into the device, and the bootloader inside
the mouse validates/decrypts them in the MCU. OpenGear follows the same model.

The download page and archive names are vendor-controlled and can change. Always
resolve the current archive from the official page; do not hard-code a stale
mirror.

## 3. Verification before flashing

After download and extraction, OpenGear refuses to proceed unless all checks pass:

| Check | Expected |
|---|---|
| ZIP contains exactly one Windows updater executable | Yes; abort otherwise |
| PE resource type / id | `FWFILE`, id `140` (`0x8C`) |
| Image size | exactly 66,560 bytes (`65 × 1024`) |
| Block count | 65 |
| Total checksum | `sum(image bytes) & 0xFFFFFFFF`, computed by the host |
| Fingerprint | SHA-256 recorded and shown in the confirmation dialog for traceability |

If any step fails (unexpected archive layout, missing resource, size mismatch), the
update aborts before the mouse is put into bootloader mode.

> **These are integrity checks, not signature verification.** The bootloader
> checksums are simple byte sums. OpenGear cannot independently verify a vendor
> cryptographic signature; authenticity relies on downloading from the official
> HTTPS page. This is one of the reasons the updater is an opt-in build feature.

## 4. Update flow

The flow mirrors the official Windows updater exactly; timings are the values
observed in it.

### Phase 1 — check, download, extract, verify

1. Fetch the official OP1 8k v2 downloads page (`release.rs`), find the newest
   "Firmware Updater" ZIP and compare its version with the firmware version
   currently reported by the mouse.
2. Download the archive over HTTPS (size-limited; user agent set; no
   authentication, no cookies).
3. Extract the single Windows updater `.exe` from the ZIP.
4. Parse the PE resource table and extract `FWFILE` `#140`.
5. Validate size, block count and checksum; compute SHA-256.
6. Show the firmware version, image size, checksum/fingerprint and a plain
   warning. **Nothing has been sent to the mouse at this point.**

### Phase 2 — explicit confirmation

The user must explicitly confirm the flash. The confirmation explains:

- the mouse stops working during the update and its pointer/input disappears until
  the update completes;
- power loss or unplugging during the write can brick the device;
- the update should not be interrupted once the erase has started.

### Phase 3 — enter bootloader

- Send `SET_FEATURE` 64 B `0xA1`: `[0]=0xA1, [1]=0x3A`, magic
  `[4..7] = 00 5A A5 32` (everything else zero).
- Wait and poll `GET_FEATURE` `0xA1` (up to 9 retries, `2 ms × retry` apart).
- The device re-enumerates with a new USB product ID:
  working mode `3367:1978` → bootloader `3367:1977`. Poll every ~500 ms (up to
  ~5–10 s), then wait an extra second for the bootloader to settle.

### Phase 4 — erase (`BLDR_START`)

- `SET_FEATURE` 1041 B `0xA0`: `[0]=0xA0, [1]=0x03`, `[16]=65` (block count),
  `[17..20] = total_checksum32` little-endian.
- Wait ~3000 ms for the flash erase, then read status via `GET_FEATURE` 64 B
  `0xA1`; `[1] == 0x01` means success. Wait another ~500 ms.

### Phase 5 — write and verify each 1 KiB block

For `block_idx = 0..64` (block address `0x34 + block_idx`):

1. `SET_FEATURE` 1041 B `0xA0`: `[0]=0xA0, [1]=0x06`,
   `[2..3] = block_addr` (u16 LE), `[4..5] = block_sum16` (u16 LE byte sum of the
   block), `[16..1039]` = the 1024-byte firmware block, `[1040]=0x00`.
2. Wait ~50 ms, read status `0xA1` (`[1] == 0x01`).
3. Read the block back with `SET_FEATURE` 1041 B `0xA0`
   `[0]=0xA0, [1]=0x07, [2]=block_addr & 0xFF`, then `GET_FEATURE` 1041 B `0xA0`
   and compare status `[1]`, the returned block checksum `[6..8]` and all 1024
   payload bytes.
4. On any mismatch, retry the block within a ~2000 ms window; keep ~90 ms between
   blocks. Progress is reported per verified block.

### Phase 6 — full-image checksum

- `SET_FEATURE` 64 B `0xA1`: `[0]=0xA1, [1]=0x08, [2]=0x34`,
  `[3]=0x74` (last block address).
- Read `GET_FEATURE` 64 B `0xA1`; the device returns its own 32-bit checksum at
  `[16..20]`. It must equal the host's `total_checksum32`; otherwise abort
  **before** committing.

### Phase 7 — commit (`BLDR_COMPLETE`)

- `SET_FEATURE` 64 B `0xA1`: `[0]=0xA1, [1]=0x09`; check the `0x01` status (a few
  retries).
- The bootloader commits the image and reboots into the application firmware.
  Wait for `3367:1978` to re-enumerate (poll every ~800 ms, up to ~16 s).

### Phase 8 — verify version and restore defaults

- Read the firmware version from the re-enumerated device and compare it with the
  expected version (when known).
- Send the working-mode factory reset command (`0xA1`, `[1]=0x13`) so the
  configuration structure is re-initialized for the new firmware, then wait for
  the device to settle (~1 s) and check the status.

When this last step succeeds, the update is reported as complete. Any fatal error
stops the state machine, emits a failure with an actionable message and leaves the
device in bootloader mode if the failure happened after erase.

## 5. Safety gates in the application

| Gate | Behaviour |
|---|---|
| Build feature | `firmware-updater` is off by default; the updater page and flashing code are absent from default builds. |
| No automatic action | Checking, downloading, flashing are all user-initiated; no startup or background activity. |
| Explicit confirmation | The risk dialog must be confirmed after download/verification; the dangerous action is not the default button. |
| Pre-flight validation | Exact image size, block count and checksums; abort before touching the device if anything is wrong. |
| Progress and phase reporting | The UI shows `Preparing`, `EnteringBootloader`, `WaitingForBootloader`, `Erasing`, `Writing`, `Verifying`, `FinalChecksum`, `Committing`, `WaitingForDevice`, `VerifyingFirmware`, `FactoryReset`, `Done`/`Failed`. |
| Cancellation | Cancellation is honoured between blocks; it does **not** claim to leave the device in a safe state and shows the recovery guidance. |
| No hidden retries across phases | Transient transfer retries are bounded and mirror the official tool; a failed block verification or checksum is a hard failure. |

## 6. Failure modes and recovery

The update is a single, non-atomic operation from the device's point of view:
after erase, there is no working application firmware until the new image is
committed.

- **Failure or power loss during erase/write/verify/commit:** the mouse stays in
  bootloader mode (`3367:1977`) and its input interface is unavailable. This is
  usually recoverable: reconnect and re-run the updater (OpenGear in a
  `firmware-updater` build, or the official Windows updater), which starts again
  from `BLDR_START`.
- **Failure before erase** (download, extraction, verification, confirmation):
  nothing was written; the mouse is unaffected.
- **Checksum failure before `BLDR_COMPLETE`:** the tool aborts; the device remains
  in bootloader mode and can be re-flashed.
- **Device does not re-enumerate:** try another USB port/cable and check `dmesg`.
  If it remains unrecoverable, contact Endgame Gear support — OpenGear cannot
  guarantee recovery of a device damaged mid-flash.

Never unplug the mouse or power off the machine during the erase, write or commit
phases, and avoid flashing on a machine with unstable power (for example a
laptop on a nearly empty battery).

## 7. Protocol reference

Command codes used by the updater (byte `[1]` of the HID feature report):

| Report | Byte `[1]` | Mode | Purpose |
|---|---|---|---|
| `0xA1` 64 B | `0x3A` | working `0x1978` | enter bootloader (magic `00 5A A5 32`) |
| `0xA0` 1041 B | `0x03` | bootloader `0x1977` | `BLDR_START`: block count + 32-bit checksum, triggers erase |
| `0xA0` 1041 B | `0x06` | bootloader | write one 1024-byte block (with u16 block checksum) |
| `0xA0` 1041 B | `0x07` | bootloader | read back one block for verification |
| `0xA1` 64 B | `0x08` | bootloader | query 32-bit checksum of a block range |
| `0xA1` 64 B | `0x09` | bootloader | `BLDR_COMPLETE`: commit and reboot |
| `0xA1` 64 B | `0x13` | working | factory reset configuration after the update |

Status byte `[1]`: `0x01` = success, `0x04` = busy in bootloader mode (poll again).
The complete command/response layouts, addresses and retry timings are in the
[reverse-engineering protocol document](../../EndGameGear鼠标驱动逆向/docs/03-firmware-updater-protocol.md).

## 8. Implementation and testing

- `src/firmware/pe.rs` extracts the resource; `src/firmware/image.rs` validates
  the image; `src/firmware/release.rs` handles the page/archive; and
  `src/firmware/bootloader.rs` implements the state machine described above.
- The state machine is tested against fake working/bootloader devices: exact
  command sequence, block addresses and checksums, retry on readback mismatch,
  full-checksum mismatch, cancellation and failure paths.
- The PE extraction test runs against a synthetic PE fixture and, when the official
  updater executable happens to be present on the development machine, against
  that file (it is skipped otherwise). No test performs network access or touches
  real hardware.
- Flashing a real mouse is a manual, opt-in step and is not part of the test
  suite.

Related documents: [safety model](safety.md) and the
[architecture overview](architecture.md).
