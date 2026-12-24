//! The HX Stomp's editor and librarian services, as HX Edit uses them.
//! Reads, plus the writes a restore needs: [`Stomp::upload_preset`],
//! [`Stomp::write_globals`], [`Stomp::upload_ir`], [`Stomp::delete_ir`] and
//! [`Stomp::write_favorite`].

use std::time::Duration;

use rmpv::Value;
use sha2::{Digest, Sha256};

use crate::link::Link;
use crate::msg::{self, empty_map, int_map};
use crate::preset::PresetFile;
use crate::session::{ChannelId, Port, Session};
use crate::{Error, Result};

pub const EDITOR: Port = Port { local: 0x1000, remote: 0x03ED, service: 6 };
pub const LIBRARIAN: Port = Port { local: 0x1001, remote: 0x03EF, service: 2 };
pub const NOTIFY: Port = Port { local: 0x1002, remote: 0x03F0, service: 4 };

pub const MAX_PRESET_NAME: usize = 16;
pub const MAX_PRESET_FILE: usize = 0xFFFF;

const PRESET_LOAD_TIMEOUT: Duration = Duration::from_secs(10);
const NOTE_PRESET_LOADED: u64 = 4;
const NOTE_PAYLOAD: u64 = 0x6a;

pub(crate) mod editor_cmd {
    pub const LOAD_PRESET: u8 = 0x14;
    pub const EDIT_BUFFER: u8 = 0x16;
    pub const CURRENT_PRESET: u8 = 0x17;
    pub const SET_SETTING: u8 = 0x19;
    pub const SET_PARAMETER: u8 = 0x1e;
    pub const SAVE_PRESET: u8 = 0x47;
    pub const SET_BLOCK_ENABLED: u8 = 0x29;
    pub const SELECT_SNAPSHOT: u8 = 0x58;
    pub const GLOBALS: u8 = 0x55;
    pub const GLOBALS_WRITE: u8 = 0x56;
    pub const SAVE_FAVORITE: u8 = 0x77;
    pub const REMOVE_BLOCK: u8 = 0x1c;
    pub const PUT_BLOCK: u8 = 0x27;
    pub const CHANGE_MODEL: u8 = 0x28;
    pub const MOVE_BLOCK: u8 = 0x2b;
    pub const SELECT_BLOCK: u8 = 0x4e;
    pub const ASSIGN_CONTROLLER: u8 = 0x25;
    pub const ASSIGN_BYPASS: u8 = 0x38;
    pub const CONTROLLER_MIN: u8 = 0x41;
    pub const CONTROLLER_MAX: u8 = 0x42;
    pub const SNAPSHOT_BYPASS: u8 = 0x66;
    pub const SNAPSHOT_NAME: u8 = 0x59;
    pub const MOVE_SPLIT: u8 = 0x2e;
    pub const MOVE_JOIN: u8 = 0x2f;
    pub const SNAPSHOT_COLOR: u8 = 0x62;
    pub const FOOTSWITCH_LABEL: u8 = 0x3b;
    pub const FOOTSWITCH_COLOR: u8 = 0x3d;
}

/// A controller source as `0x25` names it (captures 23..26; preset section 4 is indexed by it):
/// 0 none, 1 EXP 1, 2 EXP 2, 3..7 FS1..FS5 (the unit answers with footswitch 0..4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerSource {
    None,
    Exp1,
    Exp2,
    /// FS1..FS5 as 0..4.
    Footswitch(u8),
}

impl ControllerSource {
    fn code(self) -> (u64, u64) {
        match self {
            ControllerSource::None => (0, 0),
            ControllerSource::Exp1 => (1, 4),
            ControllerSource::Exp2 => (2, 4),
            ControllerSource::Footswitch(n) => (3 + u64::from(n.min(4)), 4),
        }
    }
}

/// HXtra's virtual footswitches FS6..FS10 are MIDI CC 20..24 (HXtra long-press.md).
pub const VIRTUAL_FOOTSWITCH_CC: std::ops::RangeInclusive<u64> = 20..=24;

pub const MAX_SNAPSHOT_NAME: usize = 10;

/// The preset list in a new order, as HX Edit sends it to librarian 0x02 (capture 24): an array16
/// of `{u16 file id: {0x6d: name with NUL, 0x7b: bool, 0x7c: bool, 0x7d: u32}}`, those widths
/// even for small values.
pub fn setlist_blob(order: &[PresetEntry]) -> Vec<u8> {
    let mut out = vec![0xdc];
    out.extend_from_slice(&(order.len() as u16).to_be_bytes());
    for e in order {
        out.extend_from_slice(&[0x81, 0xcd]);
        out.extend_from_slice(&(e.file_id as u16).to_be_bytes());
        out.extend_from_slice(&[0x84, key::NAME as u8]);
        msg::write_raw_str(&mut out, format!("{}\0", e.name).as_bytes());
        for (k, v) in [(0x7b, e.flags.flag_7b), (0x7c, e.flags.flag_7c)] {
            out.extend_from_slice(&[k, if v.unwrap_or(false) { 0xc3 } else { 0xc2 }]);
        }
        out.extend_from_slice(&[0x7d, 0xce]);
        out.extend_from_slice(&(e.flags.flag_7d.unwrap_or(0) as u32).to_be_bytes());
    }
    out
}

/// The slot the preset at `slot` of `before` holds in `after`, when the reordering moved it.
pub fn moved_slot(before: &[PresetEntry], after: &[PresetEntry], slot: usize) -> Option<usize> {
    let file_id = before.iter().find(|p| p.slot == slot)?.file_id;
    after.iter().find(|p| p.file_id == file_id).map(|p| p.slot).filter(|&new| new != slot)
}

pub(crate) mod librarian_cmd {
    pub const SETLISTS: u8 = 0x00;
    pub const PRESET_LIST: u8 = 0x01;
    pub const SETLIST_WRITE: u8 = 0x02;
    pub const PRESET_FILE: u8 = 0x04;
    pub const PRESET_UPLOAD: u8 = 0x08;
    pub const IR_UPLOAD: u8 = 0x09;
    pub const IR_DATA: u8 = 0x0b;
    pub const IR_INFO: u8 = 0x0c;
    pub const IR_LIST: u8 = 0x0d;
    pub const IR_DELETE: u8 = 0x0f;
    pub const FAVORITE_LIST: u8 = 0x70;
    pub const FAVORITE: u8 = 0x71;
    pub const FAVORITE_WRITE: u8 = 0x72;
    pub const FAVORITE_DELETE: u8 = 0x74;
    pub const BATCH_END: u8 = 0xfe;
    pub const BATCH_BEGIN: u8 = 0xff;
}

pub(crate) mod key {
    pub const SETLIST: u64 = 0x6b;
    pub const PRESET: u64 = 0x6c;
    pub const NAME: u64 = 0x6d;
    pub const IR_INDEX: u64 = 0x70;
    pub const LIST_MD5: u64 = 0x68;
    pub const FAVORITE_NEW: u64 = 0x1f;
    pub const FORMAT: u64 = 0x65;
    pub const FAVORITE_INDEX: u64 = 0x76;
    pub const MODIFIED: u64 = 0x75;
    /// The blob of an upload: a preset file (librarian 0x08) or global settings (editor 0x56).
    pub const PRESET_DATA: u64 = 0x6e;
    pub const FLAG_7B: u64 = 0x7b;
    pub const FLAG_7C: u64 = 0x7c;
    pub const FLAG_7D: u64 = 0x7d;
    pub const SETTING_ID: u64 = 0x76;
    pub const SETTING_VALUE: u64 = 0x77;
    pub const BLOCK: u64 = 0x62;
    pub const COMMIT: u64 = 0x1d;
    pub const PARAMETER_PATH: u64 = 0x1a;
    pub const PARAMETER_INDEX: u64 = 0x1c;
    pub const ENABLED: u64 = 0x3b;
    pub const SNAPSHOT: u64 = 0x5c;
    pub const FAVORITE_DATA: u64 = 0x22;
    pub const FAVORITE_FLAG: u64 = 0x1f;
    pub const FAVORITE_BLOCK: u64 = 0x40;
    pub const FAVORITE_NUMBER: u64 = 0x1c;
}

/// The value HX Edit sends in key 0x65 of librarian requests.
pub(crate) const LIBRARIAN_FORMAT: u64 = 2;

#[derive(Debug, Clone)]
pub struct CurrentPreset {
    pub setlist: u64,
    pub slot: u64,
    pub name: String,
    pub modified: bool,
    /// The current snapshot's index, 0..2 within the live bank (key 0x5c).
    pub snapshot: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct PresetEntry {
    pub slot: usize,
    pub file_id: u64,
    pub name: String,
    pub flags: ListFlags,
}

/// The three values each preset list entry carries next to its name (keys
/// 0x7b, 0x7c, 0x7d; meaning not yet known). `None` when the entry lacks one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct ListFlags {
    pub flag_7b: Option<bool>,
    pub flag_7c: Option<bool>,
    pub flag_7d: Option<u64>,
}

impl ListFlags {
    fn from_entry(info: &Value) -> Self {
        Self {
            flag_7b: msg::get(info, key::FLAG_7B).and_then(Value::as_bool),
            flag_7c: msg::get(info, key::FLAG_7C).and_then(Value::as_bool),
            flag_7d: msg::get(info, key::FLAG_7D).and_then(Value::as_u64),
        }
    }
}

/// An item of a librarian list. IR lists also give `md5`: the MD5 of the IR's data as the unit
/// computes it (key 0x68), the same value presets use to refer to the IR.
#[derive(Debug, Clone)]
pub struct IndexedEntry {
    pub index: u64,
    pub name: String,
    pub md5: Option<String>,
}

/// MD5 of IR data in lowercase hex, as the IR list's `md5` gives it.
pub fn ir_md5(data: &[u8]) -> String {
    md5::Md5::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Check that an IR list shows `slot` named `name` with the MD5 of `data`: how an import is
/// verified without reading the slot's data back.
pub fn check_listed_ir(list: &[IndexedEntry], slot: u64, name: &str, data: &[u8]) -> Result<()> {
    let want = ir_md5(data);
    match list.iter().find(|i| i.index == slot) {
        None => Err(Error::Backup(format!("IR {:03} is not in the unit's list after the upload", slot + 1))),
        Some(i) if i.name != name => Err(Error::Backup(format!("IR {:03} is listed as {:?}, not {name:?}", slot + 1, i.name))),
        Some(IndexedEntry { md5: Some(got), .. }) if *got != want => {
            Err(Error::Backup(format!("IR {:03} is listed with MD5 {got}, but the data sent has {want}", slot + 1)))
        }
        Some(IndexedEntry { md5: None, .. }) => Err(Error::Backup(format!("IR {:03} is listed without an MD5 to check", slot + 1))),
        Some(_) => Ok(()),
    }
}

pub struct Stomp {
    session: Session,
    editor: ChannelId,
    librarian: ChannelId,
}

impl Stomp {
    /// The HX Stomp on USB.
    pub fn connect(timeout: Duration) -> Result<Self> {
        Self::start(Session::open(timeout)?)
    }

    /// The editor, librarian and notify channels over any link (a simulated device in tests).
    pub fn over(link: Box<dyn Link>, timeout: Duration) -> Result<Self> {
        Self::start(Session::over(link, timeout))
    }

    fn start(mut session: Session) -> Result<Self> {
        let librarian = session.open_channel(LIBRARIAN)?;
        let editor = session.open_channel(EDITOR)?;
        session.open_notify(NOTIFY)?;
        Ok(Self { session, editor, librarian })
    }

    /// See [`Session::pump`].
    pub fn pump(&mut self) -> Result<()> {
        self.session.pump()
    }

    /// See [`Session::take_notifications`].
    pub fn take_notifications(&mut self) -> Vec<Value> {
        self.session.take_notifications()
    }

    pub fn product_id(&self) -> u16 {
        self.session.product_id()
    }

    pub fn current_preset(&mut self) -> Result<CurrentPreset> {
        let r = self.session.request(self.editor, editor_cmd::CURRENT_PRESET, Value::Nil)?;
        Ok(CurrentPreset {
            setlist: msg::get(&r, key::SETLIST).and_then(Value::as_u64).ok_or_else(|| missing("current preset", "setlist"))?,
            slot: msg::get(&r, key::PRESET).and_then(Value::as_u64).ok_or_else(|| missing("current preset", "slot"))?,
            name: msg::get(&r, key::NAME).and_then(msg::text).unwrap_or_default(),
            modified: msg::get(&r, key::MODIFIED).and_then(Value::as_bool).unwrap_or(false),
            snapshot: msg::get(&r, key::SNAPSHOT).and_then(Value::as_u64),
        })
    }

    /// Load a preset into the edit buffer (editor 0x14), as a footswitch or HX Edit does;
    /// nothing is stored. The unit then reports the load (notifications 8 and 4).
    pub fn select_preset(&mut self, setlist: u64, slot: usize) -> Result<()> {
        let params = int_map(&[(key::SETLIST, Value::from(setlist)), (key::PRESET, Value::from(slot as u64))]);
        self.session.request(self.editor, editor_cmd::LOAD_PRESET, params).map(drop)
    }

    /// Set one global setting (editor 0x19); the value's MessagePack type must be the
    /// setting's own (int, float or bool). The unit echoes it as notification 0x16.
    pub fn set_setting(&mut self, id: u64, value: Value) -> Result<()> {
        let params = int_map(&[(key::SETTING_ID, Value::from(id)), (key::SETTING_VALUE, value)]);
        self.session.request(self.editor, editor_cmd::SET_SETTING, params).map(drop)
    }

    /// Set a block parameter in the edit buffer (editor 0x1e), with the fields its
    /// notification carries; the value's type must be the parameter's own. Nothing is stored.
    pub fn set_parameter(&mut self, block: u64, path: u64, index: u64, value: Value) -> Result<()> {
        let params = int_map(&[
            (key::BLOCK, Value::from(block)),
            (key::COMMIT, Value::from(true)),
            (key::PARAMETER_PATH, Value::from(path)),
            (key::PARAMETER_INDEX, Value::from(index)),
            (key::SETTING_VALUE, value),
        ]);
        self.session.request(self.editor, editor_cmd::SET_PARAMETER, params).map(drop)
    }

    /// Store the edit buffer into a preset slot with a name (editor 0x47), as HX Edit's
    /// Save does. The unit serializes the preset itself, so HXtra's snapshots 4..6 go
    /// with it; it then reports notification 5 (saved).
    pub fn save_preset(&mut self, setlist: u64, slot: usize, name: &str) -> Result<()> {
        validate_name(name)?;
        self.session.request(self.editor, editor_cmd::SAVE_PRESET, save_params(setlist, slot, name)).map(drop)
    }

    /// Turn a block on or off in the edit buffer (editor 0x29). Nothing is stored.
    pub fn set_block_enabled(&mut self, block: u64, enabled: bool) -> Result<()> {
        let params = int_map(&[(key::BLOCK, Value::from(block)), (key::ENABLED, Value::from(enabled))]);
        self.session.request(self.editor, editor_cmd::SET_BLOCK_ENABLED, params).map(drop)
    }

    /// Recall snapshot `index` (0..2) of the live bank (editor 0x58). Nothing is stored.
    pub fn select_snapshot(&mut self, index: u64) -> Result<()> {
        self.session.request(self.editor, editor_cmd::SELECT_SNAPSHOT, int_map(&[(key::SNAPSHOT, Value::from(index))])).map(drop)
    }

    pub fn edit_buffer(&mut self) -> Result<Vec<u8>> {
        let r = self.session.request(self.editor, editor_cmd::EDIT_BUFFER, Value::Nil)?;
        blob(&r, "edit buffer")
    }

    pub fn globals(&mut self) -> Result<Vec<u8>> {
        let r = self.session.request(self.editor, editor_cmd::GLOBALS, empty_map())?;
        blob(&r, "globals")
    }

    /// Write global settings in bulk (editor 0x56), with a blob shaped as
    /// [`crate::globals::Globals::restore_blob`] builds it, sent as a str as HX Edit does.
    pub fn write_globals(&mut self, blob: &[u8]) -> Result<()> {
        self.session.request_raw(self.editor, editor_cmd::GLOBALS_WRITE, &globals_params(blob)).map(drop)
    }

    /// Write an IR into an empty slot (librarian 0x09), with the info map a backup read
    /// through [`Stomp::ir_info`] and the data from [`Stomp::ir_data`].
    pub fn upload_ir(&mut self, slot: u64, info: &Value, data: &[u8]) -> Result<()> {
        let params = ir_upload_params(slot, info, data)?;
        self.session.request_raw(self.librarian, librarian_cmd::IR_UPLOAD, &params).map(drop)
    }

    pub fn delete_ir(&mut self, slot: u64) -> Result<()> {
        self.session.request(self.librarian, librarian_cmd::IR_DELETE, int_map(&[(key::IR_INDEX, Value::from(slot))])).map(drop)
    }

    /// Write a favorite (librarian 0x72) from the value [`Stomp::favorite`] returned,
    /// without the number the device assigns.
    pub fn write_favorite(&mut self, index: u64, favorite: &Value) -> Result<()> {
        if msg::has_invalid_utf8(favorite) {
            return Err(Error::Backup(format!("favorite {index} holds a str that is not UTF-8; it cannot be sent back as it was read")));
        }
        let name = msg::get(favorite, key::NAME).cloned().ok_or_else(|| missing("favorite", "name"))?;
        let params = int_map(&[
            (key::FAVORITE_INDEX, Value::from(index)),
            (key::FAVORITE_DATA, favorite_without_number(favorite)),
            (key::FAVORITE_FLAG, Value::from(false)),
            (key::NAME, name),
        ]);
        self.session.request(self.librarian, librarian_cmd::FAVORITE_WRITE, params).map(drop)
    }

    pub fn setlists(&mut self) -> Result<Vec<IndexedEntry>> {
        let r = self.session.request(self.librarian, librarian_cmd::SETLISTS, Value::Nil)?;
        single_entry_maps(&r, "setlist list").map(|v| v.into_iter().map(|(index, v)| IndexedEntry { index, name: msg::text(v).unwrap_or_default(), md5: None }).collect())
    }

    /// The body of the block a favorite holds.
    pub fn favorite_body(&mut self, index: u64) -> Result<Value> {
        let favorite = self.favorite(index)?;
        msg::get(&favorite, key::FAVORITE_BLOCK).and_then(|cell| msg::get(cell, CELL_BODY)).cloned().ok_or_else(|| missing("favorite", "block"))
    }

    /// Replace the block a favorite holds, keeping the favorite's number and name.
    pub fn update_favorite(&mut self, index: u64, body: Value) -> Result<()> {
        let updated = with_favorite_block(&self.favorite(index)?, body)?;
        self.batch_begin()?;
        let written = self.write_favorite(index, &updated);
        let ended = self.batch_end();
        written?;
        ended
    }

    /// A copy of the blockless preset named [`EMPTY_PRESET`] that the setlist holds most of.
    fn empty_preset(&mut self, setlist: u64) -> Result<Vec<u8>> {
        let mut candidates = Vec::new();
        for entry in self.preset_list(setlist)?.into_iter().filter(|p| p.name == EMPTY_PRESET) {
            let file = self.preset_file(setlist, entry.slot)?;
            if PresetFile::parse(file.clone())?.occupied_positions().is_empty() {
                candidates.push(file);
            }
        }
        most_common(candidates).ok_or_else(|| Error::Preset(format!("clearing needs a preset named \"{EMPTY_PRESET}\" without blocks to copy, and there is none")))
    }

    /// Overwrite each slot with the unit's own empty preset.
    pub fn clear_presets(&mut self, setlist: u64, slots: &[usize]) -> Result<()> {
        self.batch_begin()?;
        let file = self.empty_preset(setlist);
        let written = file.and_then(|f| slots.iter().try_for_each(|&slot| self.upload_preset(setlist, slot, EMPTY_PRESET, ListFlags::default(), &f)));
        let ended = self.batch_end();
        written?;
        ended
    }

    /// Presets in slot order; each entry is keyed by the preset's file id.
    pub fn preset_list(&mut self, setlist: u64) -> Result<Vec<PresetEntry>> {
        let params = int_map(&[(key::SETLIST, Value::from(setlist)), (key::FORMAT, Value::from(LIBRARIAN_FORMAT))]);
        let r = self.session.request(self.librarian, librarian_cmd::PRESET_LIST, params)?;
        let entries = single_entry_maps(&r, "preset list")?;
        Ok(entries
            .into_iter()
            .enumerate()
            .map(|(slot, (file_id, info))| PresetEntry {
                slot,
                file_id,
                name: msg::get(info, key::NAME).and_then(msg::text).unwrap_or_default(),
                flags: ListFlags::from_entry(info),
            })
            .collect())
    }

    /// The preset file exactly as stored, including HXtra's snapshot bank B.
    pub fn preset_file(&mut self, setlist: u64, slot: usize) -> Result<Vec<u8>> {
        let params = int_map(&[
            (key::SETLIST, Value::from(setlist)),
            (key::PRESET, Value::from(slot as u64)),
            (key::FORMAT, Value::from(LIBRARIAN_FORMAT)),
        ]);
        let r = self.session.request(self.librarian, librarian_cmd::PRESET_FILE, params)?;
        blob(&r, "preset file")
    }

    pub fn ir_list(&mut self) -> Result<Vec<IndexedEntry>> {
        let params = int_map(&[(key::FORMAT, Value::from(LIBRARIAN_FORMAT))]);
        let r = self.session.request(self.librarian, librarian_cmd::IR_LIST, params)?;
        indexed_list(&r, key::IR_INDEX, "IR list")
    }

    pub fn ir_info(&mut self, index: u64) -> Result<Value> {
        self.session.request(self.librarian, librarian_cmd::IR_INFO, int_map(&[(key::IR_INDEX, Value::from(index))]))
    }

    /// The `0x71` id for `data`: the one of a slot already holding the same data (as HX Edit
    /// would compute it), else [`fallback_ir_id`].
    pub fn ir_id_for(&mut self, data: &[u8]) -> Result<u32> {
        for ir in self.ir_list()? {
            if self.ir_data(ir.index)? == data {
                let info = self.ir_info(ir.index)?;
                if let Some(id) = msg::get(&info, IR_ID).and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()) {
                    return Ok(id);
                }
            }
        }
        Ok(fallback_ir_id(data))
    }

    pub fn ir_data(&mut self, index: u64) -> Result<Vec<u8>> {
        let params = int_map(&[(key::IR_INDEX, Value::from(index)), (key::FORMAT, Value::from(LIBRARIAN_FORMAT))]);
        let r = self.session.request(self.librarian, librarian_cmd::IR_DATA, params)?;
        blob(&r, "IR data")
    }

    pub fn favorite_list(&mut self) -> Result<Vec<IndexedEntry>> {
        let r = self.session.request(self.librarian, librarian_cmd::FAVORITE_LIST, Value::Nil)?;
        indexed_list(&r, key::FAVORITE_INDEX, "favorite list")
    }

    pub fn favorite(&mut self, index: u64) -> Result<Value> {
        self.session.request(self.librarian, librarian_cmd::FAVORITE, int_map(&[(key::FAVORITE_INDEX, Value::from(index))]))
    }

    /// Select a grid position, as HX Edit does before acting on it (editor 0x4e; notify 0x27).
    pub fn select_block(&mut self, position: u64) -> Result<()> {
        let params = int_map(&[(key::BLOCK, Value::from(position)), (key::PARAMETER_PATH, Value::from(0))]);
        self.session.request(self.editor, editor_cmd::SELECT_BLOCK, params).map(drop)
    }

    /// Put a new block of `kind` (the browser item's kind) on an empty position, with the
    /// model's defaults (editor 0x27 after selecting it, capture 22). Nothing is stored.
    pub fn add_block(&mut self, position: u64, preset_id: u64, cab: Option<u64>, kind: u64) -> Result<()> {
        self.select_block(position)?;
        let body = int_map(&[(BODY_MODEL, model_ref(preset_id, cab)), (BODY_KIND, Value::from(kind)), (BODY_ENABLED, Value::from(true))]);
        let cell = int_map(&[(CELL_TYPE, Value::from(CELL_PROCESSING)), (CELL_BODY, body)]);
        let params = int_map(&[(key::BLOCK, Value::from(position)), (PUT_CELL, cell)]);
        self.session.request(self.editor, editor_cmd::PUT_BLOCK, params).map(drop)
    }

    /// Change a block's model, or add or drop the cab of an amp (editor 0x28, capture 22). The
    /// unit gives the new model its defaults: carrying values over is the caller's job.
    pub fn change_model(&mut self, position: u64, preset_id: u64, cab: Option<u64>) -> Result<()> {
        let params = int_map(&[(key::BLOCK, Value::from(position)), (CHANGE_MODEL_REF, model_ref(preset_id, cab))]);
        self.session.request(self.editor, editor_cmd::CHANGE_MODEL, params).map(drop)
    }

    /// Move a block to an empty position; a position on the second row puts it in parallel
    /// (editor 0x2b `{0x4b: from, 0x4c: to}`, capture 22; notify 0x31 echoes it).
    pub fn move_block(&mut self, from: u64, to: u64) -> Result<()> {
        let params = int_map(&[(MOVE_FROM, Value::from(from)), (MOVE_TO, Value::from(to))]);
        self.session.request(self.editor, editor_cmd::MOVE_BLOCK, params).map(drop)
    }

    /// Put a block's on/off on footswitch `footswitch` (0..4 = FS1..FS5; preset section 3 keeps
    /// it in that list position), editor 0x38 (capture 23). Nothing is stored.
    pub fn assign_bypass(&mut self, block: u64, footswitch: u64) -> Result<()> {
        let params = int_map(&[(key::BLOCK, Value::from(block)), (FOOTSWITCH, Value::from(footswitch))]);
        self.session.request(self.editor, editor_cmd::ASSIGN_BYPASS, params).map(drop)
    }

    /// Put a block's on/off on MIDI CC `cc` (editor 0x25 on the bypass address `{0x5f: 5,
    /// 0x60: 300}`, source 0 and the CC number in 0x47; capture 26, where the unit reports
    /// source 8). CC 20..24 are HXtra's FS6..FS10.
    pub fn assign_bypass_midi(&mut self, block: u64, cc: u64) -> Result<()> {
        let params = int_map(&[
            (key::BLOCK, Value::from(block)),
            (BYPASS_PATH, Value::from(5)),
            (BYPASS_PARAMETER, Value::from(300)),
            (CONTROLLER_SOURCE, Value::from(0)),
            (CONTROLLER_KIND, Value::from(cc)),
        ]);
        self.session.request(self.editor, editor_cmd::ASSIGN_CONTROLLER, params).map(drop)
    }

    /// Give a parameter a controller, or take it away (editor 0x25, capture 23).
    pub fn assign_controller(&mut self, block: u64, index: u64, source: ControllerSource) -> Result<()> {
        let (source, kind) = source.code();
        let mut params = parameter_address(block, index);
        params.extend([(CONTROLLER_SOURCE, Value::from(source)), (CONTROLLER_KIND, Value::from(kind)), (CONTROLLER_FLAG, Value::from(false))]);
        self.session.request(self.editor, editor_cmd::ASSIGN_CONTROLLER, int_map(&params)).map(drop)
    }

    /// The value a controlled parameter takes at the controller's minimum or maximum
    /// (editor 0x41 / 0x42, capture 23).
    pub fn set_controller_range(&mut self, block: u64, index: u64, max: bool, value: Value) -> Result<()> {
        let mut params = parameter_address(block, index);
        params.push((key::SETTING_VALUE, value));
        let cmd = if max { editor_cmd::CONTROLLER_MAX } else { editor_cmd::CONTROLLER_MIN };
        self.session.request(self.editor, cmd, int_map(&params)).map(drop)
    }

    /// Whether a block's on/off follows the snapshots (`false`: the snapshots leave it alone),
    /// editor 0x66 `{0x62, 0x3b}` (capture 23; notify 0x33).
    pub fn set_snapshot_bypass(&mut self, block: u64, follows: bool) -> Result<()> {
        let params = int_map(&[(key::BLOCK, Value::from(block)), (key::ENABLED, Value::from(follows))]);
        self.session.request(self.editor, editor_cmd::SNAPSHOT_BYPASS, params).map(drop)
    }

    /// Move where the parallel path starts (`join: false`) or ends, to a column boundary 1..9
    /// (editor 0x2e / 0x2f `{0x62}`, capture 25; notify 0x1a).
    pub fn move_junction(&mut self, join: bool, position: u64) -> Result<()> {
        let cmd = if join { editor_cmd::MOVE_JOIN } else { editor_cmd::MOVE_SPLIT };
        self.session.request(self.editor, cmd, int_map(&[(key::BLOCK, Value::from(position))])).map(drop)
    }

    /// Rename a snapshot of the live bank (0..2; editor 0x59, capture 24; notify 0x2b).
    pub fn rename_snapshot(&mut self, index: u64, name: &str) -> Result<()> {
        check_label(name, MAX_SNAPSHOT_NAME)?;
        let params = int_map(&[(key::SNAPSHOT, Value::from(index)), (key::NAME, Value::from(format!("{name}\0")))]);
        self.session.request(self.editor, editor_cmd::SNAPSHOT_NAME, params).map(drop)
    }

    /// A snapshot's color (editor 0x62 `{0x5c, 0x42}`, capture 24; notify 0x30).
    pub fn set_snapshot_color(&mut self, index: u64, color: u64) -> Result<()> {
        let params = int_map(&[(key::SNAPSHOT, Value::from(index)), (COLOR, Value::from(color))]);
        self.session.request(self.editor, editor_cmd::SNAPSHOT_COLOR, params).map(drop)
    }

    /// A footswitch's label (0..4 = FS1..FS5; editor 0x3b `{0x66, 0x6d}`, capture 24).
    pub fn set_footswitch_label(&mut self, footswitch: u64, label: &str) -> Result<()> {
        check_label(label, MAX_PRESET_NAME)?;
        let params = int_map(&[(FOOTSWITCH, Value::from(footswitch)), (key::NAME, Value::from(format!("{label}\0")))]);
        self.session.request(self.editor, editor_cmd::FOOTSWITCH_LABEL, params).map(drop)
    }

    /// A footswitch's LED color (editor 0x3d `{0x66, 0x42}`, capture 24).
    pub fn set_footswitch_color(&mut self, footswitch: u64, color: u64) -> Result<()> {
        let params = int_map(&[(FOOTSWITCH, Value::from(footswitch)), (COLOR, Value::from(color))]);
        self.session.request(self.editor, editor_cmd::FOOTSWITCH_COLOR, params).map(drop)
    }

    /// Put the setlist's presets in `order`, a reordering of its current list (librarian 0x02
    /// with [`setlist_blob`], after the list read and batch HX Edit does, capture 24).
    pub fn reorder_presets(&mut self, setlist: u64, order: &[PresetEntry]) -> Result<()> {
        self.batch_begin()?;
        let current = self.preset_list(setlist);
        let ended = self.batch_end();
        let current = current?;
        ended?;
        let ids = |l: &[PresetEntry]| {
            let mut v: Vec<u64> = l.iter().map(|e| e.file_id).collect();
            v.sort_unstable();
            v
        };
        if ids(&current) != ids(order) {
            return Err(Error::Protocol("the new order is not a reordering of the unit's preset list (it changed meanwhile?)".into()));
        }
        let mut p = vec![0x83];
        msg::write_uint(&mut p, key::SETLIST);
        msg::write_uint(&mut p, setlist);
        msg::write_uint(&mut p, key::PRESET_DATA);
        msg::write_raw_str(&mut p, &setlist_blob(order));
        msg::write_uint(&mut p, key::FORMAT);
        msg::write_uint(&mut p, LIBRARIAN_FORMAT);
        let written = self.session.request_raw(self.librarian, librarian_cmd::SETLIST_WRITE, &p).map(drop);
        let ended = self.batch_end();
        written?;
        ended
    }

    /// Remove a block (editor 0x1c `{0x62}`, capture 22). Nothing is stored.
    pub fn remove_block(&mut self, position: u64) -> Result<()> {
        self.session.request(self.editor, editor_cmd::REMOVE_BLOCK, int_map(&[(key::BLOCK, Value::from(position))])).map(drop)
    }

    /// Delete a favorite (librarian 0x74, as HX Edit does in capture 12; notify 0x3b follows).
    pub fn delete_favorite(&mut self, index: u64) -> Result<()> {
        self.session.request(self.librarian, librarian_cmd::FAVORITE_DELETE, int_map(&[(key::FAVORITE_INDEX, Value::from(index))])).map(drop)
    }

    /// Save a block of the edit buffer as favorite number `index` (editor 0x77, as HX Edit does
    /// in capture 12; notify 0x38 follows).
    pub fn save_block_as_favorite(&mut self, block: u64, index: u64, name: &str) -> Result<()> {
        validate_name(name)?;
        let params = int_map(&[
            (key::BLOCK, Value::from(block)),
            (key::FAVORITE_INDEX, Value::from(index)),
            (key::FAVORITE_NEW, Value::from(true)),
            (key::NAME, Value::from(format!("{name}\0"))),
        ]);
        self.session.request(self.editor, editor_cmd::SAVE_FAVORITE, params).map(drop)
    }

    /// Overwrite a preset slot with a preset file, sent byte for byte as HX Edit
    /// sends its imports (librarian 0x08). When the slot is the current preset
    /// the device reloads it; this returns only after that load has finished
    /// (notification 4 for the slot), as HX Edit waits before reading it again.
    /// Wrap it in [`Stomp::batch_begin`] / [`Stomp::batch_end`] as HX Edit does.
    /// `flags` are the list entry's values; `None` sends what HX Edit sends on an import.
    pub fn upload_preset(&mut self, setlist: u64, slot: usize, name: &str, flags: ListFlags, file: &[u8]) -> Result<()> {
        validate_name(name)?;
        if file.len() > MAX_PRESET_FILE {
            return Err(Error::Preset(format!("{} bytes is more than the {MAX_PRESET_FILE} a preset upload carries", file.len())));
        }
        let current = self.current_preset()?;
        let reloads = current.setlist == setlist && current.slot == slot as u64;
        let params = upload_params(setlist, slot, name, flags, file);
        self.session.clear_notifications();
        self.session.request_raw(self.librarian, librarian_cmd::PRESET_UPLOAD, &params)?;
        match reloads {
            true => self
                .session
                .wait_notification("the device to reload the current preset", PRESET_LOAD_TIMEOUT, |n| is_preset_loaded(n, setlist, slot))
                .map(drop),
            false => Ok(()),
        }
    }

    /// HX Edit brackets its librarian reads with these two commands.
    pub fn batch_begin(&mut self) -> Result<()> {
        self.session.request(self.librarian, librarian_cmd::BATCH_BEGIN, empty_map()).map(drop)
    }

    pub fn batch_end(&mut self) -> Result<()> {
        self.session.request(self.librarian, librarian_cmd::BATCH_END, empty_map()).map(drop)
    }
}

/// `{0x6b: setlist, 0x6c: slot, 0x6d: "name\0"}`, as HX Edit sends its Save.
fn save_params(setlist: u64, slot: usize, name: &str) -> Value {
    int_map(&[
        (key::SETLIST, Value::from(setlist)),
        (key::PRESET, Value::from(slot as u64)),
        (key::NAME, Value::from(format!("{name}\0"))),
    ])
}

/// `{0x6e: str(blob)}`, as HX Edit sends its globals restore.
fn globals_params(blob: &[u8]) -> Vec<u8> {
    let mut params = vec![0x81];
    msg::write_uint(&mut params, key::PRESET_DATA);
    msg::write_raw_str(&mut params, blob);
    params
}

/// Notification 4: `{0x6a: {0x6b: setlist, 0x6c: slot}}` once the device has loaded a preset.
fn is_preset_loaded(note: &Value, setlist: u64, slot: usize) -> bool {
    let Some((NOTE_PRESET_LOADED, body)) = msg::notification(note) else { return false };
    let payload = msg::get(body, NOTE_PAYLOAD);
    let field = |k| payload.and_then(|p| msg::get(p, k)).and_then(Value::as_u64);
    field(key::SETLIST) == Some(setlist) && field(key::PRESET) == Some(slot as u64)
}

pub fn validate_name(name: &str) -> Result<()> {
    match name {
        "" => Err(Error::Preset("the preset name is empty".into())),
        n if n.len() > MAX_PRESET_NAME => Err(Error::Preset(format!("\"{n}\" is longer than {MAX_PRESET_NAME} characters"))),
        n if !n.bytes().all(|b| (0x20..0x7f).contains(&b)) => Err(Error::Preset(format!("\"{n}\" has characters other than printable ASCII"))),
        _ => Ok(()),
    }
}

/// `{0x6b: setlist, 0x6c: slot, 0x6d: "name\0", 0x7b, 0x7c, 0x7d, 0x6e: str(file)}`,
/// in HX Edit's order and types (flags default to an import's `false, false, 0`).
fn upload_params(setlist: u64, slot: usize, name: &str, flags: ListFlags, file: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(file.len() + 64);
    p.push(0x87);
    for (k, v) in [(key::SETLIST, setlist), (key::PRESET, slot as u64)] {
        msg::write_uint(&mut p, k);
        msg::write_uint(&mut p, v);
    }
    msg::write_uint(&mut p, key::NAME);
    msg::write_raw_str(&mut p, format!("{name}\0").as_bytes());
    for (k, v) in [(key::FLAG_7B, flags.flag_7b), (key::FLAG_7C, flags.flag_7c)] {
        msg::write_uint(&mut p, k);
        rmp::encode::write_bool(&mut p, v.unwrap_or(false)).expect("writing to a Vec cannot fail");
    }
    msg::write_uint(&mut p, key::FLAG_7D);
    msg::write_uint(&mut p, flags.flag_7d.unwrap_or(0));
    msg::write_uint(&mut p, key::PRESET_DATA);
    msg::write_raw_str(&mut p, file);
    p
}

const CELL_TYPE: u64 = 19;
const CELL_BODY: u64 = 20;
const CELL_PROCESSING: u64 = 6;
const BODY_MODEL: u64 = 24;
const BODY_KIND: u64 = 9;
const BODY_ENABLED: u64 = 10;
const PUT_CELL: u64 = 0x63;
const CHANGE_MODEL_REF: u64 = 0x64;
const MOVE_FROM: u64 = 0x4b;
const MOVE_TO: u64 = 0x4c;
const FOOTSWITCH: u64 = 0x66;
const COLOR: u64 = 0x42;

fn check_label(label: &str, max: usize) -> Result<()> {
    match (label.len() <= max, label.bytes().all(|b| (0x20..0x7f).contains(&b))) {
        (true, true) => Ok(()),
        _ => Err(Error::Preset(format!("a label is up to {max} printable ASCII characters, not {label:?}"))),
    }
}
const CONTROLLER_SOURCE: u64 = 0x4a;
const CONTROLLER_KIND: u64 = 0x47;
const CONTROLLER_FLAG: u64 = 0x81;
const BYPASS_PATH: u64 = 0x5f;
const BYPASS_PARAMETER: u64 = 0x60;

/// `{0x62: block, 0x1d: true, 0x1a: 0, 0x1c: index}`: a parameter of a block's model.
fn parameter_address(block: u64, index: u64) -> Vec<(u64, Value)> {
    vec![
        (key::BLOCK, Value::from(block)),
        (key::COMMIT, Value::from(true)),
        (key::PARAMETER_PATH, Value::from(0)),
        (key::PARAMETER_INDEX, Value::from(index)),
    ]
}

/// A block's model reference `{23: has a cab, 25: model, 26: cab or -1}`.
fn model_ref(preset_id: u64, cab: Option<u64>) -> Value {
    int_map(&[
        (23, Value::from(cab.is_some())),
        (25, Value::from(preset_id)),
        (26, cab.map_or(Value::from(-1), Value::from)),
    ])
}

pub const MAX_IR_NAME: usize = 64;

const IR_ID: u64 = 0x71;

/// Import a new IR the way HX Edit does (captures 12, 17): inside a librarian batch, the upload
/// (`0x09`, which completes on the notify channel), then the IR list, then the end of the batch.
/// Returns that list. The slot's data is not read back here: right after a new IR's transfer the
/// unit answers `0x0b` with a negative size (capture 19) while it is still storing it.
pub fn upload_new_ir(stomp: &mut Stomp, slot: u64, info: &Value, data: &[u8]) -> Result<Vec<IndexedEntry>> {
    stomp.batch_begin()?;
    let listed = stomp.upload_ir(slot, info, data).and_then(|()| stomp.ir_list());
    let ended = stomp.batch_end();
    let listed = listed?;
    ended?;
    Ok(listed)
}

/// The `0x71` id for IR data without a slot that holds it: the first 4 bytes of its SHA-256.
/// HX Edit's own value comes from the content (the same data gets the same id under any name),
/// but its formula is not known.
pub fn fallback_ir_id(data: &[u8]) -> u32 {
    let digest = Sha256::digest(data);
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
}

/// The info map of a new User IR, with the fields HX Edit sends on an import (captures 12, 17):
/// `0x72: 1`, `0x73: 3`, flags off, and `id` as `0x71`.
pub fn new_ir_info(slot: u64, name: &str, id: u32) -> Result<Value> {
    match (name.is_empty(), name.len() <= MAX_IR_NAME, name.bytes().all(|b| (0x20..0x7f).contains(&b))) {
        (false, true, true) => {}
        _ => return Err(Error::Backup(format!("an IR name is 1 to {MAX_IR_NAME} printable ASCII characters, not {name:?}"))),
    }
    Ok(int_map(&[
        (key::IR_INDEX, Value::from(slot)),
        (IR_ID, Value::from(id)),
        (key::NAME, Value::from(format!("{name}\0"))),
        (0x72, Value::from(1)),
        (0x73, Value::from(3)),
        (0x7b, Value::from(false)),
        (0x7c, Value::from(false)),
        (0x7d, Value::from(0)),
    ]))
}

/// The IR's own info map (as the 0x0c read gives it) with 0x70 set to `slot`,
/// then `0x6e: str(data)`: HX Edit's 0x09 import.
fn ir_upload_params(slot: u64, info: &Value, data: &[u8]) -> Result<Vec<u8>> {
    let entries = info.as_map().ok_or_else(|| Error::Backup(format!("IR info is not a map: {info}")))?;
    if msg::has_invalid_utf8(info) {
        return Err(Error::Backup("IR info holds a str that is not UTF-8; it cannot be sent back as it was read".into()));
    }
    let mut p = Vec::with_capacity(data.len() + 128);
    rmp::encode::write_map_len(&mut p, entries.len() as u32 + 1).expect("writing to a Vec cannot fail");
    for (k, v) in entries {
        p.extend(msg::encode_value(k));
        match k.as_u64() {
            Some(key::IR_INDEX) => msg::write_uint(&mut p, slot),
            _ => p.extend(msg::encode_value(v)),
        }
    }
    msg::write_uint(&mut p, key::PRESET_DATA);
    msg::write_raw_str(&mut p, data);
    Ok(p)
}

/// A favorite without the number the device assigns to it (0x40 → 0x1c), as HX Edit sends it back.
pub fn favorite_without_number(favorite: &Value) -> Value {
    let Some(entries) = favorite.as_map() else { return favorite.clone() };
    Value::Map(
        entries
            .iter()
            .map(|(k, v)| match (k.as_u64(), v.as_map()) {
                (Some(key::FAVORITE_BLOCK), Some(block)) => (
                    k.clone(),
                    Value::Map(block.iter().filter(|(bk, _)| bk.as_u64() != Some(key::FAVORITE_NUMBER)).cloned().collect()),
                ),
                _ => (k.clone(), v.clone()),
            })
            .collect(),
    )
}

/// The name of an unused preset.
pub const EMPTY_PRESET: &str = "Empty";

/// The value that appears most often.
fn most_common(values: Vec<Vec<u8>>) -> Option<Vec<u8>> {
    let mut counts = std::collections::BTreeMap::new();
    values.into_iter().for_each(|v| *counts.entry(v).or_insert(0usize) += 1);
    counts.into_iter().max_by_key(|(_, n)| *n).map(|(v, _)| v)
}

/// `favorite` with the body of the grid cell it holds (`0x40`, key 20) replaced.
fn with_favorite_block(favorite: &Value, body: Value) -> Result<Value> {
    let replaced = |map: &Value, key: u64, new: Value| -> Result<Value> {
        let entries = map.as_map().filter(|_| msg::get(map, key).is_some()).ok_or_else(|| missing("favorite", "block"))?;
        Ok(Value::Map(entries.iter().map(|(k, v)| (k.clone(), if k.as_u64() == Some(key) { new.clone() } else { v.clone() })).collect()))
    };
    let cell = msg::get(favorite, key::FAVORITE_BLOCK).ok_or_else(|| missing("favorite", "block"))?;
    replaced(favorite, key::FAVORITE_BLOCK, replaced(cell, CELL_BODY, body)?)
}

fn missing(what: &str, field: &str) -> Error {
    Error::Protocol(format!("{what}: reply has no {field}"))
}

fn blob(v: &Value, what: &str) -> Result<Vec<u8>> {
    msg::bytes(v).map(<[u8]>::to_vec).ok_or_else(|| Error::Protocol(format!("{what}: expected a binary result, got {v}")))
}

/// `[{k: v}, {k: v}, ...]` -> `[(k, v), ...]`, in order.
fn single_entry_maps<'a>(v: &'a Value, what: &str) -> Result<Vec<(u64, &'a Value)>> {
    let items = v.as_array().ok_or_else(|| Error::Protocol(format!("{what}: expected a list, got {v}")))?;
    items
        .iter()
        .map(|item| match item.as_map().map(Vec::as_slice) {
            Some([(k, v)]) => k.as_u64().map(|k| (k, v)).ok_or_else(|| Error::Protocol(format!("{what}: non-integer key {k}"))),
            _ => Err(Error::Protocol(format!("{what}: unexpected entry {item}"))),
        })
        .collect()
}

/// `[{index_key: i, 0x6d: name, ...}, ...]` -> `[(i, name), ...]`.
fn indexed_list(v: &Value, index_key: u64, what: &str) -> Result<Vec<IndexedEntry>> {
    let items = v.as_array().ok_or_else(|| Error::Protocol(format!("{what}: expected a list, got {v}")))?;
    items
        .iter()
        .map(|item| {
            let index = msg::get(item, index_key).and_then(Value::as_u64).ok_or_else(|| missing(what, "index"))?;
            Ok(IndexedEntry {
                index,
                name: msg::get(item, key::NAME).and_then(msg::text).unwrap_or_default(),
                md5: msg::get(item, key::LIST_MD5).and_then(msg::text).filter(|h| h.len() == 32),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn upload_request_matches_hx_edit() {
        let file = [0xa9; 3222];
        let req = msg::encode_request_raw(1006, librarian_cmd::PRESET_UPLOAD, &upload_params(0, 11, "AC30 Clean", ListFlags::default(), &file));
        let head = hex("8366cd03ee640865876b006c0b6dab4143333020436c65616e007bc27cc27d006eda0c96");
        assert_eq!(&req[..head.len()], &head[..]);
        assert_eq!(&req[head.len()..], &file[..]);
        assert_eq!(req.len(), 3258);
    }

    #[test]
    fn ir_upload_request_matches_hx_edit() {
        let info = int_map(&[
            (0x70, Value::from(0)),
            (0x71, Value::from(0xe856311cu64)),
            (0x6d, Value::from("1960-G12M25-R121-Cap-0_5in\0")),
            (0x72, Value::from(1)),
            (0x73, Value::from(3)),
            (0x7b, Value::from(false)),
            (0x7c, Value::from(false)),
            (0x7d, Value::from(0)),
        ]);
        let data = [0x01; 8192];
        let req = msg::encode_request_raw(1006, librarian_cmd::IR_UPLOAD, &ir_upload_params(6, &info, &data).unwrap());
        let head = hex("8366cd03ee64096589700671cee856311c6dbb313936302d4731324d32352d523132312d4361702d305f35696e00720173037bc27cc27d006eda2000");
        assert_eq!(&req[..head.len()], &head[..]);
        assert_eq!(&req[head.len()..], &data[..]);
    }

    #[test]
    fn favorites_lose_only_their_number() {
        let block = int_map(&[(0x13, Value::from(6)), (0x1c, Value::from(3)), (0x14, Value::from("body"))]);
        let fav = int_map(&[(0x76, Value::from(2)), (0x6d, Value::from("Comp\0")), (0x40, block)]);
        let stripped = favorite_without_number(&fav);
        let block = msg::get(&stripped, 0x40).unwrap();
        assert_eq!(msg::get(block, 0x1c), None);
        assert_eq!(msg::get(block, 0x13).and_then(Value::as_u64), Some(6));
        assert_eq!(msg::get(&stripped, 0x76).and_then(Value::as_u64), Some(2));
    }

    #[test]
    fn recognises_the_preset_loaded_notification() {
        let note = |kind: u64, slot: u64| {
            let payload = int_map(&[(key::SETLIST, Value::from(0)), (key::PRESET, Value::from(slot))]);
            let body = int_map(&[(0x52, Value::from(1)), (0x44, Value::from(1)), (0x79, Value::from(6)), (NOTE_PAYLOAD, payload)]);
            int_map(&[(0x69, Value::from(kind)), (0x6a, body)])
        };
        assert!(is_preset_loaded(&note(4, 11), 0, 11));
        assert!(!is_preset_loaded(&note(4, 10), 0, 11));
        assert!(!is_preset_loaded(&note(8, 11), 0, 11));
    }

    #[test]
    fn globals_write_request_matches_hx_edit() {
        let blob = [0x84; 620];
        let req = msg::encode_request_raw(1009, editor_cmd::GLOBALS_WRITE, &globals_params(&blob));
        let head = hex("8366cd03f1645665816eda026c");
        assert_eq!(&req[..head.len()], &head[..]);
        assert_eq!(&req[head.len()..], &blob[..]);
    }

    #[test]
    fn save_request_matches_hx_edit() {
        let req = msg::encode_request(1037, editor_cmd::SAVE_PRESET, save_params(0, 11, "SAVE TEST"));
        assert_eq!(req, hex("8366cd040d644765836b006c0b6daa53415645205445535400"));
    }

    #[test]
    fn block_edits_match_hx_edit() {
        let enc = |v: Value| msg::encode_value(&v).iter().map(|b| format!("{b:02x}")).collect::<String>();
        let cell = int_map(&[(CELL_TYPE, Value::from(CELL_PROCESSING)), (CELL_BODY, int_map(&[(BODY_MODEL, model_ref(35, Some(795))), (BODY_KIND, Value::from(33)), (BODY_ENABLED, Value::from(true))]))]);
        let put = int_map(&[(key::BLOCK, Value::from(2)), (PUT_CELL, cell)]);
        let decoded = rmpv::decode::read_value(&mut &hex(&enc(put.clone()))[..]).unwrap();
        assert_eq!(decoded.to_string(), "{98: 2, 99: {19: 6, 20: {24: {23: true, 25: 35, 26: 795}, 9: 33, 10: true}}}", "capture 22 at 131.724");
        let change = int_map(&[(key::BLOCK, Value::from(2)), (CHANGE_MODEL_REF, model_ref(35, None))]);
        assert_eq!(change.to_string(), "{98: 2, 100: {23: false, 25: 35, 26: -1}}", "capture 22 at 138.083");
        let mut exp = parameter_address(14, 2);
        let (source, kind) = ControllerSource::Exp1.code();
        exp.extend([(CONTROLLER_SOURCE, Value::from(source)), (CONTROLLER_KIND, Value::from(kind)), (CONTROLLER_FLAG, Value::from(false))]);
        assert_eq!(int_map(&exp).to_string(), "{98: 14, 29: true, 26: 0, 28: 2, 74: 1, 71: 4, 129: false}", "capture 23 at 66.676");
        let (none, none_kind) = ControllerSource::None.code();
        assert_eq!((none, none_kind), (0, 0), "capture 23 at 77.660");
        assert_eq!(ControllerSource::Exp2.code(), (2, 4), "capture 26 at 127.988");
        assert_eq!(ControllerSource::Footswitch(3).code(), (6, 4), "capture 26 at 142.831: FS4");
        assert_eq!(ControllerSource::Footswitch(4).code(), (7, 4), "capture 26 at 156.129: FS5");
        let midi = int_map(&[(key::BLOCK, Value::from(15)), (BYPASS_PATH, Value::from(5)), (BYPASS_PARAMETER, Value::from(300)), (CONTROLLER_SOURCE, Value::from(0)), (CONTROLLER_KIND, Value::from(20))]);
        assert_eq!(midi.to_string(), "{98: 15, 95: 5, 96: 300, 74: 0, 71: 20}", "capture 26 at 115.053");
    }

    #[test]
    fn setlist_blob_matches_hx_edit() {
        let entry = |file_id, name: &str| PresetEntry { slot: 0, file_id, name: name.into(), flags: ListFlags { flag_7b: Some(false), flag_7c: Some(false), flag_7d: Some(0) } };
        let blob = setlist_blob(&[entry(2, "AC30 Clean"), entry(0x11, "AC30 Ambience")]);
        let want = "dc 00 02 81 cd 00 02 84 6d ab 41 43 33 30 20 43 6c 65 61 6e 00 7b c2 7c c2 7d ce 00 00 00 00 81 cd 00 11 84 6d ae 41 43 33 30 20 41 6d 62 69 65 6e 63 65 00 7b c2 7c c2 7d ce 00 00 00 00";
        let got: Vec<String> = blob.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got.join(" "), want, "capture 24, the first two entries (count 2 instead of 126)");
    }

    #[test]
    fn checks_an_import_by_the_listed_md5() {
        assert_eq!(ir_md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
        let data = b"abc";
        let entry = |name: &str, md5: Option<&str>| IndexedEntry { index: 6, name: name.into(), md5: md5.map(str::to_owned) };
        let good = [entry("VOX", Some(&ir_md5(data)))];
        assert!(check_listed_ir(&good, 6, "VOX", data).is_ok());
        assert!(check_listed_ir(&good, 5, "VOX", data).is_err(), "another slot");
        assert!(check_listed_ir(&good, 6, "VOX 2", data).is_err(), "another name");
        assert!(check_listed_ir(&[entry("VOX", Some("0e454949e7bbb92e905eaeb106abb1d2"))], 6, "VOX", data).is_err(), "other data");
        assert!(check_listed_ir(&[entry("VOX", None)], 6, "VOX", data).is_err(), "no md5");
    }

    #[test]
    fn new_ir_info_has_hx_edits_fields_in_its_order() {
        let info = new_ir_info(2, "VOX AC30 hxs test", 0xcdc5_5712).unwrap();
        let keys: Vec<u64> = info.as_map().unwrap().iter().filter_map(|(k, _)| k.as_u64()).collect();
        assert_eq!(keys, vec![0x70, 0x71, 0x6d, 0x72, 0x73, 0x7b, 0x7c, 0x7d]);
        assert_eq!(msg::get(&info, 0x6d).and_then(Value::as_str), Some("VOX AC30 hxs test\0"));
        assert!(new_ir_info(2, "", 0).is_err() && new_ir_info(2, "ação", 0).is_err());
        let data = vec![0x5a; 8192];
        let sent = ir_upload_params(2, &info, &data).unwrap();
        let hx_edit = "89 70 02 71 ce cd c5 57 12 6d b2 56 4f 58 20 41 43 33 30 20 68 78 73 20 74 65 73 74 00 72 01 73 03 7b c2 7c c2 7d 00 6e da 20 00";
        let head: Vec<String> = sent[..43].iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(head.join(" "), hx_edit, "the params HX Edit sent for this import (capture 17), up to the data");
    }

    #[test]
    fn a_reordering_moves_the_slot_of_a_preset() {
        let list = |ids: &[u64]| ids.iter().enumerate().map(|(slot, &file_id)| PresetEntry { slot, file_id, name: String::new(), flags: ListFlags::default() }).collect::<Vec<_>>();
        let (before, after) = (list(&[10, 20, 30, 40]), list(&[20, 30, 10, 40]));
        assert_eq!(moved_slot(&before, &after, 0), Some(2), "the dragged preset");
        assert_eq!(moved_slot(&before, &after, 1), Some(0), "one shifted by the drag");
        assert_eq!(moved_slot(&before, &after, 3), None, "untouched");
        assert_eq!(moved_slot(&before, &after, 9), None);
    }

    #[test]
    fn picks_the_most_common_empty_preset() {
        assert_eq!(most_common(vec![vec![1], vec![2], vec![2]]), Some(vec![2]));
        assert_eq!(most_common(vec![]), None);
    }

    #[test]
    fn replaces_only_the_block_of_a_favorite() {
        let cell = msg::int_map(&[(CELL_TYPE, Value::from(6)), (CELL_BODY, Value::from("old"))]);
        let favorite = msg::int_map(&[(key::NAME, Value::from("Swell")), (key::FAVORITE_BLOCK, cell)]);
        let new_cell = msg::int_map(&[(CELL_TYPE, Value::from(6)), (CELL_BODY, Value::from("new"))]);
        let want = msg::int_map(&[(key::NAME, Value::from("Swell")), (key::FAVORITE_BLOCK, new_cell)]);
        assert_eq!(with_favorite_block(&favorite, Value::from("new")).unwrap(), want);
        assert!(with_favorite_block(&msg::int_map(&[]), Value::from("new")).is_err());
    }

    #[test]
    fn validates_names() {
        assert!(validate_name("AC30 Clean").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("seventeen chars!!").is_err());
        assert!(validate_name("Ação").is_err());
    }
}
