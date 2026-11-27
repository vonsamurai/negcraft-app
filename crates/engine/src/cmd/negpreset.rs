//! NegCraft fork: conversion presets (NLP's Settings box): the engine's preset files
//! (`negative::settings`: the same folder `negcraft preset` uses), our own starter presets, and
//! separate defaults for colour and B&W film.
//!
//! A preset is a named subset of engine options. Choosing one gives the photo exactly that look
//! (F71): what the previous preset set goes back to its value before it, then the preset's options
//! are overlaid; the photo keeps its frame analysis, its roll / match choice, its crop, its film
//! base and every setting no preset set. LightCraft's own develop presets (the "Negative Conversion" group) are a different thing:
//! they live in the catalog and carry LightCraft settings too.

use std::path::PathBuf;

use lightcraft_catalog::{Op, PhotoId};
use lightcraft_develop::{DevelopSettings, NegMode, NegativeSettings};
use negative::settings::{self, Preset};
use serde_json::{Value, json};

use super::negative::{active, scan_of};
use super::{CommandSpec, bad, cmd, has_selection, str_param};
use crate::{Result, Session, negmode};

/// Settings a saved preset holds unless `settings` says otherwise: the look (colour model, WB, tone,
/// colour, advanced), not what describes one file or frame (type, source, crop, base, size).
const SAVED: &[&str] = &["color_model", "pre_saturation", "wb", "tone", "exposure", "color", "advanced"];

/// The engine's data folder: `home` when given (tests, a shared folder), else the engine's
/// (`$NEGCRAFT_HOME` or the platform's application-support folder).
pub(super) fn home(s: &Session, p: &Value) -> PathBuf {
    str_param(p, "home").map(PathBuf::from).or_else(|| s.negative_home.clone()).unwrap_or_else(settings::data_dir)
}

/// The file of user preset `group/name` under `home` (the one [`settings::list_presets_in`] reads
/// it from), `None` for a built-in preset that has no file.
fn preset_file(home: &std::path::Path, group: &str, name: &str) -> Option<PathBuf> {
    let groups = std::fs::read_dir(home.join("presets")).ok()?;
    let mut files: Vec<PathBuf> =
        groups.flatten().filter_map(|g| std::fs::read_dir(g.path()).ok()).flat_map(|rd| rd.flatten().map(|e| e.path())).collect();
    files.sort();
    files
        .into_iter()
        .rev()
        .filter(|f| f.extension().is_some_and(|e| e == "json"))
        .find(|f| settings::read_json::<Preset>(f).is_ok_and(|q| q.group == group && q.name == name))
}

/// A preset file's revision (F51): the engine's `settings::preset_revision` (a hash of its bytes),
/// `None` when there is no file.
fn revision(file: Option<&std::path::Path>) -> Option<String> {
    file.and_then(settings::preset_revision)
}

/// The revision of preset bytes `b`: FNV-1a 64 as 16 hex digits, the engine's `preset_revision`
/// of a file holding them.
fn revision_of(b: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Preset file `file` read once under the preset lock (`<file>.lock`, the engine's scheme: `try_lock`
/// up to [`negative::roll::LOCK_TRIES`] times, [`negative::roll::LOCK_WAIT`] apart, then busy):
/// its preset and its revision come from the same bytes, so a save elsewhere can never pair one
/// revision with other contents (round-2 fix check, F67). The lock is released on return, before
/// the engine's checked save takes it again.
fn read_locked(file: &std::path::Path) -> std::result::Result<(Preset, String), String> {
    let mut name = file.as_os_str().to_owned();
    name.push(".lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(PathBuf::from(name))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let mut tries = 0;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                tries += 1;
                if tries >= negative::roll::LOCK_TRIES {
                    return Err(format!("the preset file {} is busy (another program is saving it): try again", file.display()));
                }
                std::thread::sleep(negative::roll::LOCK_WAIT);
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(format!("{}: {e}", file.display())),
        }
    }
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    drop(lock);
    let preset = serde_json::from_slice::<Preset>(&bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok((preset, revision_of(&bytes)))
}

/// Tests only: run once in presetUpdate between finding the preset and reading its file, for the
/// presets folder given (a save by another program at the worst moment).
#[cfg(test)]
#[allow(clippy::type_complexity)]
pub(crate) static AFTER_FIND: std::sync::Mutex<Option<(PathBuf, Box<dyn FnOnce() + Send>)>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn after_find(home: &std::path::Path) {
    let mut g = AFTER_FIND.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.as_ref().is_some_and(|(h, _)| h == home)
        && let Some((_, f)) = g.take()
    {
        drop(g);
        f();
    }
}

/// The block of a fork preset that holds LightCraft develop settings (F58): grain, vignette and
/// the like are the host's effects, not engine options, so they are split off before the engine
/// reads the preset and applied to the photo's develop settings.
pub const HOST_KEY: &str = "host";

/// The fork's own built-in presets (group negcraft, F58), listed after the engine's starters.
/// "Are-Bure-Boke" is the engine's tone-only `are-bure-boke` starter (`ConvertOptions::are_bure_boke`, D60: B&W,
/// Lab-Hard, black clip 12 %, white clip 1.2 %, contrast +35, blacks −85, whites +10), taken from
/// the engine so the two never drift apart, plus the host's large rough grain and a mild vignette.
/// On six real B&W scans, grain and vignette included: 8.2–16.6 %
/// of pixels below 3 % luminance (mean 13.8 %) and 1.8–8.7 % above 97 % (mean 3.7 %).
pub fn fork_presets() -> Vec<Preset> {
    let mut settings = engine_starter(&negative::ConvertOptions::are_bure_boke());
    if let Some(m) = settings.as_object_mut() {
        m.insert(
            HOST_KEY.into(),
            json!({
                // LightCraft's 0..100 grain controls: large, strong and rough
                "grain": {"amount": 80.0, "size": 60.0, "roughness": 85.0},
                "vignette": {"amount": -12.0, "midpoint": 40.0, "feather": 60.0}
            }),
        );
    }
    vec![Preset { name: "Are-Bure-Boke".into(), group: "negcraft".into(), bw: true, settings }]
}

/// An engine starter as preset settings: the options where it differs from the engine's default.
fn engine_starter(o: &negative::ConvertOptions) -> Value {
    let (Ok(Value::Object(mine)), Ok(Value::Object(base))) = (serde_json::to_value(o), serde_json::to_value(negative::ConvertOptions::default()))
    else {
        return json!({});
    };
    Value::Object(mine.into_iter().filter(|(k, v)| base.get(k) != Some(v)).collect())
}

/// Every preset: the engine's starters, the fork's built-ins, then the user's files (a file of the
/// same group and name replaces a built-in, as in the engine).
pub(crate) fn list(home: &std::path::Path) -> Vec<Preset> {
    let mut v = settings::list_presets_in(home);
    let mut builtin = settings::starter_presets().len().min(v.len());
    for f in fork_presets() {
        if v.iter().skip(builtin).any(|q| q.group == f.group && q.name == f.name) {
            continue;
        }
        // an engine starter of the same name (a later engine) gives way to the fork's
        if let Some(i) = v.iter().take(builtin).position(|q| q.group == f.group && q.name == f.name) {
            v.remove(i);
            builtin -= 1;
        }
        v.insert(builtin, f);
        builtin += 1;
    }
    v
}

/// Preset `name` (`group/name` or a name; case is ignored when nothing matches exactly, so
/// `preset=are-bure-boke` finds "Are-Bure-Boke"). The last of equal names wins, as in the engine.
pub(crate) fn find(home: &std::path::Path, name: &str) -> Option<Preset> {
    let all = list(home);
    let exact = |p: &&Preset| p.name == name || key_of(p) == name;
    let loose = |p: &&Preset| p.name.eq_ignore_ascii_case(name) || key_of(p).eq_ignore_ascii_case(name);
    all.iter().rev().find(exact).or_else(|| all.iter().rev().find(loose)).cloned()
}

/// A preset's engine options and its host block (none for an engine preset).
fn split(preset: &Preset) -> (Value, Option<Value>) {
    let mut engine = preset.settings.clone();
    let host = engine.as_object_mut().and_then(|m| m.remove(HOST_KEY));
    (engine, host)
}

/// Apply a preset's host block to develop settings `d`: LightCraft settings by their JSON names
/// (`{"grain": {"amount": …}}`), clamped to their controls' ranges. An unknown name is refused.
pub(crate) fn apply_host(d: &mut DevelopSettings, host: &Value) -> std::result::Result<(), String> {
    let Some(m) = host.as_object() else { return Err("the preset's host block is not an object".into()) };
    let base = d.to_json();
    if let Some(k) = m.keys().find(|k| base.get(k.as_str()).is_none()) {
        return Err(format!("the preset's host block names `{k}`, which is not a develop setting"));
    }
    d.merged(host).map_err(|e| format!("the preset's host block: {e}"))?;
    *d = lightcraft_develop::presets::apply_partial(d, host, 1.0);
    Ok(())
}

/// The value at each leaf of `shape` (an object tree) in `full`, as a tree of the same shape.
fn leaves_of(full: &Value, shape: &Value) -> Value {
    match shape.as_object() {
        Some(m) => Value::Object(
            m.iter()
                .filter_map(|(k, v)| {
                    let have = full.get(k)?;
                    Some((k.clone(), if v.is_object() { leaves_of(have, v) } else { have.clone() }))
                })
                .collect(),
        ),
        None => full.clone(),
    }
}

/// The value of engine option `k` in conversion `n` now (`None`: not one the photo holds).
fn option_now(n: &NegativeSettings, have: &Value, k: &str) -> Option<Value> {
    match k {
        "film_type" => serde_json::to_value(n.kind).ok(),
        "source" => serde_json::to_value(n.source).ok(),
        "border_buffer" => Some(json!(n.border_buffer)),
        k => have.get(k).cloned(),
    }
}

/// F71: choosing preset (`engine` options, `host` block) gives exactly that preset's look. The
/// values the photo had before its last preset (`preset_base`) are put back first, so whatever the
/// last preset set and this one does not returns to what it was; then the values this preset will
/// change are recorded and the preset is overlaid. The frame analysis, crop, orientation and every
/// setting no preset touched stay. `n` is the conversion, `d` the photo's other develop settings.
fn switch_preset(
    d: &mut DevelopSettings,
    n: &mut NegativeSettings,
    engine: &Value,
    host: Option<&Value>,
) -> std::result::Result<Vec<String>, String> {
    if let Some(base) = n.preset_base.take() {
        // one option at a time: an option a later engine no longer knows must not keep the rest back
        if let Some(e) = base.get("engine").and_then(Value::as_object) {
            for (k, v) in e {
                if let Err(err) = negmode::apply_options(n, &json!({ k.clone(): v.clone() })) {
                    log::warn!("preset base {k}: {err}");
                }
            }
        }
        if let Some(h) = base.get("host").filter(|h| h.as_object().is_some_and(|m| !m.is_empty()))
            && let Err(err) = apply_host(d, h)
        {
            log::warn!("preset base host block: {err}");
        }
    }
    let have = negmode::convert_options(n).and_then(|o| serde_json::to_value(o).map_err(|e| e.to_string()))?;
    let engine_base: serde_json::Map<String, Value> =
        engine.as_object().map(|m| m.keys().filter_map(|k| Some((k.clone(), option_now(n, &have, k)?))).collect()).unwrap_or_default();
    let host_base = host.map(|h| leaves_of(&d.to_json(), h)).unwrap_or_else(|| json!({}));
    let kept = negmode::apply_options(n, engine)?;
    if let Some(h) = host {
        apply_host(d, h)?;
    }
    // empty parts are left out (the sidecar does not keep empty objects)
    let mut base = serde_json::Map::new();
    if !engine_base.is_empty() {
        base.insert("engine".into(), Value::Object(engine_base));
    }
    if host_base.as_object().is_some_and(|m| !m.is_empty()) {
        base.insert("host".into(), host_base);
    }
    n.preset_base = (!base.is_empty()).then_some(Value::Object(base));
    Ok(kept)
}

/// Engine options of conversion `n` as JSON (what [`option_now`] reads).
fn options_json(n: &NegativeSettings) -> Value {
    negmode::convert_options(n).ok().and_then(|o| serde_json::to_value(o).ok()).unwrap_or_default()
}

/// The value at `path` in `v` (objects only).
fn at_path<'a>(v: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(v, |v, k| v.get(k))
}

/// Set `path` in `v` to `x`, creating objects on the way.
fn set_path(v: &mut Value, path: &[String], x: Value) {
    let Some((last, rest)) = path.split_last() else { return };
    let mut node = v;
    for k in rest {
        if !node.is_object() {
            *node = json!({});
        }
        let Some(m) = node.as_object_mut() else { return };
        node = m.entry(k.clone()).or_insert_with(|| json!({}));
    }
    if !node.is_object() {
        *node = json!({});
    }
    if let Some(m) = node.as_object_mut() {
        m.insert(last.clone(), x);
    }
}

/// The leaf paths of an object tree (a non-object value is a leaf; an empty object has none).
fn leaf_paths(v: &Value, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match v.as_object() {
        Some(m) => {
            for (k, x) in m {
                prefix.push(k.clone());
                leaf_paths(x, prefix, out);
                prefix.pop();
            }
        }
        None => out.push(prefix.clone()),
    }
}

/// A conversion's base with its parts (`engine`, `host`) as objects (missing parts empty).
fn base_parts(b: Option<&Value>) -> (serde_json::Map<String, Value>, Value) {
    let engine = b.and_then(|b| b.get("engine")).and_then(Value::as_object).cloned().unwrap_or_default();
    let host = b.and_then(|b| b.get("host")).filter(|h| h.is_object()).cloned().unwrap_or_else(|| json!({}));
    (engine, host)
}

/// A base from its parts, `None` when both are empty (as [`switch_preset`] records it).
fn base_of(engine: serde_json::Map<String, Value>, host: Value) -> Option<Value> {
    let mut base = serde_json::Map::new();
    if !engine.is_empty() {
        base.insert("engine".into(), Value::Object(engine));
    }
    if host.as_object().is_some_and(|m| !m.is_empty()) {
        base.insert("host".into(), host);
    }
    (!base.is_empty()).then_some(Value::Object(base))
}

/// Engine options a paste never carries: they belong to the file (`extract_groups` keeps them).
const FILE_OPTIONS: &[&str] = &["source"];

/// The preset base belongs to the photo. A paste, sync or develop preset
/// (`patch`, carried onto a photo whose settings were `old`, giving `new`) that carries the
/// conversion's preset carries the source photo's base, which holds the *source's* values from
/// before its preset. The base is rebuilt for the recipient, per value the base covers (the source's
/// preset's and the recipient's own):
/// - a value the paste carried (the conversion's options; a develop setting the patch holds) came
///   from the source, so its value before the preset is the source's base value;
/// - a value the paste did not carry (the file's own options, develop settings outside the copied
///   groups) is the recipient's: its own base value, else what it has.
///
/// A patch that does not name the preset (an Auto Sync of a slider) leaves the base alone.
pub(crate) fn rebase_pasted(old: &DevelopSettings, patch: &Value, mut new: DevelopSettings) -> DevelopSettings {
    let Some(pn) = patch.get("negative").and_then(Value::as_object) else { return new };
    if !pn.contains_key("preset") && !pn.contains_key("preset_base") {
        return new;
    }
    let Some(nn) = new.negative.as_ref() else { return new };
    // the whole conversion group (a paste) or the changed values only (Auto Sync)
    let full = pn.contains_key("type");
    let (src_engine, src_host) = base_parts(pn.get("preset_base").filter(|b| !b.is_null()));
    let old_n = old.negative.clone().unwrap_or_else(negmode::fresh_settings);
    let (old_engine, old_host) = base_parts(old.negative.as_ref().and_then(|n| n.preset_base.as_ref()));
    let (have_new, have_old) = (options_json(nn), options_json(&old_n));
    let mut engine = serde_json::Map::new();
    for k in src_engine.keys().chain(old_engine.keys()) {
        if engine.contains_key(k) {
            continue;
        }
        let (now, before) = (option_now(nn, &have_new, k), option_now(&old_n, &have_old, k));
        let carried = !FILE_OPTIONS.contains(&k.as_str()) && (full || now != before);
        let v = if carried { src_engine.get(k).cloned().or(now) } else { old_engine.get(k).cloned().or(before) };
        if let Some(v) = v {
            engine.insert(k.clone(), v);
        }
    }
    let (new_json, old_json) = (new.to_json(), old.to_json());
    let mut shape = old_host.clone();
    lightcraft_develop::presets::deep_merge(&mut shape, &src_host);
    let mut paths = Vec::new();
    leaf_paths(&shape, &mut Vec::new(), &mut paths);
    let mut host = json!({});
    for path in paths {
        let carried = at_path(patch, &path).is_some();
        let v =
            if carried { at_path(&src_host, &path).or(at_path(&new_json, &path)) } else { at_path(&old_host, &path).or(at_path(&old_json, &path)) };
        if let Some(v) = v {
            set_path(&mut host, &path, v.clone());
        }
    }
    if let Some(n) = new.negative.as_mut() {
        n.preset_base = base_of(engine, host);
    }
    new
}

/// A photo given its preset before NC43 has the preset's name but no base,
/// so a switch would keep that preset's look. Its base is rebuilt for the fields the old preset
/// sets (from its file): their values in the photo's history at the last step before that preset
/// was applied (with the base that step had, if any); without such a step (history cleared), their
/// defaults (the engine's for a new conversion, LightCraft's). Only values still the preset's are
/// taken back: a field the user changed after the preset (its value now differs from
/// the one the preset gave it, at the step that applied it, else the preset's own) keeps the user's
/// value. `None`: nothing to rebuild (a base is there, no preset, or a preset no longer in the
/// folder, which can't say what it set).
fn legacy_base(s: &Session, id: Option<PhotoId>, home: &std::path::Path, d: &DevelopSettings, n: &NegativeSettings) -> Option<Value> {
    if n.preset_base.is_some() {
        return None;
    }
    let name = n.preset.as_deref()?;
    let Some(old) = find(home, name) else {
        log::warn!("preset {name} is no longer in the presets folder: its look can't be taken back");
        return None;
    };
    let (shape_engine, shape_host) = split(&old);
    let history = id.and_then(|id| s.catalog.photo(id)).map(|p| p.history.clone()).unwrap_or_default();
    let named = |h: &lightcraft_catalog::HistoryStep| h.settings.negative.as_ref().and_then(|n| n.preset.as_deref()) == Some(name);
    // the steps since the preset was applied (the newest run of steps under its name), and the one before
    let block = history.iter().rev().take_while(|h| named(h)).count();
    let before = history.len().checked_sub(block + 1).and_then(|i| history.get(i));
    let applied = history.len().checked_sub(block).filter(|_| block > 0).and_then(|i| history.get(i));
    let reference: DevelopSettings = before.map(|h| (*h.settings).clone()).unwrap_or_default();
    let rn = reference.negative.clone().unwrap_or_else(negmode::fresh_settings);
    let (ref_engine, ref_host) = base_parts(reference.negative.as_ref().and_then(|n| n.preset_base.as_ref()));
    let have = options_json(&rn);
    let now_opts = options_json(n);
    let applied_n = applied.and_then(|h| h.settings.negative.clone());
    let applied_opts = applied_n.as_ref().map(options_json);
    let engine: serde_json::Map<String, Value> = shape_engine
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, preset_value)| {
                    let now = option_now(n, &now_opts, k);
                    let given = match (&applied_n, &applied_opts) {
                        (Some(an), Some(ao)) => option_now(an, ao, k),
                        _ => Some((*preset_value).clone()),
                    };
                    same(now.as_ref(), given.as_ref())
                })
                .filter_map(|(k, _)| Some((k.clone(), ref_engine.get(k).cloned().or_else(|| option_now(&rn, &have, k))?)))
                .collect()
        })
        .unwrap_or_default();
    let mut host = json!({});
    if let Some(h) = shape_host {
        let (now_json, ref_json) = (d.to_json(), reference.to_json());
        let applied_json = applied.map(|a| a.settings.to_json());
        let mut paths = Vec::new();
        leaf_paths(&h, &mut Vec::new(), &mut paths);
        for path in paths {
            let given = match &applied_json {
                Some(a) => at_path(a, &path),
                None => at_path(&h, &path),
            };
            if !same(at_path(&now_json, &path), given) {
                continue;
            }
            if let Some(v) = at_path(&ref_host, &path).or(at_path(&ref_json, &path)) {
                set_path(&mut host, &path, v.clone());
            }
        }
    }
    base_of(engine, host)
}

/// Two settings values equal (numbers to 1e-9).
fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64().zip(y.as_f64()).is_some_and(|(x, y)| (x - y).abs() <= 1e-9),
        (a, b) => a == b,
    }
}

/// Give a pre-NC43 conversion its base before a preset switch ([`legacy_base`]).
fn with_legacy_base(s: &Session, id: Option<PhotoId>, home: &std::path::Path, d: &DevelopSettings, n: &mut NegativeSettings) {
    if let Some(b) = legacy_base(s, id, home, d, n) {
        n.preset_base = Some(b);
    }
}

/// `group/name`: how a preset is named in commands and stored with a photo.
fn key_of(p: &Preset) -> String {
    format!("{}/{}", p.group, p.name)
}

/// Whether `n` is a B&W conversion (the film mode, or the B&W colour model).
fn is_bw(n: &NegativeSettings) -> bool {
    n.tone.mode == NegMode::Bw || n.tone.extra.get("color_model").and_then(Value::as_str) == Some("bw")
}

/// Whether `n` no longer has every value of the preset it names (NLP's asterisk).
fn modified(n: &NegativeSettings, preset: &Preset) -> bool {
    let engine = split(preset).0;
    let (Ok(o), Some(want)) = (negmode::convert_options(n), engine.as_object()) else { return true };
    let Ok(Value::Object(have)) = serde_json::to_value(&o) else { return true };
    want.iter().any(|(k, v)| match (have.get(k), v) {
        (Some(Value::Number(a)), Value::Number(b)) => a.as_f64().zip(b.as_f64()).is_none_or(|(a, b)| (a - b).abs() > 1e-9),
        (Some(h), v) => h != v,
        // an option the photo keeps for itself (rotation, crop…) is not part of the comparison
        (None, _) => false,
    })
}

/// Convert's `preset` parameter: `default` starts a first conversion from the default preset for the
/// film kind; a name applies that preset every time (F71: as presetApply does, so the last preset's
/// own values do not stay). Its host block (F58) goes to the photo's develop settings `d`.
pub(super) fn at_convert(
    s: &Session,
    id: PhotoId,
    d: &mut DevelopSettings,
    n: &mut NegativeSettings,
    p: &Value,
    fresh: bool,
) -> std::result::Result<(), String> {
    let Some(name) = str_param(p, "preset") else { return Ok(()) };
    let home = home(s, p);
    let preset = if name == "default" {
        if !fresh {
            return Ok(());
        }
        let bw = str_param(p, "mode") == Some("bw");
        let d = settings::defaults_in(&home);
        match if bw { d.bw } else { d.color } {
            // a default that was removed since must not stop a conversion
            Some(name) => find(&home, &name),
            None => None,
        }
    } else {
        Some(find(&home, name).ok_or_else(|| format!("no preset `{name}` (develop.negative.presets lists them)"))?)
    };
    let Some(preset) = preset else { return Ok(()) };
    let (engine, host) = split(&preset);
    // tried on copies: a default preset that no longer applies must not stop a conversion
    let (mut d2, mut n2) = (d.clone(), n.clone());
    with_legacy_base(s, Some(id), &home, &d2, &mut n2);
    match switch_preset(&mut d2, &mut n2, &engine, host.as_ref()) {
        Ok(_) => {
            n2.preset = Some(key_of(&preset));
            (*d, *n) = (d2, n2);
            Ok(())
        }
        Err(e) if name == "default" => {
            log::warn!("default preset {}: {e}", key_of(&preset));
            Ok(())
        }
        Err(e) => Err(format!("preset {}: {e}", key_of(&preset))),
    }
}

/// Overlay `preset` on photo `id`'s conversion: the develop op, and the options the photo keeps
/// for itself. The photo keeps its frame analysis, roll or match choice, crop and film base, and
/// a preset that changes how the file is read must still decode it.
fn apply_to(
    s: &Session,
    id: PhotoId,
    home: &std::path::Path,
    preset: &Preset,
) -> std::result::Result<(Option<Op>, Vec<String>, Option<negative::warnings::Warning>), String> {
    let mut d = (*s.develop_of(id).ok_or("no such photo")?).clone();
    let before = d.negative.clone();
    let kept = overlay(s, id, home, &mut d, preset)?;
    // F73: a colour preset on B&W film says what it cannot do
    let warn = match (&before, &d.negative) {
        (Some(b), Some(a)) => super::negative::film_mismatch(s, id, b, a, split(preset).0.as_object()),
        _ => None,
    };
    Ok((s.develop_op(id, d, "Conversion Preset"), kept, warn))
}

/// Overlay `preset` on develop settings `d` of photo `id` (its conversion and its host block).
pub(super) fn overlay(
    s: &Session,
    id: PhotoId,
    home: &std::path::Path,
    d: &mut DevelopSettings,
    preset: &Preset,
) -> std::result::Result<Vec<String>, String> {
    let key = key_of(preset);
    let (engine, host) = split(preset);
    let Some(mut n) = d.negative.clone() else { return Err("not converted (develop.negative.convert)".into()) };
    with_legacy_base(s, Some(id), home, d, &mut n);
    let read = negmode::convert_options(&n).map(|o| negmode::ReadAs::of(&o));
    let mut next = d.clone();
    let kept = switch_preset(&mut next, &mut n, &engine, host.as_ref()).map_err(|e| format!("preset {key}: {e}"))?;
    // a preset that says how the file is read (source, input gamma) must still fit this file: a
    // photo is never left with a conversion that can't be decoded
    let now = negmode::convert_options(&n).map(|o| negmode::ReadAs::of(&o));
    if n.changes_source() && read != now {
        scan_of(s, id, &n).map_err(|e| format!("preset {key}: {e}"))?;
    }
    n.preset = Some(key);
    next.negative = Some(n);
    *d = next;
    Ok(kept)
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "develop.negative.presets",
            "Conversion Presets",
            [],
            None,
            "{home?: presets folder} — the conversion presets: our starter presets (group negcraft, the engine's and the fork's: Are-Bure-Boke carries a `host` block of NegCraft develop settings, grain and vignette) and the user's files → {folder, presets: [{preset: \"group/name\", name, group, bw, settings: {engine option: value}, default: bool, revision: the file's revision (null for a built-in; presetUpdate refuses when the file changed since)}], defaults: {color, bw}, current: {preset, modified} | null (the active photo's), groups: [{group, fields}] (what presetSave's `settings` can name), saveDefault: [groups presetSave includes unless told]}",
            super::always,
            |s, p| {
                let home = home(s, p);
                let d = settings::defaults_in(&home);
                let all = list(&home);
                let is_default = |q: &Preset| {
                    let slot = if q.bw { &d.bw } else { &d.color };
                    slot.as_deref().is_some_and(|n| n == q.name || n == key_of(q))
                };
                let current = s.selection.active.and_then(|id| s.develop_of(id)).and_then(|dv| {
                    let n = dv.negative.as_ref()?;
                    let name = n.preset.as_ref()?;
                    let found = all.iter().rev().find(|q| &key_of(q) == name);
                    Some(json!({"preset": name, "modified": found.is_none_or(|q| modified(n, q))}))
                });
                let presets: Vec<Value> = all
                    .iter()
                    .map(|q| {
                        let rev = revision(preset_file(&home, &q.group, &q.name).as_deref());
                        json!({"preset": key_of(q), "name": q.name, "group": q.group, "bw": q.bw, "settings": q.settings, "default": is_default(q), "revision": rev})
                    })
                    .collect();
                // what Save can include: the engine's setting groups, and the ones it includes unless told
                let groups: Vec<Value> = settings::GROUPS.iter().map(|(g, f)| json!({"group": g, "fields": f})).collect();
                Ok(json!({"folder": home.join("presets").to_string_lossy(), "presets": presets, "defaults": {"color": d.color, "bw": d.bw}, "current": current, "groups": groups, "saveDefault": SAVED}))
            }
        ),
        cmd!(
            "develop.negative.presetApply",
            "Apply Conversion Preset",
            [],
            None,
            "{preset: \"group/name\" or a name, home?: presets folder, ids?} — gives each converted target exactly the preset's look: what the photo's previous preset set and this one does not goes back to its value before that preset, then the preset's settings are overlaid; each keeps its own frame analysis, roll or match choice, crop, orientation, film base and every setting no preset set (one undo step) → {preset, applied: [photo], kept: [options the photo keeps for itself], errors: [{id, error}], warnings: [{id, code: colour_only_on_bw | bw_only_on_colour, message}] (a preset's colour-only settings on B&W film, or its B&W paper or toner on colour film)}",
            has_selection,
            |s, p| {
                let c = "develop.negative.presetApply";
                let name = str_param(p, "preset").ok_or_else(|| bad(c, "`preset` is required (develop.negative.presets lists them)"))?;
                let home = home(s, p);
                let preset = find(&home, name).ok_or_else(|| bad(c, format!("no preset `{name}` (develop.negative.presets lists them)")))?;
                let key = key_of(&preset);
                let (mut ops, mut applied, mut errors, mut kept, mut warnings) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
                for id in s.targets(p) {
                    match apply_to(s, id, &home, &preset) {
                        Ok((op, k, w)) => {
                            ops.extend(op);
                            kept = k;
                            applied.push(id.0);
                            if let Some(w) = w {
                                warnings.push(json!({"id": id.0, "code": w.code, "message": w.message}));
                            }
                        }
                        Err(e) => errors.push(json!({"id": id.0, "error": e})),
                    }
                }
                if applied.is_empty() {
                    let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("no converted photo to apply the preset to").to_string();
                    return Err(bad(c, why));
                }
                s.commit("Conversion Preset", Op::Batch { ops })?;
                Ok(json!({"preset": key, "applied": applied, "kept": kept, "errors": errors, "warnings": warnings}))
            }
        ),
        cmd!(
            "develop.negative.presetSave",
            "Save Conversion Preset…",
            [],
            None,
            "{name, group?: folder name (default user), bw?: bool (a B&W preset; default: whether the active photo is a B&W conversion), settings?: [engine setting groups or option names] (default: color_model, pre_saturation, wb, tone, exposure, color, advanced; groups: convert, crop, wb, tone, exposure, curve, color, advanced, output, base, all), home?: presets folder} — saves the active photo's conversion settings as a preset file (a preset of the same group and name is replaced) and makes it the photo's preset → {preset, path, bw, settings}",
            has_selection,
            |s, p| {
                let c = "develop.negative.presetSave";
                let name = str_param(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad(c, "`name` is required"))?;
                let group = str_param(p, "group").map(str::trim).filter(|g| !g.is_empty()).unwrap_or("user");
                if name.contains('/') || group.contains('/') {
                    return Err(bad(c, "a preset or group name cannot contain `/`"));
                }
                if group == "negcraft" {
                    return Err(bad(c, "the group `negcraft` holds the built-in presets: choose another group"));
                }
                let id: PhotoId = active(s, c)?;
                let mut d = (*s.develop_of(id).unwrap_or_default()).clone();
                let Some(n) = d.negative.as_mut() else { return Err(bad(c, "the photo is not converted: run develop.negative.convert first")) };
                let groups: Vec<&str> = match p.get("settings").filter(|v| !v.is_null()) {
                    None => SAVED.to_vec(),
                    Some(v) => {
                        let a = v.as_array().ok_or_else(|| bad(c, "`settings` must be a list of setting groups or option names"))?;
                        a.iter().map(|g| g.as_str().ok_or_else(|| bad(c, "`settings` must be a list of names"))).collect::<Result<_>>()?
                    }
                };
                let fields = settings::fields(&groups).map_err(|e| bad(c, e.to_string()))?;
                let o = negmode::convert_options(n).map_err(|e| bad(c, e))?;
                let bw = p.get("bw").and_then(Value::as_bool).unwrap_or_else(|| is_bw(n));
                let preset = Preset::from_options(name, group, bw, &o, &fields).map_err(|e| bad(c, e.to_string()))?;
                let path = settings::save_preset_in(&home(s, p), &preset).map_err(|e| bad(c, e.to_string()))?;
                let key = key_of(&preset);
                n.preset = Some(key.clone());
                s.set_develop(id, d, "Save Conversion Preset")?;
                Ok(json!({"preset": key, "path": path.to_string_lossy(), "bw": bw, "settings": preset.settings}))
            }
        ),
        cmd!(
            "develop.negative.presetUpdate",
            "Update Conversion Preset",
            [],
            None,
            "{preset?: \"group/name\" or a name (default: the active photo's preset), revision?: the file's revision as develop.negative.presets listed it (refused when the file changed since: another program saved it), home?: presets folder} — NLP's Update: the preset takes the active photo's current values for the settings it already holds (no setting added or dropped); the photo's asterisk goes. Refused, leaving the file as it is, when the file changed on disk while updating or another window is saving it → {preset, path, settings, revision}",
            has_selection,
            |s, p| {
                let c = "develop.negative.presetUpdate";
                let id: PhotoId = active(s, c)?;
                let d = s.develop_of(id).unwrap_or_default();
                let Some(n) = d.negative.as_ref() else { return Err(bad(c, "the photo is not converted: run develop.negative.convert first")) };
                let name = match str_param(p, "preset") {
                    Some(x) => x.to_string(),
                    None => n.preset.clone().ok_or_else(|| bad(c, "the photo has no preset: name one, or save a new preset"))?,
                };
                let home = home(s, p);
                let old = find(&home, &name).ok_or_else(|| bad(c, format!("no preset `{name}` (develop.negative.presets lists them)")))?;
                if old.group == "negcraft" {
                    return Err(bad(c, "the group `negcraft` holds the built-in presets: save a new preset instead"));
                }
                // F51: the file as read now; refused when it is not what the caller listed
                let file =
                    preset_file(&home, &old.group, &old.name).ok_or_else(|| bad(c, format!("preset `{name}` has no file in {}", home.display())))?;
                let changed = |key: &str| {
                    format!(
                        "preset {key} changed on disk since it was read (another program saved it): Reload it or list the presets again, then Update"
                    )
                };
                #[cfg(test)]
                after_find(&home);
                // F67: the preset Update builds on and its revision, from one read under the lock
                let (disk, read) = read_locked(&file).map_err(|e| bad(c, e))?;
                if disk.group != old.group || disk.name != old.name {
                    return Err(bad(c, changed(&key_of(&old))));
                }
                let read = Some(read);
                if let Some(want) = str_param(p, "revision")
                    && read.as_deref() != Some(want)
                {
                    return Err(bad(c, changed(&key_of(&old))));
                }
                let fields: Vec<String> = disk.settings.as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
                let o = negmode::convert_options(n).map_err(|e| bad(c, e))?;
                let preset = Preset::from_options(&disk.name, &disk.group, disk.bw, &o, &fields).map_err(|e| bad(c, e.to_string()))?;
                // round-2 #1 (F65): the engine's checked save. The lock, the revision check and the
                // write are one step under the preset file's lock, which every engine save (the
                // CLI's too) takes, so a change saved in the meantime is never written over
                let target = settings::preset_path_in(&home, &preset).map_err(|e| bad(c, e.to_string()))?;
                let expected = if target == file {
                    read
                } else {
                    // a file the engine names otherwise: it is never written, the engine's file is
                    // (checked under its lock)
                    if revision(Some(&file)) != read {
                        return Err(bad(c, changed(&key_of(&old))));
                    }
                    revision(Some(&target))
                };
                let (path, rev) = match settings::save_preset_checked(&home, &preset, expected.as_deref()) {
                    Ok(saved) => saved,
                    Err(negative::Error::PresetChanged(_)) => return Err(bad(c, changed(&key_of(&old)))),
                    Err(negative::Error::PresetBusy(f)) => {
                        return Err(bad(c, format!("the preset file {} is busy (another program is saving it): try again", f.display())));
                    }
                    Err(e) => return Err(bad(c, e.to_string())),
                };
                let key = key_of(&preset);
                if n.preset.as_deref() != Some(key.as_str()) {
                    let mut d = (*d).clone();
                    if let Some(n) = d.negative.as_mut() {
                        n.preset = Some(key.clone());
                    }
                    s.set_develop(id, d, "Update Conversion Preset")?;
                }
                Ok(json!({"preset": key, "path": path.to_string_lossy(), "settings": preset.settings, "revision": rev}))
            }
        ),
        cmd!(
            "develop.negative.presetReload",
            "Reload Conversion Preset",
            [],
            None,
            "{home?: presets folder, ids?} — NLP's Reload: each target's own preset is applied again (its file as it is now), so values changed since go back to the preset's (one undo step) → {applied: [photo], errors: [{id, error}]}",
            has_selection,
            |s, p| {
                let c = "develop.negative.presetReload";
                let home = home(s, p);
                let (mut ops, mut applied, mut errors) = (Vec::new(), Vec::new(), Vec::new());
                for id in s.targets(p) {
                    let name = s.develop_of(id).and_then(|d| d.negative.as_ref().and_then(|n| n.preset.clone()));
                    let Some(name) = name else {
                        errors.push(json!({"id": id.0, "error": "no preset to reload (a converted photo with a preset)"}));
                        continue;
                    };
                    let Some(preset) = find(&home, &name) else {
                        errors.push(json!({"id": id.0, "error": format!("preset `{name}` is no longer in the presets folder")}));
                        continue;
                    };
                    match apply_to(s, id, &home, &preset) {
                        Ok((op, _, _)) => {
                            ops.extend(op);
                            applied.push(id.0);
                        }
                        Err(e) => errors.push(json!({"id": id.0, "error": e})),
                    }
                }
                if applied.is_empty() {
                    let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("nothing to reload").to_string();
                    return Err(bad(c, why));
                }
                s.commit("Reload Conversion Preset", Op::Batch { ops })?;
                Ok(json!({"applied": applied, "errors": errors}))
            }
        ),
        cmd!(
            "develop.negative.presetDefault",
            "Set Default Conversion Preset",
            [],
            None,
            "{preset?: \"group/name\" or a name (omit or null: back to the built-in default), bw?: bool (the default for B&W film; default: the preset's own kind, else colour), home?: presets folder} — the preset a first conversion starts from (convert with preset=default) → {defaults: {color, bw}}",
            super::always,
            |s, p| {
                let c = "develop.negative.presetDefault";
                let home = home(s, p);
                let name = str_param(p, "preset");
                let found = match name {
                    Some(n) => Some(find(&home, n).ok_or_else(|| bad(c, format!("no preset `{n}` (develop.negative.presets lists them)")))?),
                    None => None,
                };
                let bw = p.get("bw").and_then(Value::as_bool).unwrap_or_else(|| found.as_ref().is_some_and(|q| q.bw));
                let key = found.as_ref().map(key_of);
                // written here rather than by the engine's set_default_in, which only knows the
                // engine's presets (the fork's built-ins are checked by `find` above)
                let mut d = settings::defaults_in(&home);
                *(if bw { &mut d.bw } else { &mut d.color }) = key;
                settings::write_json(&home.join("defaults.json"), &d).map_err(|e| bad(c, e.to_string()))?;
                Ok(json!({"defaults": {"color": d.color, "bw": d.bw}}))
            }
        ),
    ]
}
