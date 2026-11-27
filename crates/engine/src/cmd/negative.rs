//! NegCraft fork: `develop.negative.*`, film negative conversion (they become MCP tools through the
//! registry like every other command).
//!
//! Convert analyses each frame (frame bounds and film base, by the `negative` crate) and stores the
//! result with the photo's settings; the source is then decoded as a film scan
//! ([`crate::negmode`]). Per-frame failures are reported, never abort a batch.

use lightcraft_catalog::{MediaKind, Op, PhotoId, Source};
use lightcraft_develop::{DevelopSettings, NegAnalysis, NegMode, NegRoll, NegSource, NegType, NegativeSettings, Section, controls};
use lightcraft_geom::{CropGeometry, Point, Rect};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{CommandSpec, bad, bool_or, cmd, f64_req, has_active, has_selection, str_param};
use crate::{Result, Session, negmode};

pub(super) fn active(s: &Session, c: &str) -> Result<PhotoId> {
    s.active().ok_or_else(|| bad(c, "no active photo"))
}

/// The active photo is converted (enablement).
fn converted(s: &Session) -> std::result::Result<(), String> {
    let id = s.active().ok_or("no photo selected")?;
    match s.develop_of(id).and_then(|d| d.negative.clone()) {
        Some(_) => Ok(()),
        None => Err("the photo is not converted (Negative → Convert)".into()),
    }
}

/// An enum parameter by its serde name (`"bw"`, `"editOnly"`, …).
fn enum_param<T: DeserializeOwned>(p: &Value, key: &str, c: &str) -> Result<Option<T>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone()).map(Some).map_err(|e| bad(c, format!("`{key}`: {e}"))),
    }
}

/// The scan file of photo `id`: a camera raw, a scanner DNG, a TIFF or a JPEG.
pub(super) fn scan_path(s: &Session, id: PhotoId) -> std::result::Result<String, String> {
    let p = s.catalog.photo(id).ok_or("no such photo")?;
    match (&p.source, p.kind) {
        (Source::File { .. }, MediaKind::Video) => Err(format!("{}: a video is not a film scan", p.file_name)),
        (Source::File { path }, _) => Ok(path.clone()),
        (Source::Demo { .. }, _) => Err(format!("{}: a demo photo is not a film scan", p.file_name)),
    }
}

/// The decoded scan of photo `id`, read as its settings `n` say (source, input gamma).
pub(crate) fn scan_of(s: &Session, id: PhotoId, n: &NegativeSettings) -> std::result::Result<std::sync::Arc<negmode::Scan>, String> {
    let o = negmode::convert_options(n)?;
    negmode::scan(&scan_path(s, id)?, negmode::ReadAs::for_settings(&o, n))
}

/// Whether photo `id`'s conversion `n` renders as B&W, as far as is known without decoding: the
/// settings, else its last render (F73; the panel greys out colour-only controls with it).
pub fn renders_bw_seen(s: &Session, id: PhotoId, n: &NegativeSettings) -> Option<bool> {
    negmode::seen_bw(&scan_path(s, id).ok()?, n)
}

/// F73/F75: the warning for settings changed from `before` to `after` on photo `id` that its film
/// does not use: colour-only ones when it renders as B&W film, B&W-only ones (paper, toner) when it
/// renders as colour (decodes the scan when needed; nothing when it cannot be read). `only`: count
/// just these options (a preset's own, not the values a preset switch puts back).
pub(super) fn film_mismatch(
    s: &Session,
    id: PhotoId,
    before: &NegativeSettings,
    after: &NegativeSettings,
    only: Option<&serde_json::Map<String, Value>>,
) -> Option<negative::warnings::Warning> {
    let mut colour = negmode::colour_only_changes(before, after);
    let mut bw_only = negmode::bw_only_changes(before, after);
    if let Some(o) = only {
        colour.retain(|k| o.contains_key(k));
        bw_only.retain(|k| o.contains_key(k));
    }
    if (colour.is_empty() && bw_only.is_empty()) || !after.changes_source() {
        return None;
    }
    let bw = match negmode::seen_bw(&scan_path(s, id).ok()?, after) {
        Some(b) => b,
        None => negmode::renders_bw(&*scan_of(s, id, after).ok()?, after).ok()?,
    };
    if bw { negmode::colour_only_warning(&colour) } else { negmode::bw_only_warning(&bw_only) }
}

/// `develop.negative.set`'s parameters (F74): anything else is refused, naming where it belongs.
const SET_PARAMS: &[&str] = &["values", "mode", "colorModel", "wb", "type", "source", "inputGamma", "options", "settings", "ids", "id"];

/// Where an unknown `develop.negative.set` parameter `k` belongs: a negative control under
/// `values`, an engine option under `options`.
fn set_param_hint(k: &str) -> String {
    let snake: String = k.chars().flat_map(|ch| if ch.is_ascii_uppercase() { vec!['_', ch.to_ascii_lowercase()] } else { vec![ch] }).collect();
    let control = format!("negative.{}", k.strip_prefix("negative.").unwrap_or(k));
    if controls::find(&control).is_some_and(|spec| spec.section == Section::Negative) {
        return format!("`{k}`: use values.{control}");
    }
    let mut known = serde_json::to_value(negmode::convert_options(&negmode::fresh_settings()).unwrap_or_default()).unwrap_or_default();
    if let Some(o) = known.as_object_mut() {
        for own in ["rotate", "max_width", "film_type", "source", "border_buffer", "crop", "choke", "auto_level", "base_point"] {
            o.remove(own);
        }
    }
    if known.get(&snake).is_some() {
        return format!("`{k}`: use options.{snake}");
    }
    format!("`{k}` is not a parameter of develop.negative.set (values, mode, colorModel, wb, type, source, inputGamma, options, settings)")
}

/// The user's crop as source bounds, when the photo has one (NLP: crop first, then convert).
fn user_crop_bounds(d: &DevelopSettings) -> Option<[f64; 4]> {
    let g = d.crop.geometry;
    if g == CropGeometry::default() {
        return None;
    }
    let r = d.orientation.inverse().map_norm_rect(g.rect);
    Some([r.x0, r.y0, r.x1, r.y1])
}

fn bounds_rect(b: [f64; 4]) -> Rect {
    Rect { x0: b[0], y0: b[1], x1: b[2], y1: b[3] }
}

/// Apply the convert-time parameters to `n`.
fn convert_params(n: &mut NegativeSettings, p: &Value, c: &str) -> Result<()> {
    if let Some(t) = enum_param::<NegType>(p, "type", c)? {
        n.kind = t;
    }
    if let Some(v) = enum_param::<NegSource>(p, "source", c)? {
        n.source = v;
    }
    // "mode": colour or B&W film (engine `Mode`); "colorModel": the engine's colour model (NLP's
    // Color Model: basic, lab-warm, lab-neutral, bw, none)
    if let Some(m) = enum_param::<NegMode>(p, "mode", c)? {
        n.tone.mode = m;
    }
    if let Some(m) = p.get("colorModel").filter(|v| !v.is_null()) {
        n.tone.extra.insert("color_model".into(), m.clone());
    }
    if let Some(w) = p.get("wb").filter(|v| !v.is_null()) {
        n.tone.wb = w.as_str().ok_or_else(|| bad(c, "`wb` must be a name (see develop.negative.choices)"))?.to_string();
    }
    // how a TIFF/JPEG scan's values are encoded: auto | 1.0 | 1.8 | 2.2
    if let Some(g) = p.get("inputGamma").filter(|v| !v.is_null()) {
        let name = match g {
            Value::String(t) => t.clone(),
            Value::Number(x) => format!("{:.1}", x.as_f64().unwrap_or(0.0)),
            _ => return Err(bad(c, "`inputGamma` must be auto, 1.0, 1.8 or 2.2")),
        };
        let g = negative::source::InputGamma::parse(&name).ok_or_else(|| bad(c, "`inputGamma` must be auto, 1.0, 1.8 or 2.2"))?;
        n.tone.extra.insert("input_gamma".into(), serde_json::to_value(g).map_err(|e| bad(c, e.to_string()))?);
    }
    // any other engine option by its engine name: {"options": {"tone_profile": "lab-soft", …}}
    if let Some(o) = p.get("options").filter(|v| !v.is_null()) {
        let o = o.as_object().ok_or_else(|| bad(c, "`options` must be an object of engine options"))?;
        if let Some(k) = o.keys().find(|k| negmode::FORK_OWNED.contains(&k.as_str())) {
            let hint = match k.as_str() {
                "film_type" => "type",
                "source" => "source",
                "border_buffer" => "borderBuffer on Convert or values.negative.borderBuffer on Set",
                "rotate" => "photo.rotateLeft or photo.rotateRight",
                "max_width" => "app.export longEdge",
                "base_point" => "develop.negative.sampleBase",
                "auto_level" => "autoLevel on Convert",
                "choke" => "choke on Convert",
                _ => "crop on Convert or the crop tool",
            };
            return Err(bad(c, format!("`options.{k}` is managed by NegCraft: use {hint}")));
        }
        let mut checked = negmode::convert_options(n).map_err(|e| bad(c, e))?;
        negative::settings::apply(&mut checked, &Value::Object(o.clone())).map_err(|e| bad(c, e.to_string()))?;
        let mut v = serde_json::to_value(&n.tone).map_err(|e| bad(c, e.to_string()))?;
        if let Some(t) = v.as_object_mut() {
            for (k, val) in o {
                t.insert(k.clone(), val.clone());
            }
        }
        n.tone = serde_json::from_value(v).map_err(|e| bad(c, e.to_string()))?;
    }
    for (key, ctl) in [("preSaturation", "negative.preSaturation"), ("borderBuffer", "negative.borderBuffer")] {
        if let Some(v) = p.get(key) {
            let v = v.as_f64().ok_or_else(|| bad(c, format!("`{key}` must be a number")))?;
            let spec = controls::find(ctl).ok_or_else(|| bad(c, "unknown control"))?;
            let v = spec.clamp(v);
            match key {
                "preSaturation" => n.tone.pre_saturation = v,
                _ => n.border_buffer = v,
            }
        }
    }
    negmode::convert_options(n).map_err(|e| bad(c, e))?;
    Ok(())
}

/// The frame half of a conversion: analyse photo `id`'s scan as `n` says, crop `d` to the frame
/// (unless the user cropped first, or `crop: false`) and store the analysis in `n`. Returns the scan
/// and what it is (source kind, bits, the frame detector used, capture-guide warnings for the file).
pub(super) fn analyse_frame(
    s: &Session,
    id: PhotoId,
    d: &mut DevelopSettings,
    n: &mut NegativeSettings,
    p: &Value,
) -> std::result::Result<(std::sync::Arc<negmode::Scan>, Value), String> {
    let scan = scan_of(s, id, n)?;
    let positive = n.kind == NegType::Positive;
    let mut a = scan.auto_analysis(positive);
    // autoLevel: the engine finds the frame's edges on the levelled scan (D72)
    let auto_level = bool_or(p, "autoLevel", false);
    if auto_level {
        a = scan.levelled_analysis(positive, a.level_deg);
    }
    // a crop set before converting is the frame (and the analysed area), as in NLP
    let user_crop = if n.auto_crop { None } else { user_crop_bounds(d) };
    if let Some(b) = user_crop {
        a.bounds = b;
        a.analysed = None;
        a.confidence = 1.0;
        a.detector = "user".into();
    } else if let Some(pct) = p.get("choke").filter(|v| !v.is_null()) {
        let pct =
            pct.as_f64().filter(|v| v.is_finite() && v.abs() <= 25.0).ok_or("`choke` must be a number in -25..25 (% of the frame's short side)")?;
        a.bounds = scan.choke(a.bounds, pct);
        a.analysed = a.analysed.map(|r| scan.choke(r, pct));
    }
    // a film base the user sampled survives a re-convert
    if let Some(old) = d.negative.as_ref().and_then(|o| o.analysis.as_ref()).filter(|o| o.base_source == "sampled") {
        a.film_base = old.film_base;
        a.base_source = old.base_source.clone();
    }
    if let Some(t) = str_param(p, "cropTo") {
        n.crop_to = crop_target(t)?;
    }
    let crop = bool_or(p, "crop", true) && user_crop.is_none() && a.confidence > 0.0;
    let file = s.catalog.photo(id).map(|p| p.file_name.clone()).unwrap_or_default();
    let mut warnings = negative::warnings::input_checks(&file, scan.kind, scan.bits, scan.camera.as_deref());
    if crop {
        // autoLevel: the frame's measured tilt straightens the crop, as the engine's auto_level does
        let level = if auto_level { a.level_deg } else { 0.0 };
        // crop to the sprockets (F57): the film around the photo; the analysis still reads the photo
        let bounds = match n.crop_to.as_str() {
            "sprockets" => {
                let (b, w) = scan.film_bounds(a.bounds, a.film_base);
                warnings.extend(w);
                b
            }
            _ => a.bounds,
        };
        d.crop.geometry = negmode::levelled_crop(bounds, level, scan.orientation, d.orientation);
        n.auto_crop = true;
    }
    let facts = json!({
        "source": scan.kind,
        "bits": scan.bits,
        "detector": a.detector,
        "warnings": warnings,
    });
    n.analysis = Some(a);
    Ok((scan, facts))
}

/// The `cropTo` parameter as stored ([`NegativeSettings::crop_to`]): `photo` is the default (empty).
pub(super) fn crop_target(t: &str) -> std::result::Result<String, String> {
    match t {
        "photo" | "auto" => Ok(String::new()),
        "sprockets" => Ok("sprockets".into()),
        other => Err(format!("cropTo `{other}`: photo or sprockets")),
    }
}

/// One converted frame: its new settings, what the scan is, and (when asked for) its own statistics.
pub(super) struct Converted {
    id: PhotoId,
    pub(super) settings: DevelopSettings,
    pub(super) facts: Value,
    info: Option<negative::InvertInfo>,
}

/// Convert one photo: analysis + settings. `want_info`: also return the frame's own statistics
/// (roll analysis at convert time, while the scan is decoded).
/// Convert photo `id` as `p` says. `implied`: engine options the caller set itself (Batch Crop + WB's
/// default white balance), not asked for by the user, so not named in the F73/F75 warning.
pub(super) fn convert_one(s: &Session, id: PhotoId, p: &Value, c: &str, want_info: bool, implied: &[&str]) -> std::result::Result<Converted, String> {
    let mut d = (*s.develop_of(id).ok_or("no such photo")?).clone();
    // re-converting keeps the photo's tone choices; a fresh conversion starts from the engine's
    // current defaults
    let fresh = d.negative.is_none();
    let mut n = d.negative.clone().unwrap_or_else(negmode::fresh_settings);
    // what was asked for explicitly (a named preset, the parameters) is checked against B&W film
    // below (F73); a first conversion's default preset is not
    let asked_from = n.clone();
    super::negpreset::at_convert(s, id, &mut d, &mut n, p, fresh)?;
    let asked_from = if matches!(str_param(p, "preset"), None | Some("default")) { n.clone() } else { asked_from };
    convert_params(&mut n, p, c).map_err(|e| e.to_string())?;
    // a fresh conversion renders with the frame's own analysis
    n.shared = None;
    if n.kind == NegType::EditOnly {
        n.analysis = None;
        d.negative = Some(n);
        return Ok(Converted { id, settings: d, facts: json!({}), info: None });
    }
    let (scan, mut facts) = analyse_frame(s, id, &mut d, &mut n, p)?;
    let (mut colour, bw_only) = (negmode::colour_only_changes(&asked_from, &n), negmode::bw_only_changes(&asked_from, &n));
    colour.retain(|k| !implied.contains(&k.as_str()));
    if (!colour.is_empty() || !bw_only.is_empty())
        && let Ok(bw) = negmode::renders_bw(&scan, &n)
        && let Some(w) = if bw { negmode::colour_only_warning(&colour) } else { negmode::bw_only_warning(&bw_only) }
        && let Some(a) = facts["warnings"].as_array_mut()
    {
        a.push(json!(w));
    }
    // sprocket-light WB without usable holes: the engine's fallback warning (F54)
    if let Some(w) = scan.sprocket_warning(&negmode::convert_options(&n)?)
        && let Some(a) = facts["warnings"].as_array_mut()
    {
        a.push(json!(w));
    }
    let info = match want_info {
        true => Some(negmode::own_info(&scan, &n, &negmode::convert_options(&n)?)?),
        false => None,
    };
    d.negative = Some(n);
    Ok(Converted { id, settings: d, facts, info })
}

/// Sharpening presets for film scans, as LightCraft Detail values (amount, radius, detail, masking).
/// Our own: `off`; `lab`, soft and masked so flat areas (grain) are left alone; `scanner`, crisp with
/// fine detail and no mask, so grain shows. `None` for any other name (`leave` changes nothing).
pub fn sharpen_preset(name: &str) -> Option<[f64; 4]> {
    match name {
        "off" => Some([0.0, 1.0, 25.0, 0.0]),
        "lab" => Some([35.0, 1.2, 15.0, 55.0]),
        "scanner" => Some([70.0, 0.8, 60.0, 0.0]),
        _ => None,
    }
}

/// The preset whose values `d` has (`leave`: none of them).
pub fn sharpen_preset_of(d: &DevelopSettings) -> &'static str {
    let now = [d.detail.sharpen_amount, d.detail.sharpen_radius, d.detail.sharpen_detail, d.detail.sharpen_masking];
    ["off", "lab", "scanner"].into_iter().find(|n| sharpen_preset(n) == Some(now)).unwrap_or("leave")
}

/// Roll analysis over `ids` (their stored or fresh analyses): the shared base and per-frame report.
fn roll_of(s: &Session, ids: &[PhotoId]) -> (Vec<(PhotoId, NegAnalysis)>, Vec<Value>) {
    let mut frames = Vec::new();
    let mut errors = Vec::new();
    for &id in ids {
        let stored = s.develop_of(id).and_then(|d| d.negative.clone()).and_then(|n| n.analysis);
        let a = match stored {
            Some(a) => Ok(a),
            None => {
                let n = s.develop_of(id).and_then(|d| d.negative.clone()).unwrap_or_else(negmode::fresh_settings);
                scan_of(s, id, &n).map(|sc| sc.auto_analysis(n.kind == NegType::Positive))
            }
        };
        match a {
            Ok(a) => frames.push((id, a)),
            Err(e) => errors.push(json!({"id": id.0, "error": e})),
        }
    }
    (frames, errors)
}

pub(super) fn roll_name(s: &Session, ids: &[PhotoId]) -> String {
    let folder = ids.first().and_then(|id| s.catalog.photo(*id)).and_then(|p| match &p.source {
        Source::File { path } => std::path::Path::new(path).parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()),
        Source::Demo { .. } => None,
    });
    format!("{} ({} frames)", folder.unwrap_or_else(|| "Roll".into()), ids.len())
}

/// Edit the active photo's negative settings with `f` (it must be converted).
fn edit_neg(s: &mut Session, c: &str, label: &str, f: impl FnOnce(&mut DevelopSettings) -> Result<()>) -> Result<Value> {
    let id = active(s, c)?;
    let mut d = (*s.develop_of(id).unwrap_or_default()).clone();
    if d.negative.is_none() {
        return Err(bad(c, "the photo is not converted: run develop.negative.convert first"));
    }
    f(&mut d)?;
    if let Some(n) = &d.negative {
        negmode::convert_options(n).map_err(|e| bad(c, e))?;
    }
    let out = d.negative.as_ref().map(|n| serde_json::to_value(n).unwrap_or_default()).unwrap_or(Value::Null);
    s.set_develop(id, d, label)?;
    Ok(out)
}

pub fn specs() -> Vec<CommandSpec> {
    let mut v = base_specs();
    v.extend(super::negroll::specs());
    v.extend(super::negpreset::specs());
    v.extend(super::negbatch::specs());
    v.extend(super::negorient::specs());
    v
}

fn base_specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "develop.negative.convert",
            "Convert Negative…",
            ["Photo", "Negative"],
            None,
            "{type?: negative|positive|edit-only, source?: auto|camera|scanner-dng|tiff-jpeg (must agree with the file: camera raw, scanner DNG, TIFF or JPEG), inputGamma?: auto|1.0|1.8|2.2 (TIFF/JPEG encoding; auto = the ICC profile, else 16-bit linear / 8-bit sRGB), mode?: auto|color|bw (the film), colorModel?: basic|lab-warm|lab-neutral|bw|none, wb?: engine WB name (neutral, base, warm, cool, avg, mix, kodak, fuji, cine-t, cine-d), preSaturation?: 1..5, borderBuffer?: 0..25 (%), preset?: preset name or `default` (the default preset for colour or, with mode=bw, B&W film; `default` only starts a first conversion, a named preset is applied every time; the other parameters are applied on top; home?: presets folder), options?: {engine option: value} (e.g. tone_profile, color_model; see develop.negative.choices), crop?: bool (default true: crop to the detected frame), choke?: -25..25 (% of the frame's short side: grow or shrink the detected frame), autoLevel?: bool (default false: straighten the crop by the frame's measured tilt, the engine's auto_level), roll?: bool (Roll Analysis: one analysis built from every target (one target: a single-frame calibration), saved in the roll library and applied to each; rollName?, rollMode?: pro|basic|darkroom, library?: roll library file), sharedBase?: bool (one film base, the median of the targets' bases, for all of them), positiveCopy?: bool | {develop.negative.positiveCopy params} (NLP's Make Copy: a positive copy of each converted frame right after), autoOrient?: bool (default false; the Convert form turns it on for several frames: develop.negative.autoOrient's rotate and flip right after converting, in the same undo step; each converted entry then has `orientation`; rollPrior?, keepManual?: bool as autoOrient's), ids?: [photo]} — analyses each frame (bounds, film base) and converts camera raws, scanner DNGs, TIFFs and JPEGs; per-frame errors are reported, not fatal → {converted: [{id, negative, source: camera-raw|scanner-dng|tiff|jpeg, bits, detector: holder|frame|none|user, warnings: [{code, file, message}]}], errors: [{id, error}], roll: {roll, frames} | {error} | null, copies?: positiveCopy's result}",
            has_selection,
            |s, p| {
                let c = "develop.negative.convert";
                let ids = s.targets(p);
                // one target with `roll` makes a single-frame calibration, as rollCreate does
                let roll = bool_or(p, "roll", false);
                let shared_base = bool_or(p, "sharedBase", false) && ids.len() > 1;
                // checked before anything is converted or saved
                let roll_mode = super::negroll::mode_param(p, "rollMode", c)?;
                let mut done: Vec<Converted> = Vec::new();
                let mut errors = Vec::new();
                for id in ids {
                    // with a shared base the statistics are taken afterwards, against that base
                    match convert_one(s, id, p, c, roll && !shared_base, &[]) {
                        Ok(f) => done.push(f),
                        Err(e) => errors.push(json!({"id": id.0, "error": e})),
                    }
                }
                if done.is_empty() {
                    let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("nothing to convert").to_string();
                    return Err(bad(c, why));
                }
                let all: Vec<PhotoId> = done.iter().map(|f| f.id).collect();
                if shared_base {
                    let frames: Vec<_> = done
                        .iter()
                        .filter_map(|f| f.settings.negative.as_ref()?.analysis.as_ref().map(|a| negmode::frame_info_of(&f.id.0.to_string(), a)))
                        .collect();
                    if let Some(base) = negative::convert::shared_base(&frames) {
                        let name = roll_name(s, &all);
                        let n_frames = done.len() as u32;
                        for f in &mut done {
                            if let Some(n) = f.settings.negative.as_mut()
                                && let Some(a) = n.analysis.as_mut()
                            {
                                a.film_base = Some(base);
                                a.base_source = "roll".into();
                                n.roll = Some(NegRoll { name: name.clone(), frames: n_frames, film_base: base });
                            }
                        }
                    }
                }
                // NLP's Roll Analysis at convert time: one analysis from every frame, saved in the
                // roll library and applied to each of them
                let mut roll_report = Value::Null;
                if roll {
                    let mut pairs = Vec::new();
                    for f in &done {
                        let Some(n) = f.settings.negative.as_ref().filter(|n| n.changes_source()) else { continue };
                        let info = match &f.info {
                            Some(i) => Ok(i.clone()),
                            None => scan_of(s, f.id, n).and_then(|sc| negmode::own_info(&sc, n, &negmode::convert_options(n)?)),
                        };
                        match info {
                            Ok(i) => pairs.push((f.id, i)),
                            Err(e) => errors.push(json!({"id": f.id.0, "error": format!("roll analysis: {e}")})),
                        }
                    }
                    let name = super::str_param(p, "rollName").map(str::to_string).unwrap_or_else(|| roll_name(s, &all));
                    match super::negroll::create_roll(s, p, &name, &pairs) {
                        Ok(r) => {
                            let shared = super::negroll::shared_of(&r, roll_mode);
                            for f in &mut done {
                                if pairs.iter().any(|(id, _)| *id == f.id)
                                    && let Some(n) = f.settings.negative.as_mut()
                                {
                                    n.shared = Some(shared.clone());
                                }
                            }
                            roll_report = json!({"roll": super::negroll::key_of(&r), "frames": r.frames.len()});
                        }
                        // the frames are converted on their own analysis; say why there is no roll
                        Err(e) => roll_report = json!({"error": e.to_string()}),
                    }
                }
                let report: Vec<Value> = done
                    .iter()
                    .map(|f| {
                        json!({
                            "id": f.id.0,
                            "negative": f.settings.negative,
                            "source": f.facts["source"],
                            "bits": f.facts["bits"],
                            "detector": f.facts["detector"],
                            "warnings": f.facts["warnings"],
                        })
                    })
                    .collect();
                let mut ops = Vec::new();
                let converted: Vec<u64> = done.iter().map(|f| f.id.0).collect();
                for f in done {
                    ops.extend(s.develop_op(f.id, f.settings, "Convert Negative"));
                }
                s.commit("Convert Negative", Op::Batch { ops })?;
                let mut report = report;
                // Auto Orient (F59): part of the same undo step
                if bool_or(p, "autoOrient", false) {
                    let ids: Vec<PhotoId> = converted.iter().map(|&i| PhotoId(i)).collect();
                    let (found, errs) = super::negorient::orient_and_commit(
                        s,
                        &ids,
                        true,
                        true,
                        bool_or(p, "rollPrior", false),
                        bool_or(p, "keepManual", true),
                        Some("Convert Negative"),
                    )?;
                    errors.extend(errs);
                    for o in found {
                        if let Some(r) = report.iter_mut().find(|r| r["id"] == o.id.0) {
                            r["orientation"] = o.report();
                            if let Some(w) = r["warnings"].as_array_mut() {
                                w.extend(o.warnings.iter().map(|w| json!(w)));
                            }
                        }
                    }
                }
                let mut out = json!({"converted": report, "errors": errors, "roll": roll_report});
                // NLP's Make Copy: the copies follow the conversion (their own undo step)
                let copy = match p.get("positiveCopy") {
                    Some(Value::Bool(true)) => Some(json!({})),
                    Some(v @ Value::Object(_)) => Some(v.clone()),
                    _ => None,
                };
                if let Some(mut q) = copy.filter(|_| !converted.is_empty()) {
                    q["ids"] = json!(converted);
                    let active = s.selection.clone();
                    out["copies"] = match s.execute("develop.negative.positiveCopy", &q) {
                        Ok(r) => r,
                        Err(e) => json!({"copies": [], "errors": [{"error": e.to_string()}]}),
                    };
                    // the converted frames stay selected, so the panel shows the conversion
                    s.selection = active;
                }
                Ok(out)
            }
        ),
        cmd!(
            "develop.negative.set",
            "Set Negative Values",
            [],
            None,
            "{values?: {negative.<control>: number}, mode?, colorModel?, wb?, type?, source?, inputGamma?, options?: {engine option: value} (names: develop.negative.choices), settings?: partial negative settings JSON, ids?: [the active photo]} — the active photo must be converted; any other parameter is refused and named with where it belongs (e.g. toneProfile: use options.tone_profile). On B&W film a colour-only setting (develop.negative.choices bwIgnored) is stored but the result carries a `colour_only_on_bw` warning; on colour film a B&W-only one (bwOnly: bw_paper, bw_toner, bw_toner_strength) a `bw_only_on_colour` warning",
            converted,
            |s, p| {
                let c = "develop.negative.set";
                if let Some(o) = p.as_object() {
                    if let Some(k) = o.keys().find(|k| !SET_PARAMS.contains(&k.as_str())) {
                        return Err(bad(c, set_param_hint(k)));
                    }
                } else if !p.is_null() {
                    return Err(bad(c, "parameters must be an object"));
                }
                // it acts on the active photo: `ids` / `id` may only name that one
                let target = active(s, c)?;
                let named: Vec<u64> = match (p.get("ids"), p.get("id")) {
                    (Some(v), _) => v.as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
                    (None, Some(v)) => v.as_u64().into_iter().collect(),
                    _ => vec![target.0],
                };
                if named != [target.0] {
                    return Err(bad(c, "develop.negative.set acts on the active photo: select it first (library.select) and pass no other ids"));
                }
                let before = s.develop_of(target).and_then(|d| d.negative.clone());
                let mut vals: Vec<(String, f64)> = Vec::new();
                if let Some(o) = p.get("values").and_then(Value::as_object) {
                    for (k, v) in o {
                        let ok = controls::find(k).is_some_and(|spec| spec.section == Section::Negative);
                        if !ok {
                            return Err(bad(c, format!("`{k}` is not a negative control (see develop.controls {{section: negative}})")));
                        }
                        vals.push((k.clone(), v.as_f64().ok_or_else(|| bad(c, format!("`{k}` must be a number")))?));
                    }
                }
                let label = match vals.as_slice() {
                    [(k, _)] => controls::find(k).map_or("Negative", |c| c.label).to_string(),
                    _ => "Negative".to_string(),
                };
                let out = edit_neg(s, c, &label, |d| {
                    if let Some(partial) = p.get("settings") {
                        let mut v = serde_json::to_value(&d.negative).unwrap_or_default();
                        lightcraft_develop::presets::deep_merge(&mut v, partial);
                        d.negative = Some(serde_json::from_value(v).map_err(|e| bad(c, e.to_string()))?);
                    }
                    if let Some(n) = d.negative.as_mut() {
                        // enums by name; the numeric convert-time ones go through `values`
                        let enums = json!({
                            "type": p.get("type"),
                            "source": p.get("source"),
                            "mode": p.get("mode"),
                            "colorModel": p.get("colorModel"),
                            "inputGamma": p.get("inputGamma"),
                            "wb": p.get("wb"),
                            "options": p.get("options"),
                        });
                        convert_params(n, &enums, c)?;
                    }
                    for (k, v) in &vals {
                        controls::set(d, k, *v);
                    }
                    Ok(())
                })?;
                let mut out = out;
                if let (Some(b), Some(a)) = (before, s.develop_of(target).and_then(|d| d.negative.clone()))
                    && let Some(w) = film_mismatch(s, target, &b, &a, None)
                    && let Some(o) = out.as_object_mut()
                {
                    o.insert("warnings".into(), json!([w]));
                }
                Ok(out)
            }
        ),
        cmd!(
            "develop.negative.sampleBase",
            "Sample Film Base",
            [],
            None,
            "{x, y} normalized image coords (as pointColor.pick) on an unexposed part of the film border — sets the film base; returns it",
            converted,
            |s, p| {
                let c = "develop.negative.sampleBase";
                let (x, y) = (f64_req(p, "x", c)?, f64_req(p, "y", c)?);
                if !(x.is_finite() && y.is_finite()) {
                    return Err(bad(c, "x and y must be finite"));
                }
                let id = active(s, c)?;
                let d = s.develop_of(id).unwrap_or_default();
                let n = d.negative.clone().unwrap_or_else(negmode::fresh_settings);
                let scan = scan_of(s, id, &n).map_err(|e| bad(c, e))?;
                let (u, v) = d.orientation.inverse().map(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), 1.0, 1.0);
                let base = scan.sample(Point::new(u, v)).map_err(|e| bad(c, e))?;
                let fresh = negmode::effective_analysis(&scan, &n);
                // unexposed film is the thinnest part of a negative: never darker than the frame's median
                let frame = scan.median_luma(fresh.bounds).map_err(|e| bad(c, e))?;
                let sampled = negative::luma(base.map(|v| v as f32));
                if sampled < frame {
                    return Err(bad(
                        c,
                        format!(
                            "that is not film base: darker ({sampled:.4}) than the frame's median ({frame:.4}); pick the clear film border between frames or by the sprocket holes"
                        ),
                    ));
                }
                edit_neg(s, c, "Film Base", move |d| {
                    if let Some(n) = d.negative.as_mut() {
                        let mut a = fresh;
                        a.film_base = Some(base);
                        a.base_source = "sampled".into();
                        n.analysis = Some(a);
                    }
                    Ok(())
                })?;
                Ok(json!({"film_base": base}))
            }
        ),
        cmd!(
            "develop.negative.neutral",
            "Pick Neutral",
            [],
            None,
            "{x, y} normalized image coords (as pointColor.pick) on something that should be neutral grey — sets the film Temp and Tint that neutralise it → {temp, tint}",
            converted,
            |s, p| {
                let c = "develop.negative.neutral";
                let (x, y) = (f64_req(p, "x", c)?, f64_req(p, "y", c)?);
                if !(x.is_finite() && y.is_finite()) {
                    return Err(bad(c, "x and y must be finite"));
                }
                let id = active(s, c)?;
                let d = s.develop_of(id).unwrap_or_default();
                let n = d.negative.clone().filter(|n| n.changes_source()).ok_or_else(|| bad(c, "an Edit Only photo has no film white balance"))?;
                let scan = scan_of(s, id, &n).map_err(|e| bad(c, e))?;
                let (u, v) = d.orientation.inverse().map(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), 1.0, 1.0);
                let (temp, tint) = negmode::neutral(&scan, Point::new(u, v), &n).map_err(|e| bad(c, e))?;
                edit_neg(s, c, "Neutral", move |d| {
                    if let Some(n) = d.negative.as_mut() {
                        n.tone.temp = temp;
                        n.tone.tint = tint;
                    }
                    Ok(())
                })?;
                Ok(json!({"temp": temp, "tint": tint}))
            }
        ),
        cmd!(
            "develop.negative.sharpen",
            "Negative Sharpening",
            [],
            None,
            "{preset: leave|off|lab|scanner, ids?} — NegCraft's sharpening for film scans: leave (as set), off, lab (soft, masked: holds grain back) or scanner (crisp: brings grain out) → {changed}",
            has_selection,
            |s, p| {
                let c = "develop.negative.sharpen";
                let name = super::str_param(p, "preset").ok_or_else(|| bad(c, "`preset`: leave, off, lab or scanner"))?;
                let Some(preset) = sharpen_preset(name) else {
                    return match name {
                        "leave" => Ok(json!({"changed": 0})),
                        _ => Err(bad(c, format!("sharpening preset `{name}`: leave, off, lab or scanner"))),
                    };
                };
                let mut ops = Vec::new();
                for id in s.targets(p) {
                    let Some(d) = s.develop_of(id) else { continue };
                    let mut d = (*d).clone();
                    let [amount, radius, detail, masking] = preset;
                    d.detail.sharpen_amount = amount;
                    d.detail.sharpen_radius = radius;
                    d.detail.sharpen_detail = detail;
                    d.detail.sharpen_masking = masking;
                    ops.extend(s.develop_op(id, d, "Negative Sharpening"));
                }
                let n = ops.len();
                s.commit("Negative Sharpening", Op::Batch { ops })?;
                Ok(json!({"changed": n}))
            }
        ),
        cmd!(
            "develop.negative.unconvert",
            "Unconvert",
            ["Photo", "Negative"],
            None,
            "{ids?} — back to the ordinary photo (an auto crop is removed)",
            has_selection,
            |s, p| {
                let ids = s.targets(p);
                let ops = ids
                    .iter()
                    .filter_map(|id| s.develop_of(*id).map(|d| (*id, d)))
                    .filter(|(_, d)| d.negative.is_some())
                    .filter_map(|(id, d)| {
                        let mut d = (*d).clone();
                        let n = d.negative.take()?;
                        let auto = n.analysis.as_ref().map(|a| d.orientation.map_norm_rect(bounds_rect(a.bounds)));
                        if n.auto_crop && auto.is_some_and(|r| r == d.crop.geometry.rect) {
                            d.crop.geometry = CropGeometry::default();
                        }
                        s.develop_op(id, d, "Unconvert")
                    })
                    .collect::<Vec<_>>();
                if ops.is_empty() {
                    return Err(bad("develop.negative.unconvert", "no converted photo among the targets"));
                }
                s.commit("Unconvert", Op::Batch { ops })?;
                super::ok()
            }
        ),
        cmd!(
            "develop.negative.reset",
            "Reset Negative Edits",
            [],
            None,
            "{} — the active photo's negative controls back to their defaults (conversion and analysis kept)",
            converted,
            |s, _p| {
                edit_neg(s, "develop.negative.reset", "Reset Negative", |d| {
                    if let Some(n) = d.negative.as_mut() {
                        let fresh = negmode::fresh_settings();
                        n.tone = lightcraft_develop::NegTone { mode: n.tone.mode, wb: n.tone.wb.clone(), ..fresh.tone };
                        n.border_buffer = fresh.border_buffer;
                    }
                    Ok(())
                })
            }
        ),
        cmd!(
            "develop.negative.rollAnalyze",
            "Roll Analysis",
            ["Photo", "Negative"],
            None,
            "{apply?: bool (default true: convert the frames with the roll's shared film base), ids?} — analyses the selected frames; returns per-frame bases, the shared base and its spread",
            has_selection,
            |s, p| {
                let c = "develop.negative.rollAnalyze";
                let ids = s.targets(p);
                let (frames, errors) = roll_of(s, &ids);
                let infos: Vec<_> = frames.iter().map(|(id, a)| negmode::frame_info_of(&id.0.to_string(), a)).collect();
                let Some(base) = negative::convert::shared_base(&infos) else {
                    return Err(bad(c, "no frame has a film base (no rebate found): sample one with develop.negative.sampleBase"));
                };
                let spread = frames
                    .iter()
                    .filter_map(|(_, a)| a.film_base)
                    .map(|b| (0..3).map(|k| ((b[k] - base[k]) / base[k].max(1e-6)).abs()).fold(0.0, f64::max))
                    .fold(0.0, f64::max);
                let per_frame: Vec<Value> = frames
                    .iter()
                    .map(|(id, a)| json!({"id": id.0, "film_base": a.film_base, "base_source": a.base_source, "bounds": a.bounds}))
                    .collect();
                let name = roll_name(s, &ids);
                if bool_or(p, "apply", true) {
                    let n_frames = frames.len() as u32;
                    let mut ops = Vec::new();
                    for (id, a) in &frames {
                        let Some(d) = s.develop_of(*id) else { continue };
                        let mut d = (*d).clone();
                        let mut n = d.negative.clone().unwrap_or_default();
                        let mut a = a.clone();
                        a.film_base = Some(base);
                        a.base_source = "roll".into();
                        n.analysis = Some(a);
                        n.roll = Some(NegRoll { name: name.clone(), frames: n_frames, film_base: base });
                        d.negative = Some(n);
                        ops.extend(s.develop_op(*id, d, "Roll Analysis"));
                    }
                    s.commit("Roll Analysis", Op::Batch { ops })?;
                }
                Ok(json!({"roll": name, "film_base": base, "max_base_deviation": spread, "frames": per_frame, "errors": errors}))
            }
        ),
        cmd!(
            query "develop.negative.choices",
            "Negative Option Names",
            [],
            None,
            "{} — the names the engine accepts for wb, tone_profile, color_model, mode, type, source",
            super::always,
            |_s, _p| Ok(negmode::choices())
        ),
        cmd!(
            query "develop.negative.region",
            "Analysed Region",
            [],
            None,
            "{} — the active photo's analysed region (frame bounds inset by the border buffer) as a quad in normalized image coords",
            has_active,
            |s, _p| {
                let id = active(s, "develop.negative.region")?;
                let d = s.develop_of(id).unwrap_or_default();
                let q = d.negative.as_ref().and_then(|n| negmode::analysed_quad(n, d.orientation));
                Ok(json!({"quad": q.map(|q| q.map(|p| [p.x, p.y]))}))
            }
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convert_params_parse_and_validate() {
        let mut n = NegativeSettings::default();
        let c = "t";
        convert_params(&mut n, &json!({"type": "positive", "mode": "bw", "wb": "kodak", "preSaturation": 19, "borderBuffer": 12, "options": {"tone_profile": "lab-hard"}}), c).unwrap();
        assert_eq!((n.kind, n.tone.mode, n.tone.wb.as_str()), (NegType::Positive, NegMode::Bw, "kodak"));
        assert_eq!(n.tone.extra.get("tone_profile"), Some(&json!("lab-hard")));
        assert!(convert_params(&mut n, &json!({"options": {"tone_profile": "glossy"}}), c).is_err(), "the engine validates names");
        assert_eq!((n.tone.pre_saturation, n.border_buffer), (10.0, 12.0), "clamped to the control ranges");
        assert!(convert_params(&mut n, &json!({"type": "slide"}), c).is_err(), "unknown names are errors");
        assert!(convert_params(&mut n, &json!({"borderBuffer": "wide"}), c).is_err());
    }

    #[test]
    fn user_crop_maps_back_to_source_coordinates() {
        let mut d = DevelopSettings::default();
        assert_eq!(user_crop_bounds(&d), None);
        d.crop.geometry.rect = Rect { x0: 0.1, y0: 0.2, x1: 0.7, y1: 0.9 };
        assert_eq!(user_crop_bounds(&d), Some([0.1, 0.2, 0.7, 0.9]));
        d.orientation = lightcraft_geom::Orientation::Rotate90;
        let b = user_crop_bounds(&d).unwrap();
        let back = d.orientation.map_norm_rect(bounds_rect(b));
        assert!((back.x0 - 0.1).abs() < 1e-9 && (back.y1 - 0.9).abs() < 1e-9, "{back:?}");
    }
}
