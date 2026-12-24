//! Builds the model catalog from the user's own firmware file: a `.hxf`, or the L6IA archive inside
//! it. The output matches `tools/catalog/hxs_catalog.py`.
//!
//! The firmware layouts and addresses, and `extract/real_names.tsv`, come from HXtra
//! (Copyright (C) 2026 Derek Bui, GPL-3.0-or-later).

use std::collections::HashMap;

use md5::{Digest, Md5};

use crate::catalog::{Catalog, Choice, Folder, FolderItem, Generator, Hxtra, Model, Param, ParamKind, ROLE_CAPTURE, ROLE_CAPTURE_SLOT, Source};
use crate::{Error, Result};

const GENERATOR: &str = "hxtra-editor";
const REAL_NAMES: &str = include_str!("extract/real_names.tsv");
/// The largest L6IA archive accepted out of a `.hxf`.
const ARCHIVE_LIMIT: usize = 256 << 20;
const ENTRY_HEADER: usize = 0x24;
const SUB_HEADER: usize = 0x200;
const DATABASE_MAGIC: u32 = 0x4023245e;
const APPLICATION_MAGIC: u32 = 0x230b0c5e;
const CATEGORY_RECORD: u32 = 0x2C;
const NAME_LEN: u32 = 0x11;
const ITEM_LEN: u32 = 48;
const TABLE1_ROW: u32 = 12;
const TABLE2_ROW: u32 = 44;
const BROWSER_SLOTS: u32 = 76;
/// The most records one firmware table is believed to hold.
const TABLE_LIMIT: u32 = 0x4000;

/// Where one product's main application (Entry 0, firmware 3.80.0) keeps its tables.
struct Device {
    product: &'static str,
    code_segment: u32,
    table1_base: u32,
    table1_count: u32,
    table2_base: u32,
    table2_count: u32,
    browser_pointers: u32,
    browser_counts: u32,
    folder_names: u32,
    /// Address and number of the browser's category records, where known.
    categories: Option<(u32, u32)>,
}

const DEVICES: [Device; 2] = [
    Device {
        product: "HX Stomp",
        code_segment: 0x28d8fa80,
        table1_base: 0x28e01c08,
        table1_count: 0x28e01c74,
        table2_base: 0x28de8fd4,
        table2_count: 0x28de8f30,
        browser_pointers: 0x28e3e00c,
        browser_counts: 0x28e3e13c,
        folder_names: 0x28e3e2b8,
        categories: Some((0x28e285d4, 19)),
    },
    Device {
        product: "HX Stomp XL",
        code_segment: 0x28d92230,
        table1_base: 0x28e07d28,
        table1_count: 0x28e07d94,
        table2_base: 0x28def014,
        table2_count: 0x28deef70,
        browser_pointers: 0x28e44774,
        browser_counts: 0x28e448a4,
        folder_names: 0x28e44a20,
        categories: None,
    },
];

/// A stock file known by its MD5: device ID and firmware version as presets store it.
struct Stock {
    md5: &'static str,
    device_id: u64,
    firmware: u64,
}

const KNOWN_STOCK: [Stock; 1] = [Stock { md5: "a2cd8f4ae56f49415380270ebc484bf1", device_id: 0x210006, firmware: 0x0380_0000 }];

/// The catalog of `firmware`. With the `stock` file it was built from, what HXtra adds is marked
/// and the firmware version is known.
pub fn catalog(firmware: &[u8], stock: Option<&[u8]>) -> Result<Catalog> {
    let mut read = read_firmware(firmware)?;
    let file_md5 = hex(&Md5::digest(firmware));
    let stock_md5 = match stock {
        Some(bytes) => Some(hex(&Md5::digest(bytes))),
        None => KNOWN_STOCK.iter().any(|s| s.md5 == file_md5).then(|| file_md5.clone()),
    };
    let known = KNOWN_STOCK.iter().find(|s| Some(s.md5) == stock_md5.as_deref());
    if let Some(bytes) = stock {
        let original = read_firmware(bytes).map_err(|e| bad(format!("the stock file: {e}")))?;
        if original.product != read.product {
            return Err(bad(format!("the stock file is for the {}, the firmware for the {}", original.product, read.product)));
        }
        mark_hxtra(&mut read.models, &original.models);
    }
    mark_roles(&mut read.models);
    let device_id = match (firmware.get(..4), firmware.get(12..16)) {
        (Some(b"FORM"), Some(b"HEAD")) => Some(u64::from(be32(firmware, 28)?)),
        _ => known.map(|s| s.device_id),
    };
    let source = Source {
        md5: file_md5,
        product: Some(read.product.to_owned()),
        device_id,
        firmware: known.map(|s| s.firmware),
        stock_md5,
        hxtra: stock.map(|_| Hxtra { features: None }),
    };
    let generator = Generator { tool: GENERATOR.to_owned(), version: env!("CARGO_PKG_VERSION").to_owned() };
    Catalog::new(Some(generator), source, read.models, read.browser)
}

struct Firmware {
    product: &'static str,
    models: Vec<Model>,
    browser: Vec<Folder>,
}

fn read_firmware(file: &[u8]) -> Result<Firmware> {
    let archive = archive(file)?;
    let application = Application::new(entry(&archive, 0)?)?;
    let database = Database::new(entry(&archive, 3)?)?;
    let table1 = application.table1()?;
    let table2 = application.table2()?;
    let real_names: HashMap<&str, &str> = REAL_NAMES.lines().filter_map(|l| l.split_once('\t')).collect();
    let mut models = database.models(&table1, &table2, &real_names)?;
    models.sort_by_key(|m| m.preset_id);
    let presets = table1.iter().map(|(&name, &(preset, _))| (name, preset)).collect();
    Ok(Firmware { product: application.device.product, models, browser: application.browser(&presets)? })
}

fn bad(what: impl Into<String>) -> Error {
    Error::Catalog(what.into())
}

fn truncated() -> Error {
    bad("the firmware file ends before the data it describes")
}

fn slice(data: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len).and_then(|end| data.get(at..end)).ok_or_else(truncated)
}

fn array<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N]> {
    slice(data, at, N)?.try_into().map_err(|_| truncated())
}

fn le32(data: &[u8], at: usize) -> Result<u32> {
    array(data, at).map(u32::from_le_bytes)
}

fn be32(data: &[u8], at: usize) -> Result<u32> {
    array(data, at).map(u32::from_be_bytes)
}

fn latin1(data: &[u8]) -> String {
    data.iter().map(|&b| char::from(b)).collect()
}

/// The text up to the first NUL.
fn cstr(data: &[u8]) -> String {
    latin1(data.split(|&b| b == 0).next().unwrap_or_default())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The L6IA archive: the file itself, or the compressed `data` chunk of a `.hxf`.
fn archive(file: &[u8]) -> Result<Vec<u8>> {
    match (file.get(..4), file.get(8..12)) {
        (Some(b"L6IA"), _) => Ok(file.to_vec()),
        (Some(b"FORM"), Some(b"L6FF")) => {
            let mut at = 12;
            while at < file.len() {
                let size = be32(file, at + 4)? as usize;
                let body = slice(file, at + 8, size)?;
                if slice(file, at, 4)? == b"data" {
                    let unpacked = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(body, ARCHIVE_LIMIT);
                    return unpacked.map_err(|_| bad("the firmware file is damaged (its data does not decompress)"));
                }
                at += 8 + size + (size & 1);
            }
            Err(bad("the firmware file has no data section"))
        }
        _ => Err(bad("this is not an HX Stomp firmware file (.hxf)")),
    }
}

/// Entry `index` of the archive, with each 32-bit word byte-swapped into little-endian.
fn entry(archive: &[u8], index: usize) -> Result<Vec<u8>> {
    if archive.get(..4) != Some(b"L6IA".as_slice()) {
        return Err(bad("the firmware file holds no L6IA archive"));
    }
    if be32(archive, 0x14)? as usize <= index {
        return Err(bad(format!("the firmware file has no entry {index}")));
    }
    let mut at = 0x18;
    for position in 0..=index {
        if slice(archive, at + 4, 4)? != [0x03, 0x80, 0x00, 0x00] {
            return Err(bad(format!("unexpected layout at archive entry {position}")));
        }
        let length = (be32(archive, at + 0x10)? as usize).checked_mul(4).ok_or_else(truncated)?;
        if position == index {
            let payload = length.checked_sub(SUB_HEADER).ok_or_else(truncated)?;
            let mut out = slice(archive, at + ENTRY_HEADER + SUB_HEADER, payload)?.to_vec();
            out.chunks_exact_mut(4).for_each(<[u8]>::reverse);
            return Ok(out);
        }
        at = at.checked_add(ENTRY_HEADER + length).ok_or_else(truncated)?;
    }
    Err(truncated())
}

struct Segment {
    offset: usize,
    length: usize,
    address: u32,
}

/// The Cortex-M4 application (Entry 0), read by virtual address.
struct Application {
    image: Vec<u8>,
    segments: Vec<Segment>,
    device: &'static Device,
}

impl Application {
    fn new(image: Vec<u8>) -> Result<Self> {
        let header = (le32(&image, 0)?, le32(&image, 4)? as usize, le32(&image, 12)?, le32(&image, 16)?);
        if header != (APPLICATION_MAGIC, image.len(), 2, 7) {
            return Err(bad("unexpected application header: only firmware 3.80.0 is supported"));
        }
        let mut segments = Vec::new();
        let mut at = 0x34;
        for _ in 0..7 {
            let (length, address, next) = (le32(&image, at)? as usize, le32(&image, at + 4)?, le32(&image, at + 8)? as usize);
            if at.checked_add(12).and_then(|a| a.checked_add(length)) != Some(next) {
                return Err(bad("the application's segments do not line up"));
            }
            segments.push(Segment { offset: at + 12, length, address });
            at = next;
        }
        let code = segments[6].address;
        let device = DEVICES.iter().find(|d| d.code_segment == code).ok_or_else(|| bad("this is not HX Stomp or HX Stomp XL firmware 3.80.0"))?;
        Ok(Self { image, segments, device })
    }

    fn read(&self, address: u32, length: u32) -> Result<&[u8]> {
        let end = u64::from(address) + u64::from(length);
        let segment = self.segments.iter().find(|s| s.address <= address && end <= u64::from(s.address) + s.length as u64);
        let segment = segment.ok_or_else(|| bad(format!("address {address:#x} is not in the application: only firmware 3.80.0 is supported")))?;
        slice(&self.image, segment.offset + (address - segment.address) as usize, length as usize)
    }

    fn word(&self, address: u32) -> Result<u32> {
        le32(self.read(address, 4)?, 0)
    }

    /// The immediate of the Thumb-2 `movw` at `address`: how the code states a table's length.
    fn count(&self, address: u32) -> Result<u32> {
        let code = self.read(address, 4)?;
        let (first, second) = (u16::from_le_bytes(array(code, 0)?), u16::from_le_bytes(array(code, 2)?));
        if first & 0xfbf0 != 0xf240 || second & 0x8000 != 0 {
            return Err(bad(format!("no table length at {address:#x}: only firmware 3.80.0 is supported")));
        }
        let (first, second) = (u32::from(first), u32::from(second));
        Ok((first & 0xf) << 12 | ((first >> 10) & 1) << 11 | ((second >> 12) & 7) << 8 | (second & 0xff))
    }

    fn table(&self, base: u32, count: u32, row: u32) -> Result<std::slice::ChunksExact<'_, u8>> {
        if count > TABLE_LIMIT {
            return Err(bad(format!("a table claims {count} records")));
        }
        Ok(self.read(base, row * count)?.chunks_exact(row as usize))
    }

    /// Name index to preset ID and DSP cost.
    fn table1(&self) -> Result<HashMap<u32, (u64, u64)>> {
        let rows = self.table(self.word(self.device.table1_base)?, self.count(self.device.table1_count)?, TABLE1_ROW)?;
        rows.map(|r| Ok((le32(r, 0)?, (u64::from(u16::from_le_bytes(array(r, 4)?)), u64::from(le32(r, 8)?))))).collect()
    }

    /// Name index to the short title the Edit view shows.
    fn table2(&self) -> Result<HashMap<u32, String>> {
        let rows = self.table(self.word(self.device.table2_base)?, self.count(self.device.table2_count)?, TABLE2_ROW)?;
        rows.map(|r| Ok((le32(r, 0)?, cstr(slice(r, 4, 16)?)))).collect()
    }

    /// The model browser: categories, their folders and items, in the unit's order.
    fn browser(&self, presets: &HashMap<u32, u64>) -> Result<Vec<Folder>> {
        let categories = match self.device.categories {
            Some((base, count)) => (0..count).map(|c| self.read(base + CATEGORY_RECORD * c, NAME_LEN).map(cstr)).collect::<Result<Vec<_>>>()?,
            None => Vec::new(),
        };
        let mut folders = Vec::new();
        for slot in 0..BROWSER_SLOTS {
            let (category, folder) = (slot / 4, slot % 4);
            let (pointer, count) = (self.word(self.device.browser_pointers + 4 * slot)?, self.word(self.device.browser_counts + 4 * slot)?);
            if pointer == 0 || count == 0 {
                continue;
            }
            let items = self
                .table(pointer, count, ITEM_LEN)?
                .map(|item| {
                    let (kind, name, cab) = (le32(item, 0)?, le32(item, 4)?, le32(item, 8)? as i32);
                    Ok(FolderItem {
                        title: cstr(slice(item, 14, NAME_LEN as usize)?),
                        kind: u64::from(kind),
                        model: presets.get(&name).copied(),
                        cab: u32::try_from(cab).ok().and_then(|c| presets.get(&c).copied()),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            folders.push(Folder {
                category: categories.get(category as usize).cloned(),
                category_index: u64::from(category),
                folder: cstr(self.read(self.device.folder_names + 104 * category + 26 * folder, 26)?),
                folder_index: u64::from(folder),
                items,
            });
        }
        Ok(folders)
    }
}

/// A value of a model's or parameter's metadata.
enum Meta {
    Text(String),
    Number(u32),
}

impl Meta {
    fn text(&self) -> Option<&str> {
        match self {
            Meta::Text(t) => Some(t),
            Meta::Number(_) => None,
        }
    }

    fn label(&self) -> String {
        match self {
            Meta::Text(t) => t.clone(),
            Meta::Number(n) => n.to_string(),
        }
    }
}

type Metadata = HashMap<String, Meta>;

fn text<'a>(meta: &'a Metadata, key: &str) -> Option<&'a str> {
    meta.get(key).and_then(Meta::text)
}

/// The model database (Entry 3): a string table and the models that index into it.
struct Database {
    data: Vec<u8>,
    strings: Vec<String>,
}

impl Database {
    fn new(data: Vec<u8>) -> Result<Self> {
        if le32(&data, 0)? != DATABASE_MAGIC {
            return Err(bad("unexpected model database header"));
        }
        let table = le32(&data, 12)? as usize;
        let count = le32(&data, table)? as usize;
        let records = table.checked_add(8).ok_or_else(truncated)?;
        let text_base = count.checked_mul(12).and_then(|n| records.checked_add(n)).filter(|&n| n <= data.len()).ok_or_else(truncated)?;
        let strings = (0..count)
            .map(|i| {
                let (offset, length) = (le32(&data, records + 12 * i)? as usize, le32(&data, records + 12 * i + 8)? as usize);
                Ok(latin1(slice(&data, text_base.checked_add(offset).ok_or_else(truncated)?, length)?))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { data, strings })
    }

    fn string(&self, index: u32) -> Result<&str> {
        self.strings.get(index as usize).map(String::as_str).ok_or_else(|| bad(format!("string {index} is not in the model database")))
    }

    fn metadata(&self, count: u32, at: u32) -> Result<Metadata> {
        (0..count as usize)
            .map(|k| {
                let at = at as usize + 12 * k;
                let (key, kind, value) = (le32(&self.data, at)?, le32(&self.data, at + 4)?, le32(&self.data, at + 8)?);
                let value = match (kind, self.strings.get(value as usize)) {
                    (7, Some(s)) => Meta::Text(s.clone()),
                    _ => Meta::Number(value),
                };
                Ok((self.string(key)?.to_owned(), value))
            })
            .collect()
    }

    fn models(&self, table1: &HashMap<u32, (u64, u64)>, table2: &HashMap<u32, String>, real_names: &HashMap<&str, &str>) -> Result<Vec<Model>> {
        let (table, count) = (le32(&self.data, 24)? as usize, le32(&self.data, 28)? as usize);
        let mut models = Vec::new();
        for i in 0..count {
            let record = slice(&self.data, i.checked_mul(56).and_then(|n| n.checked_add(table)).ok_or_else(truncated)?, 56)?;
            let word = |n: usize| le32(record, 4 * n);
            let name_index = word(2)?;
            let Some(&(preset_id, cost)) = table1.get(&name_index) else { continue };
            let meta = self.metadata(word(0)?, word(1)?)?;
            let display_name = text(&meta, "displayName").unwrap_or_default();
            let visible = text(&meta, "displayParamCount").and_then(|n| n.parse::<usize>().ok());
            models.push(Model {
                preset_id,
                model_id: u64::from(word(3)?),
                name: self.string(name_index)?.to_owned(),
                title: table2.get(&name_index).filter(|t| !t.is_empty()).map_or_else(|| display_name.to_owned(), Clone::clone),
                stock_title: Some(display_name.to_owned()).filter(|n| !n.is_empty()),
                real_name: real_names.get(display_name).map(|&n| n.to_owned()),
                category: text(&meta, "category").map(str::to_owned),
                subcategory: text(&meta, "subcategory").map(str::to_owned),
                legacy: (text(&meta, "legacy") == Some("1")).then_some(true),
                dsp_cost: Some(cost),
                hxtra_added: None,
                role: None,
                params: self.params(word(7)?, word(11)?, visible)?,
            });
        }
        Ok(models)
    }

    /// A model's parameters in slot order, the order a preset stores their values in.
    fn params(&self, count: u32, at: u32, visible: Option<usize>) -> Result<Vec<Param>> {
        let mut records = (0..count as usize)
            .map(|i| slice(&self.data, at as usize + 32 * i, 32))
            .collect::<Result<Vec<_>>>()?;
        records.sort_by_key(|r| le32(r, 16).unwrap_or_default());
        records.into_iter().enumerate().map(|(rank, r)| self.param(r, rank, visible)).collect()
    }

    fn param(&self, record: &[u8], rank: usize, visible: Option<usize>) -> Result<Param> {
        let word = |n: usize| le32(record, 4 * n);
        let meta = self.metadata(word(0)?, word(1)?)?;
        let name = self.string(word(2)?)?.to_owned();
        let kind = match word(3)? {
            1 => ParamKind::Bool,
            2 => ParamKind::Int,
            3 => ParamKind::Float,
            6 => ParamKind::Data,
            other => return Err(bad(format!("parameter {name} has an unknown type {other}"))),
        };
        let number = |bits: u32| match kind {
            ParamKind::Int | ParamKind::Bool | ParamKind::List => f64::from(bits as i32),
            ParamKind::Float | ParamKind::Data => f64::from(f32::from_bits(bits)),
        };
        let mut choices: Vec<Choice> = meta
            .iter()
            .filter(|(key, _)| !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()))
            .filter_map(|(key, value)| key.parse().ok().map(|k| Choice { value: k, label: value.label() }))
            .collect();
        choices.sort_by_key(|c| c.value);
        if kind == ParamKind::Bool && choices.is_empty() && (meta.contains_key("true") || meta.contains_key("false")) {
            let label = |key: &str, default: &str| meta.get(key).map_or_else(|| default.to_owned(), Meta::label);
            choices = vec![Choice { value: 0, label: label("false", "Off") }, Choice { value: 1, label: label("true", "On") }];
        }
        let display = text(&meta, "displayType");
        let (min, max) = match kind {
            ParamKind::Bool => (0.0, 1.0),
            _ => (number(word(5)?), number(word(6)?)),
        };
        Ok(Param {
            index: rank,
            slot: u64::from(word(4)?),
            title: text(&meta, "displayName").filter(|t| !t.is_empty()).unwrap_or(&name).to_owned(),
            short_title: text(&meta, "displayNameShort").filter(|t| !t.is_empty()).map(str::to_owned),
            kind: match (kind, display) {
                (ParamKind::Int, Some("list" | "List" | "dynamicList")) => ParamKind::List,
                _ => kind,
            },
            min,
            max,
            default: number(word(7)?),
            unit: text(&meta, "units").map(str::to_owned),
            display: display.map(str::to_owned),
            choices: Some(choices).filter(|c| !c.is_empty()),
            visible: kind != ParamKind::Data && visible.is_none_or(|n| rank < n),
            sync: text(&meta, "sync") == Some("1"),
            hxtra_added: None,
            role: None,
            name,
        })
    }
}

/// Mark the models and parameters the stock firmware lacks.
fn mark_hxtra(models: &mut [Model], stock: &[Model]) {
    let by_name: HashMap<&str, &Model> = stock.iter().map(|m| (m.name.as_str(), m)).collect();
    for m in models {
        let original = by_name.get(m.name.as_str());
        m.hxtra_added = Some(original.is_none());
        for p in &mut m.params {
            p.hxtra_added = Some(original.is_some_and(|o| o.params.iter().all(|s| s.name != p.name)));
        }
    }
}

/// HXtra's NAM A2 Lite sits in the distortion category; its Model knob picks the User IR slot
/// holding the capture.
fn mark_roles(models: &mut [Model]) {
    for m in models.iter_mut().filter(|m| m.name == "HD2_DistNAMLite") {
        m.role = Some(ROLE_CAPTURE.to_owned());
        for p in m.params.iter_mut().filter(|p| p.name == "Model" || p.title == "Model") {
            p.role = Some(ROLE_CAPTURE_SLOT.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(file: &[u8]) -> String {
        catalog(file, None).map(|_| String::new()).unwrap_or_else(|e| e.to_string())
    }

    #[test]
    fn a_file_that_is_not_firmware_is_refused() {
        assert_eq!(refusal(b"RIFF....WAVE"), "catalog: this is not an HX Stomp firmware file (.hxf)");
        assert_eq!(refusal(b""), "catalog: this is not an HX Stomp firmware file (.hxf)");
    }

    #[test]
    fn a_cut_or_damaged_file_is_an_error() {
        assert!(refusal(b"L6IA").contains("ends before"));
        assert!(refusal(b"FORM\0\0\0\x10L6FFdata\0\0\0\x04junk").contains("does not decompress"));
        assert!(refusal(b"FORM\0\0\0\x10L6FFdata\0\0\xff\xffjunk").contains("ends before"));
    }
}
