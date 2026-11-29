//! Minimal, read-only PE32/PE32+ parser for the official firmware updater.
//!
//! The official `Endgame Gear OP1 8k v2 Firmware Updater 1.10.exe` carries the
//! actual firmware images as six `FWFILE` resources inside its `.rsrc`
//! section. The updater loads resource `#140` (`0x8C`) and streams it to the
//! mouse verbatim (see `docs/03-firmware-updater-protocol.md` §1), so the
//! open-source updater extracts the same resource from the same executable
//! instead of re-distributing Endgame Gear's firmware blob.
//!
//! This parser is deliberately small and defensive: it is fed untrusted bytes
//! downloaded from the internet, so every offset is bounds-checked, recursion
//! depth and entry counts are capped, and malformed input produces
//! [`FirmwareError::InvalidPe`] rather than a panic or a huge allocation.
//! It understands exactly two things:
//!
//! 1. the resource directory tree (type → name/id → language → data), and
//! 2. `VS_VERSIONINFO` (`RT_VERSION`) string tables, for `FileVersion` /
//!    `ProductVersion`.
//!
//! It does **not** execute, load or otherwise interpret any code from the PE
//! file; it only copies bytes out of the resource section.

use super::FirmwareError;

const DOS_SIGNATURE: u16 = 0x5A4D; // "MZ"
const PE_SIGNATURE: u32 = 0x0000_4550; // "PE\0\0"
const OPTIONAL_HEADER_MAGIC_PE32: u16 = 0x010B;
const OPTIONAL_HEADER_MAGIC_PE32_PLUS: u16 = 0x020B;
const RESOURCE_DIRECTORY_INDEX: usize = 2;
const RT_VERSION_ID: u32 = 16;
/// Resource type name used by the official updater for embedded firmware.
pub const FWFILE_RESOURCE_TYPE: &str = "FWFILE";
/// `FindResourceW(NULL, (LPCWSTR)0x8c, L"FWFILE")` in the official updater.
pub const FWFILE_OFFICIAL_RESOURCE_ID: u32 = 0x8C; // 140

/// Resource name: either a numeric ID or a UTF-16 name string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceId {
    /// A UTF-16 resource name, e.g. `FWFILE`.
    Named(String),
    /// A numeric resource ID, e.g. `140` / `0x8C`.
    Id(u32),
}

impl ResourceId {
    /// The numeric ID, if this resource name is numeric.
    pub fn as_id(&self) -> Option<u32> {
        match self {
            Self::Id(id) => Some(*id),
            Self::Named(_) => None,
        }
    }

    /// The name, if this resource name is a string.
    pub fn as_name(&self) -> Option<&str> {
        match self {
            Self::Named(name) => Some(name),
            Self::Id(_) => None,
        }
    }

    /// Case-insensitive comparison against a resource type name.
    pub fn matches_name(&self, name: &str) -> bool {
        match self {
            Self::Named(actual) => actual.eq_ignore_ascii_case(name),
            Self::Id(_) => false,
        }
    }

    /// Comparison against a numeric resource ID or type ID.
    pub fn matches_id(&self, id: u32) -> bool {
        matches!(self, Self::Id(actual) if *actual == id)
    }
}

impl std::fmt::Display for ResourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(name) => write!(f, "{name}"),
            Self::Id(id) => write!(f, "#{id}"),
        }
    }
}

/// One leaf entry of the PE resource directory: a resource blob plus the type,
/// name/ID and language that identify it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeResource {
    /// Resource type, e.g. `Named("FWFILE")` or `Id(16)` (`RT_VERSION`).
    pub type_id: ResourceId,
    /// Resource name/ID inside that type, e.g. `Id(140)`.
    pub id: ResourceId,
    /// Windows language ID of this resource (e.g. `2052` / `1033`).
    pub language: u32,
    /// Windows code page recorded in the resource data entry.
    pub code_page: u32,
    /// Resource bytes, copied verbatim from the file.
    pub data: Vec<u8>,
}

impl PeResource {
    /// Length of the resource payload in bytes.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether the resource payload is empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

/// Parsed PE image: section table plus the raw file bytes.
///
/// Construct with [`PeFile::parse`], then use [`PeFile::resource_bytes`] (or
/// [`PeFile::resources`] to enumerate everything) and
/// [`PeFile::version_strings`] to read `VS_VERSION_INFO`.
#[derive(Debug, Clone)]
pub struct PeFile {
    bytes: Vec<u8>,
    sections: Vec<Section>,
    size_of_headers: u32,
    resource_rva: u32,
    resource_size: u32,
}

#[derive(Debug, Clone, Copy)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_offset: u32,
    raw_size: u32,
}

/// Maximum resource directory nesting (type → name → language).
const MAX_RESOURCE_DEPTH: usize = 3;
/// Maximum number of resource directory entries we are willing to walk.
const MAX_RESOURCE_ENTRIES: usize = 16_384;
/// Maximum size of a single resource we are willing to copy (64 MiB).
const MAX_RESOURCE_SIZE: u32 = 64 * 1024 * 1024;
/// Maximum `VS_VERSIONINFO` nesting depth.
const MAX_VERSION_DEPTH: usize = 16;

impl PeFile {
    /// Parse the PE headers of `bytes`.
    ///
    /// Only the headers and section table are read here; resource contents are
    /// copied lazily by [`PeFile::resources`]. The input is copied once so the
    /// parsed value owns its data and cannot outlive a freed buffer.
    pub fn parse(bytes: &[u8]) -> Result<Self, FirmwareError> {
        let len = bytes.len();
        if len < 0x40 {
            return Err(invalid_pe(format!(
                "file is only {len} bytes long (a DOS header needs 64)"
            )));
        }
        let dos_signature =
            read_u16_at(bytes, 0).ok_or_else(|| invalid_pe("truncated DOS header"))?;
        if dos_signature != DOS_SIGNATURE {
            return Err(invalid_pe(format!(
                "missing MZ signature (found 0x{dos_signature:04X}); not a Windows executable"
            )));
        }
        let pe_offset =
            usize::try_from(le_u32(bytes, 0x3C).ok_or_else(|| invalid_pe("missing e_lfanew"))?)
                .map_err(|_| invalid_pe("e_lfanew does not fit into memory"))?;
        let pe_header_fits = match pe_offset.checked_add(24) {
            Some(end) => end <= len,
            None => false,
        };
        if pe_offset < 0x40 || !pe_header_fits {
            return Err(invalid_pe(format!(
                "PE header offset 0x{pe_offset:X} is outside the {len}-byte file"
            )));
        }
        let signature =
            le_u32(bytes, pe_offset).ok_or_else(|| invalid_pe("truncated PE header"))?;
        if signature != PE_SIGNATURE {
            return Err(invalid_pe(format!(
                "missing PE signature at 0x{pe_offset:X} (found 0x{signature:08X})"
            )));
        }

        let coff = pe_offset + 4;
        let number_of_sections = usize::from(
            read_u16_at(bytes, coff + 2).ok_or_else(|| invalid_pe("truncated COFF header"))?,
        );
        let size_of_optional_header = usize::from(
            read_u16_at(bytes, coff + 16).ok_or_else(|| invalid_pe("truncated COFF header"))?,
        );
        // A PE file with no optional header has no data directories, hence no
        // resources. Reject it early rather than reading nonsense.
        if size_of_optional_header < 2 {
            return Err(invalid_pe("no optional header, so no resource directory"));
        }
        if number_of_sections > 96 {
            return Err(invalid_pe(format!(
                "absurd section count {number_of_sections}"
            )));
        }

        let optional = coff + 20;
        let optional_end = optional
            .checked_add(size_of_optional_header)
            .filter(|end| *end <= len)
            .ok_or_else(|| invalid_pe("optional header extends past end of file"))?;
        let magic =
            read_u16_at(bytes, optional).ok_or_else(|| invalid_pe("truncated optional header"))?;
        let (data_directory_offset, size_of_headers_offset) = match magic {
            OPTIONAL_HEADER_MAGIC_PE32 => (96usize, 60usize),
            OPTIONAL_HEADER_MAGIC_PE32_PLUS => (112usize, 60usize),
            other => {
                return Err(invalid_pe(format!(
                    "unsupported optional header magic 0x{other:04X} (expected PE32 0x010B or PE32+ 0x020B)"
                )))
            }
        };
        if size_of_optional_header < data_directory_offset {
            return Err(invalid_pe("optional header too small for data directories"));
        }
        let size_of_headers = le_u32(bytes, optional + size_of_headers_offset)
            .ok_or_else(|| invalid_pe("truncated optional header"))?;
        let number_of_rva_and_sizes = usize::try_from(
            le_u32(bytes, optional + data_directory_offset - 4)
                .ok_or_else(|| invalid_pe("truncated data directory count"))?,
        )
        .unwrap_or(0);

        let (resource_rva, resource_size) = if number_of_rva_and_sizes > RESOURCE_DIRECTORY_INDEX {
            let directory_base = optional + data_directory_offset;
            let entry = directory_base
                .checked_add(RESOURCE_DIRECTORY_INDEX * 8)
                .filter(|offset| offset + 8 <= optional_end)
                .ok_or_else(|| invalid_pe("resource data directory entry is truncated"))?;
            (
                le_u32(bytes, entry).unwrap_or(0),
                le_u32(bytes, entry + 4).unwrap_or(0),
            )
        } else {
            (0, 0)
        };

        let sections_start = optional_end;
        number_of_sections
            .checked_mul(40)
            .filter(|size| sections_start + *size <= len)
            .ok_or_else(|| invalid_pe("section table extends past end of file"))?;
        let mut sections = Vec::with_capacity(number_of_sections);
        for index in 0..number_of_sections {
            let offset = sections_start + index * 40;
            let virtual_size = le_u32(bytes, offset + 8).unwrap_or(0);
            let virtual_address = le_u32(bytes, offset + 12).unwrap_or(0);
            let raw_size = le_u32(bytes, offset + 16).unwrap_or(0);
            let raw_offset = le_u32(bytes, offset + 20).unwrap_or(0);
            if raw_size > 0 {
                let raw_end = u64::from(raw_offset) + u64::from(raw_size);
                if raw_end > len as u64 {
                    return Err(invalid_pe(format!(
                        "section {index} raw data (0x{raw_offset:X} + 0x{raw_size:X}) extends past the \
                         {len}-byte file"
                    )));
                }
            }
            sections.push(Section {
                virtual_address,
                virtual_size,
                raw_offset,
                raw_size,
            });
        }
        Ok(Self {
            bytes: bytes.to_vec(),
            sections,
            size_of_headers,
            resource_rva,
            resource_size,
        })
    }

    /// Enumerate every resource in the `.rsrc` section.
    ///
    /// Returns an empty vector when the executable has no resource section.
    /// Malformed resource trees produce [`FirmwareError::InvalidPe`].
    pub fn resources(&self) -> Result<Vec<PeResource>, FirmwareError> {
        let mut out = Vec::new();
        if self.resource_rva == 0 || self.resource_size == 0 {
            return Ok(out);
        }
        let resource_base = self.rva_to_file_offset(self.resource_rva).ok_or_else(|| {
            invalid_pe(format!(
                "resource directory RVA 0x{:X} does not map to file data",
                self.resource_rva
            ))
        })? as usize;
        let resource_end = resource_base
            .checked_add(self.resource_size as usize)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| {
                invalid_pe(format!(
                    "resource directory (offset 0x{resource_base:X}, size 0x{:X}) extends past the \
                     {}-byte file",
                    self.resource_size,
                    self.bytes.len()
                ))
            })?;
        let mut budget = MAX_RESOURCE_ENTRIES;
        let mut path = Vec::new();
        self.walk_resource_dir(
            resource_base,
            0,
            resource_end,
            0,
            &mut path,
            &mut out,
            &mut budget,
        )?;
        Ok(out)
    }

    /// Find a single resource by type name and numeric ID.
    ///
    /// For example `resource_bytes("FWFILE", 140)` returns the firmware blob
    /// embedded in the official updater. Returns
    /// [`FirmwareError::ResourceNotFound`] when the resource is absent.
    pub fn resource_bytes(&self, type_name: &str, id: u32) -> Result<Vec<u8>, FirmwareError> {
        let resources = self.resources()?;
        if let Some(resource) = resources
            .into_iter()
            .find(|r| r.type_id.matches_name(type_name) && r.id.matches_id(id))
        {
            return Ok(resource.data);
        }
        Err(FirmwareError::ResourceNotFound {
            kind: type_name.to_string(),
            id,
        })
    }

    /// Parse the `VS_VERSION_INFO` string table (first language wins).
    ///
    /// Returns `("FileVersion", "1.1.0.0")`-style pairs. If the string table is
    /// missing, falls back to the `VS_FIXEDFILEINFO` numeric version. Returns an
    /// empty vector when the executable simply has no version resource;
    /// malformed version blocks are reported as [`FirmwareError::InvalidPe`].
    pub fn version_strings(&self) -> Result<Vec<(String, String)>, FirmwareError> {
        let resources = self.resources()?;
        let Some(version) = resources
            .iter()
            .find(|r| r.type_id.matches_id(RT_VERSION_ID) && r.id.matches_id(1))
        else {
            return Ok(Vec::new());
        };
        let root = parse_version_block(&version.data, 0, version.data.len(), 0)?;
        let mut pairs = Vec::new();
        if let Some(string_file_info) = root
            .children
            .iter()
            .find(|child| child.key.eq_ignore_ascii_case("StringFileInfo"))
        {
            for table in &string_file_info.children {
                for string in &table.children {
                    let value = decode_utf16le_string(&string.value);
                    if !pairs.iter().any(|(key, _)| key == &string.key) {
                        pairs.push((string.key.clone(), value));
                    }
                }
            }
        }
        if pairs.is_empty() {
            if let Some(fixed) = parse_fixed_file_info(&root.value) {
                pairs.push(("FileVersion".to_string(), fixed.0));
                pairs.push(("ProductVersion".to_string(), fixed.1));
            }
        }
        Ok(pairs)
    }

    /// Look up one `VS_VERSION_INFO` string, e.g. `"FileVersion"`.
    pub fn version_value(&self, key: &str) -> Result<Option<String>, FirmwareError> {
        Ok(self
            .version_strings()?
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value))
    }

    /// `FileVersion` from `VS_VERSION_INFO`, e.g. `Some("1.1.0.0")`.
    pub fn file_version(&self) -> Result<Option<String>, FirmwareError> {
        self.version_value("FileVersion")
    }

    /// `ProductVersion` from `VS_VERSION_INFO`.
    pub fn product_version(&self) -> Result<Option<String>, FirmwareError> {
        self.version_value("ProductVersion")
    }

    fn rva_to_file_offset(&self, rva: u32) -> Option<u32> {
        if rva < self.size_of_headers {
            return (usize::try_from(rva).ok()? < self.bytes.len()).then_some(rva);
        }
        for section in &self.sections {
            let delta = rva.checked_sub(section.virtual_address)?;
            let mapped_size = section.virtual_size.max(section.raw_size);
            if delta < mapped_size {
                // Only bytes backed by raw file data are readable; the
                // zero-filled virtual tail is not stored in the file.
                if delta >= section.raw_size {
                    return None;
                }
                let offset = u64::from(section.raw_offset) + u64::from(delta);
                let offset = u32::try_from(offset).ok()?;
                return (usize::try_from(offset).ok()? < self.bytes.len()).then_some(offset);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_resource_dir(
        &self,
        section_base: usize,
        dir_offset: usize,
        section_end: usize,
        depth: usize,
        path: &mut Vec<ResourceId>,
        out: &mut Vec<PeResource>,
        budget: &mut usize,
    ) -> Result<(), FirmwareError> {
        if depth > MAX_RESOURCE_DEPTH {
            return Err(invalid_pe("resource directory nesting is too deep"));
        }
        let dir = section_base
            .checked_add(dir_offset)
            .filter(|offset| *offset + 16 <= section_end && *offset + 16 <= self.bytes.len())
            .ok_or_else(|| invalid_pe("resource directory header is truncated"))?;
        let number_of_named = usize::from(read_u16_at(&self.bytes, dir + 12).unwrap_or(0));
        let number_of_ids = usize::from(read_u16_at(&self.bytes, dir + 14).unwrap_or(0));
        let total = number_of_named
            .checked_add(number_of_ids)
            .ok_or_else(|| invalid_pe("resource directory entry count overflow"))?;
        if total > *budget {
            return Err(invalid_pe(
                "resource directory contains an implausible number of entries",
            ));
        }
        *budget -= total;
        for index in 0..total {
            let entry = dir + 16 + index * 8;
            if entry + 8 > section_end || entry + 8 > self.bytes.len() {
                return Err(invalid_pe("resource directory entry is truncated"));
            }
            let name_field = read_u32_at(&self.bytes, entry).unwrap_or(0);
            let offset_field = read_u32_at(&self.bytes, entry + 4).unwrap_or(0);
            let id = self.read_resource_id(section_base, section_end, name_field)?;
            if offset_field & 0x8000_0000 != 0 {
                // Subdirectory: one level deeper (type -> name -> language).
                if path.len() >= 2 {
                    return Err(invalid_pe("resource directory nesting is too deep"));
                }
                let subdir_offset = (offset_field & 0x7FFF_FFFF) as usize;
                section_base
                    .checked_add(subdir_offset)
                    .filter(|offset| *offset < section_end)
                    .ok_or_else(|| invalid_pe("resource subdirectory offset is out of range"))?;
                path.push(id);
                let result = self.walk_resource_dir(
                    section_base,
                    subdir_offset,
                    section_end,
                    depth + 1,
                    path,
                    out,
                    budget,
                );
                path.pop();
                result?;
            } else if path.len() == 2 {
                // Leaf: data entry under type -> name.
                let data_entry_offset = (offset_field & 0x7FFF_FFFF) as usize;
                let data_entry = section_base
                    .checked_add(data_entry_offset)
                    .filter(|offset| *offset + 16 <= section_end)
                    .ok_or_else(|| invalid_pe("resource data entry offset is out of range"))?;
                let data_rva = read_u32_at(&self.bytes, data_entry).unwrap_or(0);
                let data_size = read_u32_at(&self.bytes, data_entry + 4).unwrap_or(0);
                let code_page = read_u32_at(&self.bytes, data_entry + 8).unwrap_or(0);
                if data_size > MAX_RESOURCE_SIZE {
                    return Err(invalid_pe(format!(
                        "resource {}/{} is {data_size} bytes, larger than the 64 MiB safety limit",
                        path[0], path[1]
                    )));
                }
                let data_offset = self.rva_to_file_offset(data_rva).ok_or_else(|| {
                    invalid_pe(format!(
                        "resource {}/{} RVA 0x{data_rva:X} is not backed by file data",
                        path[0], path[1]
                    ))
                })? as usize;
                let data_end = data_offset
                    .checked_add(data_size as usize)
                    .filter(|end| *end <= self.bytes.len())
                    .ok_or_else(|| {
                        invalid_pe(format!(
                            "resource {}/{} data extends past end of file",
                            path[0], path[1]
                        ))
                    })?;
                let language = match &id {
                    ResourceId::Id(language) => *language,
                    ResourceId::Named(_) => 0,
                };
                out.push(PeResource {
                    type_id: path[0].clone(),
                    id: path[1].clone(),
                    language,
                    code_page,
                    data: self.bytes[data_offset..data_end].to_vec(),
                });
            }
            // Leaf at the wrong depth (e.g. a data entry directly under the
            // root) is ignored: it cannot be addressed by type and ID.
        }
        Ok(())
    }

    fn read_resource_id(
        &self,
        resource_base: usize,
        resource_end: usize,
        name_field: u32,
    ) -> Result<ResourceId, FirmwareError> {
        if name_field & 0x8000_0000 == 0 {
            return Ok(ResourceId::Id(name_field));
        }
        let string_offset = (name_field & 0x7FFF_FFFF) as usize;
        let string_start = resource_base
            .checked_add(string_offset)
            .filter(|offset| offset + 2 <= resource_end)
            .ok_or_else(|| invalid_pe("resource name offset is out of range"))?;
        let length = usize::from(read_u16_at(&self.bytes, string_start).unwrap_or(0));
        let byte_length = length
            .checked_mul(2)
            .ok_or_else(|| invalid_pe("resource name length overflow"))?;
        let string_end = string_start + 2 + byte_length;
        if string_end > resource_end || string_end > self.bytes.len() {
            return Err(invalid_pe("resource name string is truncated"));
        }
        let mut units = Vec::with_capacity(length);
        for index in 0..length {
            let offset = string_start + 2 + index * 2;
            units.push(read_u16_at(&self.bytes, offset).unwrap_or(0));
        }
        Ok(ResourceId::Named(String::from_utf16_lossy(&units)))
    }
}

fn read_u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    read_u32_at(bytes, offset)
}

fn invalid_pe(message: impl Into<String>) -> FirmwareError {
    FirmwareError::InvalidPe(message.into())
}

// ---------------------------------------------------------------------------
// VS_VERSIONINFO parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct VersionBlock {
    key: String,
    value: Vec<u8>,
    children: Vec<VersionBlock>,
}

/// Parse one `VS_VERSIONINFO`-style block (`wLength`, `wValueLength`,
/// `wType`, UTF-16 key, padding, value, children).
fn parse_version_block(
    bytes: &[u8],
    start: usize,
    end: usize,
    depth: usize,
) -> Result<VersionBlock, FirmwareError> {
    if depth > MAX_VERSION_DEPTH {
        return Err(invalid_pe("VS_VERSIONINFO nesting is too deep"));
    }
    if end > bytes.len() || start >= end || end - start < 6 {
        return Err(invalid_pe("truncated VS_VERSIONINFO block"));
    }
    let w_length = usize::from(read_u16_at(bytes, start).unwrap_or(0));
    let w_value_length = usize::from(read_u16_at(bytes, start + 2).unwrap_or(0));
    let w_type = read_u16_at(bytes, start + 4).unwrap_or(0);
    if w_length < 6 {
        return Err(invalid_pe(
            "VS_VERSIONINFO block reports an impossible length",
        ));
    }
    let block_end = start
        .checked_add(w_length)
        .filter(|block_end| *block_end <= end)
        .ok_or_else(|| invalid_pe("VS_VERSIONINFO block extends past its parent"))?;

    let mut position = start + 6;
    let mut units = Vec::new();
    loop {
        if position + 2 > block_end {
            return Err(invalid_pe("unterminated VS_VERSIONINFO key"));
        }
        let unit = read_u16_at(bytes, position).unwrap_or(0);
        position += 2;
        if unit == 0 {
            break;
        }
        units.push(unit);
        if units.len() > 4096 {
            return Err(invalid_pe("VS_VERSIONINFO key is implausibly long"));
        }
    }
    let key = String::from_utf16_lossy(&units);

    let mut value_start = align4(position);
    if value_start > block_end {
        return Err(invalid_pe("VS_VERSIONINFO value is truncated"));
    }
    let value_size = if w_type == 1 {
        w_value_length
            .checked_mul(2)
            .ok_or_else(|| invalid_pe("VS_VERSIONINFO value length overflow"))?
    } else {
        w_value_length
    };
    let value_end = value_start
        .checked_add(value_size)
        .filter(|value_end| *value_end <= block_end)
        .ok_or_else(|| invalid_pe("VS_VERSIONINFO value extends past its block"))?;
    let value = bytes[value_start..value_end].to_vec();
    value_start = align4(value_end);

    let mut children = Vec::new();
    while value_start + 6 <= block_end {
        let child = parse_version_block(bytes, value_start, block_end, depth + 1)?;
        let child_length = usize::from(read_u16_at(bytes, value_start).unwrap_or(0));
        if child_length < 6 {
            return Err(invalid_pe(
                "VS_VERSIONINFO child block has an impossible length",
            ));
        }
        let next = value_start
            .checked_add(align4(child_length))
            .filter(|next| *next > value_start && *next <= block_end)
            .ok_or_else(|| invalid_pe("VS_VERSIONINFO child blocks overlap or overflow"))?;
        children.push(child);
        value_start = next;
    }
    Ok(VersionBlock {
        key,
        value,
        children,
    })
}

fn align4(value: usize) -> usize {
    (value + 3) & !3
}

/// Decode a NUL-terminated UTF-16LE string from `bytes`, stopping at the first
/// NUL. Invalid code units become U+FFFD.
fn decode_utf16le_string(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*chunk);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16_lossy(&units)
}

/// Parse `VS_FIXEDFILEINFO` into `(file_version, product_version)` strings.
fn parse_fixed_file_info(value: &[u8]) -> Option<(String, String)> {
    if value.len() < 24 {
        return None;
    }
    let signature = read_u32_at(value, 0)?;
    if signature != 0xFEEF_04BD {
        return None;
    }
    let file_ms = read_u32_at(value, 8)?;
    let file_ls = read_u32_at(value, 12)?;
    let product_ms = read_u32_at(value, 16)?;
    let product_ls = read_u32_at(value, 20)?;
    let format =
        |ms: u32, ls: u32| format!("{}.{}.{}.{}", ms >> 16, ms & 0xFFFF, ls >> 16, ls & 0xFFFF);
    Some((format(file_ms, file_ls), format(product_ms, product_ls)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware::image::FIRMWARE_SIZE;

    /// Path of the official updater used for the integration-style extraction
    /// test. The test is skipped silently when this (dev-machine) path is
    /// absent; it is a read-only static analysis fixture, never executed.
    const OFFICIAL_UPDATER_PATH: &str = "/home/arrendar/Project/EndGameGear鼠标驱动逆向/work/extracted/firmware_updater/Endgame Gear OP1 8k v2 Firmware Updater 1.10.exe";
    /// `sum(FWFILE #140) & 0xFFFFFFFF` for Firmware Updater 1.10.
    const OFFICIAL_FWFILE_140_CHECKSUM32: u32 = 0x0081_D57D; // 8_508_797
    /// SHA-256 of FWFILE #140 in Firmware Updater 1.10.
    const OFFICIAL_FWFILE_140_SHA256: &str =
        "8148ebe9f8d2848abe483aee98df6e42bab341c6a17523bfef0f85f1f66754d0";

    // ------------------------------------------------------------------
    // Synthetic minimal PE32 builder
    // ------------------------------------------------------------------

    #[derive(Clone)]
    enum TestId {
        Named(&'static str),
        Numeric(u32),
    }

    #[derive(Clone)]
    enum TestNode {
        Dir(Vec<(TestId, TestNode)>),
        Blob(Vec<u8>),
    }

    enum ArenaTarget {
        Dir(usize),
        Leaf(usize),
    }

    const RESOURCE_RVA: u32 = 0x1000;
    const HEADERS_SIZE: usize = 0x200;

    fn flatten(
        node: &TestNode,
        dirs: &mut Vec<Vec<(TestId, ArenaTarget)>>,
        leaves: &mut Vec<Vec<u8>>,
    ) -> usize {
        match node {
            TestNode::Dir(entries) => {
                let index = dirs.len();
                dirs.push(Vec::new());
                let mut flat = Vec::new();
                for (id, child) in entries {
                    let target = match child {
                        TestNode::Dir(_) => ArenaTarget::Dir(flatten(child, dirs, leaves)),
                        TestNode::Blob(data) => {
                            let leaf = leaves.len();
                            leaves.push(data.clone());
                            ArenaTarget::Leaf(leaf)
                        }
                    };
                    flat.push((id.clone(), target));
                }
                dirs[index] = flat;
                index
            }
            TestNode::Blob(_) => panic!("resource tree root must be a directory"),
        }
    }

    fn write_u16(buf: &mut [u8], offset: usize, value: u16) {
        buf[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(buf: &mut [u8], offset: usize, value: u32) {
        buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// Serialize a resource tree into a `.rsrc` section image.
    fn build_resource_section(root: &TestNode) -> Vec<u8> {
        let mut dirs = Vec::new();
        let mut leaves = Vec::new();
        flatten(root, &mut dirs, &mut leaves);

        // Directory offsets first.
        let mut dir_offsets = Vec::with_capacity(dirs.len());
        let mut cursor = 0usize;
        for entries in &dirs {
            dir_offsets.push(cursor);
            cursor += 16 + entries.len() * 8;
        }
        // Then data entries.
        let data_entry_offsets: Vec<usize> = leaves
            .iter()
            .enumerate()
            .map(|(index, _)| cursor + index * 16)
            .collect();
        cursor += leaves.len() * 16;
        // Then the resource name strings.
        let mut strings: Vec<(String, usize)> = Vec::new();
        for entries in &dirs {
            for (id, _) in entries {
                if let TestId::Named(name) = id {
                    if !strings.iter().any(|(existing, _)| existing == name) {
                        let text: Vec<u16> = name.encode_utf16().collect();
                        let offset = cursor;
                        cursor += 2 + text.len() * 2;
                        cursor = align4(cursor);
                        strings.push(((*name).to_string(), offset));
                    }
                }
            }
        }
        // Finally the resource payloads.
        let mut blob_offsets = Vec::with_capacity(leaves.len());
        for blob in &leaves {
            blob_offsets.push(cursor);
            cursor += blob.len();
            cursor = align4(cursor);
        }

        let mut section = vec![0u8; cursor];
        for (dir_index, entries) in dirs.iter().enumerate() {
            let base = dir_offsets[dir_index];
            // Named entries must be sorted before numeric ones (PE convention);
            // our parser does not require it but the format does.
            let named_count = entries
                .iter()
                .filter(|(id, _)| matches!(id, TestId::Named(_)))
                .count();
            let id_count = entries.len() - named_count;
            write_u16(&mut section, base + 12, named_count as u16);
            write_u16(&mut section, base + 14, id_count as u16);
            for (entry_index, (id, target)) in entries.iter().enumerate() {
                let entry = base + 16 + entry_index * 8;
                match id {
                    TestId::Named(name) => {
                        let string_offset = strings
                            .iter()
                            .find(|(existing, _)| existing == name)
                            .map(|(_, offset)| *offset)
                            .expect("named resource has a string");
                        write_u32(&mut section, entry, 0x8000_0000 | string_offset as u32);
                    }
                    TestId::Numeric(value) => write_u32(&mut section, entry, *value),
                }
                match target {
                    ArenaTarget::Dir(target_dir) => write_u32(
                        &mut section,
                        entry + 4,
                        0x8000_0000 | dir_offsets[*target_dir] as u32,
                    ),
                    ArenaTarget::Leaf(leaf) => {
                        write_u32(&mut section, entry + 4, data_entry_offsets[*leaf] as u32)
                    }
                }
            }
        }
        for (leaf_index, blob) in leaves.iter().enumerate() {
            let entry = data_entry_offsets[leaf_index];
            let blob_offset = blob_offsets[leaf_index];
            write_u32(&mut section, entry, RESOURCE_RVA + blob_offset as u32);
            write_u32(&mut section, entry + 4, blob.len() as u32);
            write_u32(&mut section, entry + 8, 1252);
            write_u32(&mut section, entry + 12, 0);
        }
        for (name, offset) in &strings {
            let text: Vec<u16> = name.encode_utf16().collect();
            write_u16(&mut section, *offset, text.len() as u16);
            for (index, unit) in text.iter().enumerate() {
                write_u16(&mut section, offset + 2 + index * 2, *unit);
            }
        }
        for (leaf_index, blob) in leaves.iter().enumerate() {
            let offset = blob_offsets[leaf_index];
            section[offset..offset + blob.len()].copy_from_slice(blob);
        }
        section
    }

    /// Wrap a `.rsrc` section image in a minimal but structurally valid PE32.
    fn build_minimal_pe32(resource_section: &[u8]) -> Vec<u8> {
        build_minimal_pe(resource_section, false)
    }

    /// Wrap a `.rsrc` section image in a minimal PE32 (`pe32_plus = false`) or
    /// PE32+ (`pe32_plus = true`) container.
    fn build_minimal_pe(resource_section: &[u8], pe32_plus: bool) -> Vec<u8> {
        let optional_size: usize = if pe32_plus { 240 } else { 224 };
        let data_directory_offset: usize = if pe32_plus { 112 } else { 96 };
        let file_size = HEADERS_SIZE + resource_section.len();
        let mut pe = vec![0u8; file_size];
        // DOS header.
        pe[0] = b'M';
        pe[1] = b'Z';
        write_u32(&mut pe, 0x3C, 0x40);
        // PE signature.
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        let coff = 0x44;
        write_u16(&mut pe, coff, 0x014C); // i386 (also accepted for PE32+ here)
        write_u16(&mut pe, coff + 2, 1); // one section
        write_u16(&mut pe, coff + 16, optional_size as u16);
        write_u16(&mut pe, coff + 18, 0x0102); // executable, 32-bit
        let optional = coff + 20; // 0x58
        write_u16(
            &mut pe,
            optional,
            if pe32_plus {
                OPTIONAL_HEADER_MAGIC_PE32_PLUS
            } else {
                OPTIONAL_HEADER_MAGIC_PE32
            },
        );
        write_u16(&mut pe, optional + 2, 0x014C); // linker version
        if pe32_plus {
            write_u32(&mut pe, optional + 24, 0x0040_0000); // image base (low)
        } else {
            write_u32(&mut pe, optional + 28, 0x0040_0000); // image base
        }
        write_u32(&mut pe, optional + 32, 0x1000); // section alignment
        write_u32(&mut pe, optional + 36, 0x200); // file alignment
        write_u32(&mut pe, optional + 56, 0x1000); // size of image
        write_u32(&mut pe, optional + 60, HEADERS_SIZE as u32); // size of headers
        write_u32(&mut pe, optional + data_directory_offset - 4, 16); // number of RVA and sizes
        let data_directories = optional + data_directory_offset;
        write_u32(&mut pe, data_directories + 16, RESOURCE_RVA);
        write_u32(
            &mut pe,
            data_directories + 20,
            resource_section.len() as u32,
        );
        // Section header.
        let section_header = optional + optional_size;
        pe[section_header..section_header + 5].copy_from_slice(b".rsrc");
        write_u32(&mut pe, section_header + 8, resource_section.len() as u32);
        write_u32(&mut pe, section_header + 12, RESOURCE_RVA);
        write_u32(&mut pe, section_header + 16, resource_section.len() as u32);
        write_u32(&mut pe, section_header + 20, HEADERS_SIZE as u32);
        pe[HEADERS_SIZE..].copy_from_slice(resource_section);
        pe
    }

    /// Build a `VS_VERSIONINFO` string block.
    fn version_block(key: &str, w_type: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
        let mut body = Vec::new();
        for unit in key.encode_utf16() {
            body.extend_from_slice(&unit.to_le_bytes());
        }
        body.extend_from_slice(&[0, 0]);
        while (6 + body.len()) % 4 != 0 {
            body.push(0);
        }
        body.extend_from_slice(value);
        // `wLength` counts the 6-byte header too, so pad the total length to a
        // 4-byte boundary (not just the body).
        while (6 + body.len()) % 4 != 0 {
            body.push(0);
        }
        for child in children {
            body.extend_from_slice(child);
        }
        let w_value_length = if w_type == 1 {
            (value.len() / 2) as u16
        } else {
            value.len() as u16
        };
        let mut block = Vec::with_capacity(6 + body.len());
        block.extend_from_slice(&((6 + body.len()) as u16).to_le_bytes());
        block.extend_from_slice(&w_value_length.to_le_bytes());
        block.extend_from_slice(&w_type.to_le_bytes());
        block.extend_from_slice(&body);
        block
    }

    fn build_version_resource(pairs: &[(&str, &str)]) -> Vec<u8> {
        let mut fixed = [0u8; 52];
        write_u32(&mut fixed, 0, 0xFEEF_04BD);
        write_u32(&mut fixed, 4, 0x0001_0000);
        write_u32(&mut fixed, 8, 0x0001_0001); // FileVersion 1.1
        write_u32(&mut fixed, 12, 0x0000_0000);
        write_u32(&mut fixed, 16, 0x0001_0001); // ProductVersion 1.1
        write_u32(&mut fixed, 20, 0x0000_0000);
        write_u32(&mut fixed, 24, 0x003F_0004); // file flags mask / flags
        let strings: Vec<Vec<u8>> = pairs
            .iter()
            .map(|(key, value)| {
                let mut encoded = Vec::new();
                for unit in value.encode_utf16() {
                    encoded.extend_from_slice(&unit.to_le_bytes());
                }
                encoded.extend_from_slice(&[0, 0]);
                version_block(key, 1, &encoded, &[])
            })
            .collect();
        let string_table = version_block("040904B0", 1, &[], &strings);
        let string_file_info = version_block("StringFileInfo", 1, &[], &[string_table]);
        version_block("VS_VERSION_INFO", 0, &fixed, &[string_file_info])
    }

    fn build_test_pe() -> Vec<u8> {
        let firmware: Vec<u8> = (0..FIRMWARE_SIZE)
            .map(|index| ((index * 7 + 13) & 0xFF) as u8)
            .collect();
        let version = build_version_resource(&[
            ("CompanyName", "Endgame Gear"),
            ("FileDescription", "OP1 8k v2 Firmware Updater"),
            ("FileVersion", "1.1.0.0"),
            ("ProductVersion", "1.1.0.0"),
        ]);
        let root = TestNode::Dir(vec![
            (
                TestId::Named("FWFILE"),
                TestNode::Dir(vec![(
                    TestId::Numeric(140),
                    TestNode::Dir(vec![(TestId::Numeric(2052), TestNode::Blob(firmware))]),
                )]),
            ),
            (
                TestId::Numeric(16),
                TestNode::Dir(vec![(
                    TestId::Numeric(1),
                    TestNode::Dir(vec![(TestId::Numeric(1033), TestNode::Blob(version))]),
                )]),
            ),
        ]);
        build_minimal_pe32(&build_resource_section(&root))
    }

    // ------------------------------------------------------------------
    // Tests
    // ------------------------------------------------------------------

    #[test]
    fn lists_resources_and_extracts_fwfile() {
        let pe_bytes = build_test_pe();
        let pe = PeFile::parse(&pe_bytes).expect("synthetic PE must parse");
        let resources = pe.resources().expect("resource walk");
        assert_eq!(resources.len(), 2, "resources: {resources:?}");

        let firmware = resources
            .iter()
            .find(|r| r.type_id == ResourceId::Named("FWFILE".to_string()))
            .expect("FWFILE resource");
        assert_eq!(firmware.id, ResourceId::Id(140));
        assert_eq!(firmware.language, 2052);
        assert_eq!(firmware.code_page, 1252);
        assert_eq!(firmware.data.len(), FIRMWARE_SIZE);
        assert_eq!(firmware.data.len(), 66_560);

        let extracted = pe.resource_bytes("FWFILE", 140).expect("extract #140");
        assert_eq!(extracted.len(), 66_560);
        let checksum: u32 = extracted
            .iter()
            .fold(0u32, |acc, byte| acc.wrapping_add(u32::from(*byte)));
        assert_eq!(checksum, 0x0081_7E00);

        let version = resources
            .iter()
            .find(|r| r.type_id == ResourceId::Id(16))
            .expect("version resource");
        assert_eq!(version.id, ResourceId::Id(1));
    }

    #[test]
    fn extracts_version_strings() {
        let pe = PeFile::parse(&build_test_pe()).unwrap();
        let pairs = pe.version_strings().unwrap();
        assert_eq!(
            pairs,
            vec![
                ("CompanyName".to_string(), "Endgame Gear".to_string()),
                (
                    "FileDescription".to_string(),
                    "OP1 8k v2 Firmware Updater".to_string()
                ),
                ("FileVersion".to_string(), "1.1.0.0".to_string()),
                ("ProductVersion".to_string(), "1.1.0.0".to_string()),
            ]
        );
        assert_eq!(pe.file_version().unwrap().as_deref(), Some("1.1.0.0"));
        assert_eq!(pe.product_version().unwrap().as_deref(), Some("1.1.0.0"));
        assert_eq!(
            pe.version_value("CompanyName").unwrap().as_deref(),
            Some("Endgame Gear")
        );
        assert_eq!(pe.version_value("NoSuchKey").unwrap(), None);
    }

    #[test]
    fn parses_pe32_plus_resources_too() {
        let firmware: Vec<u8> = (0..FIRMWARE_SIZE)
            .map(|index| ((index * 11 + 3) & 0xFF) as u8)
            .collect();
        let version = build_version_resource(&[("FileVersion", "2.3.0.0")]);
        let root = TestNode::Dir(vec![
            (
                TestId::Named("FWFILE"),
                TestNode::Dir(vec![(
                    TestId::Numeric(140),
                    TestNode::Dir(vec![(
                        TestId::Numeric(2052),
                        TestNode::Blob(firmware.clone()),
                    )]),
                )]),
            ),
            (
                TestId::Numeric(16),
                TestNode::Dir(vec![(
                    TestId::Numeric(1),
                    TestNode::Dir(vec![(TestId::Numeric(1033), TestNode::Blob(version))]),
                )]),
            ),
        ]);
        let pe_bytes = build_minimal_pe(&build_resource_section(&root), true);
        let pe = PeFile::parse(&pe_bytes).expect("PE32+ must parse");
        assert_eq!(pe.resource_bytes("FWFILE", 140).unwrap(), firmware);
        assert_eq!(pe.file_version().unwrap().as_deref(), Some("2.3.0.0"));
    }

    #[test]
    fn firmware_image_helper_extracts_and_validates() {
        let pe_bytes = build_test_pe();
        let image = crate::firmware::firmware_image_from_updater_exe(&pe_bytes)
            .expect("extract firmware image");
        assert_eq!(image.bytes.len(), FIRMWARE_SIZE);
        assert_eq!(image.checksum32, 0x0081_7E00);
        assert_eq!(
            image.sha256,
            "3f3c5af9119447e83c5681bf923810c2de4a2580e0e04454c193c44884eee2d2"
        );
        assert_eq!(image.block_count, 65);
        assert_eq!(image.block_size, 1024);
        assert_eq!(
            image.version, None,
            "PE version is the updater build version, not firmware"
        );
        assert!(image.source.contains("FWFILE #140"));
        image.validate().expect("extracted image must validate");

        // Data that is not a PE or whose FWFILE is not 66_560 bytes panics never.
        assert!(matches!(
            crate::firmware::firmware_image_from_updater_exe(b"not a pe").unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
    }

    #[test]
    fn fixed_file_info_fallback_when_string_table_missing() {
        let mut fixed = [0u8; 52];
        write_u32(&mut fixed, 0, 0xFEEF_04BD);
        write_u32(&mut fixed, 8, 0x0002_0003); // 2.3
        write_u32(&mut fixed, 12, 0x0004_0005); // build 4, revision 5
        write_u32(&mut fixed, 16, 0x0006_0007);
        write_u32(&mut fixed, 20, 0x0008_0009);
        let version = version_block("VS_VERSION_INFO", 0, &fixed, &[]);
        let root = TestNode::Dir(vec![(
            TestId::Numeric(16),
            TestNode::Dir(vec![(
                TestId::Numeric(1),
                TestNode::Dir(vec![(TestId::Numeric(1033), TestNode::Blob(version))]),
            )]),
        )]);
        let pe = PeFile::parse(&build_minimal_pe32(&build_resource_section(&root))).unwrap();
        let pairs = pe.version_strings().unwrap();
        assert_eq!(
            pairs,
            vec![
                ("FileVersion".to_string(), "2.3.4.5".to_string()),
                ("ProductVersion".to_string(), "6.7.8.9".to_string()),
            ]
        );
    }

    #[test]
    fn missing_resource_is_reported_with_type_and_id() {
        let pe = PeFile::parse(&build_test_pe()).unwrap();
        let err = pe.resource_bytes("FWFILE", 141).unwrap_err();
        match &err {
            FirmwareError::ResourceNotFound { kind, id } => {
                assert_eq!(kind, "FWFILE");
                assert_eq!(*id, 141);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(err.to_string().contains("140") || err.to_string().contains("141"));

        let err = pe.resource_bytes("NOPE", 140).unwrap_err();
        assert!(matches!(err, FirmwareError::ResourceNotFound { .. }));
        // Type names are matched case-insensitively, like Windows does.
        assert!(pe.resource_bytes("fwfile", 140).is_ok());
    }

    #[test]
    fn pe_without_resource_section_has_no_resources() {
        let section = build_resource_section(&TestNode::Dir(Vec::new()));
        let mut pe_bytes = build_minimal_pe32(&section);
        // Zero the resource data directory entry.
        let optional = 0x44 + 20;
        write_u32(&mut pe_bytes, optional + 96 + 16, 0);
        write_u32(&mut pe_bytes, optional + 96 + 20, 0);
        let pe = PeFile::parse(&pe_bytes).unwrap();
        assert!(pe.resources().unwrap().is_empty());
        assert!(pe.version_strings().unwrap().is_empty());
        assert!(matches!(
            pe.resource_bytes("FWFILE", 140).unwrap_err(),
            FirmwareError::ResourceNotFound { .. }
        ));
    }

    #[test]
    fn rejects_non_pe_inputs_without_panicking() {
        assert!(matches!(
            PeFile::parse(&[]).unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
        assert!(matches!(
            PeFile::parse(b"this is definitely not a PE file").unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
        assert!(matches!(
            PeFile::parse(&[0x4D, 0x5A, 0, 0]).unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
        let mut bad_offset = vec![0u8; 0x100];
        bad_offset[0] = b'M';
        bad_offset[1] = b'Z';
        write_u32(&mut bad_offset, 0x3C, 0xFFFF_FFF0);
        assert!(matches!(
            PeFile::parse(&bad_offset).unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
        // MZ header with a truncated PE signature.
        let mut truncated = vec![0u8; 0x40];
        truncated[0] = b'M';
        truncated[1] = b'Z';
        write_u32(&mut truncated, 0x3C, 0x40);
        assert!(matches!(
            PeFile::parse(&truncated).unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
    }

    #[test]
    fn rejects_corrupt_resource_directory_without_panicking() {
        let pe_bytes = build_test_pe();
        // Point the resource data directory at an RVA that no section maps.
        let mut broken = pe_bytes.clone();
        let optional = 0x44 + 20;
        write_u32(&mut broken, optional + 96 + 16, 0xDEAD_0000);
        let pe = PeFile::parse(&broken).unwrap();
        assert!(matches!(
            pe.resources().unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));

        // Resource directory size larger than the file.
        let mut broken = pe_bytes.clone();
        write_u32(&mut broken, optional + 96 + 20, 0x7FFF_FFFF);
        let pe = PeFile::parse(&broken).unwrap();
        assert!(matches!(
            pe.resources().unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));

        // Section raw data extending past EOF is rejected at parse time.
        let mut broken = pe_bytes;
        let section_header = 0x58 + 224;
        write_u32(&mut broken, section_header + 16, 0x7FFF_FFFF);
        assert!(matches!(
            PeFile::parse(&broken).unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
    }

    #[test]
    fn corrupt_version_block_is_an_error_not_a_panic() {
        let mut version = build_version_resource(&[("FileVersion", "1.1.0.0")]);
        version.truncate(version.len() / 2);
        let root = TestNode::Dir(vec![(
            TestId::Numeric(16),
            TestNode::Dir(vec![(
                TestId::Numeric(1),
                TestNode::Dir(vec![(TestId::Numeric(1033), TestNode::Blob(version))]),
            )]),
        )]);
        let pe = PeFile::parse(&build_minimal_pe32(&build_resource_section(&root))).unwrap();
        assert!(matches!(
            pe.version_strings().unwrap_err(),
            FirmwareError::InvalidPe(_)
        ));
    }

    #[test]
    fn resource_id_helpers() {
        assert_eq!(ResourceId::Id(140).as_id(), Some(140));
        assert_eq!(ResourceId::Id(140).as_name(), None);
        assert_eq!(ResourceId::Named("FWFILE".into()).as_name(), Some("FWFILE"));
        assert!(ResourceId::Named("FWFILE".into()).matches_name("fwfile"));
        assert!(!ResourceId::Named("FWFILE".into()).matches_id(140));
        assert!(ResourceId::Id(140).matches_id(140));
        assert_eq!(ResourceId::Id(140).to_string(), "#140");
        assert_eq!(ResourceId::Named("FWFILE".into()).to_string(), "FWFILE");
    }

    /// Static, read-only extraction of the real `FWFILE #140` payload from the
    /// locally archived official updater. Never executes the executable.
    #[test]
    fn extracts_fwfile_140_from_official_updater() {
        let path = std::path::Path::new(OFFICIAL_UPDATER_PATH);
        if !path.exists() {
            eprintln!(
                "skipping official-updater test: {} is not present on this machine",
                path.display()
            );
            return;
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("skipping official-updater test: cannot read exe: {error}");
                return;
            }
        };
        println!("official updater: {} bytes", bytes.len());
        let pe = PeFile::parse(&bytes).expect("official updater must be a valid PE32");
        let resources = pe.resources().expect("resource walk");
        let fwfile_ids: Vec<u32> = resources
            .iter()
            .filter(|r| r.type_id == ResourceId::Named("FWFILE".to_string()))
            .filter_map(|r| r.id.as_id())
            .collect();
        println!("FWFILE resource IDs: {fwfile_ids:?}");
        assert_eq!(fwfile_ids, vec![133, 135, 137, 140, 142, 143]);

        let firmware = pe
            .resource_bytes("FWFILE", FWFILE_OFFICIAL_RESOURCE_ID)
            .expect("FWFILE #140 must exist");
        let checksum: u32 = firmware
            .iter()
            .fold(0u32, |acc, byte| acc.wrapping_add(u32::from(*byte)));
        let sha256 = {
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(&firmware);
            digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let file_version = pe.file_version().expect("version parse");
        let product_version = pe.product_version().expect("version parse");
        println!(
            "FWFILE #140: {} bytes, checksum32=0x{checksum:08X} ({checksum}), sha256={sha256}",
            firmware.len()
        );
        println!(
            "VS_VERSION_INFO: FileVersion={file_version:?} ProductVersion={product_version:?}"
        );

        assert_eq!(firmware.len(), 66_560);
        assert_eq!(firmware.len(), FIRMWARE_SIZE);
        assert_eq!(checksum, OFFICIAL_FWFILE_140_CHECKSUM32);
        assert_eq!(sha256, OFFICIAL_FWFILE_140_SHA256);
        assert_eq!(file_version.as_deref(), Some("1.1.0.0"));
        assert_eq!(product_version.as_deref(), Some("1.1.0.0"));

        // The high-level helper (used by the GUI update dialog) must produce the
        // same validated image from the same executable.
        let image = crate::firmware::firmware_image_from_updater_exe(&bytes)
            .expect("extract firmware image from official updater");
        assert_eq!(image.bytes.len(), 66_560);
        assert_eq!(image.checksum32, OFFICIAL_FWFILE_140_CHECKSUM32);
        assert_eq!(image.sha256, OFFICIAL_FWFILE_140_SHA256);
        assert_eq!(image.block_count, 65);
        image.validate().unwrap();
    }
}
