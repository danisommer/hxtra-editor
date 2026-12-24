//! The edit screen: the preset list, the model browser, the signal chain and the block panel,
//! and the gestures over them: drag and drop (inserting with push everywhere, one block per
//! column), Ctrl+C/Ctrl+V, Delete, Ctrl+Z/Ctrl+Y (the preset's edits) and Ctrl+S.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{Align2, Color32, FontId, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};
use hxs_core::chain::{self, Junctions, Layout, Op};
use hxs_core::preset::{PresetFile, Routing};
use hxs_core::propagate::{self, Hit};

use super::*;
use crate::{icons, knob, theme};

const HISTORY: usize = 100;
const NEW_BLOCK: u64 = u64::MAX;
const TILE: f32 = 62.0;
const ROW_GAP: f32 = 44.0;
const IO_WIDTH: f32 = 46.0;
const CELL: egui::Vec2 = egui::Vec2::new(112.0, 128.0);
const CLIP_MARK: &str = "hxtra-editor";

#[derive(Clone, Copy, PartialEq, Default)]
pub(crate) enum Focus {
    #[default]
    Chain,
    Presets,
}

/// What a drag carries.
#[derive(Clone)]
pub(crate) enum Drag {
    Block(usize),
    /// A model, with the values of `favorite` when it comes from one.
    Model { preset_id: u64, cab: Option<u64>, kind: u64, name: String, favorite: Option<Box<Block>> },
    Presets(Vec<usize>),
}

/// Where a model browser is: all categories, a category's subtypes, or a folder's models.
#[derive(Default, Clone)]
pub(crate) struct BrowserNav {
    category: Option<String>,
    folder: Option<usize>,
}

/// One state of the chain that undo and redo return to. `junctions` is `None` for a serial
/// chain, where the split and the join are not in use.
struct Step {
    blocks: Vec<Block>,
    junctions: Option<Junctions>,
}

impl Step {
    fn new(blocks: Vec<Block>, routing: &Routing) -> Self {
        let parallel = blocks.iter().any(|b| ROW_B.contains(&b.position));
        let junctions = Junctions::of(routing).filter(|_| parallel);
        Self { blocks, junctions }
    }
}

/// The preset list in a new order, and where the dragged group lands in it.
#[derive(Clone)]
struct Reorder {
    setlist: u64,
    order: Vec<PresetEntry>,
    group: std::ops::Range<usize>,
}

/// An update of a favorite waiting for the user to choose the presets it reaches.
#[derive(Clone)]
pub(crate) struct Propagation {
    index: u64,
    name: String,
    body: Value,
    pub(crate) hits: Vec<Hit>,
    chosen: Vec<bool>,
}

#[derive(Default)]
pub(crate) struct EditorState {
    selected: Option<usize>,
    focus: Focus,
    clip: Option<Block>,
    presets_selected: BTreeSet<usize>,
    preset_anchor: Option<usize>,
    preset_clip: Vec<usize>,
    paste_presets: Option<(Vec<usize>, usize)>,
    /// A reordering waiting for the user to give up the current preset's unsaved changes.
    reorder: Option<Reorder>,
    /// Slots waiting for the user to confirm clearing them.
    clear_presets: Option<Vec<usize>>,
    /// The favorite each position's block was last equal to.
    favorite_of: BTreeMap<usize, u64>,
    propagation: Option<Propagation>,
    /// A failed update of a favorite, shown until dismissed.
    failure: Option<String>,
    history: Vec<Step>,
    redo: Vec<Step>,
    browser_search: String,
    browser_nav: BrowserNav,
    footswitch_window: bool,
}

impl EditorState {
    /// Drop the links between blocks and favorites, which belong to the loaded preset.
    pub(crate) fn offer(&mut self, propagation: Propagation) {
        self.propagation = Some(propagation);
    }

    pub(crate) fn report(&mut self, failure: Option<String>) {
        self.failure = failure.or_else(|| self.failure.take());
    }

    pub(crate) fn forget_favorites(&mut self) {
        self.favorite_of.clear();
    }
}

pub(crate) fn position_name(position: usize) -> String {
    snapshot::slot_label(position).unwrap_or_else(|| format!("#{position}"))
}

impl Reorder {
    /// The new order with each entry numbered by its position in it.
    fn order_slots(&self) -> Vec<PresetEntry> {
        self.order.iter().enumerate().map(|(slot, p)| PresetEntry { slot, ..p.clone() }).collect()
    }
}

fn layout_of(blocks: &[Block]) -> Layout {
    blocks.iter().map(|b| (b.position, b.position as u64)).collect()
}

fn category_of(c: Option<&Catalog>, preset_id: u64) -> String {
    match c.and_then(|c| c.model(preset_id)) {
        Some(m) if m.is_capture() => "capture".into(),
        Some(m) => m.category.clone().unwrap_or_default(),
        None => String::new(),
    }
}

fn model_name(c: Option<&Catalog>, style: NameStyle, preset_id: u64) -> String {
    c.and_then(|c| c.model(preset_id)).map_or(format!("model {preset_id}"), |m| m.display_name(style).to_owned())
}

/// Each model's defaults, for the edits that give a block a new model.
fn defaults_of(c: Option<&Catalog>) -> impl Fn(u64) -> Option<Vec<Value>> + '_ {
    move |id| c.and_then(|c| c.model(id)).map(|m| m.params.iter().map(Param::default_value).collect())
}

/// Leave out the writes of internal data parameters, which are not knobs.
fn without_data(c: Option<&Catalog>, target: &[Block], ops: Vec<Op>) -> Vec<Op> {
    let is_data = |position: u64, index: u64| {
        let block = target.iter().find(|b| b.position as u64 == position);
        let param = block.and_then(|b| c.and_then(|c| c.model(b.preset_id))).and_then(|m| m.param(index as usize));
        param.is_some_and(|p| p.kind == ParamKind::Data)
    };
    ops.into_iter().filter(|op| !matches!(op, Op::Set { position, index, .. } if is_data(*position, *index))).collect()
}

/// Whether `drag` may be dropped on `position` of the chain `layout`.
fn droppable(layout: &Layout, drag: &Drag, position: usize) -> bool {
    match drag {
        Drag::Block(from) => *from == position || chain::insert(layout, *from as u64, Some(*from), position).is_some(),
        Drag::Model { .. } => layout.contains_key(&position) || chain::insert(layout, NEW_BLOCK, None, position).is_some(),
        Drag::Presets(_) => false,
    }
}

/// The selected presets if `slot` is one of them, else just `slot`.
fn group_of(selected: &BTreeSet<usize>, slot: usize) -> Vec<usize> {
    match selected.contains(&slot) {
        true => selected.iter().copied().collect(),
        false => vec![slot],
    }
}

/// A small button drawn as one of our icons.
fn icon_button(ui: &mut egui::Ui, icon: &str, tip: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 6.0, theme::TILE);
    }
    icons::ui(ui.painter(), rect, icon, if r.hovered() { theme::SELECTED } else { theme::TEXT });
    r.on_hover_text(tip)
}

/// A gesture on the chain or the panel, handled after drawing.
enum Act {
    Select(usize),
    Drop(Drag, usize),
    Toggle(usize),
    Param { position: usize, index: usize, value: Value, old: Value, began: bool },
    Target(Vec<Block>, &'static str),
    Favorite(usize, String),
    UpdateFavorite(usize, u64, String),
    Bypass(usize, u64),
    FollowSnapshots(usize, bool),
    Controller(usize, usize, stomp::ControllerSource),
    Range(usize, usize, bool, Value),
    Remove(usize),
    Copy,
    Paste,
    MoveJunction(bool, u64),
    BypassMidi(usize, u64),
}

/// The column boundaries the split and the join sit on: 1 before the first column, 9 after
/// the last.
const BOUNDARIES: std::ops::RangeInclusive<u64> = 1..=9;

impl App {
    pub(crate) fn screen_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let screens = [
            (Tab::Edit, "edit", "Edit the preset"),
            (Tab::Library, "library", "Library: backup, restore, IRs and captures"),
            (Tab::Favorites, "favorites", "Favorites"),
            (Tab::Catalog, "catalog", "Model catalog"),
            (Tab::Settings, "settings", "Global settings"),
            (Tab::Log, "log", "Log"),
        ];
        for (tab, icon, tip) in screens {
            let (rect, r) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
            let on = self.tab == tab;
            if on {
                ui.painter().rect_filled(rect, 6.0, theme::TILE);
            }
            let color = match (on, r.hovered()) {
                (true, _) => theme::SELECTED,
                (false, true) => theme::TEXT,
                (false, false) => theme::MUTED,
            };
            icons::screen(ui.painter(), rect, icon, color);
            if r.on_hover_text(tip).clicked() {
                self.tab = tab;
            }
        }
    }

    fn catalog_in_use(&self) -> Option<&Catalog> {
        self.catalog.as_ref().filter(|_| !self.catalog_ignored)
    }

    fn push_history(&mut self) {
        let Some(d) = &self.device else { return };
        let step = Step::new(d.blocks.clone(), &d.routing);
        self.remember(step);
    }

    fn remember(&mut self, step: Step) {
        self.ed.history.push(step);
        if self.ed.history.len() > HISTORY {
            self.ed.history.remove(0);
        }
        self.ed.redo.clear();
    }

    fn mark_edited(&mut self) {
        if let Some(d) = self.device.as_mut() {
            d.edited = true;
        }
    }

    /// Run edits of the edit buffer on the unit, then read it back for the screen.
    fn edit_job(&mut self, label: &str, f: impl FnOnce(&mut stomp::Stomp) -> hxs_core::Result<()> + Send + 'static) {
        self.mark_edited();
        self.start_job(label, move |s| match f(s) {
            Ok(()) => Ok(JobResult::EditBuffer(s.edit_buffer()?)),
            Err(e) => match s.edit_buffer() {
                Ok(b) => Ok(JobResult::Rejected(b, e.to_string())),
                Err(_) => Err(e),
            },
        });
    }

    /// Turn the chain into `target` (undo, redo, paste, switch, defaults), then put the split
    /// and the join on `junctions`, if given.
    fn reach(&mut self, target: Vec<Block>, junctions: Option<Junctions>, label: &str) {
        let Some(d) = &self.device else { return };
        let c = self.catalog_in_use();
        match chain::reconcile(&d.blocks, &target, defaults_of(c)) {
            Ok(ops) => {
                let ops = without_data(c, &target, ops);
                self.edit_job(label, move |s| {
                    chain::apply(s, &ops)?;
                    junctions.map_or(Ok(()), |j| chain::restore_junctions(s, j))
                });
            }
            Err(e) => self.note(format!("{label}: {e}")),
        }
    }

    pub(crate) fn preset_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Presets");
        let Some(d) = &self.device else {
            ui.weak("not connected");
            return;
        };
        let (setlist, current) = (d.current.setlist, d.current.slot as usize);
        let modifiers = ui.input(|i| i.modifiers);
        let (mut click, mut reorder, mut copy, mut paste, mut export) = (None, None, None, None, None);
        let mut clear = None;
        let selected = &self.ed.presets_selected;
        egui::ScrollArea::vertical().id_salt("presets").show(ui, |ui| {
            for p in &d.presets {
                let text = egui::RichText::new(format!("{:03}  {}", p.slot, p.name));
                let text = if p.slot == current { text.color(theme::SELECTED).strong() } else { text };
                let r = ui.add(egui::SelectableLabel::new(selected.contains(&p.slot), text)).interact(Sense::click_and_drag());
                let group: Vec<usize> = match selected.contains(&p.slot) {
                    true => selected.iter().copied().collect(),
                    false => vec![p.slot],
                };
                r.dnd_set_drag_payload(Drag::Presets(group));
                if let Some(drag) = r.dnd_release_payload::<Drag>() {
                    if let Drag::Presets(slots) = &*drag {
                        reorder = Some((slots.clone(), p.slot));
                    }
                }
                if r.dnd_hover_payload::<Drag>().is_some_and(|d| matches!(*d, Drag::Presets(_))) {
                    ui.painter().hline(r.rect.x_range(), r.rect.top(), Stroke::new(2.0_f32, theme::SELECTED));
                }
                if r.clicked() {
                    click = Some(p.slot);
                }
                r.context_menu(|ui| {
                    if ui.button("Copy  (Ctrl+C)").clicked() {
                        copy = Some(p.slot);
                        ui.close_menu();
                    }
                    if ui.add_enabled(!self.ed.preset_clip.is_empty(), egui::Button::new("Paste over, from here  (Ctrl+V)")).clicked() {
                        paste = Some(p.slot);
                        ui.close_menu();
                    }
                    if ui.button("Delete...  (Del)").clicked() {
                        clear = Some(group_of(selected, p.slot));
                        ui.close_menu();
                    }
                    if ui.button("Export to a file...").clicked() {
                        export = Some((p.slot, p.name.clone()));
                        ui.close_menu();
                    }
                });
            }
        });
        if let Some(slot) = click {
            self.ed.focus = Focus::Presets;
            match (modifiers.command, modifiers.shift, self.ed.preset_anchor) {
                (_, true, Some(anchor)) => self.ed.presets_selected = (anchor.min(slot)..=anchor.max(slot)).collect(),
                (true, _, _) => {
                    if !self.ed.presets_selected.remove(&slot) {
                        self.ed.presets_selected.insert(slot);
                    }
                    self.ed.preset_anchor = Some(slot);
                }
                _ => {
                    self.ed.presets_selected = BTreeSet::from([slot]);
                    self.ed.preset_anchor = Some(slot);
                    let p = self.handle.select_preset(setlist, slot);
                    self.op(format!("load preset {slot:03}"), p);
                }
            }
        }
        if let Some((group, to)) = reorder {
            self.move_presets(setlist, group, to);
        }
        if let Some(slot) = copy {
            let group = match self.ed.presets_selected.contains(&slot) {
                true => self.ed.presets_selected.iter().copied().collect(),
                false => vec![slot],
            };
            self.ed.preset_clip = group;
            ui.ctx().copy_text(CLIP_MARK.into());
        }
        if let Some(to) = paste {
            self.ed.paste_presets = Some((self.ed.preset_clip.clone(), to));
        }
        if clear.is_some() {
            self.ed.clear_presets = clear;
        }
        if let Some((slot, name)) = export {
            self.export_slot = slot;
            self.export_file = default_export_path(slot, &name);
            self.tab = Tab::Library;
        }
    }

    /// Move a group of presets together, in their order, to land right before preset `to`.
    fn move_presets(&mut self, setlist: u64, group: Vec<usize>, to: usize) {
        let Some(d) = &self.device else { return };
        let moving: Vec<PresetEntry> = d.presets.iter().filter(|p| group.contains(&p.slot)).cloned().collect();
        let rest: Vec<PresetEntry> = d.presets.iter().filter(|p| !group.contains(&p.slot)).cloned().collect();
        let at = rest.iter().filter(|p| p.slot < to).count();
        let order: Vec<PresetEntry> = rest[..at].iter().chain(&moving).chain(&rest[at..]).cloned().collect();
        if order.iter().map(|p| p.file_id).eq(d.presets.iter().map(|p| p.file_id)) {
            return;
        }
        let reorder = Reorder { setlist, order, group: at..at + moving.len() };
        let current_moves = stomp::moved_slot(&d.presets, &reorder.order_slots(), d.current.slot as usize).is_some();
        match current_moves && (d.edited || d.current.modified) {
            true => self.ed.reorder = Some(reorder),
            false => self.apply_reorder(reorder),
        }
    }

    /// Store the new order, then load the current preset from the slot it moved to, so that the
    /// unit follows it and a save does not land on another preset.
    fn apply_reorder(&mut self, Reorder { setlist, order, group }: Reorder) {
        let Some(d) = &self.device else { return };
        let before = d.presets.clone();
        self.ed.preset_anchor = Some(group.start);
        self.ed.presets_selected = group.collect();
        self.start_job("moving the presets", move |s| {
            let current = s.current_preset()?;
            s.reorder_presets(setlist, &order)?;
            let list = s.preset_list(setlist)?;
            let follow = stomp::moved_slot(&before, &list, current.slot as usize).filter(|_| current.setlist == setlist);
            Ok(JobResult::ListChanged(list, follow))
        });
    }

    fn reorder_window(&mut self, ctx: &egui::Context) {
        let (Some(reorder), Some(d)) = (self.ed.reorder.clone(), &self.device) else { return };
        let name = d.current.name.clone();
        let (mut proceed, mut cancel) = (false, false);
        egui::Window::new("Unsaved changes").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(format!("This moves \"{name}\", which is then loaded from its new slot."));
            ui.label("Its unsaved changes are lost. To keep them, cancel, save and move it again.");
            ui.horizontal(|ui| {
                proceed = ui.button("Discard and move").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if proceed || cancel {
            self.ed.reorder = None;
        }
        if proceed {
            self.apply_reorder(reorder);
        }
    }

    pub(crate) fn browser_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Models");
        ui.add(egui::TextEdit::singleline(&mut self.ed.browser_search).hint_text("search"));
        let style = self.style;
        let Some(c) = self.catalog.as_ref().filter(|_| !self.catalog_ignored) else {
            ui.weak("Load a catalog (Catalog screen) to browse the models.");
            return;
        };
        let search = self.ed.browser_search.to_lowercase();
        let nav = &mut self.ed.browser_nav;
        let favorites = &self.favorites;
        let mut chosen = None;
        egui::ScrollArea::vertical().id_salt("browser").show(ui, |ui| {
            let from_favorites = favorite_browser(ui, c, favorites, &search);
            chosen = model_browser(ui, c, style, &search, nav).or(from_favorites);
        });
        if let Some(drag) = chosen {
            self.place(drag);
        }
    }

    /// A model clicked in the list: it replaces the selected block, or fills the selected empty
    /// position, exactly as if it were dropped there.
    fn place(&mut self, drag: Drag) {
        match (self.device.is_some(), self.ed.selected.filter(|p| chain::row_of(*p).is_some())) {
            (false, _) => self.note("connect to the HX Stomp first".to_owned()),
            (true, Some(p)) => self.drop_on(drag, p),
            (true, None) => self.note("select a block or an empty position on the chain, then click a model".to_owned()),
        }
    }

    pub(crate) fn editor_screen(&mut self, ui: &mut egui::Ui) {
        if self.device.is_none() {
            ui.heading("Not connected");
            ui.label("Close HX Edit, connect the HX Stomp over USB and press Connect.");
            return;
        }
        self.preset_header(ui);
        ui.add_space(6.0);
        let mut acts = self.chain_grid(ui);
        ui.add_space(10.0);
        acts.extend(self.block_panel(ui));
        for a in acts {
            self.act(a, ui.ctx());
        }
    }

    fn preset_header(&mut self, ui: &mut egui::Ui) {
        let Some(d) = &self.device else { return };
        let (setlist, slot, edited, current_snapshot) = (d.current.setlist, d.current.slot as usize, d.edited, d.snapshot);
        let names: Vec<String> = d.snapshot_names.iter().take(3).cloned().chain(d.bank_b_names.iter().cloned()).collect();
        let bank_b = !d.bank_b_names.is_empty();
        let mut save = false;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.save_name).font(egui::TextStyle::Heading).desired_width(220.0).char_limit(stomp::MAX_PRESET_NAME));
            ui.weak(format!("{:03}{}", slot, if edited { "  edited" } else { "" }));
            save = icon_button(ui, "save", "Save (Ctrl+S): stores the preset in its slot").clicked();
            if icon_button(ui, "refresh", "Read the edit buffer again (briefly interrupts the sound in snapshots 4-6)").clicked() {
                self.start_job("reading the edit buffer", |s| Ok(JobResult::EditBuffer(s.edit_buffer()?)));
            }
            if icon_button(ui, "footswitch", "Footswitches: what each one does, its label and color").clicked() {
                self.ed.footswitch_window = true;
                if let Some(d) = &self.device {
                    for (k, fs) in d.footswitches.iter().take(FOOTSWITCHES as usize).enumerate() {
                        self.footswitch_labels[k] = fs.label.clone();
                        self.footswitch_colors[k] = fs.color.unwrap_or(0);
                    }
                }
            }
        });
        if save {
            self.save_current(setlist, slot);
        }
        let mut job: Option<(bool, u64, String, u64)> = None;
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            icons::ui(ui.painter(), r, "snapshot", theme::MUTED);
            for n in 1..=6u8 {
                let name = names.get(usize::from(n) - 1).cloned().unwrap_or_default();
                let text = match name.is_empty() {
                    true => n.to_string(),
                    false => format!("{n} {name}"),
                };
                let on = current_snapshot == Some(u64::from(n));
                let tip = match (n > 3, bank_b) {
                    (true, false) => "Click: recall (MIDI CC 69). This preset has no snapshots 4-6 saved yet, so they have no names.",
                    _ => "Click: recall (MIDI CC 69). Right-click: name and color",
                };
                let r = ui.selectable_label(on, text).on_hover_text(tip);
                if r.clicked() {
                    let p = self.handle.recall_snapshot(n);
                    self.op(format!("snapshot {n}"), p);
                }
                r.context_menu(|ui| match on {
                    false => {
                        ui.label("Recall this snapshot first: the unit names and colors the active one.");
                    }
                    true => {
                        let index = u64::from(n - 1) % 3;
                        ui.add(egui::TextEdit::singleline(&mut self.snapshot_name).hint_text("name").char_limit(stomp::MAX_SNAPSHOT_NAME));
                        if ui.button("Rename").clicked() {
                            job = Some((true, index, self.snapshot_name.clone(), 0));
                            ui.close_menu();
                        }
                        ui.add(egui::DragValue::new(&mut self.snapshot_color).range(0..=15).prefix("color "));
                        if ui.button("Set color").on_hover_text("The number the unit stores; the palette is not mapped yet").clicked() {
                            job = Some((false, index, String::new(), self.snapshot_color));
                            ui.close_menu();
                        }
                    }
                });
            }
            ui.separator();
            self.tempo_controls(ui);
            ui.separator();
            self.dsp_meter(ui);
        });
        match job {
            Some((true, index, name, _)) => self.edit_job("renaming the snapshot", move |s| s.rename_snapshot(index, &name)),
            Some((false, index, _, color)) => self.edit_job("coloring the snapshot", move |s| s.set_snapshot_color(index, color)),
            None => {}
        }
    }

    fn save_current(&mut self, setlist: u64, slot: usize) {
        match stomp::validate_name(&self.save_name) {
            Ok(()) => {
                let p = self.handle.save_preset(setlist, slot, &self.save_name);
                self.op(format!("save preset {slot:03}"), p);
                if let Some(d) = self.device.as_mut() {
                    d.edited = false;
                    d.current.modified = false;
                }
            }
            Err(e) => self.note(format!("not saved: {e}")),
        }
    }

    fn tempo_controls(&mut self, ui: &mut egui::Ui) {
        let Some(d) = self.device.as_mut() else { return };
        let mut writes = Vec::new();
        let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
        icons::ui(ui.painter(), r, "tempo", theme::MUTED);
        if let Some(t) = d.preset_tempo.as_mut() {
            if ui.add(egui::DragValue::new(t).range(TEMPO_RANGE).speed(0.1).suffix(" BPM")).on_hover_text("This preset's tempo").changed() {
                writes.push((SETTING_PRESET_TEMPO, *t));
            }
        }
        if icon_button(ui, "tap", "Tap tempo: tap at least twice").clicked() {
            let now = Instant::now();
            if self.taps.last().is_some_and(|t| now - *t > TAP_GAP) {
                self.taps.clear();
            }
            self.taps.push(now);
            if self.taps.len() > TAPS_KEPT {
                self.taps.remove(0);
            }
            if let Some(bpm) = tap_bpm(&self.taps) {
                d.preset_tempo = Some(bpm);
                writes.push((SETTING_PRESET_TEMPO, bpm));
            }
        }
        ui.weak("global");
        if let Some(t) = d.global_bpm.as_mut() {
            if ui.add(egui::DragValue::new(t).range(TEMPO_RANGE).speed(0.1).suffix(" BPM")).on_hover_text("The global tempo").changed() {
                writes.push((SETTING_GLOBAL_BPM, *t));
            }
        }
        if writes.iter().any(|(id, _)| *id == SETTING_PRESET_TEMPO) {
            d.edited = true;
        }
        for (id, bpm) in writes {
            let p = self.handle.set_setting(id, Value::F32(bpm));
            self.op(format!("tempo {bpm:.1} BPM"), p);
        }
    }

    fn dsp_meter(&self, ui: &mut egui::Ui) {
        let (Some(d), Some(c)) = (&self.device, self.catalog_in_use()) else { return };
        let ids: Vec<u64> = d.blocks.iter().flat_map(|b| std::iter::once(b.preset_id).chain(b.cab)).collect();
        let (total, _) = c.dsp_total(&ids);
        let bar = egui::ProgressBar::new(total as f32 / 10000.0).desired_width(150.0).text(format!("DSP {:.0}%", total as f32 / 100.0));
        ui.add(bar).on_hover_text("Declared costs: 15% fixed plus each block (HXtra's research); the unit refuses more than 90%");
    }

    fn chain_grid(&mut self, ui: &mut egui::Ui) -> Vec<Act> {
        let mut acts = Vec::new();
        let style = self.style;
        let mut hidden = self.show_hidden;
        let c = self.catalog.as_ref().filter(|_| !self.catalog_ignored);
        let Some(d) = &self.device else { return acts };
        let layout = layout_of(&d.blocks);
        let dragging = egui::DragAndDrop::payload::<Drag>(ui.ctx()).filter(|p| !matches!(**p, Drag::Presets(_)));
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, 2.0 * TILE + ROW_GAP + 34.0), Sense::hover());
        let slot_w = ((width - 2.0 * IO_WIDTH - 24.0) / chain::ROW_LEN as f32).clamp(TILE + 6.0, 130.0);
        let x0 = rect.left() + IO_WIDTH + 12.0;
        let rows_y = [rect.top() + 6.0, rect.top() + 6.0 + TILE + ROW_GAP];
        let center = |row: usize, idx: usize| pos2(x0 + slot_w * (idx as f32 + 0.5), rows_y[row] + TILE / 2.0);
        let painter = ui.painter_at(rect);
        theme::well(&painter, rect, 12.0);
        let line = Stroke::new(1.6_f32, theme::LINE);
        let parallel = d.blocks.iter().any(|b| ROW_B.contains(&b.position));
        let (in_x, out_x) = (x0 - IO_WIDTH / 2.0 - 6.0, x0 + slot_w * chain::ROW_LEN as f32 + IO_WIDTH / 2.0 + 6.0);
        let (ya, yb) = (center(0, 0).y, center(1, 0).y);
        let boundary_x = |k: u64| x0 + slot_w * (k as f32 - 1.0);
        painter.line_segment([pos2(in_x, ya), pos2(out_x, ya)], line);
        for (x, icon, cell) in [(in_x, "in", hxs_core::preset::CELL_INPUT), (out_x, "out", hxs_core::preset::CELL_OUTPUT)] {
            let r = Rect::from_center_size(pos2(x, ya), vec2(IO_WIDTH, TILE));
            if self.ed.selected == Some(cell) {
                theme::glow(&painter, r, 9.0, theme::SELECTED, 1.0);
            }
            theme::plate(&painter, r, 9.0, Color32::from_gray(54));
            icons::ui(&painter, r.shrink(6.0), icon, theme::TEXT);
            if ui.interact(r, ui.id().with(("io", cell)), Sense::click()).on_hover_text(if cell == 0 { "Input: noise gate" } else { "Output: pan and level" }).clicked() {
                acts.push(Act::Select(cell));
            }
        }
        for row in 0..2 {
            for idx in 0..chain::ROW_LEN {
                let position = chain::position(row, idx);
                let tile = Rect::from_center_size(center(row, idx), vec2(TILE, TILE));
                let id = ui.id().with(("slot", position));
                let r = ui.interact(tile, id, Sense::click_and_drag());
                let allowed = dragging.as_ref().is_none_or(|drag| droppable(&layout, drag, position));
                if let Some(drag) = r.dnd_release_payload::<Drag>() {
                    if droppable(&layout, &drag, position) {
                        acts.push(Act::Drop((*drag).clone(), position));
                    }
                }
                let block = d.blocks.iter().find(|b| b.position == position);
                let selected = self.ed.selected == Some(position);
                let hovering_drop = allowed && r.dnd_hover_payload::<Drag>().is_some_and(|p| !matches!(*p, Drag::Presets(_)));
                match block {
                    Some(b) => {
                        let category = category_of(c, b.preset_id);
                        let base = theme::category_color(&category);
                        if selected || hovering_drop {
                            theme::glow(&painter, tile.shrink(3.0), 10.0, theme::SELECTED, 1.2);
                        }
                        icons::block(&painter, tile, &category, base, b.enabled);
                        let name: String = model_name(c, style, b.preset_id).chars().take(16).collect();
                        painter.text(pos2(tile.center().x, tile.bottom() + 4.0), Align2::CENTER_TOP, name, FontId::proportional(11.0), if b.enabled { theme::TEXT } else { theme::MUTED });
                        r.dnd_set_drag_payload(Drag::Block(position));
                        let power_at = tile.right_top() + vec2(-11.0, 11.0);
                        let pr = ui.interact(Rect::from_center_size(power_at, vec2(18.0, 18.0)), id.with("power"), Sense::click());
                        icons::power(&painter, power_at, 6.0, b.enabled, theme::ACCENT);
                        if r.secondary_clicked() {
                            acts.push(Act::Select(position));
                        }
                        let model = c.and_then(|c| c.model(b.preset_id));
                        r.context_menu(|ui| block_menu(ui, b, c, model, style, &mut hidden, &mut acts));
                        if pr.on_hover_text("On/off").clicked() {
                            acts.push(Act::Toggle(position));
                        } else if r.clicked() {
                            acts.push(Act::Select(position));
                        }
                    }
                    None => {
                        let stroke = match (selected || hovering_drop, r.hovered()) {
                            (true, _) => Stroke::new(2.0_f32, theme::SELECTED),
                            (false, true) => Stroke::new(1.5_f32, theme::MUTED),
                            (false, false) => Stroke::new(1.0_f32, Color32::from_gray(46)),
                        };
                        painter.rect_filled(tile.shrink(8.0), 8.0, Color32::from_black_alpha(60));
                        painter.rect_stroke(tile.shrink(8.0), 8.0, stroke);
                        if r.hovered() && dragging.is_none() {
                            painter.text(tile.center(), Align2::CENTER_CENTER, "+", FontId::proportional(22.0), theme::MUTED);
                        }
                        if r.on_hover_text("Select it, then click a model in the list to add it here; or drop one here").clicked() {
                            acts.push(Act::Select(position));
                        }
                    }
                }
                if !allowed {
                    painter.rect_filled(tile.expand(2.0), 10.0, Color32::from_black_alpha(170));
                }
            }
        }
        if parallel {
            let split_k = d.routing.split.as_ref().map_or(1, |s| s.position);
            let join_k = d.routing.join.as_ref().map_or(9, |j| j.position);
            let nearest = |x: f32| BOUNDARIES.min_by(|a, b| (boundary_x(*a) - x).abs().total_cmp(&(boundary_x(*b) - x).abs())).unwrap_or(1);
            let b_columns: Vec<u64> = d.blocks.iter().filter(|b| ROW_B.contains(&b.position)).filter_map(|b| chain::column_of(b.position)).map(|c| c as u64).collect();
            let latest_split = b_columns.iter().min().map_or(1, |c| c + 1);
            let earliest_join = b_columns.iter().max().map_or(9, |c| c + 2);
            let mut shown = [split_k, join_k];
            for (join, k, cell) in [(false, split_k, hxs_core::preset::CELL_SPLIT), (true, join_k, hxs_core::preset::CELL_JOIN)] {
                let id = ui.id().with(("junction", join));
                let r = ui.interact(Rect::from_center_size(pos2(boundary_x(k), ya), vec2(22.0, 22.0)), id, Sense::click_and_drag());
                let target = match (r.dragged() || r.drag_stopped(), r.interact_pointer_pos().or(ui.ctx().pointer_interact_pos())) {
                    (true, Some(p)) => Some(nearest(p.x)),
                    _ => None,
                };
                let (low, high) = match join {
                    true => (earliest_join.max(split_k + 1).min(9), 9),
                    false => (1, latest_split.min(join_k.saturating_sub(1)).max(1)),
                };
                let at = target.map_or(k, |t| t.clamp(low, high));
                shown[usize::from(join)] = at;
                if r.drag_stopped() && at != k {
                    acts.push(Act::MoveJunction(join, at));
                }
                let tip = if join { "Join: drag along the chain to move where the paths meet; click for its mix" } else { "Split: drag along the chain to move where the paths part; click for its settings" };
                if r.on_hover_text(tip).clicked() {
                    acts.push(Act::Select(cell));
                }
                let active = self.ed.selected == Some(cell) || target.is_some();
                let c = pos2(boundary_x(at), ya);
                painter.circle_filled(c + vec2(0.0, 1.5), 7.5, Color32::from_black_alpha(110));
                painter.circle_filled(c, 7.0, if active { theme::SELECTED } else { Color32::from_gray(150) });
                painter.circle_stroke(c, 7.0, Stroke::new(1.0_f32, Color32::from_gray(40)));
                painter.circle_filled(c - vec2(1.8, 1.8), 2.2, Color32::from_white_alpha(90));
            }
            let (sx, jx) = (boundary_x(shown[0]), boundary_x(shown[1]));
            let radius = 10.0;
            let path_b = vec![
                pos2(sx, ya + 8.0),
                pos2(sx, yb - radius),
                pos2(sx + radius * 0.3, yb - radius * 0.3),
                pos2(sx + radius, yb),
                pos2(jx - radius, yb),
                pos2(jx - radius * 0.3, yb - radius * 0.3),
                pos2(jx, yb - radius),
                pos2(jx, ya + 8.0),
            ];
            painter.add(egui::Shape::line(path_b, line));
        }
        self.show_hidden = hidden;
        acts
    }

    fn block_panel(&mut self, ui: &mut egui::Ui) -> Vec<Act> {
        let mut acts = Vec::new();
        let style = self.style;
        let hidden = self.show_hidden;
        let Some(position) = self.ed.selected else {
            ui.weak("Select a block to edit it; drag models from the list on the left onto the chain.");
            return acts;
        };
        if [hxs_core::preset::CELL_INPUT, hxs_core::preset::CELL_OUTPUT, hxs_core::preset::CELL_SPLIT, hxs_core::preset::CELL_JOIN].contains(&position) {
            return self.routing_panel(ui, position);
        }
        let changed = self.changed_favorite(position);
        let catalog = self.catalog.as_ref().filter(|_| !self.catalog_ignored);
        let irs = &self.irs;
        let Some(d) = self.device.as_mut() else { return acts };
        let Some(b) = d.blocks.iter_mut().find(|b| b.position == position) else {
            ui.weak(format!("{} is empty: click a model in the list on the left to add it here, or drop one here.", position_name(position)));
            return acts;
        };
        let model = catalog.and_then(|c| c.model(b.preset_id));
        let category = category_of(catalog, b.preset_id);
        let shadow = egui::epaint::Shadow { offset: vec2(0.0, 4.0), blur: 18.0, spread: 0.0, color: Color32::from_black_alpha(70) };
        egui::Frame::none().fill(theme::TILE).rounding(12.0).inner_margin(12.0).shadow(shadow).stroke(Stroke::new(1.0_f32, theme::EDGE)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                icons::category(ui.painter(), r, &category, theme::category_color(&category));
                let cab = b.cab.map(|id| format!(" + {}", model_name(catalog, style, id))).unwrap_or_default();
                ui.weak(format!("{}  {}", position_name(position), if category.is_empty() { "block" } else { &category }));
                ui.heading(format!("{}{cab}", model_name(catalog, style, b.preset_id)));
                if let (Some(c), Some(m)) = (catalog, model) {
                    version_select(ui, b, c, m, style, &mut acts);
                }
                if let Some(cost) = model.and_then(|m| m.dsp_cost) {
                    ui.weak(format!("DSP {:.1}%", cost as f32 / 100.0));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button("...", |ui| block_menu(ui, b, catalog, model, style, &mut self.show_hidden, &mut acts));
                });
            });
            if let Some((index, name)) = &changed {
                ui.horizontal(|ui| {
                    ui.colored_label(theme::SELECTED, format!("Changed from the favorite \"{name}\"."));
                    if ui.button("Update favorite...").on_hover_text("Replace the favorite's settings with this block's, and choose which presets using the old ones get them too.").clicked() {
                        acts.push(Act::UpdateFavorite(position, *index, name.clone()));
                    }
                });
            }
            ui.separator();
            param_grid(ui, position, model, &mut b.params, hidden, irs, true, &mut acts);
        });
        acts
    }

    /// The panel of the input, the output, the split or the join.
    fn routing_panel(&mut self, ui: &mut egui::Ui, cell: usize) -> Vec<Act> {
        use hxs_core::preset::{CELL_INPUT, CELL_OUTPUT, CELL_SPLIT, INPUT_MODEL, OUTPUT_MODEL};
        let mut acts = Vec::new();
        let (style, hidden) = (self.style, self.show_hidden);
        let catalog = self.catalog.as_ref().filter(|_| !self.catalog_ignored);
        let irs = &self.irs;
        let Some(d) = self.device.as_mut() else { return acts };
        let (title, model_id, values): (&str, u64, &mut Vec<Value>) = match cell {
            CELL_INPUT => ("Input", INPUT_MODEL, &mut d.routing.input),
            CELL_OUTPUT => ("Output", OUTPUT_MODEL, &mut d.routing.output),
            CELL_SPLIT => match d.routing.split.as_mut() {
                Some(j) => ("Split", j.model, &mut j.params),
                None => return acts,
            },
            _ => match d.routing.join.as_mut() {
                Some(j) => ("Join", j.model, &mut j.params),
                None => return acts,
            },
        };
        let model = catalog.and_then(|c| c.model(model_id));
        let shadow = egui::epaint::Shadow { offset: vec2(0.0, 4.0), blur: 18.0, spread: 0.0, color: Color32::from_black_alpha(70) };
        egui::Frame::none().fill(theme::TILE).rounding(12.0).inner_margin(12.0).shadow(shadow).stroke(Stroke::new(1.0_f32, theme::EDGE)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                let icon = if cell == CELL_OUTPUT { "out" } else { "in" };
                icons::ui(ui.painter(), r, icon, theme::TEXT);
                ui.weak(title);
                ui.heading(model.map_or(format!("model {model_id}"), |m| m.display_name(style).to_owned()));
                if cell == CELL_SPLIT {
                    ui.weak("(changing the split type is not known yet)");
                }
            });
            ui.separator();
            param_grid(ui, cell, model, values, hidden, irs, false, &mut acts);
        });
        acts
    }

    fn act(&mut self, a: Act, ctx: &egui::Context) {
        let Some(d) = &self.device else { return };
        let blocks = d.blocks.clone();
        match a {
            Act::Select(p) => {
                self.ed.selected = Some(p);
                self.ed.focus = Focus::Chain;
            }
            Act::Drop(drag, to) => self.drop_on(drag, to),
            Act::Toggle(p) => {
                self.push_history();
                if let Some(b) = self.device.as_mut().and_then(|d| d.blocks.iter_mut().find(|b| b.position == p)) {
                    b.enabled = !b.enabled;
                    let pending = self.handle.set_block_enabled(p as u64, b.enabled);
                    self.op(format!("block {} on/off", position_name(p)), pending);
                }
                self.mark_edited();
            }
            Act::BypassMidi(p, cc) => self.edit_job("assigning the virtual footswitch", move |s| s.assign_bypass_midi(p as u64, cc)),
            Act::MoveJunction(join, to) => {
                self.push_history();
                let routing = self.device.as_mut().map(|d| &mut d.routing);
                if let Some(j) = routing.and_then(|r| if join { r.join.as_mut() } else { r.split.as_mut() }) {
                    j.position = to;
                }
                self.edit_job(if join { "moving the join" } else { "moving the split" }, move |s| s.move_junction(join, to));
            }
            Act::Param { position, index, value, old, began } => {
                if began && blocks.iter().any(|b| b.position == position) {
                    let mut before = blocks;
                    if let Some(v) = before.iter_mut().find(|b| b.position == position).and_then(|b| b.params.get_mut(index)) {
                        *v = old;
                    }
                    let step = self.device.as_ref().map(|d| Step::new(before, &d.routing));
                    step.into_iter().for_each(|s| self.remember(s));
                }
                let pending = self.handle.set_parameter(position as u64, 0, index as u64, value);
                self.op(format!("{} parameter {index}", position_name(position)), pending);
                self.mark_edited();
            }
            Act::Target(target, label) => {
                self.push_history();
                let replaced: Vec<usize> = target.iter().map(|t| t.position).collect();
                let full: Vec<Block> = blocks.iter().filter(|b| !replaced.contains(&b.position)).cloned().chain(target).collect();
                self.reach(full, None, label);
            }
            Act::UpdateFavorite(p, index, name) => {
                let Some(setlist) = self.device.as_ref().map(|d| d.current.setlist) else { return };
                self.start_job("looking for the favorite in the presets", move |s| {
                    let old = s.favorite_body(index)?;
                    let edit = PresetFile::parse(s.edit_buffer()?)?;
                    let body = edit.block_body(p).ok_or_else(|| hxs_core::Error::Preset(format!("no block at position {p}")))?;
                    let hits = propagate::scan(s, setlist, &old)?;
                    let chosen = vec![true; hits.len()];
                    Ok(JobResult::Propagation(Propagation { index, name, body, hits, chosen }))
                });
            }
            Act::Favorite(p, name) => self.new_favorite = Some((p as u64, name)),
            Act::Bypass(p, fs) => self.edit_job("assigning the footswitch", move |s| s.assign_bypass(p as u64, fs)),
            Act::FollowSnapshots(p, follows) => self.edit_job("setting the snapshot bypass", move |s| s.set_snapshot_bypass(p as u64, follows)),
            Act::Controller(p, i, source) => self.edit_job("assigning the controller", move |s| s.assign_controller(p as u64, i as u64, source)),
            Act::Range(p, i, max, v) => self.edit_job("setting the controller range", move |s| s.set_controller_range(p as u64, i as u64, max, v)),
            Act::Remove(p) => self.remove_block(p),
            Act::Copy => self.copy(ctx),
            Act::Paste => self.paste(),
        }
    }

    fn remove_block(&mut self, p: usize) {
        let has = self.device.as_ref().is_some_and(|d| d.blocks.iter().any(|b| b.position == p));
        if has {
            self.push_history();
            self.edit_job("removing the block", move |s| s.remove_block(p as u64));
        }
    }

    /// Insert with push, one block per column: a block moved, or a model added, onto `to`.
    fn drop_on(&mut self, drag: Drag, to: usize) {
        let Some(d) = &self.device else { return };
        let layout = layout_of(&d.blocks);
        match drag {
            Drag::Presets(_) => {}
            Drag::Block(from) if from == to => {}
            Drag::Block(from) => match chain::insert(&layout, from as u64, Some(from), to) {
                Some(new) => {
                    let moves = chain::plan_moves(&layout, &new);
                    self.ed.selected = new.iter().find(|(_, id)| **id == from as u64).map(|(p, _)| *p);
                    self.push_history();
                    self.edit_job("moving the block", move |s| moves.iter().try_for_each(|(a, b)| s.move_block(*a as u64, *b as u64)));
                }
                None => self.note("no free column to move into".to_owned()),
            },
            Drag::Model { preset_id, cab, kind, favorite, .. } if layout.contains_key(&to) => {
                let Some(old) = d.blocks.iter().find(|b| b.position == to).cloned() else { return };
                let c = self.catalog_in_use();
                let same_effect = |from: &Model, new: &Model| from.preset_id == new.preset_id || c.is_some_and(|c| c.variants(from).iter().any(|v| v.preset_id == new.preset_id));
                let params = match (favorite, c.and_then(|c| c.model(old.preset_id)), c.and_then(|c| c.model(preset_id))) {
                    (Some(favorite), _, _) => Ok(favorite.params),
                    (None, Some(from), Some(new)) if same_effect(from, new) => catalog::carry_values(from, &old.params, new),
                    (None, _, Some(new)) => Ok(new.params.iter().map(Param::default_value).collect()),
                    (None, _, None) => Err(hxs_core::Error::Catalog(format!("model {preset_id} is not in the catalog"))),
                };
                match params {
                    Ok(params) => {
                        let target: Vec<Block> = d.blocks.iter().filter(|b| b.position != to).cloned().chain(std::iter::once(Block { preset_id, cab, kind: Some(kind), params, ..old })).collect();
                        self.ed.selected = Some(to);
                        self.push_history();
                        self.reach(target, None, "replacing the block");
                    }
                    Err(e) => self.note(format!("cannot replace: {e}")),
                }
            }
            Drag::Model { preset_id, cab, kind, name, favorite } => match chain::insert(&layout, NEW_BLOCK, None, to) {
                Some(new) => {
                    let Some(target) = new.iter().find(|(_, id)| **id == NEW_BLOCK).map(|(p, _)| *p) else { return };
                    let existing: Layout = new.into_iter().filter(|(_, id)| *id != NEW_BLOCK).collect();
                    let moves = chain::plan_moves(&layout, &existing);
                    let c = self.catalog_in_use();
                    let block = favorite.map(|f| Block { position: target, ..*f });
                    let ops = match &block {
                        Some(b) => chain::reconcile(&[], std::slice::from_ref(b), defaults_of(c)).map(|ops| without_data(c, std::slice::from_ref(b), ops)),
                        None => Ok(vec![Op::Add { position: target as u64, preset_id, cab, kind }]),
                    };
                    match ops {
                        Ok(ops) => {
                            self.ed.selected = Some(target);
                            self.push_history();
                            self.edit_job(&format!("adding {name}"), move |s| {
                                moves.iter().try_for_each(|(a, b)| s.move_block(*a as u64, *b as u64))?;
                                chain::apply(s, &ops)
                            });
                        }
                        Err(e) => self.note(format!("cannot add {name}: {e}")),
                    }
                }
                None => self.note("no free column: the chain already has a block in every column".to_owned()),
            },
        }
    }

    fn copy(&mut self, ctx: &egui::Context) {
        match self.ed.focus {
            Focus::Chain => {
                let block = self.device.as_ref().and_then(|d| d.blocks.iter().find(|b| Some(b.position) == self.ed.selected).cloned());
                if let Some(b) = block {
                    self.note(format!("copied block {}", position_name(b.position)));
                    self.ed.clip = Some(b);
                    ctx.copy_text(CLIP_MARK.into());
                }
            }
            Focus::Presets => {
                let group: Vec<usize> = match self.ed.presets_selected.is_empty() {
                    false => self.ed.presets_selected.iter().copied().collect(),
                    true => self.device.as_ref().map(|d| vec![d.current.slot as usize]).unwrap_or_default(),
                };
                self.note(format!("copied {} preset(s)", group.len()));
                self.ed.preset_clip = group;
                ctx.copy_text(CLIP_MARK.into());
            }
        }
    }

    fn paste(&mut self) {
        match self.ed.focus {
            Focus::Chain => {
                let (Some(clip), Some(p), Some(d)) = (self.ed.clip.clone(), self.ed.selected, &self.device) else { return };
                let rest: Vec<Block> = d.blocks.iter().filter(|b| b.position != p && chain::column_of(b.position) != chain::column_of(p)).cloned().collect();
                let target: Vec<Block> = rest.into_iter().chain(std::iter::once(Block { position: p, ..clip })).collect();
                self.push_history();
                self.reach(target, None, "pasting the block");
            }
            Focus::Presets => {
                let to = self.ed.presets_selected.first().copied().or_else(|| self.device.as_ref().map(|d| d.current.slot as usize));
                if let (false, Some(to)) = (self.ed.preset_clip.is_empty(), to) {
                    self.ed.paste_presets = Some((self.ed.preset_clip.clone(), to));
                }
            }
        }
    }

    fn undo(&mut self) {
        let (Some(step), Some(d)) = (self.ed.history.pop(), &self.device) else { return };
        self.ed.redo.push(Step::new(d.blocks.clone(), &d.routing));
        self.reach(step.blocks, step.junctions, "undoing");
    }

    fn redo(&mut self) {
        let (Some(step), Some(d)) = (self.ed.redo.pop(), &self.device) else { return };
        self.ed.history.push(Step::new(d.blocks.clone(), &d.routing));
        self.reach(step.blocks, step.junctions, "redoing");
    }

    pub(crate) fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.tab != Tab::Edit || self.device.is_none() || ctx.wants_keyboard_input() {
            return;
        }
        let (copy, paste, undo, redo, save, delete) = ctx.input_mut(|i| {
            let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
            let paste = i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)));
            let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y);
            let undo = i.consume_key(Modifiers::COMMAND, Key::Z);
            let save = i.consume_key(Modifiers::COMMAND, Key::S);
            let delete = i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace);
            (copy, paste, undo, redo, save, delete)
        });
        if copy {
            self.copy(ctx);
        }
        if paste {
            self.paste();
        }
        if redo {
            self.redo();
        }
        if undo {
            self.undo();
        }
        if save {
            if let Some((setlist, slot)) = self.device.as_ref().map(|d| (d.current.setlist, d.current.slot as usize)) {
                self.save_current(setlist, slot);
            }
        }
        match (delete, self.ed.focus) {
            (true, Focus::Chain) => {
                if let Some(p) = self.ed.selected {
                    self.remove_block(p);
                }
            }
            (true, Focus::Presets) if !self.ed.presets_selected.is_empty() => {
                self.ed.clear_presets = Some(self.ed.presets_selected.iter().copied().collect());
            }
            _ => {}
        }
    }

    pub(crate) fn editor_windows(&mut self, ctx: &egui::Context) {
        self.paste_presets_window(ctx);
        self.reorder_window(ctx);
        self.clear_presets_window(ctx);
        self.propagation_window(ctx);
        self.failure_window(ctx);
        self.favorite_window(ctx);
        self.footswitch_window(ctx);
    }

    fn paste_presets_window(&mut self, ctx: &egui::Context) {
        let (Some((sources, to)), Some(d)) = (self.ed.paste_presets.clone(), &self.device) else { return };
        let name = |s: usize| d.presets.get(s).map_or("?".to_owned(), |p| p.name.clone());
        let pairs: Vec<(usize, usize, String, String)> = sources.iter().enumerate().map(|(k, from)| (*from, to + k, name(*from), name(to + k))).collect();
        let fits = to + sources.len() <= d.presets.len();
        let setlist = d.current.setlist;
        let (mut paste, mut cancel) = (false, false);
        egui::Window::new("Paste presets").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            match fits {
                true => {
                    ui.label("These presets are replaced on the unit:");
                    for (from, dest, from_name, dest_name) in &pairs {
                        ui.label(format!("{dest:03} \"{dest_name}\"  <-  {from:03} \"{from_name}\""));
                    }
                }
                false => {
                    ui.label(format!("{} presets do not fit from {to:03} to the end of the list.", sources.len()));
                }
            }
            ui.horizontal(|ui| {
                paste = ui.add_enabled(fits, egui::Button::new("Paste")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if paste {
            self.ed.paste_presets = None;
            self.start_job("pasting the presets", move |s| {
                let files = pairs.iter().map(|(from, ..)| s.preset_file(setlist, *from)).collect::<hxs_core::Result<Vec<_>>>()?;
                s.batch_begin()?;
                let written = pairs.iter().zip(&files).try_for_each(|((_, dest, from_name, _), file)| s.upload_preset(setlist, *dest, from_name, ListFlags::default(), file));
                let ended = s.batch_end();
                written?;
                ended?;
                Ok(JobResult::Presets(s.preset_list(setlist)?))
            });
        }
        if cancel {
            self.ed.paste_presets = None;
        }
    }

    fn clear_presets_window(&mut self, ctx: &egui::Context) {
        let (Some(slots), Some(d)) = (self.ed.clear_presets.clone(), &self.device) else { return };
        let (setlist, current) = (d.current.setlist, d.current.slot as usize);
        let names: Vec<String> = slots.iter().filter_map(|s| d.presets.get(*s)).map(|p| format!("{:03} \"{}\"", p.slot, p.name)).collect();
        let (mut clear, mut cancel) = (false, false);
        egui::Window::new("Delete presets").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label("These are replaced by an empty preset on the unit. This cannot be undone here:");
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                names.iter().for_each(|n| {
                    ui.label(n);
                });
            });
            ui.horizontal(|ui| {
                clear = ui.button("Delete").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if clear || cancel {
            self.ed.clear_presets = None;
        }
        if clear {
            self.start_job("deleting the presets", move |s| {
                s.clear_presets(setlist, &slots)?;
                Ok(JobResult::ListChanged(s.preset_list(setlist)?, slots.contains(&current).then_some(current)))
            });
        }
    }

    fn failure_window(&mut self, ctx: &egui::Context) {
        let Some(failure) = &self.ed.failure else { return };
        let mut dismissed = false;
        egui::Window::new("Update favorite failed").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.add(egui::Label::new(failure).wrap().selectable(true));
            dismissed = ui.button("OK").clicked();
        });
        if dismissed {
            self.ed.failure = None;
        }
    }

    fn propagation_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &self.device else { return };
        let (setlist, current, edited) = (d.current.setlist, d.current.slot as usize, d.edited);
        let Some(p) = self.ed.propagation.as_mut() else { return };
        let (mut update, mut cancel) = (false, false);
        egui::Window::new("Update favorite").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(format!("\"{}\" gets the new settings.", p.name));
            match p.hits.is_empty() {
                true => {
                    ui.label("No saved preset has a block with the old ones.");
                }
                false => {
                    ui.label("Also update these presets, which have blocks with the old ones:");
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        for (hit, chosen) in p.hits.iter().zip(p.chosen.iter_mut()) {
                            let at: Vec<String> = hit.positions.iter().map(|&b| position_name(b)).collect();
                            ui.checkbox(chosen, format!("{:03} \"{}\"  ({})", hit.slot, hit.name, at.join(", ")));
                        }
                    });
                    ui.weak("The favorite and these presets are saved to disk first. Values held by snapshots are kept.");
                    if edited && p.hits.iter().zip(&p.chosen).any(|(h, c)| *c && h.slot == current) {
                        ui.colored_label(theme::SELECTED, "The current preset is rewritten and reloaded: its other unsaved changes are lost.");
                    }
                }
            }
            ui.horizontal(|ui| {
                update = ui.button("Update").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel {
            self.ed.propagation = None;
        }
        if !update {
            return;
        }
        let Some(p) = self.ed.propagation.take() else { return };
        let hits: Vec<Hit> = p.hits.into_iter().zip(p.chosen).filter_map(|(h, c)| c.then_some(h)).collect();
        let keep = PathBuf::from(default_backup_dir());
        let reload = hits.iter().any(|h| h.slot == current).then_some(current);
        self.start_job("updating the favorite", move |s| {
            let failure = propagate::apply(s, setlist, p.index, &hits, &p.body, &keep).err().map(|e| e.to_string());
            let favorites = match read_favorites(s) {
                Ok(JobResult::Favorites(favorites)) => Some(favorites),
                _ => None,
            };
            Ok(JobResult::Propagated(favorites, reload, failure))
        });
    }

    /// The favorite the block at `position` was loaded equal to and no longer matches.
    fn changed_favorite(&mut self, position: usize) -> Option<(u64, String)> {
        let block = self.device.as_ref()?.blocks.iter().find(|b| b.position == position)?;
        let equal = |f: &&FavoriteView| f.block.as_ref().is_some_and(|fb| fb.same_settings(block));
        if let Some(f) = self.favorites.iter().find(equal) {
            self.ed.favorite_of.insert(position, f.index);
            return None;
        }
        let linked = *self.ed.favorite_of.get(&position)?;
        let same_model = |f: &&FavoriteView| f.index == linked && f.block.as_ref().is_some_and(|fb| fb.preset_id == block.preset_id);
        self.favorites.iter().find(same_model).map(|f| (f.index, f.name.clone()))
    }

    fn favorite_window(&mut self, ctx: &egui::Context) {
        let Some((block, name)) = self.new_favorite.as_mut() else { return };
        let block = *block;
        let (mut save, mut cancel) = (false, false);
        egui::Window::new("Save as favorite").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(format!("Block {} as a new favorite, named:", position_name(block as usize)));
            ui.add(egui::TextEdit::singleline(name).char_limit(stomp::MAX_PRESET_NAME));
            ui.horizontal(|ui| {
                save = ui.button("Save").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        match (save, cancel) {
            (true, _) => {
                let name = name.clone();
                let index = self.favorites.len() as u64;
                self.new_favorite = None;
                self.start_job("saving the favorite", move |s| {
                    s.save_block_as_favorite(block, index, &name)?;
                    read_favorites(s)
                });
            }
            (false, true) => self.new_favorite = None,
            (false, false) => {}
        }
    }

    fn footswitch_window(&mut self, ctx: &egui::Context) {
        if !self.ed.footswitch_window {
            return;
        }
        let mut open = true;
        let mut job = None;
        let style = self.style;
        let catalog = self.catalog.as_ref().filter(|_| !self.catalog_ignored);
        let current: Vec<hxs_core::preset::Footswitch> = self.device.as_ref().map(|d| d.footswitches.clone()).unwrap_or_default();
        let blocks: Vec<Block> = self.device.as_ref().map(|d| d.blocks.clone()).unwrap_or_default();
        let describe = |a: &hxs_core::preset::FootswitchAssignment| {
            let block = blocks.iter().find(|b| b.position as u64 == a.block);
            let name = block.map_or(format!("block {}", position_name(a.block as usize)), |b| format!("{} {}", position_name(b.position), model_name(catalog, style, b.preset_id)));
            match a.parameter {
                None => format!("on/off of {name}"),
                Some(_) => format!("{} of {name}", a.label),
            }
        };
        egui::Window::new("Footswitches").open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.weak("What each footswitch does in this preset (assign more from a block's menu or a parameter's right-click).");
            egui::Grid::new("footswitches").striped(true).show(ui, |ui| {
                for fs in 0..FOOTSWITCHES as usize {
                    ui.strong(format!("FS{}", fs + 1));
                    let doing: Vec<String> = current.get(fs).map(|f| f.assignments.iter().map(describe).collect()).unwrap_or_default();
                    ui.label(if doing.is_empty() { "nothing".to_owned() } else { doing.join(", ") });
                    ui.add(egui::TextEdit::singleline(&mut self.footswitch_labels[fs]).desired_width(140.0).char_limit(stomp::MAX_PRESET_NAME));
                    if ui.button("Set label").clicked() {
                        job = Some((fs as u64, Some(self.footswitch_labels[fs].clone()), None));
                    }
                    ui.add(egui::DragValue::new(&mut self.footswitch_colors[fs]).range(0..=15).prefix("color "));
                    if ui.button("Set color").clicked() {
                        job = Some((fs as u64, None, Some(self.footswitch_colors[fs])));
                    }
                    ui.end_row();
                }
            });
        });
        self.ed.footswitch_window = open;
        match job {
            Some((fs, Some(label), _)) => self.edit_job("labeling the footswitch", move |s| s.set_footswitch_label(fs, &label)),
            Some((fs, None, Some(color))) => self.edit_job("coloring the footswitch", move |s| s.set_footswitch_color(fs, color)),
            _ => {}
        }
    }
}

/// The favorites, each draggable as its model with its saved values; a click returns it.
fn favorite_browser(ui: &mut egui::Ui, c: &Catalog, favorites: &[FavoriteView], search: &str) -> Option<Drag> {
    let mut clicked = None;
    egui::CollapsingHeader::new("Favorites").default_open(!search.is_empty()).show(ui, |ui| {
        let found = favorites.iter().filter(|f| f.name.to_lowercase().contains(search));
        for (f, block) in found.filter_map(|f| f.block.as_ref().map(|b| (f, b))) {
            let Some(kind) = block.kind else { continue };
            let category = category_of(Some(c), block.preset_id);
            let r = ui
                .horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    icons::category(ui.painter(), dot, &category, theme::category_color(&category));
                    ui.add(egui::Label::new(&f.name).selectable(false).sense(Sense::click_and_drag()))
                })
                .inner;
            let drag = Drag::Model { preset_id: block.preset_id, cab: block.cab, kind, name: f.name.clone(), favorite: Some(Box::new(block.clone())) };
            r.dnd_set_drag_payload(drag.clone());
            if r.clicked() {
                clicked = Some(drag);
            }
        }
    });
    clicked
}

/// The model browser in levels: the categories, then a category's subtypes (its folders), then
/// the models; a category with a single folder goes straight to its models. A search lists the
/// matching models of every folder. Each model can be dragged; a click returns it.
fn model_browser(ui: &mut egui::Ui, c: &Catalog, style: NameStyle, search: &str, nav: &mut BrowserNav) -> Option<Drag> {
    let mut clicked = None;
    let mut item_row = |ui: &mut egui::Ui, it: &catalog::FolderItem| {
        let Some(id) = it.model else { return };
        let name = model_name(Some(c), style, id);
        let category = category_of(Some(c), id);
        let r = ui
            .horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                icons::category(ui.painter(), dot, &category, theme::category_color(&category));
                ui.add(egui::Label::new(&name).selectable(false).sense(Sense::click_and_drag()))
            })
            .inner;
        let drag = Drag::Model { preset_id: id, cab: it.cab, kind: it.kind, name, favorite: None };
        r.dnd_set_drag_payload(drag.clone());
        if r.clicked() {
            clicked = Some(drag);
        }
    };
    if !search.is_empty() {
        for f in &c.browser {
            for it in f.items.iter().filter(|it| it.model.is_some_and(|m| model_name(Some(c), style, m).to_lowercase().contains(search))) {
                item_row(ui, it);
            }
        }
        return clicked;
    }
    let folders_of = |cat: &str| -> Vec<usize> { c.browser.iter().enumerate().filter(|(_, f)| f.category.as_deref() == Some(cat)).map(|(i, _)| i).collect() };
    let mut categories: Vec<String> = Vec::new();
    for f in &c.browser {
        if let Some(cat) = &f.category {
            if !categories.contains(cat) {
                categories.push(cat.clone());
            }
        }
    }
    let color_of = |fi: usize| c.browser[fi].items.iter().find_map(|it| it.model).map(|m| category_of(Some(c), m)).unwrap_or_default();
    ui.horizontal(|ui| {
        if ui.link("All").clicked() {
            *nav = BrowserNav::default();
        }
        if let Some(cat) = nav.category.clone() {
            ui.weak(">");
            let several = folders_of(&cat).len() > 1;
            match several && nav.folder.is_some() {
                true => {
                    if ui.link(&cat).clicked() {
                        nav.folder = None;
                    }
                }
                false => {
                    ui.strong(&cat);
                }
            }
            if let (true, Some(fi)) = (several, nav.folder) {
                ui.weak(">");
                ui.strong(&c.browser[fi].folder);
            }
        }
    });
    ui.separator();
    match (nav.category.clone(), nav.folder) {
        (None, _) => {
            for cat in &categories {
                let folders = folders_of(cat);
                let count: usize = folders.iter().map(|fi| c.browser[*fi].items.len()).sum();
                let category = folders.first().map(|fi| color_of(*fi)).unwrap_or_default();
                let r = ui
                    .horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                        icons::category(ui.painter(), r, &category, theme::category_color(&category));
                        ui.add(egui::Label::new(format!("{cat}  ({count})")).selectable(false).sense(Sense::click()))
                    })
                    .inner;
                if r.clicked() {
                    nav.category = Some(cat.clone());
                    nav.folder = (folders.len() == 1).then(|| folders[0]);
                }
            }
        }
        (Some(cat), None) => {
            for fi in folders_of(&cat) {
                let f = &c.browser[fi];
                if ui.add(egui::Label::new(format!("{}  ({})", f.folder, f.items.len())).selectable(false).sense(Sense::click())).clicked() {
                    nav.folder = Some(fi);
                }
            }
        }
        (Some(_), Some(fi)) => {
            for it in &c.browser[fi].items {
                item_row(ui, it);
            }
        }
    }
    clicked
}

/// The grid of a panel's parameters; `controllers` offers the controller menu on each name.
#[allow(clippy::too_many_arguments)]
fn param_grid(ui: &mut egui::Ui, position: usize, model: Option<&Model>, values: &mut [Value], hidden: bool, irs: &[IrSlot], controllers: bool, acts: &mut Vec<Act>) {
    ui.horizontal_wrapped(|ui| {
        for (i, value) in values.iter_mut().enumerate() {
            let p = model.and_then(|m| m.param(i));
            if p.is_some_and(|p| !(p.visible || hidden)) {
                continue;
            }
            ui.allocate_ui(CELL, |ui| {
                ui.vertical_centered(|ui| {
                    let title = p.map_or(format!("[{i}]"), |p| p.title.to_uppercase());
                    let t = ui.add(egui::Label::new(egui::RichText::new(title).small().strong()).sense(Sense::click()));
                    if controllers {
                        t.on_hover_text("Right-click: controller").context_menu(|ui| controller_menu(ui, position, i, value, acts));
                    }
                    let id = ui.id().with(("param", position, i));
                    let old = value.clone();
                    let touch = param_control(ui, id, p, value, irs);
                    if touch.changed {
                        acts.push(Act::Param { position, index: i, value: value.clone(), old, began: touch.began });
                    }
                    if p.and_then(|p| p.hxtra_added).unwrap_or(false) {
                        ui.weak("HXtra");
                    }
                });
            });
        }
    });
}

/// One parameter's control in the block panel.
fn param_control(ui: &mut egui::Ui, id: egui::Id, p: Option<&Param>, v: &mut Value, irs: &[IrSlot]) -> knob::Touch {
    let number = v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)).unwrap_or(0.0);
    match p {
        Some(p) if p.role.as_deref() == Some(ROLE_CAPTURE_SLOT) => capture_select(ui, id, v, number, irs),
        Some(p) => match (p.kind, &p.choices) {
            (ParamKind::Float, _) => {
                let mut x = number;
                let log = p.min > 0.0 && p.max / p.min >= 100.0;
                let text = p.format(v);
                let touch = knob::knob(ui, id, &mut x, (p.min, p.max), p.default, log, &text, |t| p.parse_display(t, number));
                if touch.changed {
                    *v = Value::F32(x as f32);
                }
                touch
            }
            (ParamKind::Bool, _) => {
                let mut on = v.as_bool().unwrap_or(number != 0.0);
                let touch = knob::switch(ui, &mut on);
                if touch.changed {
                    *v = Value::from(on);
                }
                touch
            }
            (ParamKind::List | ParamKind::Int, Some(choices)) => {
                let mut selected = number as i64;
                let current = choices.iter().find(|c| c.value == selected).map_or(selected.to_string(), |c| c.label.clone());
                egui::ComboBox::from_id_salt(id).width(CELL.x - 16.0).selected_text(current).show_ui(ui, |ui| {
                    for c in choices {
                        ui.selectable_value(&mut selected, c.value, &c.label);
                    }
                });
                let changed = selected != number as i64;
                if changed {
                    *v = Value::from(selected);
                }
                knob::Touch { changed, began: changed }
            }
            (ParamKind::List | ParamKind::Int, None) => {
                let mut n = number as i64;
                let changed = ui.add(egui::DragValue::new(&mut n).range(p.min as i64..=p.max as i64)).changed();
                if changed {
                    *v = Value::from(n);
                }
                knob::Touch { changed, began: changed }
            }
            (ParamKind::Data, _) => {
                ui.weak(restore::value_text(v));
                knob::Touch::default()
            }
        },
        None => {
            let changed = match v {
                Value::F32(x) => ui.add(egui::DragValue::new(x).speed(0.01)).changed(),
                Value::Boolean(b) => ui.checkbox(b, "").changed(),
                Value::Integer(_) => {
                    let mut n = v.as_i64().unwrap_or(0);
                    let changed = ui.add(egui::DragValue::new(&mut n)).changed();
                    if changed {
                        *v = Value::from(n);
                    }
                    changed
                }
                other => {
                    ui.weak(restore::value_text(other));
                    false
                }
            };
            knob::Touch { changed, began: changed }
        }
    }
}

/// The capture a NAM block plays: only the IR slots that hold captures.
fn capture_select(ui: &mut egui::Ui, id: egui::Id, v: &mut Value, number: f64, irs: &[IrSlot]) -> knob::Touch {
    let mut slot = number.round().clamp(0.0, IR_SLOTS as f64) as u64;
    let name = |s: u64| match irs.iter().find(|i| i.index + 1 == s) {
        Some(i) if i.capture => i.name.clone(),
        Some(i) => format!("{} (not a capture)", i.name),
        None => "(empty slot)".to_owned(),
    };
    egui::ComboBox::from_id_salt(id).width(CELL.x - 16.0).selected_text(format!("{slot:03} {}", name(slot))).show_ui(ui, |ui| {
        for ir in irs.iter().filter(|i| i.capture) {
            ui.selectable_value(&mut slot, ir.index + 1, format!("{:03} {}", ir.index + 1, ir.name));
        }
    });
    let changed = slot != number.round() as u64;
    if changed {
        *v = Value::F32(slot as f32);
    }
    knob::Touch { changed, began: changed }
}

/// The versions of the same effect a block can switch to (mono/stereo, amp/preamp, with or
/// without its cab), each keeping the values the two have in common.
fn versions(b: &Block, c: &Catalog, m: &Model, style: NameStyle) -> Vec<(String, u64, Option<u64>)> {
    let label = |v: &Model, cab: Option<u64>| {
        let kind = v.subcategory.as_deref().unwrap_or(v.shown_category());
        match cab {
            Some(cab) => format!("{} + {} ({kind})", v.display_name(style), model_name(Some(c), style, cab)),
            None => format!("{} ({kind})", v.display_name(style)),
        }
    };
    let mut out: Vec<(String, u64, Option<u64>)> = c
        .variants(m)
        .into_iter()
        .map(|v| {
            let cab = b.cab.filter(|cab| c.block_kind(v.preset_id, Some(*cab)).is_some());
            (label(v, cab), v.preset_id, cab)
        })
        .collect();
    match (b.cab, c.default_cab(m.preset_id)) {
        (Some(_), _) => out.push((format!("{} without its cab", m.display_name(style)), m.preset_id, None)),
        (None, Some(cab)) => out.push((label(m, Some(cab)), m.preset_id, Some(cab))),
        (None, None) => {}
    }
    out
}

/// The switch to another version of the effect, as a target chain edit.
fn switch_to(b: &Block, c: &Catalog, m: &Model, id: u64, cab: Option<u64>) -> Option<Act> {
    let to = c.model(id)?;
    let params = catalog::carry_values(m, &b.params, to).ok()?;
    Some(Act::Target(vec![Block { preset_id: id, cab, kind: c.block_kind(id, cab).or(b.kind), params, ..b.clone() }], "switching the version"))
}

/// The panel's drop-down of the effect's versions.
fn version_select(ui: &mut egui::Ui, b: &Block, c: &Catalog, m: &Model, style: NameStyle, acts: &mut Vec<Act>) {
    let options = versions(b, c, m, style);
    if options.is_empty() {
        return;
    }
    let current = m.subcategory.clone().unwrap_or_else(|| m.shown_category().to_owned());
    let current = if b.cab.is_some() { format!("{current} + cab") } else { current };
    egui::ComboBox::from_id_salt(("versions", b.position)).selected_text(current).show_ui(ui, |ui| {
        for (label, id, cab) in options {
            if ui.selectable_label(false, label).on_hover_text("Keeps the values both versions have").clicked() {
                acts.extend(switch_to(b, c, m, id, cab));
            }
        }
    });
}

/// A block's menu (its "..." button and a right-click on it in the chain).
fn block_menu(ui: &mut egui::Ui, b: &Block, c: Option<&Catalog>, model: Option<&Model>, style: NameStyle, hidden: &mut bool, acts: &mut Vec<Act>) {
    let p = b.position;
    if let (Some(c), Some(m)) = (c, model) {
        ui.menu_button("Switch version", |ui| {
            let targets = versions(b, c, m, style);
            if targets.is_empty() {
                ui.weak("no other version of this effect");
            }
            for (label, id, cab) in targets {
                if ui.button(label).on_hover_text("Keeps the values both versions have").clicked() {
                    acts.extend(switch_to(b, c, m, id, cab));
                    ui.close_menu();
                }
            }
        });
        if ui.button("Factory defaults").clicked() {
            acts.push(Act::Target(vec![Block { params: catalog::default_values(m, &b.params), ..b.clone() }], "restoring the defaults"));
            ui.close_menu();
        }
    }
    ui.separator();
    if ui.button("Copy  (Ctrl+C)").clicked() {
        acts.push(Act::Select(p));
        acts.push(Act::Copy);
        ui.close_menu();
    }
    if ui.button("Paste over it  (Ctrl+V)").clicked() {
        acts.push(Act::Select(p));
        acts.push(Act::Paste);
        ui.close_menu();
    }
    if ui.button("Save as favorite...").clicked() {
        let name: String = model.map_or("Favorite".to_owned(), |m| m.display_name(style).chars().filter(|c| (' '..='~').contains(c)).take(stomp::MAX_PRESET_NAME).collect());
        acts.push(Act::Favorite(p, name));
        ui.close_menu();
    }
    ui.separator();
    ui.menu_button("Bypass on footswitch", |ui| {
        for fs in 0..FOOTSWITCHES {
            if ui.button(format!("FS{}", fs + 1)).clicked() {
                acts.push(Act::Bypass(p, fs));
                ui.close_menu();
            }
        }
        ui.separator();
        for (k, cc) in stomp::VIRTUAL_FOOTSWITCH_CC.enumerate() {
            if ui.button(format!("FS{} (HXtra virtual, MIDI CC {cc})", 6 + k)).clicked() {
                acts.push(Act::BypassMidi(p, cc));
                ui.close_menu();
            }
        }
    });
    if ui.button("Ignore snapshots").on_hover_text("Snapshots stop turning this block on or off").clicked() {
        acts.push(Act::FollowSnapshots(p, false));
        ui.close_menu();
    }
    if ui.button("Follow snapshots").clicked() {
        acts.push(Act::FollowSnapshots(p, true));
        ui.close_menu();
    }
    ui.checkbox(hidden, "Show hidden parameters");
    ui.separator();
    if ui.button("Remove  (Delete)").clicked() {
        acts.push(Act::Remove(p));
        ui.close_menu();
    }
}

/// A parameter's controller menu (right-click on its name).
fn controller_menu(ui: &mut egui::Ui, position: usize, index: usize, value: &Value, acts: &mut Vec<Act>) {
    for (label, source) in [
        ("Assign to EXP 1", stomp::ControllerSource::Exp1),
        ("Assign to EXP 2", stomp::ControllerSource::Exp2),
        ("Assign to FS1", stomp::ControllerSource::Footswitch(0)),
        ("Assign to FS2", stomp::ControllerSource::Footswitch(1)),
        ("Assign to FS3", stomp::ControllerSource::Footswitch(2)),
        ("Assign to FS4", stomp::ControllerSource::Footswitch(3)),
        ("Assign to FS5", stomp::ControllerSource::Footswitch(4)),
        ("Remove controller", stomp::ControllerSource::None),
    ] {
        if ui.button(label).clicked() {
            acts.push(Act::Controller(position, index, source));
            ui.close_menu();
        }
    }
    ui.separator();
    if ui.button("Current value as min (heel)").clicked() {
        acts.push(Act::Range(position, index, false, value.clone()));
        ui.close_menu();
    }
    if ui.button("Current value as max (toe)").clicked() {
        acts.push(Act::Range(position, index, true, value.clone()));
        ui.close_menu();
    }
}

/// What is being dragged, drawn at the pointer.
pub(crate) fn paint_drag_ghost(ctx: &egui::Context) {
    let (Some(drag), Some(at)) = (egui::DragAndDrop::payload::<Drag>(ctx), ctx.pointer_interact_pos()) else { return };
    let text = match &*drag {
        Drag::Block(p) => format!("block {}", position_name(*p)),
        Drag::Model { name, .. } => name.clone(),
        Drag::Presets(s) if s.len() == 1 => format!("preset {:03}", s[0]),
        Drag::Presets(s) => format!("{} presets", s.len()),
    };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag-ghost")));
    let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), theme::TEXT);
    let rect = Rect::from_min_size(at + vec2(14.0, 10.0), galley.size()).expand(6.0);
    painter.rect_filled(rect, 6.0, theme::TILE);
    painter.rect_stroke(rect, 6.0, Stroke::new(1.0_f32, theme::SELECTED));
    painter.galley(rect.min + vec2(6.0, 6.0), galley, theme::TEXT);
}
