//! Validation and checksums for OP1 8k v2 firmware images.
//!
//! The official Firmware Updater 1.10 splits its embedded `FWFILE` resource
//! (ID `#140`, `0x8C`) into `65` blocks of `1024` bytes and sends the blob to
//! the mouse bootloader exactly as-is. Two checksums are used:
//!
//! * a 32-bit **byte sum** over the whole `66_560`-byte image
//!   (`0x403580`: `sum(bytes) & 0xFFFFFFFF`), sent in `BLDR_START` and checked
//!   again by the device after the last block; and
//! * a 16-bit **byte sum** per `1024`-byte block (`sum(block) & 0xFFFF`), sent
//!   in the block-write header and compared after the block read-back.
//!
//! This module is pure: it never touches hardware or the network. It exists so
//! the flasher can refuse a corrupt image *before* the mouse is put into its
//! bootloader.

use std::path::Path;

use sha2::{Digest, Sha256};

use super::FirmwareError;

/// Exact size of a valid OP1 8k v2 firmware image (`65 × 1024` bytes).
pub const FIRMWARE_SIZE: usize = 66_560;
/// Size of one firmware block transferred over the `0xA0` feature report.
pub const BLOCK_SIZE: usize = 1024;
/// Number of blocks in a valid OP1 8k v2 firmware image (`65` / `0x41`).
pub const BLOCK_COUNT: u8 = 65;

/// A fully loaded, validated 65 × 1024 B firmware image.
///
/// Construct one with [`parse_firmware_bytes`] (or [`FirmwareImage::load_from_file`]);
/// the raw struct fields are public so tests and tools can build deliberately
/// broken values, but [`crate::firmware::flash_firmware`] refuses to flash
/// anything that does not pass [`FirmwareImage::validate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareImage {
    /// Raw image bytes (`66_560` for a valid image).
    pub bytes: Vec<u8>,
    /// `sum(bytes) & 0xFFFFFFFF`, as used by `BLDR_START` and the device-side
    /// whole-image checksum query.
    pub checksum32: u32,
    /// Number of blocks (`65` for a valid image).
    pub block_count: u8,
    /// Block size in bytes (`1024` for a valid image).
    pub block_size: usize,
    /// Lower-case hex SHA-256 of [`bytes`](Self::bytes).
    pub sha256: String,
    /// Where the image came from, for diagnostics — e.g. the updater `.exe`
    /// path and PE resource id, an HTTP URL, or a local file path.
    pub source: String,
    /// Firmware version carried by the image, if known. The raw `FWFILE`
    /// payload is encrypted/opaque, so this normally comes from the updater
    /// executable's `VS_VERSION_INFO` or from the release file name.
    pub version: Option<String>,
}

impl FirmwareImage {
    /// Parse and validate an in-memory firmware blob.
    ///
    /// The returned `source` is `"memory"` and `version` is `None`; use
    /// [`with_source`](Self::with_source) / [`with_version`](Self::with_version)
    /// to annotate the image.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, FirmwareError> {
        parse_firmware_bytes(&bytes)
    }

    /// Read a firmware blob from disk and validate it.
    ///
    /// The `source` field is set to the file name/URL for diagnostics. Missing
    /// or unreadable files produce [`FirmwareError::Io`], never a panic.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, FirmwareError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|source| FirmwareError::Io {
            context: format!("reading firmware file {}", path.display()),
            source,
        })?;
        let mut image = parse_firmware_bytes(&bytes)?;
        image.source = path.display().to_string();
        Ok(image)
    }

    /// Replace the human-readable origin string (builder style).
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    /// Attach the firmware version (builder style).
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// All image blocks, `1024` bytes each.
    ///
    /// The iterator yields exactly [`block_count`](Self::block_count) items for
    /// a validated image; a deliberately corrupted `block_size` cannot panic.
    pub fn blocks(&self) -> impl Iterator<Item = &[u8]> {
        let block_size = if self.block_size == 0 {
            BLOCK_SIZE
        } else {
            self.block_size
        };
        self.bytes.chunks(block_size)
    }

    /// The block at `index`, or `None` when the index is out of range.
    pub fn block(&self, index: usize) -> Option<&[u8]> {
        if index >= self.block_count as usize {
            return None;
        }
        let block_size = if self.block_size == 0 {
            BLOCK_SIZE
        } else {
            self.block_size
        };
        let start = index.checked_mul(block_size)?;
        let end = start.checked_add(block_size)?;
        self.bytes.get(start..end)
    }

    /// The 16-bit byte-sum of block `index`, or `None` when out of range.
    pub fn block_checksum(&self, index: usize) -> Option<u16> {
        self.block(index).map(block_checksum16)
    }

    /// Recompute the 32-bit byte sum over the current [`bytes`](Self::bytes).
    pub fn computed_checksum32(&self) -> u32 {
        checksum32(&self.bytes)
    }

    /// Recompute the SHA-256 hex digest over the current [`bytes`](Self::bytes).
    pub fn computed_sha256(&self) -> String {
        sha256_hex(&self.bytes)
    }

    /// Check that this value is safe to send to the bootloader.
    ///
    /// Requires: non-empty, exactly [`FIRMWARE_SIZE`] bytes, [`BLOCK_COUNT`]
    /// blocks of [`BLOCK_SIZE`] bytes, a matching recorded checksum and a
    /// matching SHA-256. Any mismatch is a [`FirmwareError`] naming the
    /// problem, so [`crate::firmware::flash_firmware`] can abort before the
    /// mouse enters bootloader mode.
    pub fn validate(&self) -> Result<(), FirmwareError> {
        if self.bytes.is_empty() {
            return Err(FirmwareError::EmptyImage);
        }
        if self.bytes.len() != FIRMWARE_SIZE {
            return Err(FirmwareError::InvalidImageSize {
                actual: self.bytes.len(),
                expected: FIRMWARE_SIZE,
                blocks: BLOCK_COUNT,
                block_size: BLOCK_SIZE,
            });
        }
        if self.block_count != BLOCK_COUNT || self.block_size != BLOCK_SIZE {
            return Err(FirmwareError::InvalidImage(format!(
                "expected {} blocks of {} bytes, got {} blocks of {} bytes",
                BLOCK_COUNT, BLOCK_SIZE, self.block_count, self.block_size
            )));
        }
        if self.bytes.len() / self.block_size != self.block_count as usize {
            return Err(FirmwareError::InvalidImage(format!(
                "{} bytes do not split into {} blocks of {} bytes",
                self.bytes.len(),
                self.block_count,
                self.block_size
            )));
        }
        let actual = self.computed_checksum32();
        if actual != self.checksum32 {
            return Err(FirmwareError::ImageChecksumMismatch {
                expected: self.checksum32,
                actual,
                actual_bytes: self.bytes.len(),
            });
        }
        let actual_sha = self.computed_sha256();
        if !actual_sha.eq_ignore_ascii_case(&self.sha256) {
            return Err(FirmwareError::ImageSha256Mismatch {
                expected: self.sha256.clone(),
                actual: actual_sha,
            });
        }
        Ok(())
    }

    /// Convenience wrapper around [`validate`](Self::validate).
    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }
}

/// Parse an in-memory firmware blob, checking its size and computing its
/// checksums.
///
/// `source` is set to `"memory"`. This never panics on malformed input.
pub fn parse_firmware_bytes(bytes: &[u8]) -> Result<FirmwareImage, FirmwareError> {
    if bytes.is_empty() {
        return Err(FirmwareError::EmptyImage);
    }
    if bytes.len() != FIRMWARE_SIZE {
        return Err(FirmwareError::InvalidImageSize {
            actual: bytes.len(),
            expected: FIRMWARE_SIZE,
            blocks: BLOCK_COUNT,
            block_size: BLOCK_SIZE,
        });
    }
    Ok(FirmwareImage {
        bytes: bytes.to_vec(),
        checksum32: checksum32(bytes),
        block_count: BLOCK_COUNT,
        block_size: BLOCK_SIZE,
        sha256: sha256_hex(bytes),
        source: String::from("memory"),
        version: None,
    })
}

/// `sum(block) & 0xFFFF` — the per-block checksum sent in the block-write
/// header (`[4..6]`) and echoed by the bootloader in the read-back response
/// (`[6..8]`).
///
/// The official updater applies this to `1024`-byte blocks; the helper accepts
/// any slice and simply wraps the sum, matching the 16-bit truncation of the
/// original code.
pub fn block_checksum16(block: &[u8]) -> u16 {
    block
        .iter()
        .fold(0u16, |acc, byte| acc.wrapping_add(u16::from(*byte)))
}

/// `sum(bytes) & 0xFFFFFFFF` — the whole-image checksum used by `BLDR_START`
/// and the final device-side checksum query.
fn checksum32(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |acc, byte| acc.wrapping_add(u32::from(*byte)))
}

/// Lower-case hex SHA-256, used to pin the exact firmware payload in logs and
/// in the release check.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        // Writing to a String cannot fail; ignore the Result to keep the
        // helper infallible.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic 66_560-byte pattern used across the firmware tests.
    ///
    /// Expected values were computed independently (Python hashlib):
    /// `checksum32 = 0x0081_7E00`, `sha256 = 3f3c5af9… ee2d2`.
    pub(crate) fn pattern_image_bytes() -> Vec<u8> {
        (0..FIRMWARE_SIZE)
            .map(|i| ((i * 7 + 13) & 0xFF) as u8)
            .collect()
    }

    pub(crate) const PATTERN_CHECKSUM32: u32 = 0x0081_7E00;
    pub(crate) const PATTERN_SHA256: &str =
        "3f3c5af9119447e83c5681bf923810c2de4a2580e0e04454c193c44884eee2d2";

    #[test]
    fn parses_valid_image_and_computes_metadata() {
        let bytes = pattern_image_bytes();
        let image = parse_firmware_bytes(&bytes).expect("valid image");
        assert_eq!(image.bytes, bytes);
        assert_eq!(image.checksum32, PATTERN_CHECKSUM32);
        assert_eq!(image.checksum32, 8_486_400);
        assert_eq!(image.block_count, BLOCK_COUNT);
        assert_eq!(image.block_count, 65);
        assert_eq!(image.block_size, BLOCK_SIZE);
        assert_eq!(image.block_size, 1024);
        assert_eq!(image.sha256, PATTERN_SHA256);
        assert_eq!(image.source, "memory");
        assert_eq!(image.version, None);
        image.validate().expect("parsed image must validate");
        assert!(image.is_valid());
    }

    #[test]
    fn rejects_wrong_sizes_with_actionable_message() {
        for (len, label) in [
            (0usize, "empty"),
            (1, "one byte"),
            (FIRMWARE_SIZE - 1, "one byte short"),
            (FIRMWARE_SIZE + 1, "one byte long"),
            (BLOCK_SIZE, "single block"),
        ] {
            let err = parse_firmware_bytes(&vec![0xAA; len]).expect_err(label);
            if len == 0 {
                assert!(matches!(err, FirmwareError::EmptyImage), "{label}: {err}");
            } else {
                let message = err.to_string();
                assert!(
                    message.contains("66560"),
                    "{label}: message should state the required size, got: {message}"
                );
                assert!(
                    message.contains("refusing to flash") || message.contains("only accepts"),
                    "{label}: message should explain the refusal, got: {message}"
                );
            }
        }
    }

    #[test]
    fn block_checksums_match_independent_sum() {
        let bytes = pattern_image_bytes();
        let image = parse_firmware_bytes(&bytes).unwrap();
        assert_eq!(image.blocks().count(), BLOCK_COUNT as usize);
        for index in 0..BLOCK_COUNT as usize {
            let block = image.block(index).unwrap();
            assert_eq!(block.len(), BLOCK_SIZE);
            assert_eq!(block, &bytes[index * BLOCK_SIZE..(index + 1) * BLOCK_SIZE]);
            let expected =
                u16::try_from(block.iter().map(|b| u32::from(*b)).sum::<u32>() & 0xFFFF).unwrap();
            assert_eq!(image.block_checksum(index), Some(expected));
            assert_eq!(block_checksum16(block), expected);
        }
        // First and last block of this pattern both sum to 0xFE00 (65024).
        assert_eq!(image.block_checksum(0), Some(0xFE00));
        assert_eq!(image.block_checksum(64), Some(0xFE00));
        assert_eq!(image.block(BLOCK_COUNT as usize), None);
        assert_eq!(image.block_checksum(BLOCK_COUNT as usize), None);
    }

    #[test]
    fn block_checksum16_wraps_and_handles_odd_lengths() {
        assert_eq!(block_checksum16(&[]), 0);
        assert_eq!(block_checksum16(&[0xFF]), 0x00FF);
        assert_eq!(block_checksum16(&[0xFF, 0xFF]), 0x01FE);
        assert_eq!(block_checksum16(&[0xFF, 0xFF, 0xFF]), 0x02FD);
        assert_eq!(block_checksum16(&[0x00, 0x01, 0x02]), 3);
        assert_eq!(block_checksum16(&[0x00; BLOCK_SIZE]), 0);
        assert_eq!(block_checksum16(&[0xFF; BLOCK_SIZE]), 0xFC00);
    }

    #[test]
    fn validate_detects_tampered_metadata_and_bytes() {
        let bytes = pattern_image_bytes();

        let mut bad_checksum = parse_firmware_bytes(&bytes).unwrap();
        bad_checksum.checksum32 ^= 0xFF;
        let err = bad_checksum.validate().unwrap_err();
        assert!(matches!(err, FirmwareError::ImageChecksumMismatch { .. }));
        assert!(err.to_string().contains("re-download"));

        let mut bad_sha = parse_firmware_bytes(&bytes).unwrap();
        bad_sha.sha256 = "0".repeat(64);
        let err = bad_sha.validate().unwrap_err();
        assert!(matches!(err, FirmwareError::ImageSha256Mismatch { .. }));

        let mut tampered = parse_firmware_bytes(&bytes).unwrap();
        tampered.bytes[0] ^= 0x01;
        let err = tampered.validate().unwrap_err();
        assert!(
            matches!(
                err,
                FirmwareError::ImageChecksumMismatch { .. }
                    | FirmwareError::ImageSha256Mismatch { .. }
            ),
            "tampering must be caught: {err}"
        );

        let mut bad_meta = parse_firmware_bytes(&bytes).unwrap();
        bad_meta.block_count = 64;
        let err = bad_meta.validate().unwrap_err();
        assert!(matches!(err, FirmwareError::InvalidImage(_)));

        let mut bad_block_size = parse_firmware_bytes(&bytes).unwrap();
        bad_block_size.block_size = 512;
        let err = bad_block_size.validate().unwrap_err();
        assert!(matches!(err, FirmwareError::InvalidImage(_)));
    }

    #[test]
    fn validate_rejects_deliberately_shrunk_bytes() {
        let mut image = parse_firmware_bytes(&pattern_image_bytes()).unwrap();
        image.bytes.truncate(BLOCK_SIZE);
        let err = image.validate().unwrap_err();
        assert!(matches!(err, FirmwareError::InvalidImageSize { .. }));
    }

    #[test]
    fn builder_helpers_annotate_image() {
        let image = parse_firmware_bytes(&pattern_image_bytes())
            .unwrap()
            .with_source("FWFILE #140 from updater.exe")
            .with_version("V1.10");
        assert_eq!(image.source, "FWFILE #140 from updater.exe");
        assert_eq!(image.version.as_deref(), Some("V1.10"));
    }

    #[test]
    fn loads_image_from_file_and_reports_missing_files() {
        let image = parse_firmware_bytes(&pattern_image_bytes()).unwrap();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("op1-8k-v2-fw.bin");
        std::fs::write(&path, &image.bytes).unwrap();

        let loaded = FirmwareImage::load_from_file(&path).unwrap();
        assert_eq!(loaded.bytes, image.bytes);
        assert_eq!(loaded.checksum32, PATTERN_CHECKSUM32);
        assert_eq!(loaded.sha256, PATTERN_SHA256);
        assert!(loaded.source.contains("op1-8k-v2-fw.bin"));
        loaded.validate().unwrap();

        let missing = dir.path().join("does-not-exist.bin");
        let err = FirmwareImage::load_from_file(&missing).unwrap_err();
        assert!(matches!(err, FirmwareError::Io { .. }));
        assert!(err.to_string().contains("does-not-exist.bin"));

        let bad_path = dir.path().join("short.bin");
        std::fs::write(&bad_path, b"not firmware").unwrap();
        let err = FirmwareImage::load_from_file(&bad_path).unwrap_err();
        assert!(matches!(err, FirmwareError::InvalidImageSize { .. }));
    }

    #[test]
    fn from_bytes_matches_parse_helper() {
        let bytes = pattern_image_bytes();
        assert_eq!(
            FirmwareImage::from_bytes(bytes.clone()).unwrap(),
            parse_firmware_bytes(&bytes).unwrap()
        );
    }

    #[test]
    fn blocks_iterator_is_total_even_for_zero_block_size() {
        let mut image = parse_firmware_bytes(&pattern_image_bytes()).unwrap();
        image.block_size = 0; // hostile value must not panic or divide by zero
        assert_eq!(image.blocks().count(), 65);
        assert_eq!(image.block(0).map(<[u8]>::len), Some(BLOCK_SIZE));
    }
}
