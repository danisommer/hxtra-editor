//! A demo unit, to show the editor without a pedal: a simulated HX Stomp holding invented
//! presets, IRs and favorites, and a catalog of invented models that names their blocks.
//! Nothing in it comes from a unit or a firmware file. It answers what the editor reads, keeps
//! in memory the edits it is sent (parameters, block on/off, preset loads and saves, settings)
//! and refuses every other request.

use std::sync::{Arc, Mutex};

use rmpv::Value;
use serde_json::json;

use crate::Result;
use crate::catalog::{self, Catalog};
use crate::globals::SETTING_GROUPS;
use crate::msg::{self, int_map};
use crate::notify;
use crate::preset::{self, BLOCK_BODY_KEY, BLOCK_GRID_KEY, BLOCK_TYPE_KEY, BLOCK_TYPE_PROCESSING, SECTION_BLOCKS, SECTION_META, block_key, meta_key};
use crate::session::Port;
use crate::sim::{SimDevice, SimReply};
use crate::snapshot::{self, BLOCK_POSITIONS, SECTION_SNAPSHOTS};
use crate::stomp::{EDITOR, LIBRARIAN, editor_cmd, ir_md5, key, librarian_cmd};

const SETLIST: u64 = 0;
const SETLIST_NAME: &str = "DEMO";
const FIRST_FILE_ID: u64 = 1000;
const EMPTY_CELL: u64 = 8;
const PRODUCT: &str = "P33";
const FIRMWARE: u64 = 0x0380_0000;
const BUILD: &str = "demo";
const SNAPSHOT_NAMES: [&str; 3] = ["Verse", "Chorus", "Solo"];
const TEMPO: f32 = 120.0;
const SETTING_GLOBAL_BPM: (u64, u64) = (0, 15);
const SETTING_PRESET_TEMPO: (u64, u64) = (2, 16);
const IR_SAMPLES: i32 = 2048;
/// What the simulator answers requests it has no handler for; the demo answers bad indexes the same way.
const REFUSED: SimReply = SimReply::Refuse { status: 255, code: -1 };

#[derive(Clone, Copy)]
enum Display {
    Knob,
    Percent,
    Db,
    Time,
}

impl Display {
    fn name(self) -> &'static str {
        match self {
            Display::Knob => "knob",
            Display::Percent => "percent",
            Display::Db => "db",
            Display::Time => "time",
        }
    }

    fn unit(self) -> Option<&'static str> {
        match self {
            Display::Db => Some("db"),
            Display::Time => Some("sec"),
            Display::Knob | Display::Percent => None,
        }
    }
}

struct Param {
    title: &'static str,
    display: Display,
    min: f32,
    max: f32,
    default: f32,
}

const fn knob(title: &'static str, default: f32) -> Param {
    Param { title, display: Display::Knob, min: 0.0, max: 1.0, default }
}

const fn percent(title: &'static str, default: f32) -> Param {
    Param { title, display: Display::Percent, min: 0.0, max: 1.0, default }
}

const fn db(title: &'static str, min: f32, max: f32, default: f32) -> Param {
    Param { title, display: Display::Db, min, max, default }
}

const fn time(title: &'static str, min: f32, max: f32, default: f32) -> Param {
    Param { title, display: Display::Time, min, max, default }
}

struct Model {
    id: u64,
    title: &'static str,
    category: &'static str,
    kind: u64,
    dsp: u64,
    params: &'static [Param],
}

const CATEGORIES: [(&str, &str); 7] = [
    ("dynamics", "Dynamics"),
    ("distortion", "Distortion"),
    ("amp", "Amp"),
    ("cab", "Cab"),
    ("modulation", "Modulation"),
    ("delay", "Delay"),
    ("reverb", "Reverb"),
];

const COMP: &Model = &Model {
    id: 9001,
    title: "Studio Comp",
    category: "dynamics",
    kind: 1,
    dsp: 300,
    params: &[db("Threshold", -60.0, 0.0, -24.0), knob("Attack", 0.4), knob("Release", 0.5), percent("Mix", 1.0), db("Level", -12.0, 12.0, 0.0)],
};
const GATE: &Model = &Model {
    id: 9002,
    title: "Noise Gate",
    category: "dynamics",
    kind: 1,
    dsp: 150,
    params: &[db("Threshold", -80.0, 0.0, -55.0), knob("Decay", 0.3)],
};
const DRIVE: &Model = &Model {
    id: 9003,
    title: "Blue Drive",
    category: "distortion",
    kind: 1,
    dsp: 400,
    params: &[knob("Drive", 0.45), knob("Tone", 0.55), knob("Level", 0.6)],
};
const FUZZ: &Model = &Model {
    id: 9004,
    title: "Fuzz Box",
    category: "distortion",
    kind: 1,
    dsp: 400,
    params: &[knob("Fuzz", 0.75), knob("Tone", 0.4), knob("Volume", 0.5)],
};
const BOOST: &Model = &Model {
    id: 9005,
    title: "Clean Boost",
    category: "distortion",
    kind: 1,
    dsp: 250,
    params: &[db("Gain", 0.0, 20.0, 6.0), knob("Bass", 0.5), knob("Treble", 0.5)],
};
const CLEAN: &Model = &Model {
    id: 9006,
    title: "Clean Combo",
    category: "amp",
    kind: 17,
    dsp: 2000,
    params: &[knob("Drive", 0.3), knob("Bass", 0.5), knob("Mid", 0.55), knob("Treble", 0.6), knob("Presence", 0.5), knob("Master", 0.7)],
};
const STACK: &Model = &Model {
    id: 9007,
    title: "Brit Stack",
    category: "amp",
    kind: 17,
    dsp: 2200,
    params: &[knob("Drive", 0.65), knob("Bass", 0.45), knob("Mid", 0.7), knob("Treble", 0.6), knob("Presence", 0.55), knob("Master", 0.5)],
};
const CAB: &Model = &Model {
    id: 9008,
    title: "Open 2x12",
    category: "cab",
    kind: 1,
    dsp: 900,
    params: &[knob("Distance", 0.3), knob("Air", 0.4), db("Level", -12.0, 12.0, 0.0)],
};
const CHORUS: &Model = &Model {
    id: 9009,
    title: "Chorus",
    category: "modulation",
    kind: 1,
    dsp: 400,
    params: &[knob("Speed", 0.3), knob("Depth", 0.5), percent("Mix", 0.5)],
};
const PHASER: &Model = &Model {
    id: 9010,
    title: "Phaser",
    category: "modulation",
    kind: 1,
    dsp: 400,
    params: &[knob("Speed", 0.4), percent("Feedback", 0.3), percent("Mix", 0.5)],
};
const ECHO: &Model = &Model {
    id: 9011,
    title: "Tape Echo",
    category: "delay",
    kind: 8,
    dsp: 700,
    params: &[time("Time", 0.02, 2.0, 0.38), percent("Feedback", 0.35), percent("Mix", 0.3), knob("Wow", 0.2)],
};
const PLATE: &Model = &Model {
    id: 9012,
    title: "Plate Verb",
    category: "reverb",
    kind: 1,
    dsp: 900,
    params: &[time("Decay", 0.5, 10.0, 2.4), time("Pre-delay", 0.0, 0.5, 0.02), knob("Tone", 0.5), percent("Mix", 0.25)],
};
const HALL: &Model = &Model {
    id: 9013,
    title: "Hall Verb",
    category: "reverb",
    kind: 1,
    dsp: 1000,
    params: &[time("Decay", 0.5, 10.0, 4.5), time("Pre-delay", 0.0, 0.5, 0.04), percent("Mix", 0.35)],
};

const MODELS: [&Model; 13] = [COMP, GATE, DRIVE, FUZZ, BOOST, CLEAN, STACK, CAB, CHORUS, PHASER, ECHO, PLATE, HALL];

struct Placed {
    position: usize,
    model: &'static Model,
    enabled: bool,
    values: &'static [(usize, f32)],
}

const fn on(position: usize, model: &'static Model, values: &'static [(usize, f32)]) -> Placed {
    Placed { position, model, enabled: true, values }
}

const fn off(position: usize, model: &'static Model, values: &'static [(usize, f32)]) -> Placed {
    Placed { position, model, enabled: false, values }
}

const PRESETS: &[(&str, &[Placed])] = &[
    ("Glass Clean", &[on(1, COMP, &[]), on(2, CLEAN, &[(0, 0.25)]), on(3, CAB, &[]), off(4, CHORUS, &[]), on(6, PLATE, &[(3, 0.22)])]),
    ("Warm Crunch", &[on(1, DRIVE, &[]), on(2, STACK, &[(0, 0.5)]), on(3, CAB, &[]), off(5, ECHO, &[]), on(6, HALL, &[(2, 0.2)])]),
    (
        "Lead Boost",
        &[on(1, GATE, &[]), on(2, BOOST, &[(0, 8.0)]), on(3, STACK, &[(0, 0.72)]), on(4, CAB, &[]), on(5, ECHO, &[(0, 0.45), (2, 0.25)]), on(6, PLATE, &[(3, 0.18)])],
    ),
    (
        "Ambient Swell",
        &[on(1, COMP, &[]), on(2, CLEAN, &[(0, 0.2)]), on(3, CAB, &[]), on(4, ECHO, &[(0, 0.6), (1, 0.55), (2, 0.4)]), on(5, HALL, &[(0, 8.0), (2, 0.5)]), on(6, CHORUS, &[])],
    ),
    ("Funk Rhythm", &[on(1, COMP, &[(0, -30.0)]), on(2, PHASER, &[]), on(3, CLEAN, &[(0, 0.35)]), on(4, CAB, &[])]),
    ("Slap Echo", &[on(1, CLEAN, &[(0, 0.4)]), on(2, CAB, &[]), on(3, ECHO, &[(0, 0.12), (1, 0.08), (2, 0.35)]), on(5, PLATE, &[(3, 0.15)])]),
    ("Doom Fuzz", &[on(1, GATE, &[(0, -45.0)]), on(2, FUZZ, &[]), on(3, STACK, &[(0, 0.4), (1, 0.7)]), on(4, CAB, &[]), off(6, HALL, &[])]),
    ("Practice", &[on(1, CLEAN, &[]), on(2, CAB, &[])]),
];

const IRS: [(&str, f32); 4] = [("Room 1x12", 0.9990), ("Bright 4x12", 0.9970), ("Dark 2x12", 0.9995), ("Tight 1x10", 0.9950)];

const FAVORITES: [(&str, Placed); 3] = [
    ("Big Plate", on(0, PLATE, &[(0, 6.0), (3, 0.4)])),
    ("Slap Back", on(0, ECHO, &[(0, 0.11), (1, 0.05), (2, 0.3)])),
    ("Edge Boost", on(0, BOOST, &[(0, 10.0)])),
];

/// The demo unit: a [`SimDevice`] that answers with the demo presets. Connect to it with
/// [`SimDevice::link`] as often as needed; its presets and edits last as long as it does.
pub fn unit() -> SimDevice {
    type Answer = fn(&mut State, &Value) -> SimReply;
    let handlers: [(Port, u8, Answer); 15] = [
        (EDITOR, editor_cmd::CURRENT_PRESET, State::current_preset),
        (EDITOR, editor_cmd::EDIT_BUFFER, State::edit_buffer),
        (EDITOR, editor_cmd::GLOBALS, State::globals),
        (EDITOR, editor_cmd::LOAD_PRESET, State::load_preset),
        (EDITOR, editor_cmd::SET_PARAMETER, State::set_parameter),
        (EDITOR, editor_cmd::SET_BLOCK_ENABLED, State::set_block_enabled),
        (EDITOR, editor_cmd::SAVE_PRESET, State::save_preset),
        (EDITOR, editor_cmd::SET_SETTING, State::set_setting),
        (LIBRARIAN, librarian_cmd::SETLISTS, State::setlists),
        (LIBRARIAN, librarian_cmd::PRESET_LIST, State::preset_list),
        (LIBRARIAN, librarian_cmd::PRESET_FILE, State::preset_file),
        (LIBRARIAN, librarian_cmd::IR_LIST, State::ir_list),
        (LIBRARIAN, librarian_cmd::IR_DATA, State::ir_data),
        (LIBRARIAN, librarian_cmd::FAVORITE_LIST, State::favorite_list),
        (LIBRARIAN, librarian_cmd::FAVORITE, State::favorite),
    ];
    let sim = SimDevice::new();
    let state = Arc::new(Mutex::new(State::new()));
    for (port, cmd, answer) in handlers {
        let state = Arc::clone(&state);
        sim.on(port.service, cmd, move |params| answer(&mut state.lock().expect("a demo handler panicked"), params));
    }
    sim
}

/// The catalog naming the demo unit's models.
pub fn catalog() -> Result<Catalog> {
    let models: Vec<_> = MODELS.iter().enumerate().map(|(i, m)| model_json(i, m)).collect();
    let browser: Vec<_> = CATEGORIES
        .iter()
        .enumerate()
        .map(|(i, (category, folder))| {
            let items: Vec<_> = MODELS.iter().filter(|m| m.category == *category).map(|m| json!({"title": m.title, "kind": m.kind, "model": m.id, "cab": null})).collect();
            json!({"category": category, "category_index": i, "folder": folder, "folder_index": 0, "items": items})
        })
        .collect();
    let doc = json!({
        "format": catalog::FORMAT,
        "version": catalog::FORMAT_VERSION,
        "generator": {"tool": "hxs-core demo", "version": env!("CARGO_PKG_VERSION")},
        "source": {"md5": "", "product": "HX Stomp", "device_id": null, "firmware": null, "stock_md5": null, "hxtra": null},
        "models": models,
        "browser": browser
    });
    Catalog::parse(&serde_json::to_vec(&doc)?)
}

fn model_json(index: usize, m: &Model) -> serde_json::Value {
    let params: Vec<_> = m
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            json!({
                "index": i, "slot": i, "name": internal_name(p.title), "title": p.title, "short_title": null,
                "type": "float", "min": p.min, "max": p.max, "default": p.default, "unit": p.display.unit(),
                "display": p.display.name(), "choices": null, "visible": true, "sync": false, "hxtra_added": false
            })
        })
        .collect();
    json!({
        "preset_id": m.id, "model_id": index, "name": format!("Demo_{}", internal_name(m.title)), "title": m.title,
        "stock_title": null, "real_name": null, "category": m.category, "subcategory": null, "legacy": null,
        "dsp_cost": m.dsp, "hxtra_added": false, "params": params
    })
}

fn internal_name(title: &str) -> String {
    title.chars().filter(char::is_ascii_alphanumeric).collect()
}

#[derive(Clone)]
struct Block {
    position: usize,
    model: &'static Model,
    enabled: bool,
    values: Vec<Value>,
}

impl Block {
    fn new(p: &Placed) -> Self {
        let mut values: Vec<Value> = p.model.params.iter().map(|param| Value::F32(param.default)).collect();
        for &(index, value) in p.values {
            values[index] = Value::F32(value);
        }
        Self { position: p.position, model: p.model, enabled: p.enabled, values }
    }

    fn cell(&self) -> Value {
        let model = int_map(&[(block_key::MODEL_ID, Value::from(self.model.id)), (block_key::CAB_ID, Value::from(-1))]);
        let values = int_map(&[(block_key::PARAM_COUNT, Value::from(self.values.len() as u64)), (block_key::VALUE_LIST, Value::Array(self.values.clone()))]);
        let body = int_map(&[
            (block_key::MODEL, model),
            (block_key::KIND, Value::from(self.model.kind)),
            (block_key::ENABLED, Value::from(self.enabled)),
            (block_key::VALUES, values),
        ]);
        int_map(&[(BLOCK_TYPE_KEY, Value::from(BLOCK_TYPE_PROCESSING)), (BLOCK_BODY_KEY, body)])
    }
}

#[derive(Clone)]
struct Preset {
    name: String,
    blocks: Vec<Block>,
}

impl Preset {
    fn file(&self) -> Vec<u8> {
        let mut cells = vec![int_map(&[(BLOCK_TYPE_KEY, Value::from(EMPTY_CELL))]); BLOCK_POSITIONS];
        for b in &self.blocks {
            cells[b.position] = b.cell();
        }
        let meta = int_map(&[(meta_key::PRODUCT, name(PRODUCT)), (meta_key::VERSION, Value::from(FIRMWARE)), (meta_key::BUILD, name(BUILD))]);
        preset::encode(&[(SECTION_META, meta), (SECTION_BLOCKS, int_map(&[(BLOCK_GRID_KEY, Value::Array(cells))])), (SECTION_SNAPSHOTS, self.snapshots())])
    }

    fn snapshots(&self) -> Value {
        let blocks = Value::Array(self.blocks.iter().map(|b| Value::Array(vec![Value::from(b.position as u64), Value::from(b.enabled)])).collect());
        let list = SNAPSHOT_NAMES
            .iter()
            .map(|n| {
                int_map(&[
                    (snapshot::key::VALID, Value::from(true)),
                    (snapshot::key::CONTROLLERS, Value::Array(Vec::new())),
                    (snapshot::key::BLOCKS, blocks.clone()),
                    (snapshot::key::NAME, name(n)),
                    (snapshot::key::TEMPO, Value::F32(TEMPO)),
                ])
            })
            .collect();
        int_map(&[(snapshot::key::LIST, Value::Array(list))])
    }
}

struct Setting {
    group: u64,
    id: u64,
    value: Value,
}

struct State {
    presets: Vec<Preset>,
    slot: usize,
    edit: Preset,
    modified: bool,
    settings: Vec<Setting>,
    irs: Vec<(&'static str, Vec<u8>)>,
}

impl State {
    fn new() -> Self {
        let presets: Vec<Preset> = PRESETS.iter().map(|(n, blocks)| Preset { name: (*n).to_owned(), blocks: blocks.iter().map(Block::new).collect() }).collect();
        let setting = |(group, id): (u64, u64)| Setting { group, id, value: Value::F32(TEMPO) };
        Self {
            edit: presets[0].clone(),
            presets,
            slot: 0,
            modified: false,
            settings: vec![setting(SETTING_GLOBAL_BPM), setting(SETTING_PRESET_TEMPO)],
            irs: IRS.iter().map(|&(n, decay)| (n, impulse(decay))).collect(),
        }
    }

    fn slot_in(&self, params: &Value) -> Option<usize> {
        match (int(params, key::SETLIST), int(params, key::PRESET).map(|s| s as usize)) {
            (Some(SETLIST), Some(slot)) if slot < self.presets.len() => Some(slot),
            _ => None,
        }
    }

    fn current_preset(&mut self, _: &Value) -> SimReply {
        SimReply::Done(int_map(&[
            (key::SETLIST, Value::from(SETLIST)),
            (key::PRESET, Value::from(self.slot as u64)),
            (key::NAME, name(&self.edit.name)),
            (key::MODIFIED, Value::from(self.modified)),
            (key::SNAPSHOT, Value::from(0)),
        ]))
    }

    fn edit_buffer(&mut self, _: &Value) -> SimReply {
        SimReply::Done(Value::Binary(self.edit.file()))
    }

    fn globals(&mut self, _: &Value) -> SimReply {
        let groups = SETTING_GROUPS
            .iter()
            .map(|&g| {
                let entries = self.settings.iter().filter(|s| s.group == g).map(|s| int_map(&[(s.id, s.value.clone())])).collect();
                (Value::from(g), Value::Array(entries))
            })
            .collect();
        SimReply::Done(Value::Binary(msg::encode_value(&Value::Map(groups))))
    }

    fn load_preset(&mut self, params: &Value) -> SimReply {
        match self.slot_in(params) {
            Some(slot) => {
                self.slot = slot;
                self.edit = self.presets[slot].clone();
                self.modified = false;
                SimReply::DoneThen(Value::Nil, vec![note(notify::kind::PRESET_LOADED, slot, &[])])
            }
            None => REFUSED,
        }
    }

    fn set_parameter(&mut self, params: &Value) -> SimReply {
        let target = int(params, key::BLOCK).zip(int(params, key::PARAMETER_INDEX)).zip(msg::get(params, key::SETTING_VALUE));
        let slot = target.and_then(|((position, index), value)| Some((self.block(position)?.values.get_mut(index as usize)?, value)));
        match slot {
            Some((v, value)) => {
                *v = value.clone();
                self.modified = true;
                SimReply::Done(Value::Nil)
            }
            None => REFUSED,
        }
    }

    fn set_block_enabled(&mut self, params: &Value) -> SimReply {
        let enabled = msg::get(params, key::ENABLED).and_then(Value::as_bool);
        match (int(params, key::BLOCK).and_then(|p| self.block(p)), enabled) {
            (Some(block), Some(enabled)) => {
                block.enabled = enabled;
                self.modified = true;
                SimReply::Done(Value::Nil)
            }
            _ => REFUSED,
        }
    }

    fn block(&mut self, position: u64) -> Option<&mut Block> {
        self.edit.blocks.iter_mut().find(|b| b.position as u64 == position)
    }

    fn save_preset(&mut self, params: &Value) -> SimReply {
        match (self.slot_in(params), msg::get(params, key::NAME).and_then(msg::text)) {
            (Some(slot), Some(new_name)) => {
                let renamed = self.presets[slot].name != new_name;
                self.presets[slot] = Preset { name: new_name.clone(), ..self.edit.clone() };
                if slot == self.slot {
                    self.edit.name = new_name.clone();
                    self.modified = false;
                }
                let notes = match renamed {
                    true => vec![note(notify::kind::PRESET_RENAMED, slot, &[(notify::key::NAME, name(&new_name))])],
                    false => Vec::new(),
                };
                SimReply::DoneThen(Value::Nil, notes)
            }
            _ => REFUSED,
        }
    }

    fn set_setting(&mut self, params: &Value) -> SimReply {
        match (int(params, key::SETTING_ID), msg::get(params, key::SETTING_VALUE)) {
            (Some(id), Some(value)) if self.settings.iter().any(|s| s.id == id) => {
                for s in self.settings.iter_mut().filter(|s| s.id == id) {
                    s.value = value.clone();
                }
                SimReply::Done(Value::Nil)
            }
            _ => REFUSED,
        }
    }

    fn setlists(&mut self, _: &Value) -> SimReply {
        SimReply::Done(Value::Array(vec![int_map(&[(SETLIST, name(SETLIST_NAME))])]))
    }

    fn preset_list(&mut self, params: &Value) -> SimReply {
        match int(params, key::SETLIST) {
            Some(SETLIST) => SimReply::Done(Value::Array(
                self.presets.iter().enumerate().map(|(slot, p)| int_map(&[(FIRST_FILE_ID + slot as u64, int_map(&[(key::NAME, name(&p.name))]))])).collect(),
            )),
            _ => REFUSED,
        }
    }

    fn preset_file(&mut self, params: &Value) -> SimReply {
        match self.slot_in(params) {
            Some(slot) => SimReply::Done(Value::Binary(self.presets[slot].file())),
            None => REFUSED,
        }
    }

    fn ir_list(&mut self, _: &Value) -> SimReply {
        SimReply::Done(Value::Array(
            self.irs
                .iter()
                .enumerate()
                .map(|(i, (n, data))| int_map(&[(key::IR_INDEX, Value::from(i as u64)), (key::NAME, name(n)), (key::LIST_MD5, Value::from(ir_md5(data)))]))
                .collect(),
        ))
    }

    fn ir_data(&mut self, params: &Value) -> SimReply {
        match int(params, key::IR_INDEX).and_then(|i| self.irs.get(i as usize)) {
            Some((_, data)) => SimReply::Done(Value::Binary(data.clone())),
            None => REFUSED,
        }
    }

    fn favorite_list(&mut self, _: &Value) -> SimReply {
        SimReply::Done(Value::Array(
            FAVORITES.iter().enumerate().map(|(i, (n, _))| int_map(&[(key::FAVORITE_INDEX, Value::from(i as u64)), (key::NAME, name(n))])).collect(),
        ))
    }

    fn favorite(&mut self, params: &Value) -> SimReply {
        match int(params, key::FAVORITE_INDEX).and_then(|i| FAVORITES.get(i as usize)) {
            Some((n, placed)) => SimReply::Done(int_map(&[(key::NAME, name(n)), (key::FAVORITE_BLOCK, Block::new(placed).cell())])),
            None => REFUSED,
        }
    }
}

/// A notification of `kind` about preset `slot` of the demo setlist, with `extra` in its payload.
fn note(kind: u64, slot: usize, extra: &[(u64, Value)]) -> Value {
    let fields = [(notify::key::SETLIST, Value::from(SETLIST)), (notify::key::SLOT, Value::from(slot as u64))];
    let payload = int_map(&[&fields[..], extra].concat());
    int_map(&[(msg::NOTE_KIND, Value::from(kind)), (msg::NOTE_BODY, int_map(&[(notify::key::PAYLOAD, payload)]))])
}

/// A synthetic impulse: alternating samples that decay by `decay` each, as little-endian f32.
fn impulse(decay: f32) -> Vec<u8> {
    (0..IR_SAMPLES).flat_map(|i| (decay.powi(i) * if i % 2 == 0 { 1.0 } else { -0.5 }).to_le_bytes()).collect()
}

fn int(params: &Value, k: u64) -> Option<u64> {
    msg::get(params, k).and_then(Value::as_u64)
}

fn name(text: &str) -> Value {
    Value::from(format!("{text}\0"))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use super::*;
    use crate::device::{DeviceHandle, Event, Options};
    use crate::globals::Globals;
    use crate::preset::PresetFile;
    use crate::Error;
    use crate::stomp::Stomp;

    const T: Duration = Duration::from_millis(500);
    const WAIT: Duration = Duration::from_secs(5);

    fn connect() -> (DeviceHandle, Receiver<Event>) {
        let sim = unit();
        DeviceHandle::spawn(move || Stomp::over(sim.link(), T), Options::default())
    }

    #[test]
    fn every_preset_reads_back_with_catalog_models_and_snapshots() {
        let catalog = catalog().unwrap();
        assert_eq!(catalog.models.len(), MODELS.len());
        for p in &State::new().presets {
            let file = PresetFile::parse(p.file()).unwrap();
            let blocks = file.blocks().unwrap();
            assert_eq!(blocks.len(), p.blocks.len(), "{}", p.name);
            for b in &blocks {
                let model = catalog.model(b.preset_id).unwrap();
                assert_eq!(b.params.len(), model.params.len(), "{} at {}", p.name, b.position);
            }
            let names: Vec<String> = snapshot::snapshots(&file).unwrap().into_iter().map(|s| s.name).collect();
            assert_eq!(names, SNAPSHOT_NAMES);
            assert_eq!(file.device_meta().unwrap().firmware, FIRMWARE);
        }
    }

    #[test]
    fn connects_loads_presets_and_keeps_edits() {
        let (handle, events) = connect();
        let state = handle.connect().wait().unwrap();
        assert_eq!((state.current.slot, state.current.name.as_str(), state.presets.len()), (0, "Glass Clean", PRESETS.len()));
        assert!(Globals::parse(state.globals).unwrap().get(SETTING_PRESET_TEMPO.0, SETTING_PRESET_TEMPO.1).is_some());

        handle.select_preset(SETLIST, 3).wait().unwrap();
        let loaded = std::iter::from_fn(|| events.recv_timeout(WAIT).ok()).find_map(|e| match e {
            Event::PresetLoaded { current, .. } => Some(current),
            _ => None,
        });
        assert_eq!(loaded.map(|c| c.name), Some("Ambient Swell".into()));

        handle.set_parameter(4, 0, 1, Value::F32(0.7)).wait().unwrap();
        handle.set_block_enabled(6, false).wait().unwrap();
        let edit = PresetFile::parse(handle.run(|s| s.edit_buffer()).wait().unwrap()).unwrap();
        let blocks = edit.blocks().unwrap();
        let at = |p| blocks.iter().find(|b| b.position == p).unwrap();
        assert_eq!((at(4).params[1].clone(), at(6).enabled), (Value::F32(0.7), false));
        assert!(handle.run(|s| s.current_preset()).wait().unwrap().modified);

        handle.save_preset(SETLIST, 3, "Swell 2").wait().unwrap();
        let list = handle.run(|s| s.preset_list(SETLIST)).wait().unwrap();
        assert_eq!(list[3].name, "Swell 2");
    }

    #[test]
    fn reads_irs_and_favorites() {
        let (handle, _events) = connect();
        handle.connect().wait().unwrap();
        let irs = handle.run(|s| s.ir_list()).wait().unwrap();
        assert_eq!(irs.len(), IRS.len());
        let data = handle.run(|s| s.ir_data(1)).wait().unwrap();
        assert_eq!(irs[1].md5.as_deref(), Some(ir_md5(&data).as_str()));
        let favorite = handle.run(|s| s.favorite(0)).wait().unwrap();
        let body = msg::get(&favorite, key::FAVORITE_BLOCK).and_then(|c| msg::get(c, BLOCK_BODY_KEY)).unwrap();
        assert_eq!(preset::Block::parse(0, body).unwrap().preset_id, PLATE.id);
    }

    #[test]
    fn refuses_what_it_does_not_keep() {
        let (handle, _events) = connect();
        handle.connect().wait().unwrap();
        assert!(matches!(handle.set_parameter(8, 0, 0, Value::F32(0.5)).wait(), Err(Error::Refused { .. })));
        assert!(matches!(handle.select_preset(SETLIST, PRESETS.len()).wait(), Err(Error::Refused { .. })));
        assert!(matches!(handle.run(|s| s.delete_ir(0)).wait(), Err(Error::Refused { .. })));
        assert!(matches!(handle.run(|s| s.remove_block(1)).wait(), Err(Error::Refused { .. })));
    }
}
