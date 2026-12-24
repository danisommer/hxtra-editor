//! Carrying a favorite's new settings to the blocks of stored presets that still hold the old
//! ones. Snapshot records are left as they are, so values a snapshot holds are kept.

use std::fs;
use std::path::{Path, PathBuf};

use rmpv::Value;

use crate::preset::{Block, PresetFile};
use crate::stomp::{ListFlags, Stomp};
use crate::{Error, Result, msg};

/// Body keys that make up a block's settings: model, values, cab values and IR.
const SETTINGS: [u64; 4] = [24, 11, 12, 27];

/// A stored preset with blocks equal to the old favorite.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub slot: usize,
    pub name: String,
    pub positions: Vec<usize>,
    flags: ListFlags,
    file: Vec<u8>,
}

fn cab_values(body: &Value) -> Vec<Value> {
    msg::get(body, 12).and_then(|c| msg::get(c, 4)).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn same_settings(old: &Value, body: &Value) -> bool {
    match (Block::parse(0, old), Block::parse(0, body)) {
        (Ok(a), Ok(b)) => a.same_settings(&b) && cab_values(old) == cab_values(body),
        _ => false,
    }
}

/// `target` with the settings of `source`; its on/off state and the rest stay.
fn with_settings(target: &Value, source: &Value) -> Value {
    let mut entries = target.as_map().cloned().unwrap_or_default();
    for key in SETTINGS {
        let Some(new) = msg::get(source, key) else { continue };
        match entries.iter_mut().find(|(k, _)| k.as_u64() == Some(key)) {
            Some(entry) => entry.1 = new.clone(),
            None => entries.push((Value::from(key), new.clone())),
        }
    }
    Value::Map(entries)
}

/// The presets of `setlist` holding a block with the settings of `old`.
pub fn scan(stomp: &mut Stomp, setlist: u64, old: &Value) -> Result<Vec<Hit>> {
    stomp.batch_begin()?;
    let hits = collect(stomp, setlist, old);
    let ended = stomp.batch_end();
    let hits = hits?;
    ended?;
    Ok(hits)
}

fn collect(stomp: &mut Stomp, setlist: u64, old: &Value) -> Result<Vec<Hit>> {
    let mut hits = Vec::new();
    for entry in stomp.preset_list(setlist)? {
        let file = stomp.preset_file(setlist, entry.slot)?;
        let preset = PresetFile::parse(file.clone())?;
        let positions: Vec<usize> = preset.occupied_positions().into_iter().filter(|&p| preset.block_body(p).is_some_and(|b| same_settings(old, &b))).collect();
        if !positions.is_empty() {
            hits.push(Hit { slot: entry.slot, name: entry.name, positions, flags: entry.flags, file });
        }
    }
    Ok(hits)
}

/// The hit's file with the settings of `new` on each of its matching blocks.
fn rewritten(hit: &Hit, new: &Value) -> Result<Vec<u8>> {
    hit.positions.iter().try_fold(hit.file.clone(), |file, &position| {
        let preset = PresetFile::parse(file)?;
        let body = preset.block_body(position).ok_or_else(|| Error::Preset(format!("no block at position {position}")))?;
        preset.with_block_body(position, &with_settings(&body, new))
    })
}

fn original(dir: &Path, hit: &Hit) -> PathBuf {
    dir.join(format!("{:03}.l6p", hit.slot))
}

/// Keep in `dir` what an update is about to replace: the favorite and each hit's preset file.
fn keep_originals(dir: &Path, index: u64, favorite: &Value, hits: &[Hit]) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(format!("favorite-{index:03}.msgpack")), msg::encode_value(favorite))?;
    hits.iter().try_for_each(|h| fs::write(original(dir, h), &h.file))?;
    Ok(())
}

fn write_checked(stomp: &mut Stomp, setlist: u64, hit: &Hit, file: &[u8]) -> Result<()> {
    stomp.batch_begin()?;
    let written = stomp.upload_preset(setlist, hit.slot, &hit.name, hit.flags, file);
    let ended = stomp.batch_end();
    written?;
    ended?;
    match stomp.preset_file(setlist, hit.slot)? == file {
        true => Ok(()),
        false => Err(Error::Preset("it reads back differently from what was written".into())),
    }
}

/// What the user needs after `hits[at]` failed with `cause`.
fn failure(hits: &[Hit], at: usize, keep: &Path, cause: &Error) -> String {
    let hit = &hits[at];
    let untouched: Vec<String> = hits[at + 1..].iter().map(|h| format!("{:03}", h.slot)).collect();
    let untouched = match untouched.is_empty() {
        true => "none".to_owned(),
        false => untouched.join(", "),
    };
    format!(
        "Preset {:03} \"{}\" failed: {cause}.\nThe favorite was updated. Presets written and checked before it: {at}. Not touched: {untouched}.\nIts copy from before the write is {}",
        hit.slot,
        hit.name,
        original(keep, hit).display()
    )
}

/// Give favorite `index` the block `new`, then write its settings into one hit at a time,
/// reading each back and stopping at the first that fails. The originals are kept in `keep`
/// first. Nothing is written to the unit, the favorite included, when a preset changed since
/// it was listed or cannot be rewritten.
pub fn apply(stomp: &mut Stomp, setlist: u64, index: u64, hits: &[Hit], new: &Value, keep: &Path) -> Result<()> {
    let files = hits.iter().map(|h| rewritten(h, new)).collect::<Result<Vec<_>>>()?;
    for hit in hits {
        if stomp.preset_file(setlist, hit.slot)? != hit.file {
            return Err(Error::Preset(format!("preset {:03} changed since it was listed; nothing was written", hit.slot)));
        }
    }
    keep_originals(keep, index, &stomp.favorite(index)?, hits)?;
    stomp.update_favorite(index, new.clone())?;
    hits.iter()
        .zip(&files)
        .enumerate()
        .try_for_each(|(at, (hit, file))| write_checked(stomp, setlist, hit, file).map_err(|e| Error::Propagation(failure(hits, at, keep, &e))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(enabled: bool, value: f32) -> Value {
        let model = msg::int_map(&[(23, Value::from(false)), (25, Value::from(7)), (26, Value::from(-1))]);
        let values = msg::int_map(&[(2, Value::from(1)), (3, Value::from(1)), (4, Value::Array(vec![Value::F32(value)]))]);
        msg::int_map(&[(24, model), (10, Value::from(enabled)), (11, values)])
    }

    #[test]
    fn a_failure_names_the_preset_its_copy_and_what_was_left() {
        let hit = |slot| Hit { slot, name: format!("P{slot}"), positions: vec![1], flags: ListFlags::default(), file: vec![] };
        let text = failure(&[hit(0), hit(1), hit(2)], 1, Path::new("kept"), &Error::Preset("broken".into()));
        assert!(text.starts_with("Preset 001 \"P1\" failed: preset file: broken."), "{text}");
        assert!(text.contains("before it: 1. Not touched: 002.") && text.ends_with(&original(Path::new("kept"), &hit(1)).display().to_string()), "{text}");
    }

    #[test]
    fn matches_by_settings_and_keeps_the_on_off_state() {
        assert!(same_settings(&body(true, 0.5), &body(false, 0.5)));
        assert!(!same_settings(&body(true, 0.5), &body(true, 0.6)));
        assert_eq!(with_settings(&body(false, 0.5), &body(true, 0.9)), body(false, 0.9));
    }
}
