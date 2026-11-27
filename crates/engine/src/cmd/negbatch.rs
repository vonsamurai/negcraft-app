//! NegCraft fork: Batch Crop + WB (`develop.negative.batchCropWb`, ⌘⇧B): one step that crops a
//! selection of film scans to their frames and sets one white balance (F54 to F56, F61, F62).
//!
//! - An unconverted negative is converted (the Convert form's settings, `convert`), with this crop
//!   and WB. Whether an unconverted scan is a negative goes by evidence only ([`film_evidence`]);
//!   without any, the Convert form's type (Negative by default).
//! - A converted Negative or Positive keeps every setting but its frame (re-detected) and its WB,
//!   through the converted-source path.
//! - A positive scan (a lab JPEG or TIFF with a positive's evidence, or an Edit Only photo) is
//!   cropped and balanced without inversion, on the Edit Only path: LightCraft renders the file as
//!   it is, so its WB is LightCraft's own (Auto WB for an engine mode, the active photo's for
//!   `match`).
//!
//! Per-frame errors are reported and never stop the batch; the whole batch is one undo step.

use lightcraft_catalog::{Op, PhotoId};
use lightcraft_develop::{DevelopSettings, NegType, NegativeSettings};
use negative::settings::Preset;
use negative::source::SourceKind;
use serde_json::{Value, json};

use super::negative::{analyse_frame, convert_one, crop_target, scan_of};
use super::{CommandSpec, bad, bool_or, cmd, has_selection, str_param};
use crate::{Result, Session, negmode};

/// The default WB of a batch (F55, the engine's D56): the sprocket light, falling back (with the
/// engine's warning) to the film base or Auto-Neutral when a frame shows no usable holes.
pub const DEFAULT_WB: &str = "sprocket";

/// What the batch does with one target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Plan {
    /// Convert an unconverted photo as this type (the batch's `type`, the scan's evidence or the
    /// Convert form's type).
    Convert(NegType),
    /// A converted photo (Negative or Positive): its frame and WB, every other setting kept.
    Recrop,
    /// The Edit Only path: cropped and given LightCraft's WB, no inversion.
    Positive,
}

/// The WB a batch sets: an engine mode, or the active photo's (`match`).
enum Wb {
    Mode(String),
    /// The master's film WB mode and Temp / Tint (negatives) and its LightCraft WB (positives).
    Match {
        neg: Option<(String, f64, f64)>,
        host: lightcraft_develop::WhiteBalance,
    },
}

/// What an unconverted scan's pixels say about its film (F56, F61). Only evidence decides: a
/// missing rebate (a scan cropped to the picture) is no evidence either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Evidence {
    Negative(&'static str),
    Positive(&'static str),
    Unknown,
}

/// Red over green over blue by 15 % each: a colour negative's orange mask.
fn orange(b: [f64; 3]) -> bool {
    b[0] > b[1] * 1.15 && b[1] > b[2] * 1.15
}

/// Density (log10 below the frame's brightest 2 %) past which the darkest 0.5 % of a frame are true
/// blacks: a positive's shadows. A negative's densest highlights stay well short of it.
const BLACKS_DENSITY: f64 = 2.4;
/// A negative's histogram: the darkest 0.5 % within this density of the brightest 2 % (no shadows)…
const INVERTED_DENSITY: f64 = 1.2;
/// …while the brightest 2 % (the clear film of the scene's shadows) are this bright (linear luma).
const INVERTED_BRIGHT: f32 = 0.35;

/// The evidence in a scan (F61). Camera raws and scanner DNGs are negatives. A
/// TIFF or JPEG, in this order:
/// - a negative's mask: a detected rebate that is orange, or brighter than 1.3× the frame's median
///   (a B&W negative's clear base); else the engine's mask check on the frame itself
///   (`negative::analyze` as a negative, base from the frame's brightest 2 %): an orange base (the
///   engine's colour-film spread ≥ 0.35 and the orange rule) over an orange-ordered frame;
/// - a positive's border: the slide detector finds a frame whose surround is under half its median
///   (a slide's or a print's dark border; a negative's rebate is its clearest film);
/// - the engine's density check on the frame: true blacks (the darkest 0.5 % past
///   [`BLACKS_DENSITY`] below the brightest 2 %) are a positive; no shadows under a bright base (an
///   inverted histogram) a negative;
/// - anything else (a missing rebate included) is unknown.
pub(crate) fn film_evidence(scan: &negmode::Scan) -> Evidence {
    if !matches!(scan.kind, SourceKind::Tiff | SourceKind::Jpeg) {
        return Evidence::Negative("camera raw or scanner DNG");
    }
    let a = scan.auto_analysis(false);
    if let Some(b) = a.film_base.filter(|_| a.base_source == "rebate") {
        if orange(b) {
            return Evidence::Negative("orange mask on the rebate");
        }
        let base_luma = negative::luma(b.map(|v| v as f32));
        if scan.median_luma(a.bounds).is_ok_and(|m| base_luma > m * 1.3) {
            return Evidence::Negative("clear film base on the rebate");
        }
    }
    let Ok(frame) = scan.crop_of(a.bounds) else { return Evidence::Unknown };
    let o = negative::ConvertOptions { film_type: negative::FilmType::Negative, clip_lo: 0.5, clip_hi: 0.5, ..Default::default() };
    let info = negative::analyze(&frame, None, &o);
    let base = info.film_base_rgb;
    let channel_median = |c: usize| {
        let mut v: Vec<f32> = frame.data.iter().step_by(7).map(|p| p[c]).collect();
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0) as f64
    };
    let med = [0, 1, 2].map(channel_median);
    if orange(base) && info.base_spread >= 0.35 && med[0] > med[1] && med[1] > med[2] {
        return Evidence::Negative("orange mask in the frame");
    }
    let slide = scan.auto_analysis(true);
    if slide.confidence > 0.0
        && let (Some(out), Ok(m)) = (scan.surround_luma(slide.bounds), scan.median_luma(slide.bounds))
        && out < m * 0.5
    {
        return Evidence::Positive("border darker than the picture");
    }
    // info.luma_hi: the density of the darkest 0.5 % below the brightest 2 % (log10)
    let depth = info.luma_hi;
    if depth > BLACKS_DENSITY {
        Evidence::Positive("true blacks in the frame")
    } else if depth < INVERTED_DENSITY && negative::luma(base.map(|v| v as f32)) > INVERTED_BRIGHT {
        Evidence::Negative("inverted histogram (no shadows, bright film)")
    } else {
        Evidence::Unknown
    }
}

/// The type the Convert form's settings ask for (`convert.type`), if any.
fn form_type(conv: &Value) -> Option<NegType> {
    conv.get("type").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// What the batch does with photo `id`, and the scan's evidence when it was asked (F61):
/// - a converted Negative or Positive keeps its conversion: only its frame and WB change (#5);
/// - an Edit Only photo stays on the Edit Only path;
/// - an unconverted one: the batch's `type`, else the scan's evidence, else (unknown) the Convert
///   form's type, Negative by default; Edit Only there means the Edit Only path.
fn plan_of(s: &Session, id: PhotoId, kind: Option<&str>, conv: &Value) -> std::result::Result<(Plan, Option<&'static str>), String> {
    match s.develop_of(id).and_then(|d| d.negative.clone()).map(|n| n.kind) {
        Some(NegType::Negative | NegType::Positive) => Ok((Plan::Recrop, None)),
        Some(NegType::EditOnly) => Ok((Plan::Positive, None)),
        None => match kind {
            Some("negative") => Ok((Plan::Convert(NegType::Negative), None)),
            Some("positive") => Ok((Plan::Positive, None)),
            _ => {
                let scan = scan_of(s, id, &negmode::fresh_settings())?;
                Ok(match film_evidence(&scan) {
                    Evidence::Negative(why) => (Plan::Convert(NegType::Negative), Some(why)),
                    Evidence::Positive(why) => (Plan::Positive, Some(why)),
                    Evidence::Unknown => match form_type(conv) {
                        Some(NegType::EditOnly) => (Plan::Positive, Some("unknown: the Convert form's type")),
                        Some(t) => (Plan::Convert(t), Some("unknown: the Convert form's type")),
                        None => (Plan::Convert(NegType::Negative), Some("unknown: converted as a negative (the default)")),
                    },
                })
            }
        },
    }
}

/// The frame parameters `analyse_frame` takes: crop (re-detected), choke and straighten.
fn frame_params(p: &Value, crop: bool) -> Value {
    json!({"crop": crop, "choke": p.get("choke").cloned().unwrap_or(Value::Null), "autoLevel": bool_or(p, "straighten", false), "cropTo": str_param(p, "cropTo").unwrap_or("photo")})
}

/// Re-detect a converted negative's frame (`crop`) and set its WB; every other setting is kept.
/// A `preset` is overlaid first (like presetApply), so the batch's WB wins over the preset's.
fn recrop(
    s: &Session,
    id: PhotoId,
    p: &Value,
    crop: bool,
    wb: &Wb,
    preset: Option<&Preset>,
) -> std::result::Result<(DevelopSettings, Value), String> {
    let mut d = (*s.develop_of(id).ok_or("no such photo")?).clone();
    if let Some(preset) = preset {
        super::negpreset::overlay(s, id, &super::negpreset::home(s, p), &mut d, preset)?;
    }
    let mut n = d.negative.clone().ok_or("not converted")?;
    set_neg_wb(&mut n, wb);
    let mut facts = json!({"warnings": []});
    if crop {
        // the frame is detected again, even where it was cropped by hand
        n.auto_crop = true;
        let (_, f) = analyse_frame(s, id, &mut d, &mut n, &frame_params(p, true))?;
        facts = f;
    }
    let o = negmode::convert_options(&n)?;
    let scan = scan_of(s, id, &n)?;
    if let Some(w) = scan.sprocket_warning(&o)
        && let Some(a) = facts["warnings"].as_array_mut()
    {
        a.push(json!(w));
    }
    d.negative = Some(n);
    Ok((d, facts))
}

fn set_neg_wb(n: &mut NegativeSettings, wb: &Wb) {
    match wb {
        Wb::Mode(m) => n.tone.wb = m.clone(),
        Wb::Match { neg: Some((m, t, ti)), .. } => {
            n.tone.wb = m.clone();
            n.tone.temp = *t;
            n.tone.tint = *ti;
        }
        Wb::Match { neg: None, .. } => {}
    }
}

/// A positive scan on the Edit Only path: cropped to its frame (dark borders, as a slide) and given
/// LightCraft's WB: Auto WB for an engine mode (the engine is not in this path; F56), the active
/// photo's for `match`.
fn positive(s: &mut Session, id: PhotoId, p: &Value, crop: bool, wb: &Wb) -> std::result::Result<(DevelopSettings, Value), String> {
    let mut d = (*s.develop_of(id).ok_or("no such photo")?).clone();
    let mut n = d.negative.clone().unwrap_or_else(negmode::fresh_settings);
    n.kind = NegType::EditOnly;
    let mut warnings = Vec::new();
    if crop {
        let mut read = n.clone();
        read.kind = NegType::Positive;
        let scan = scan_of(s, id, &read)?;
        let mut a = scan.auto_analysis(true);
        if let Some(pct) = p.get("choke").and_then(Value::as_f64).filter(|v| v.is_finite() && v.abs() <= 25.0) {
            a.bounds = scan.choke(a.bounds, pct);
        }
        if a.confidence > 0.0 {
            let level = if bool_or(p, "straighten", false) { a.level_deg } else { 0.0 };
            d.crop.geometry = negmode::levelled_crop(a.bounds, level, scan.orientation, d.orientation);
            n.auto_crop = true;
        }
    }
    match wb {
        Wb::Match { host, .. } => d.wb = *host,
        Wb::Mode(m) => {
            if m == "sprocket" {
                warnings.push(json!({"code": "sprocket_wb_unavailable", "message": "sprocket-light WB unavailable (edit-only): a positive on the Edit Only path uses NegCraft's Auto WB"}));
            }
            let info = s.source_info(id);
            let src = s.source_now(id, crate::media::SourceLevel::Thumb).map_err(|e| e.to_string())?;
            let (t, ti) = lightcraft_pipeline::auto::auto_wb(&src, &info);
            d.wb = lightcraft_develop::WhiteBalance {
                mode: lightcraft_develop::WbMode::Auto,
                temp: t.clamp(2000.0, 50000.0),
                tint: ti.clamp(-150.0, 150.0),
            };
        }
    }
    n.analysis = None;
    d.negative = Some(n);
    Ok((d, json!({"warnings": warnings})))
}

/// `develop.negative.cropTo`: set what the crop shows (the photo or the sprockets) and crop to it
/// again from the stored frame analysis, without analysing the tones again (F57).
fn crop_to(s: &mut Session, p: &Value) -> Result<Value> {
    let c = "develop.negative.cropTo";
    let target = crop_target(str_param(p, "target").ok_or_else(|| bad(c, "`target` is photo or sprockets"))?).map_err(|e| bad(c, e))?;
    let (mut ops, mut done, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    for id in s.targets(p) {
        let r = (|| -> std::result::Result<(DevelopSettings, Vec<negative::warnings::Warning>), String> {
            let mut d = (*s.develop_of(id).ok_or("no such photo")?).clone();
            let mut n = d.negative.clone().filter(|n| n.kind == NegType::Negative).ok_or("not a converted negative")?;
            let a = n.analysis.clone().ok_or("the frame is not analysed yet")?;
            let scan = scan_of(s, id, &n)?;
            let mut warnings = Vec::new();
            let bounds = if target == "sprockets" {
                let (b, w) = scan.film_bounds(a.bounds, a.film_base);
                warnings.extend(w);
                b
            } else {
                a.bounds
            };
            // the crop's straightening is kept as it is
            let mut g = negmode::levelled_crop(bounds, 0.0, scan.orientation, d.orientation);
            g.angle = d.crop.geometry.angle;
            d.crop.geometry = g;
            n.crop_to = target.clone();
            n.auto_crop = true;
            d.negative = Some(n);
            Ok((d, warnings))
        })();
        match r {
            Ok((d, w)) => {
                ops.extend(s.develop_op(id, d, "Crop to"));
                done.push(json!({"id": id.0, "warnings": w}));
            }
            Err(e) => errors.push(json!({"id": id.0, "error": e})),
        }
    }
    if done.is_empty() {
        let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("no converted negative").to_string();
        return Err(bad(c, why));
    }
    s.commit("Crop to", Op::Batch { ops })?;
    Ok(json!({"cropTo": if target.is_empty() { "photo" } else { "sprockets" }, "done": done, "errors": errors}))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "develop.negative.cropTo",
            "Crop To",
            [],
            None,
            "{target: photo (the picture, default for conversions) | sprockets (the film's full width with the holes and edge print, the holder removed), ids?} — crops each converted negative to that target again from its stored frame analysis (the tones are not analysed again; the analysis always reads the photo); the crop can then be fine-tuned with the crop tool → {cropTo, done: [{id, warnings}], errors}",
            has_selection,
            crop_to
        ),
        cmd!(
            "develop.negative.batchCropWb",
            "Batch Crop + WB",
            ["Photo", "Negative"],
            Some("Cmd+Shift+B"),
            "{ids?, crop?: auto (default: crop each frame to its detected frame) | keep, cropTo?: photo (default) | sprockets, choke?: -25..25, straighten?: bool (default false), wb?: engine WB name (develop.negative.choices; default sprocket: the light through the sprocket holes, falling back to the film base or Auto-Neutral with a warning) | match (the active photo's WB mode and Temp / Tint), type?: auto (default) | negative | positive (for unconverted photos; auto goes by the scan's evidence: a camera raw or scanner DNG, an orange or clear rebate, an orange mask or an inverted histogram in the frame is a negative; a border darker than the picture or true blacks a positive scan; no evidence (e.g. a scan cropped to the picture) takes the Convert form's type, Negative by default), convert?: {develop.negative.convert params for unconverted negatives: the Convert form's settings}, autoOrient?: bool (default true, as the popover and ⌘⇧B: develop.negative.autoOrient's rotate and flip on the frames done, same undo step; false leaves the orientation alone; rollPrior?, keepManual?: bool as autoOrient's), preset?: conversion preset (\"group/name\" or a name, e.g. are-bure-boke): unconverted negatives are converted with it, converted ones get it overlaid as by presetApply before the batch's WB, home?: presets folder} — crops a selection of film scans and sets one white balance: an unconverted negative is converted, a converted Negative or Positive keeps its conversion and every other setting (frame and WB only), a positive scan or an Edit Only photo is cropped and balanced on the Edit Only path (no inversion). Per-frame errors are reported, not fatal; one undo step → {done: [{id, action: converted|recropped|positive, wb, warnings, evidence?: why auto took that type}], errors: [{id, error}]}",
            has_selection,
            run
        ),
    ]
}

/// One target of the batch: its plan, new settings and what the scan said.
#[allow(clippy::too_many_arguments)]
fn one(
    s: &mut Session,
    id: PhotoId,
    p: &Value,
    kind: Option<&str>,
    crop: bool,
    wb: &Wb,
    conv: &Value,
    preset: Option<&Preset>,
    c: &str,
) -> std::result::Result<(Plan, DevelopSettings, Value, Option<&'static str>), String> {
    let (plan, evidence) = plan_of(s, id, kind, conv)?;
    let (d, facts) = match plan {
        Plan::Convert(t) => {
            let mut conv = conv.clone();
            conv["type"] = serde_json::to_value(t).map_err(|e| e.to_string())?;
            // the batch's default WB (sprocket light) is not the user's choice: on B&W film it is
            // not worth a warning (F73)
            let implied: &[&str] = if p.get("wb").is_none() { &["wb"] } else { &[] };
            let mut cv = convert_one(s, id, &conv, c, false, implied)?;
            if let (Wb::Match { .. }, Some(n)) = (wb, cv.settings.negative.as_mut()) {
                set_neg_wb(n, wb);
            }
            if let Some(n) = cv.settings.negative.as_ref() {
                negmode::convert_options(n)?;
            }
            (cv.settings, cv.facts)
        }
        Plan::Recrop => recrop(s, id, p, crop, wb, preset)?,
        Plan::Positive => positive(s, id, p, crop, wb)?,
    };
    Ok((plan, d, facts, evidence))
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let c = "develop.negative.batchCropWb";
    let crop = match str_param(p, "crop").unwrap_or("auto") {
        "auto" => true,
        "keep" => false,
        other => return Err(bad(c, format!("crop `{other}`: auto or keep"))),
    };
    if let Some(v) = p.get("choke").filter(|v| !v.is_null())
        && !v.as_f64().is_some_and(|x| x.is_finite() && x.abs() <= 25.0)
    {
        return Err(bad(c, "`choke` must be a number in -25..25 (% of the frame's short side)"));
    }
    if let Some(t) = str_param(p, "cropTo") {
        crop_target(t).map_err(|e| bad(c, e))?;
    }
    let kind = match str_param(p, "type") {
        None | Some("auto") => None,
        Some(k @ ("negative" | "positive")) => Some(k),
        Some(other) => return Err(bad(c, format!("type `{other}`: auto, negative or positive"))),
    };
    let wb = match str_param(p, "wb").unwrap_or(DEFAULT_WB) {
        "match" => {
            let master = s.active().ok_or_else(|| bad(c, "`wb: match` needs an active photo to match"))?;
            let d = s.develop_of(master).unwrap_or_default();
            let neg = d.negative.as_ref().filter(|n| n.changes_source()).map(|n| (n.tone.wb.clone(), n.tone.temp, n.tone.tint));
            Wb::Match { neg, host: d.wb }
        }
        m => {
            // checked like a conversion's WB: an unknown name is refused before anything changes
            let mut n = negmode::fresh_settings();
            n.tone.wb = m.to_string();
            negmode::convert_options(&n).map_err(|e| bad(c, e))?;
            Wb::Mode(m.to_string())
        }
    };
    let wb_name = match &wb {
        Wb::Mode(m) => m.clone(),
        Wb::Match { .. } => "match".into(),
    };
    // a preset is found before anything changes
    let preset = match str_param(p, "preset") {
        Some(name) => Some(
            super::negpreset::find(&super::negpreset::home(s, p), name)
                .ok_or_else(|| bad(c, format!("no preset `{name}` (develop.negative.presets lists them)")))?,
        ),
        None => None,
    };
    // the Convert form's settings for unconverted negatives, with this crop and WB
    let mut conv = p.get("convert").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
    if let Some(o) = conv.as_object_mut() {
        o.remove("ids");
        o.remove("positiveCopy");
        o.remove("roll");
        o.remove("autoOrient");
        o.insert("crop".into(), json!(crop));
        o.insert("autoLevel".into(), json!(bool_or(p, "straighten", false)));
        o.insert("cropTo".into(), json!(str_param(p, "cropTo").unwrap_or("photo")));
        if let Some(ch) = p.get("choke").filter(|v| !v.is_null()) {
            o.insert("choke".into(), ch.clone());
        }
        if let Some(pr) = str_param(p, "preset") {
            o.insert("preset".into(), json!(pr));
            o.insert("home".into(), json!(super::negpreset::home(s, p)));
        }
        if let Wb::Mode(m) = &wb {
            o.insert("wb".into(), json!(m));
        }
    }
    let (mut ops, mut done, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    // NC48: the scans are decoded (and their frame found) on worker threads a chunk ahead; the
    // conversions then run in order, on those scans
    let targets = s.targets(p);
    let workers = negmode::batch_workers();
    negmode::begin_batch();
    let gate = negmode::batch_gate();
    let peak = |s: &Session, id: PhotoId| s.catalog.photo(id).map_or(negmode::peak_bytes(0, 0), |ph| negmode::peak_bytes(ph.width, ph.height));
    // a background run (NC48): one step per frame here and one per frame read by Auto Orient
    let progress = s.progress.clone();
    if let Some(pr) = &progress {
        pr.plan(targets.len() * if bool_or(p, "autoOrient", true) { 2 } else { 1 });
    }
    for (k, &id) in targets.iter().enumerate() {
        if progress.as_ref().is_some_and(|pr| pr.cancelled()) {
            negmode::clear_prefetched();
            return Err(bad(c, crate::negtask::CANCELLED));
        }
        if k % workers == 0 {
            negmode::clear_prefetched();
            let ahead: Vec<(String, negmode::ReadAs, usize)> = targets
                .iter()
                .skip(k)
                .take(workers)
                .filter_map(|&i| {
                    let n = s.develop_of(i).and_then(|d| d.negative.clone()).unwrap_or_else(negmode::fresh_settings);
                    let o = negmode::convert_options(&n).ok()?;
                    Some((super::negative::scan_path(s, i).ok()?, negmode::ReadAs::for_settings(&o, &n), peak(s, i)))
                })
                .collect();
            negmode::prefetch(ahead, workers);
        }
        // a frame that could never fit in the memory available is refused before it is decoded
        let name = s.catalog.photo(id).map(|ph| ph.file_name.clone()).unwrap_or_default();
        let result = negmode::fits(gate, peak(s, id), &name).and_then(|()| one(s, id, p, kind, crop, &wb, &conv, preset.as_ref(), c));
        match result {
            Ok((plan, d, facts, evidence)) => {
                let action = match plan {
                    Plan::Convert(_) => "converted",
                    Plan::Recrop => "recropped",
                    Plan::Positive => "positive",
                };
                ops.extend(s.develop_op(id, d, "Batch Crop + WB"));
                let mut entry = json!({"id": id.0, "action": action, "wb": wb_name, "warnings": facts["warnings"].clone()});
                if let Some(why) = evidence {
                    entry["evidence"] = json!(why);
                }
                done.push(entry);
            }
            Err(e) => errors.push(json!({"id": id.0, "error": e})),
        }
        if let Some(pr) = &progress {
            pr.step(&s.catalog.photo(id).map(|ph| ph.file_name.clone()).unwrap_or_default());
        }
    }
    negmode::clear_prefetched();
    if done.is_empty() {
        let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("no photo to crop").to_string();
        return Err(bad(c, why));
    }
    let ops_empty = ops.is_empty();
    if !ops.is_empty() {
        s.commit("Batch Crop + WB", Op::Batch { ops })?;
    }
    // Auto Orient (F59): the frames done, in the same undo step
    // on unless turned off: the command does what ⌘⇧B and the menu do (F70)
    if bool_or(p, "autoOrient", true) {
        let ids: Vec<PhotoId> = done.iter().filter_map(|d| d["id"].as_u64()).map(PhotoId).collect();
        let merge = (!ops_empty).then_some("Batch Crop + WB");
        let (found, errs) =
            super::negorient::orient_and_commit(s, &ids, true, true, bool_or(p, "rollPrior", false), bool_or(p, "keepManual", true), merge)?;
        errors.extend(errs);
        for o in found {
            if let Some(d) = done.iter_mut().find(|d| d["id"] == o.id.0) {
                d["orientation"] = o.report();
                if let Some(w) = d["warnings"].as_array_mut() {
                    w.extend(o.warnings.iter().map(|w| json!(w)));
                }
            }
        }
    }
    Ok(json!({"done": done, "errors": errors}))
}
