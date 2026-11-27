//! NegCraft fork: which analysis a converted frame renders with (NLP's Match and Roll Analysis), the
//! roll library, and the capture-guide checks over a roll.
//!
//! A frame's own analysis is its statistics (black / white points, balance). **Match** gives other
//! frames the master's analysis and settings. A **roll** is one analysis built from many frames (or
//! from a single calibration frame), kept in the engine's user-level roll library
//! (`negative::roll::RollLibrary`: the same file `negcraft roll` uses) and applied per frame in a
//! roll process mode. What a photo renders with is stored with the photo
//! ([`lightcraft_develop::NegShared`]), so a sidecar restores it without the library.

use std::path::PathBuf;

use lightcraft_catalog::{MediaKind, Op, PhotoId};
use lightcraft_develop::{NegShared, NegType};
use negative::InvertInfo;
use negative::roll::{RollAnalysis, RollLibrary, RollMode};
use negative::warnings::FrameCapture;
use serde_json::{Value, json};

use super::negative::{active, analyse_frame, roll_name, scan_of};
use super::{CommandSpec, bad, bool_or, cmd, has_selection, str_param};
use crate::{Result, Session, negmode};

/// The roll library file: `library` when given (tests, a shared library), else the engine's
/// (`$NEGCRAFT_HOME/rolls.json` or the platform's application-support folder).
fn library_path(s: &Session, p: &Value) -> PathBuf {
    str_param(p, "library")
        .map(PathBuf::from)
        .or_else(|| s.negative_home.as_ref().map(|h| h.join("rolls.json")))
        .unwrap_or_else(RollLibrary::default_path)
}

fn load_library(s: &Session, p: &Value, c: &str) -> Result<(PathBuf, RollLibrary)> {
    let path = library_path(s, p);
    let lib = RollLibrary::load(&path).map_err(|e| bad(c, format!("roll library {}: {e}", path.display())))?;
    Ok((path, lib))
}

/// Change the roll library as one locked load, change and save (`RollLibrary::update`): a roll the
/// CLI or another window saved in the meantime is kept. Returns the library as saved.
fn update_library(s: &Session, p: &Value, c: &str, f: impl FnOnce(&mut RollLibrary) -> negative::Result<()>) -> Result<RollLibrary> {
    let path = library_path(s, p);
    RollLibrary::update(&path, |lib| {
        f(lib)?;
        Ok(lib.clone())
    })
    .map_err(|e| bad(c, format!("roll library {}: {e}", path.display())))
}

/// `group/name`: how a roll is named in commands and stored with a photo.
pub(super) fn key_of(r: &RollAnalysis) -> String {
    format!("{}/{}", r.group, r.name)
}

/// The roll process parameter `key` (default Pro).
pub(super) fn mode_param(p: &Value, key: &str, c: &str) -> Result<RollMode> {
    match str_param(p, key) {
        None => Ok(RollMode::Pro),
        Some(m) => RollMode::parse(m).ok_or_else(|| bad(c, format!("roll mode `{m}`: pro, basic or darkroom"))),
    }
}

fn mode_name(m: RollMode) -> &'static str {
    match m {
        RollMode::Pro => "pro",
        RollMode::Basic => "basic",
        RollMode::Darkroom => "darkroom",
    }
}

/// What a photo stores to render with roll `r` in `mode`: the roll's analysis, without the list of
/// files it was built from (a sidecar should not name other files).
pub(super) fn shared_of(r: &RollAnalysis, mode: RollMode) -> NegShared {
    let slim = RollAnalysis { frames: Vec::new(), ..r.clone() };
    NegShared {
        kind: "roll".into(),
        name: key_of(r),
        mode: mode_name(mode).into(),
        data: negmode::compact(serde_json::to_value(&slim).unwrap_or_default()),
    }
}

/// Build a roll from frame statistics and save it in the library (`group?`, `library?` from `p`).
/// A roll of the same group and name is replaced, as in `negcraft convert --roll-analysis`.
pub(super) fn create_roll(s: &Session, p: &Value, name: &str, frames: &[(PhotoId, InvertInfo)]) -> Result<RollAnalysis> {
    const C: &str = "develop.negative.rollCreate";
    let name = name.trim();
    if name.is_empty() || name.contains('/') {
        return Err(bad(C, "a roll name can't be empty or contain `/`"));
    }
    let group = str_param(p, "group").map(str::trim).filter(|g| !g.is_empty()).unwrap_or("user");
    if group.contains('/') {
        return Err(bad(C, "a roll group can't contain `/`"));
    }
    let pairs: Vec<(String, InvertInfo)> = frames
        .iter()
        .map(|(id, i)| {
            let file = s.catalog.photo(*id).map(|ph| ph.file_name.clone()).unwrap_or_else(|| id.0.to_string());
            (file, i.clone())
        })
        .collect();
    let mut r = RollAnalysis::from_frames(name, &pairs).map_err(|e| bad(C, e.to_string()))?;
    r.group = group.to_string();
    update_library(s, p, C, |lib| {
        lib.put(r.clone());
        Ok(())
    })?;
    Ok(r)
}

/// `"1/250"`, `"1/250 s"`, `"0.5"`, `"2\""` → seconds.
fn shutter_seconds(t: &str) -> Option<f64> {
    let t: String = t.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | '/')).collect();
    let v = match t.split_once('/') {
        Some((a, b)) => a.parse::<f64>().ok()? / b.parse::<f64>().ok()?,
        None => t.parse::<f64>().ok()?,
    };
    (v.is_finite() && v > 0.0).then_some(v)
}

/// The converted targets (`ids`) that decode as film scans, with their settings; the rest as errors.
fn converted_targets(s: &Session, p: &Value) -> (Vec<(PhotoId, lightcraft_develop::NegativeSettings)>, Vec<Value>) {
    let mut ok = Vec::new();
    let mut errors = Vec::new();
    for id in s.targets(p) {
        match s.develop_of(id).and_then(|d| d.negative.clone()) {
            Some(n) if n.changes_source() => ok.push((id, n)),
            Some(_) => errors.push(json!({"id": id.0, "error": "an Edit Only photo has no analysis"})),
            None => errors.push(json!({"id": id.0, "error": "not converted (develop.negative.convert)"})),
        }
    }
    (ok, errors)
}

/// Rename or move a roll in the roll library as an undo or redo step does (F52): under the
/// library's lock (`RollLibrary::update`: a busy library is an error, nothing changed). A roll no
/// longer in the library (removed with the CLI) is left alone: the photos keep their data either
/// way. A roll already at `to` (made since) refuses the step.
pub(crate) fn move_roll(m: &crate::RollMove) -> Result<()> {
    let ((fg, fname), (tg, tname)) = (&m.from, &m.to);
    RollLibrary::update(&m.library, |lib| {
        if lib.get(fg, fname).is_none() {
            return Ok(());
        }
        if lib.get(tg, tname).is_some() {
            return Err(negative::Error::Invalid(format!("roll '{tg}/{tname}' exists in the library: rename it first")));
        }
        for r in lib.rolls.iter_mut().filter(|r| r.group == *fg && r.name == *fname) {
            r.group = tg.clone();
            r.name = tname.clone();
        }
        Ok(())
    })
    .map_err(|e| crate::EngineError::Other(format!("roll library {}: {e}", m.library.display())))
}

/// Photos that render with roll `old` take the roll's new name and group (`r`), as one undo step
/// that also moves the roll back in the library `library` (F52: Undo renames the library entry
/// too, so the photos and the library keep the same name). Only the label changes: the roll's
/// analysis they render with stays as it is. The step is made even when no photo uses the roll.
fn relabel(s: &mut Session, library: PathBuf, old: (String, String), r: &RollAnalysis) -> Result<usize> {
    let old_key = format!("{}/{}", old.0, old.1);
    let old = old_key.as_str();
    let ids: Vec<PhotoId> = s
        .catalog
        .photos()
        .filter(|q| q.develop.negative.as_ref().and_then(|n| n.shared.as_ref()).is_some_and(|sh| sh.kind == "roll" && sh.name == old))
        .map(|q| q.id)
        .collect();
    let mut ops = Vec::new();
    for id in &ids {
        let Some(d) = s.develop_of(*id) else { continue };
        let mut d = (*d).clone();
        let Some(sh) = d.negative.as_mut().and_then(|n| n.shared.as_mut()) else { continue };
        sh.name = key_of(r);
        if let Some(o) = sh.data.as_object_mut() {
            o.insert("name".into(), json!(r.name));
            o.insert("group".into(), json!(r.group));
        }
        ops.extend(s.develop_op(*id, d, "Rename Roll"));
    }
    let n = ops.len();
    s.commit("Rename Roll", Op::Batch { ops })?;
    if let Some(e) = s.undo.last_mut() {
        let (g, name) = old_key.split_once('/').map(|(g, n)| (g.to_string(), n.to_string())).unwrap_or_default();
        e.roll = Some(crate::RollMove { library, from: (r.group.clone(), r.name.clone()), to: (g, name) });
    }
    Ok(n)
}

/// Store `shared` (or the frame's own analysis for `None`) with each of `ids`, as one undo step.
fn set_shared(s: &mut Session, ids: &[PhotoId], shared: Option<&NegShared>, label: &str) -> Result<usize> {
    let mut ops = Vec::new();
    for id in ids {
        let Some(d) = s.develop_of(*id) else { continue };
        let mut d = (*d).clone();
        let Some(n) = d.negative.as_mut() else { continue };
        n.shared = shared.cloned();
        ops.extend(s.develop_op(*id, d, label));
    }
    let n = ops.len();
    if n > 0 {
        s.commit(label, Op::Batch { ops })?;
    }
    Ok(n)
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "develop.negative.match",
            "Match to Active Photo",
            ["Photo", "Negative"],
            None,
            "{master?: photoId (default: the active photo), crop?: bool (default true: a target without a frame analysis is cropped to its detected frame), ids?} — copies the master's analysis and negative settings to the other targets: an identical conversion that stays editable. The targets need not be converted first → {master, matched: [ids], errors: [{id, error}]}",
            has_selection,
            |s, p| {
                let c = "develop.negative.match";
                let master = match p.get("master").filter(|v| !v.is_null()) {
                    Some(v) => PhotoId(v.as_u64().ok_or_else(|| bad(c, "`master` must be a photo id"))?),
                    None => active(s, c)?,
                };
                let mn = s
                    .develop_of(master)
                    .and_then(|d| d.negative.clone())
                    .filter(|n| n.changes_source())
                    .ok_or_else(|| bad(c, "the master photo is not converted: convert and adjust it first"))?;
                let mo = negmode::convert_options(&mn).map_err(|e| bad(c, e))?;
                let scan = scan_of(s, master, &mn).map_err(|e| bad(c, e))?;
                let info = negmode::render_info(&scan, &mn, &mo).map_err(|e| bad(c, e))?;
                let shared = NegShared {
                    kind: "match".into(),
                    name: s.catalog.photo(master).map(|ph| ph.file_name.clone()).unwrap_or_default(),
                    mode: String::new(),
                    data: negmode::compact(serde_json::to_value(&info).map_err(|e| bad(c, e.to_string()))?),
                };
                let targets: Vec<PhotoId> = s.targets(p).into_iter().filter(|id| *id != master).collect();
                if targets.is_empty() {
                    return Err(bad(c, "select the frames to match together with the master"));
                }
                let mut ops = Vec::new();
                let mut matched = Vec::new();
                let mut errors = Vec::new();
                for id in targets {
                    let Some(d) = s.develop_of(id) else { continue };
                    if s.catalog.photo(id).is_some_and(|ph| ph.kind == MediaKind::Video) {
                        errors.push(json!({"id": id.0, "error": "a video is not a film scan"}));
                        continue;
                    }
                    let mut d = (*d).clone();
                    let old = d.negative.take();
                    // the master's settings; the target keeps its own frame (bounds, base, crop) and
                    // how its own file is read (a TIFF matched to a camera raw stays a TIFF)
                    let mut n = mn.clone();
                    n.source = old.as_ref().map_or(Default::default(), |o| o.source);
                    match old.as_ref() {
                        Some(o) => match o.tone.extra.get("input_gamma") {
                            Some(g) => n.tone.extra.insert("input_gamma".into(), g.clone()),
                            None => n.tone.extra.remove("input_gamma"),
                        },
                        None => n.tone.extra.insert("input_gamma".into(), json!("auto")),
                    };
                    // the file's own gains (a merged DNG, F53), never the master's
                    n.source_gain = old.as_ref().and_then(|o| o.source_gain);
                    n.analysis = old.as_ref().and_then(|o| o.analysis.clone());
                    n.auto_crop = old.as_ref().is_some_and(|o| o.auto_crop);
                    n.roll = None;
                    n.shared = Some(shared.clone());
                    if n.analysis.is_none()
                        && let Err(e) = analyse_frame(s, id, &mut d, &mut n, p)
                    {
                        errors.push(json!({"id": id.0, "error": e}));
                        continue;
                    }
                    d.negative = Some(n);
                    ops.extend(s.develop_op(id, d, "Match"));
                    matched.push(id.0);
                }
                if matched.is_empty() {
                    let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("nothing to match").to_string();
                    return Err(bad(c, why));
                }
                s.commit("Match", Op::Batch { ops })?;
                Ok(json!({"master": master.0, "matched": matched, "errors": errors}))
            }
        ),
        cmd!(
            "develop.negative.analysis",
            "Choose Analysis",
            [],
            None,
            "{use: this|roll, roll?: \"group/name\" or a name unique in the library (default with use=roll: the roll the photo already has, to change its mode), mode?: pro|basic|darkroom (default pro), library?: roll library file, ids?} — which analysis the converted targets render with: their own (This Image Only) or a roll (develop.negative.rolls), applied in a roll process mode. The roll's data is stored with each photo → {changed, analysis, errors: [{id, error}]}",
            has_selection,
            |s, p| {
                let c = "develop.negative.analysis";
                let (targets, mut errors) = converted_targets(s, p);
                let ids: Vec<PhotoId> = targets.iter().map(|t| t.0).collect();
                match str_param(p, "use") {
                    Some("this") => {
                        let n = set_shared(s, &ids, None, "This Image Only")?;
                        Ok(json!({"changed": n, "analysis": "this image only", "errors": errors}))
                    }
                    Some("roll") => {
                        let mode = mode_param(p, "mode", c)?;
                        let named = match str_param(p, "roll") {
                            Some(key) => {
                                let (_, lib) = load_library(s, p, c)?;
                                let r = lib
                                    .find(key)
                                    .ok_or_else(|| bad(c, format!("no roll `{key}` in the library (develop.negative.rolls lists them)")))?;
                                Some(shared_of(r, mode))
                            }
                            None => None,
                        };
                        let mut ops = Vec::new();
                        let mut label = String::new();
                        for (id, n) in targets {
                            // no roll named: keep the photo's roll, change its mode
                            let shared = match (&named, &n.shared) {
                                (Some(sh), _) => sh.clone(),
                                (None, Some(old)) if old.kind == "roll" => NegShared { mode: mode_name(mode).into(), ..old.clone() },
                                (None, _) => {
                                    errors.push(json!({"id": id.0, "error": "the photo has no roll: name one with `roll`"}));
                                    continue;
                                }
                            };
                            let Some(d) = s.develop_of(id) else { continue };
                            let mut d = (*d).clone();
                            if let Some(n) = d.negative.as_mut() {
                                n.shared = Some(shared);
                                label = negmode::analysis_label(n);
                            }
                            ops.extend(s.develop_op(id, d, "Roll Analysis"));
                        }
                        if ops.is_empty() {
                            let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("no converted photo among the targets").to_string();
                            return Err(bad(c, why));
                        }
                        let n = ops.len();
                        s.commit("Roll Analysis", Op::Batch { ops })?;
                        Ok(json!({"changed": n, "analysis": label, "errors": errors}))
                    }
                    _ => Err(bad(c, "`use` is `this` (This Image Only) or `roll`")),
                }
            }
        ),
        cmd!(
            "develop.negative.rollCreate",
            "New Roll from Selection",
            ["Photo", "Negative"],
            None,
            "{name?: (default: the folder's name and the frame count), group?: (default user), mode?: pro|basic|darkroom (default pro), apply?: bool (default true: the frames render with the new roll), library?: roll library file, ids?} — builds a roll analysis from the converted targets' own statistics and saves it in the roll library (replacing a roll of the same group and name). One frame makes a single-frame calibration, e.g. a frame cropped to a colour chart, to apply to other frames with develop.negative.analysis → {roll: \"group/name\", frames, singleFrame, filmBase, applied, errors: [{id, error}]}",
            has_selection,
            |s, p| {
                let c = "develop.negative.rollCreate";
                // checked before anything is saved: a bad mode must not replace a roll and then fail
                let mode = mode_param(p, "mode", c)?;
                let (targets, mut errors) = converted_targets(s, p);
                let mut frames = Vec::new();
                for (id, n) in &targets {
                    let info = scan_of(s, *id, n).and_then(|sc| negmode::own_info(&sc, n, &negmode::convert_options(n)?));
                    match info {
                        Ok(i) => frames.push((*id, i)),
                        Err(e) => errors.push(json!({"id": id.0, "error": e})),
                    }
                }
                if frames.is_empty() {
                    let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("no converted photo among the targets").to_string();
                    return Err(bad(c, why));
                }
                let ids: Vec<PhotoId> = frames.iter().map(|f| f.0).collect();
                let name = str_param(p, "name").map(str::to_string).unwrap_or_else(|| roll_name(s, &ids));
                let r = create_roll(s, p, &name, &frames)?;
                let applied = match bool_or(p, "apply", true) {
                    true => set_shared(s, &ids, Some(&shared_of(&r, mode)), "Roll Analysis")?,
                    false => 0,
                };
                Ok(
                    json!({"roll": key_of(&r), "frames": r.frames.len(), "singleFrame": r.single_frame, "filmBase": r.film_base_rgb, "applied": applied, "errors": errors}),
                )
            }
        ),
        cmd!(
            query "develop.negative.rolls",
            "Roll Library",
            [],
            None,
            "{library?: roll library file} — the saved roll analyses → {path, rolls: [{roll: \"group/name\", name, group, frames, singleFrame, bw, type, created (Unix seconds), hidden}], hiddenGroups}",
            super::always,
            |s, p| {
                let (path, lib) = load_library(s, p, "develop.negative.rolls")?;
                let rolls: Vec<Value> = lib
                    .rolls
                    .iter()
                    .map(|r| {
                        json!({
                            "roll": key_of(r),
                            "name": r.name,
                            "group": r.group,
                            "frames": r.frames.len(),
                            "singleFrame": r.single_frame,
                            "bw": r.is_bw,
                            "type": r.film_type,
                            "created": r.created,
                            "hidden": lib.hidden_groups.contains(&r.group),
                        })
                    })
                    .collect();
                Ok(json!({"path": path.to_string_lossy(), "rolls": rolls, "hiddenGroups": lib.hidden_groups}))
            }
        ),
        cmd!(
            "develop.negative.rollEdit",
            "Edit Roll Library",
            [],
            None,
            "{roll?: \"group/name\" or a unique name, rename?: new name, group?: move the roll to this group, remove?: bool (take the roll out of the library), hideGroup?: group name, showGroup?: group name, library?: roll library file} — one change to the roll library. Photos keep the roll data they were given, so none of this changes how a photo renders; a rename or group move also relabels the photos that use the roll (one undo step) → {rolls: [\"group/name\"], hiddenGroups, relabelled}",
            super::always,
            |s, p| {
                let c = "develop.negative.rollEdit";
                let roll = str_param(p, "roll");
                let need = |what: &str| roll.ok_or_else(|| bad(c, format!("`{what}` needs `roll`")));
                let clean = |v: &str, what: &str| -> Result<String> {
                    let v = v.trim();
                    if v.is_empty() || v.contains('/') {
                        return Err(bad(c, format!("a roll {what} can't be empty or contain `/`")));
                    }
                    Ok(v.to_string())
                };
                // the parameters are checked first; the library is then changed in one locked step
                enum Change {
                    Rename(String, String),
                    Remove(String),
                    Group(String, String),
                    None,
                }
                let change = if let Some(name) = str_param(p, "rename") {
                    Change::Rename(need("rename")?.to_string(), clean(name, "name")?)
                } else if bool_or(p, "remove", false) {
                    Change::Remove(need("remove")?.to_string())
                } else if let (Some(g), Some(r)) = (str_param(p, "group"), roll) {
                    Change::Group(r.to_string(), clean(g, "group")?)
                } else {
                    Change::None
                };
                let (hide, show) = (str_param(p, "hideGroup"), str_param(p, "showGroup"));
                // a rename or group move: the roll's key before and after, to relabel the photos
                let mut moved: Option<((String, String), RollAnalysis)> = None;
                let lib = update_library(s, p, c, |lib| {
                    let mut changed = true;
                    // (key, group, name) of the roll `r` names, before the change
                    let before = |lib: &RollLibrary, r: &str| lib.find(r).map(|x| (key_of(x), x.group.clone(), x.name.clone()));
                    match &change {
                        Change::Rename(r, name) => {
                            let old = before(lib, r);
                            lib.rename(r, name)?;
                            moved = old.and_then(|(_, g, n)| Some(((g.clone(), n), lib.get(&g, name)?.clone())));
                        }
                        Change::Remove(r) => {
                            lib.remove(r)?;
                        }
                        Change::Group(r, g) => {
                            let old = before(lib, r);
                            lib.set_group(r, g)?;
                            moved = old.and_then(|(_, og, n)| Some(((og, n.clone()), lib.get(g, &n)?.clone())));
                        }
                        Change::None => changed = false,
                    }
                    if let Some(g) = hide
                        && !lib.hidden_groups.iter().any(|h| h == g)
                    {
                        lib.hidden_groups.push(g.to_string());
                        changed = true;
                    }
                    if let Some(g) = show {
                        let before = lib.hidden_groups.len();
                        lib.hidden_groups.retain(|h| h != g);
                        changed |= lib.hidden_groups.len() != before;
                    }
                    match changed {
                        true => Ok(()),
                        // an error leaves the file untouched
                        false => Err(negative::Error::Invalid("nothing to change: give rename, group, remove, hideGroup or showGroup".into())),
                    }
                })?;
                let relabelled = match moved {
                    Some((old, r)) => relabel(s, library_path(s, p), old, &r)?,
                    None => 0,
                };
                Ok(json!({"rolls": lib.rolls.iter().map(key_of).collect::<Vec<_>>(), "hiddenGroups": lib.hidden_groups, "relabelled": relabelled}))
            }
        ),
        cmd!(
            query "develop.negative.warnings",
            "Capture Checks",
            [],
            None,
            "{ids?} — capture-guide checks over the targets as one roll: a film base more than 1/3 stop from the roll's median (light or exposure changed), camera settings that differ from the roll's usual shutter / aperture / ISO, and camera JPEG or TIFF captures (shoot raw). Bases come from converted frames; unconverted ones are checked for settings only → {frames, warnings: [{code: exposure-drift|settings-changed|non-raw|8-bit, id, file, message}]}",
            has_selection,
            |s, p| {
                let ids = s.targets(p);
                let mut captures = Vec::new();
                let mut warnings: Vec<Value> = Vec::new();
                let mut names = std::collections::BTreeMap::new();
                for id in &ids {
                    let Some(ph) = s.catalog.photo(*id) else { continue };
                    names.insert(id.0.to_string(), ph.file_name.clone());
                    // a base the frame itself showed (not a roll's shared one, not a guess)
                    let base = ph
                        .develop
                        .negative
                        .as_ref()
                        .filter(|n| n.kind == NegType::Negative)
                        .and_then(|n| n.analysis.as_ref())
                        .filter(|a| matches!(a.base_source.as_str(), "rebate" | "sampled"))
                        .and_then(|a| a.film_base)
                        .map(|b| negative::luma(b.map(|v| v as f32)) as f64);
                    captures.push(FrameCapture {
                        file: id.0.to_string(),
                        base_luma: base,
                        exposure_time: shutter_seconds(&ph.meta.shutter),
                        f_number: ph.meta.aperture.map(f64::from),
                        iso: ph.meta.iso,
                    });
                    // a processed camera capture: known from the catalog alone (8-bit JPEG; a TIFF's depth is not)
                    let kind = match (ph.kind, ph.format.to_ascii_uppercase().as_str()) {
                        (MediaKind::Image, "JPEG" | "JPG") => Some((negative::source::SourceKind::Jpeg, 8)),
                        (MediaKind::Image, "TIFF" | "TIF") => Some((negative::source::SourceKind::Tiff, 16)),
                        _ => None,
                    };
                    if let Some((kind, bits)) = kind {
                        let camera = Some(ph.meta.camera.as_str()).filter(|c| !c.trim().is_empty());
                        for w in negative::warnings::input_checks(&ph.file_name, kind, bits, camera) {
                            warnings.push(json!({"code": w.code, "id": id.0, "file": ph.file_name, "message": w.message}));
                        }
                    }
                }
                for w in negative::warnings::roll_checks(&captures) {
                    let id = w.file.as_deref().and_then(|f| f.parse::<u64>().ok());
                    let file = w.file.as_ref().and_then(|f| names.get(f));
                    warnings.push(json!({"code": w.code, "id": id, "file": file, "message": w.message}));
                }
                Ok(json!({"frames": captures.len(), "warnings": warnings}))
            }
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutter_strings() {
        assert_eq!(shutter_seconds("1/250"), Some(0.004));
        assert_eq!(shutter_seconds("1/250 s"), Some(0.004));
        assert_eq!(shutter_seconds("0.5"), Some(0.5));
        assert_eq!(shutter_seconds("2\""), Some(2.0));
        for bad in ["", "fast", "1/0", "/", "0"] {
            assert_eq!(shutter_seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_photo_stores_the_roll_without_its_file_list() {
        let info =
            InvertInfo { base_source: "rebate".into(), density_lo: [0.3; 3], density_hi: [1.3; 3], luma_lo: 0.3, luma_hi: 1.3, ..Default::default() };
        let r = RollAnalysis::from_frames("Portra", &[("a.nef".into(), info.clone()), ("b.nef".into(), info)]).unwrap();
        let sh = shared_of(&r, RollMode::Darkroom);
        assert_eq!((sh.kind.as_str(), sh.name.as_str(), sh.mode.as_str()), ("roll", "user/Portra", "darkroom"));
        let back: RollAnalysis = serde_json::from_value(sh.data).unwrap();
        assert!(back.frames.is_empty());
        assert_eq!(back.density_lo, r.density_lo);
    }
}
