//! NegCraft fork: the Edit panel's Negative section. Before conversion it is the Convert form (type,
//! source, colour model, WB, pre-saturation, border buffer, crop, roll); after, the engine's tone and
//! colour controls (built from the `negative.*` control specs), the film-base eyedropper and the
//! analysed-region overlay toggle. Everything goes through `develop.negative.*` commands.

use egui::{RichText, vec2};
use lightcraft_catalog::PhotoId;
use lightcraft_develop::{ControlSpec, DevelopSettings, NegMode, NegSource, NegType, Section, controls};
use serde_json::{Value, json};

use super::edit::{control, sub_title};
use crate::LightcraftApp;
use crate::icons::Icon;
use crate::theme::Tokens;
use crate::widgets::{divider, section_header, slider, text_button};

/// The tool name of the film-base eyedropper (loupe clicks → `develop.negative.sampleBase`).
pub const BASE_PICKER: &str = "negBasePicker";
/// The tool name of the neutral picker (loupe clicks → `develop.negative.neutral`).
pub const NEUTRAL_PICKER: &str = "negNeutralPicker";

/// Engine options with a menu under Advanced: (engine name, label).
const ADVANCED: &[(&str, &str)] = &[
    ("look", "Look"),
    ("color_process", "Color Process"),
    ("curve_fidelity", "Curve Points"),
    ("process_order", "Order"),
    ("wb_density", "WB Density"),
    ("wb_type", "WB Type"),
    ("toning", "Toning"),
    ("clip_method", "Clip Method"),
    ("input_gamma", "Input Gamma"),
];

const TONE: &[&str] = &[
    "negative.exposure",
    "negative.brightness",
    "negative.contrast",
    "negative.lights",
    "negative.darks",
    "negative.whites",
    "negative.blacks",
    "negative.whiteClip",
    "negative.blackClip",
    "negative.softHighs",
    "negative.softLows",
    "negative.glow",
    "negative.fade",
];
const COLOR: &[&str] = &["negative.temp", "negative.tint", "negative.saturation", "negative.lookAmount"];
const BALANCE: &[&str] = &[
    "negative.shadowsCyanRed",
    "negative.shadowsMagentaGreen",
    "negative.shadowsBlueYellow",
    "negative.shadowsRange",
    "negative.midsCyanRed",
    "negative.midsMagentaGreen",
    "negative.midsBlueYellow",
    "negative.highsCyanRed",
    "negative.highsMagentaGreen",
    "negative.highsBlueYellow",
    "negative.highsRange",
];

fn row(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE.inner_margin(egui::Margin { left: 24, right: 22, top: 2, bottom: 4 }).show(ui, |ui| {
        ui.horizontal(body);
    });
}

/// A labelled dropdown of `items` (value, label) with a button that steps to the next item (NLP's
/// cycle button); returns the chosen value.
fn choose(ui: &mut egui::Ui, id: &str, label: &str, current: &str, items: &[(String, String)]) -> Option<String> {
    let t = Tokens::get(ui.ctx());
    let mut out = None;
    row(ui, |ui| {
        ui.label(RichText::new(crate::i18n::tr(label)).font(t.font(13.0)).color(t.text_dim));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if items.len() > 1
                && crate::widgets::icon_button(ui, &format!("{id}Next"), Icon::Rotate, vec2(22.0, 22.0), false, true, "Next option").clicked()
            {
                let at = items.iter().position(|(v, _)| v == current);
                out = items.get(at.map_or(0, |i| (i + 1) % items.len())).map(|(v, _)| v.clone());
            }
            let shown = items.iter().find(|(v, _)| v == current).map_or(current, |(_, l)| l.as_str());
            let r = crate::widgets::dropdown(ui, id, shown, t.font(13.0), t.text_label);
            egui::Popup::menu(&r).show(|ui| {
                for (v, l) in items {
                    if ui.selectable_label(v == current, l).clicked() {
                        out = Some(v.clone());
                    }
                }
            });
        });
    });
    out
}

/// [`choose`], greyed out with `hint` on a line of its own under it when `enabled` is false (F73:
/// colour-only rows on B&W film; F75: B&W-only rows on colour film). The hint is not put after the
/// label: a long label and value (White Balance, Sprocket light) would run into each other. An
/// empty `hint`: the section title already says it.
fn choose_if(ui: &mut egui::Ui, enabled: bool, hint: &str, id: &str, label: &str, current: &str, items: &[(String, String)]) -> Option<String> {
    if enabled {
        return choose(ui, id, label, current, items);
    }
    ui.add_enabled_ui(false, |ui| choose(ui, id, label, current, items));
    if !hint.is_empty() {
        let t = Tokens::get(ui.ctx());
        egui::Frame::NONE.inner_margin(egui::Margin { left: 24, right: 22, top: 0, bottom: 2 }).show(ui, |ui| {
            ui.label(RichText::new(crate::i18n::tr(hint)).font(t.font(11.0)).color(t.text_dim));
        });
    }
    None
}

/// The engine's WB modes as dropdown items, with the sprocket light named as NLP-style users know it.
fn wb_items(ch: &Value) -> Vec<(String, String)> {
    names(&ch["wb"]).into_iter().map(|(v, l)| if v == "sprocket" { (v, "Sprocket light".to_string()) } else { (v, l) }).collect()
}

/// Crop targets (F57): the photo, or the film's full width with the sprockets.
fn crop_items() -> Vec<(String, String)> {
    vec![("photo".into(), "Photo".into()), ("sprockets".into(), "Sprockets".into())]
}

/// The conversion warnings a result carries that the user should see now (the sprocket light was
/// not usable, the sprockets were not visible): one status line.
fn status_warnings(r: &Value) -> Option<String> {
    let mut seen = Vec::new();
    // Auto Orient (F59): how many frames it was unsure of, by name
    let (mut uncertain, mut unknown) = (Vec::new(), 0usize);
    for entry in r["converted"].as_array().into_iter().chain(r["done"].as_array()).flatten() {
        for w in entry["warnings"].as_array().into_iter().flatten() {
            match w["code"].as_str() {
                Some("sprocket_wb_unavailable" | "sprockets_not_visible") => {
                    if let Some(m) = w["message"].as_str()
                        && !seen.iter().any(|s: &String| s == m)
                    {
                        seen.push(m.to_string());
                    }
                }
                Some("orientation_uncertain") => uncertain.push(entry["id"].as_u64().unwrap_or(0)),
                Some("flip_unknown") => unknown += 1,
                _ => {}
            }
        }
    }
    if !uncertain.is_empty() {
        seen.push(format!(
            "orientation uncertain on {} frame(s) (left as they were, or turned like most of the selection): check them",
            uncertain.len()
        ));
    }
    if unknown > 0 {
        seen.push(format!("no readable edge print on {unknown} frame(s): not flipped"));
    }
    (!seen.is_empty()).then(|| seen.join("; "))
}

/// The Batch Crop + WB row and popover (⌘⇧B runs it with these choices too): crop on or off,
/// choke, straighten, and the WB (a mode, or the active photo's).
fn batch_rows(app: &mut LightcraftApp, ui: &mut egui::Ui) {
    let t = Tokens::get(ui.ctx());
    let open = app.ui.flyout_open("negBatch");
    let r = crate::widgets::flyout_row(ui, "negBatch", "Batch Crop + WB", Icon::Crop, open).on_hover_text(format!(
        "Crop the selected scans to their frames and set one white balance ({})",
        crate::menubar::shortcut_text("Cmd+Shift+B", cfg!(target_os = "macos"))
    ));
    if r.clicked() {
        app.ui.toggle_flyout("negBatch");
    }
    if !open {
        return;
    }
    if !app.ui.neg_batch.is_object() {
        app.ui.neg_batch =
            json!({"crop": true, "choke": 0.0, "straighten": false, "autoOrient": true, "wb": lightcraft_engine::cmd::negbatch::DEFAULT_WB});
    }
    let b = app.ui.neg_batch.clone();
    row(ui, |ui| {
        let mut crop = b["crop"].as_bool().unwrap_or(true);
        let r = ui.checkbox(&mut crop, RichText::new(crate::i18n::tr("Crop to the frame")).color(t.text_dim));
        crate::widgets::register(ui.ctx(), "check:negBatchCrop", r.rect);
        if r.changed() {
            app.ui.neg_batch["crop"] = json!(crop);
        }
        let mut level = b["straighten"].as_bool().unwrap_or(false);
        let r = ui.checkbox(&mut level, RichText::new(crate::i18n::tr("Straighten")).color(t.text_dim));
        crate::widgets::register(ui.ctx(), "check:negBatchLevel", r.rect);
        if r.changed() {
            app.ui.neg_batch["straighten"] = json!(level);
        }
        let mut orient = b["autoOrient"].as_bool().unwrap_or(true);
        let r = ui
            .checkbox(&mut orient, RichText::new(crate::i18n::tr("Auto Orient")).color(t.text_dim))
            .on_hover_text("Turn each frame upright by its faces and mirror a frame whose edge print reads backwards");
        crate::widgets::register(ui.ctx(), "check:negBatchOrient", r.rect);
        if r.changed() {
            app.ui.neg_batch["autoOrient"] = json!(orient);
        }
    });
    row(ui, |ui| {
        ui.label(RichText::new(crate::i18n::tr("Choke")).font(t.font(13.0)).color(t.text_dim))
            .on_hover_text("Grow (+) or shrink (−) the detected frame, % of its short side");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut c = b["choke"].as_f64().unwrap_or(0.0);
            let r = ui.add(egui::DragValue::new(&mut c).range(-25.0..=25.0).speed(0.1).suffix(" %"));
            crate::widgets::register(ui.ctx(), "field:negBatchChoke", r.rect);
            if r.changed() {
                app.ui.neg_batch["choke"] = json!(c);
            }
        });
    });
    if let Some(v) = choose(ui, "negBatchCropTo", "Crop to", b["cropTo"].as_str().unwrap_or("photo"), &crop_items()) {
        app.ui.neg_batch["cropTo"] = json!(v);
    }
    let mut items = wb_items(&lightcraft_engine::negmode::choices());
    items.push(("match".into(), "Match active photo".into()));
    if let Some(v) = choose(ui, "negBatchWb", "White Balance", b["wb"].as_str().unwrap_or(lightcraft_engine::cmd::negbatch::DEFAULT_WB), &items) {
        app.ui.neg_batch["wb"] = json!(v);
    }
    row(ui, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if text_button(ui, "negBatchRun", "Batch Crop + WB", false).clicked() {
                run_batch(app, ui.ctx());
            }
        });
    });
}

/// Run Batch Crop + WB on the selection with the popover's choices (the button and ⌘⇧B).
pub fn batch_params(app: &LightcraftApp) -> Value {
    let b = &app.ui.neg_batch;
    let mut p = json!({"convert": form(app), "autoOrient": true});
    if b.is_object() {
        p["autoOrient"] = json!(b["autoOrient"].as_bool().unwrap_or(true));
        p["crop"] = json!(if b["crop"].as_bool().unwrap_or(true) { "auto" } else { "keep" });
        p["straighten"] = b["straighten"].clone();
        if b["choke"].as_f64().is_some_and(|c| c != 0.0) {
            p["choke"] = b["choke"].clone();
        }
        if let Some(w) = b["wb"].as_str() {
            p["wb"] = json!(w);
        }
        if let Some(t) = b["cropTo"].as_str() {
            p["cropTo"] = json!(t);
        }
    }
    p
}

/// ⌘⇧B, the menu and the panel's button: Batch Crop + WB with the panel's choices, in the
/// background (NC48: [`crate::neg_task`]); its report is shown when it finishes.
pub fn run_batch(app: &mut LightcraftApp, ctx: &egui::Context) {
    let params = batch_params(app);
    match crate::neg_task::start(app, params) {
        Ok(Some(r)) => batch_done(app, ctx, &r),
        Ok(None) => {}
        Err(e) => app.toast_error(ctx, e),
    }
}

/// The panel's Auto Orient button and the menu's item: in the background.
pub fn run_orient(app: &mut LightcraftApp, ctx: &egui::Context) {
    match crate::neg_task::start_command(app, lightcraft_engine::negtask::ORIENT, json!({})) {
        Ok(Some(r)) => orient_done(app, ctx, &r),
        Ok(None) => {}
        Err(e) => app.toast_error(ctx, e),
    }
}

/// The status line of a finished Auto Orient.
pub fn orient_done(app: &mut LightcraftApp, ctx: &egui::Context, r: &Value) {
    let turned = r["done"].as_array().map_or(0, |a| a.iter().filter(|d| d["rotated"] != 0 || d["flipped"] == true).count());
    let mut msg = format!("Auto Orient: {turned} frame(s) changed");
    let skipped = r["skipped"].as_array().map_or(0, Vec::len);
    if skipped > 0 {
        msg.push_str(&format!(", {skipped} edited meanwhile and left as they are"));
    }
    if let Some(w) = status_warnings(r) {
        msg.push_str(&format!(" · {w}"));
    }
    app.toast_for(ctx, msg, 6.0);
}

/// The status line of a finished Batch Crop + WB.
pub fn batch_done(app: &mut LightcraftApp, ctx: &egui::Context, r: &Value) {
    let n = r["done"].as_array().map_or(0, Vec::len);
    let errs = r["errors"].as_array().map_or(0, Vec::len);
    let skipped = r["skipped"].as_array().map_or(0, Vec::len);
    let mut msg = format!("Batch Crop + WB: {n} photo(s)");
    if errs > 0 {
        msg.push_str(&format!(", {errs} failed"));
    }
    if skipped > 0 {
        msg.push_str(&format!(", {skipped} edited meanwhile and left as they are"));
    }
    match status_warnings(r) {
        // a fallback the user can fix (e.g. lower the scan exposure): long enough to read
        Some(w) => app.toast_for(ctx, format!("{msg} · {w}"), 6.0),
        None => app.toast(ctx, msg),
    }
}

fn names(v: &Value) -> Vec<(String, String)> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(|s| (s.to_string(), s.replace('-', " "))).collect()).unwrap_or_default()
}

fn enum_items<T: serde::Serialize + Copy>(all: &[T], label: impl Fn(T) -> &'static str) -> Vec<(String, String)> {
    all.iter().filter_map(|v| Some((serde_json::to_value(v).ok()?.as_str()?.to_string(), label(*v).to_string()))).collect()
}

/// The conversion presets (the `develop.negative.presets` report): re-read when `key` changes (the
/// active photo's settings) and at most every two seconds otherwise; the panel redraws far more
/// often than the files change.
fn presets(app: &mut LightcraftApp, key: u64) -> Value {
    let mut c = PRESETS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, k, v)) = c.as_ref()
        && *k == key
        && at.elapsed().as_secs_f64() < 2.0
    {
        return v.clone();
    }
    let v = app.session.execute("develop.negative.presets", &json!({})).unwrap_or(Value::Null);
    *c = Some((web_time::Instant::now(), key, v.clone()));
    v
}
static PRESETS: std::sync::Mutex<Option<(web_time::Instant, u64, Value)>> = std::sync::Mutex::new(None);

/// A preset was saved or a default changed: read the list again.
fn forget_presets() {
    *PRESETS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// The presets as dropdown items (`group/name`, label).
fn preset_items(report: &Value) -> Vec<(String, String)> {
    let item = |p: &Value| {
        let mut label = p["name"].as_str()?.to_string();
        if p["bw"] == true {
            label.push_str(" (B&W)");
        }
        if p["default"] == true {
            label.push_str(" · default");
        }
        Some((p["preset"].as_str()?.to_string(), label))
    };
    report["presets"].as_array().map(|a| a.iter().filter_map(item).collect()).unwrap_or_default()
}

/// What Convert is sent: the preset (the default one unless another is chosen) and only the choices
/// made in the form, so an untouched row leaves the preset's value alone.
fn form(app: &LightcraftApp) -> Value {
    let mut f = if app.ui.neg_convert.is_object() { app.ui.neg_convert.clone() } else { json!({}) };
    if f.get("preset").is_none() {
        f["preset"] = json!("default");
    }
    f
}

/// What the Convert form shows: the engine's defaults, then the chosen preset's values, then the
/// choices made in the form.
fn shown(app: &LightcraftApp, report: &Value) -> Value {
    let f = form(app);
    let mut out = json!({
        "type": "negative", "source": "auto", "mode": "auto", "colorModel": "basic", "wb": "neutral",
        "preSaturation": 3.0, "borderBuffer": 5.0, "crop": true, "roll": false,
    });
    let chosen = match f["preset"].as_str() {
        Some("default") | None => report["defaults"][if f["mode"] == "bw" { "bw" } else { "color" }].as_str(),
        Some(name) => Some(name),
    };
    let preset = report["presets"].as_array().and_then(|a| a.iter().rev().find(|p| p["preset"].as_str() == chosen || p["name"].as_str() == chosen));
    if let Some(set) = preset.and_then(|p| p["settings"].as_object()) {
        for (engine, key) in [
            ("film_type", "type"),
            ("source", "source"),
            ("mode", "mode"),
            ("color_model", "colorModel"),
            ("wb", "wb"),
            ("pre_saturation", "preSaturation"),
            ("border_buffer", "borderBuffer"),
        ] {
            if let Some(v) = set.get(engine) {
                out[key] = v.clone();
            }
        }
    }
    if let (Some(o), Some(f)) = (out.as_object_mut(), f.as_object()) {
        for (k, v) in f {
            o.insert(k.clone(), v.clone());
        }
    }
    out
}

fn set_form(app: &mut LightcraftApp, k: &str, v: Value) {
    if !app.ui.neg_convert.is_object() {
        app.ui.neg_convert = json!({});
    }
    app.ui.neg_convert[k] = v;
}

fn form_slider(app: &mut LightcraftApp, ui: &mut egui::Ui, f: &Value, key: &str, control_id: &str) {
    let Some(spec) = controls::find(control_id) else { return };
    let v = f[key].as_f64().unwrap_or(spec.default);
    let spec: &ControlSpec = spec;
    if let Some(v) = slider(ui, spec, v, true, None).value {
        set_form(app, key, json!(spec.clamp(v)));
    }
}

/// The Convert form (unconverted photo).
fn convert_form(app: &mut LightcraftApp, ui: &mut egui::Ui) {
    let t = Tokens::get(ui.ctx());
    let ch = lightcraft_engine::negmode::choices();
    let report = presets(app, 0);
    let f = shown(app, &report);
    let s = |k: &str| f[k].as_str().unwrap_or("").to_string();
    sub_title(ui, "Convert");
    let mut items = vec![("default".to_string(), "Default".to_string())];
    items.extend(preset_items(&report));
    if let Some(v) = choose(ui, "negConvertPreset", "Preset", &s("preset"), &items) {
        // a new preset starts from its own values: only the choices about this file stay
        let keep = ["type", "source", "crop", "roll"];
        let mut next = json!({"preset": v});
        if let Some(old) = app.ui.neg_convert.as_object() {
            for k in keep {
                if let Some(val) = old.get(k) {
                    next[k] = val.clone();
                }
            }
        }
        app.ui.neg_convert = next;
    }
    if let Some(v) = choose(ui, "negType", "Type", &s("type"), &enum_items(&NegType::ALL, NegType::label)) {
        set_form(app, "type", json!(v));
    }
    if let Some(v) = choose(ui, "negSource", "Source", &s("source"), &enum_items(&NegSource::ALL, NegSource::label)) {
        set_form(app, "source", json!(v));
    }
    if let Some(v) = choose(ui, "negMode", "Film", &s("mode"), &enum_items(&NegMode::ALL, NegMode::label)) {
        set_form(app, "mode", json!(v));
    }
    if let Some(v) = choose(ui, "negColorModel", "Color Model", &s("colorModel"), &names(&ch["color_model"])) {
        set_form(app, "colorModel", json!(v));
    }
    if let Some(v) = choose(ui, "negWb", "White Balance", &s("wb"), &wb_items(&ch)) {
        set_form(app, "wb", json!(v));
    }
    form_slider(app, ui, &f, "preSaturation", "negative.preSaturation");
    form_slider(app, ui, &f, "borderBuffer", "negative.borderBuffer");
    if let Some(v) = choose(ui, "negCropTo", "Crop to", f["cropTo"].as_str().unwrap_or("photo"), &crop_items()) {
        set_form(app, "cropTo", json!(v));
    }
    let many = app.session.selection.ids.len() > 1;
    row(ui, |ui| {
        let mut crop = f["crop"].as_bool().unwrap_or(true);
        if ui.checkbox(&mut crop, RichText::new(crate::i18n::tr("Crop to the frame")).color(t.text_dim)).changed() {
            set_form(app, "crop", json!(crop));
        }
        let mut copy = f["positiveCopy"].as_bool().unwrap_or(app.ui.neg_copy_default);
        let r = ui
            .checkbox(&mut copy, RichText::new(crate::i18n::tr("Positive copy")).color(t.text_dim))
            .on_hover_text("Also make a positive copy of each converted frame");
        crate::widgets::register(ui.ctx(), "check:negConvertCopy", r.rect);
        if r.changed() {
            set_form(app, "positiveCopy", json!(copy));
        }
    });
    row(ui, |ui| {
        // the engine's auto_level: straighten the crop by the frame's measured tilt
        let mut level = f["autoLevel"].as_bool().unwrap_or(false);
        let r = ui
            .checkbox(&mut level, RichText::new(crate::i18n::tr("Straighten")).color(t.text_dim))
            .on_hover_text("Level the crop by the frame's measured tilt");
        crate::widgets::register(ui.ctx(), "check:negConvertLevel", r.rect);
        if r.changed() {
            set_form(app, "autoLevel", json!(level));
        }
        // Auto Orient: on for a roll (several frames), off for one
        let mut orient = f["autoOrient"].as_bool().unwrap_or(many);
        let r = ui
            .checkbox(&mut orient, RichText::new(crate::i18n::tr("Auto Orient")).color(t.text_dim))
            .on_hover_text("Turn each frame upright by its faces and mirror a frame whose edge print reads backwards");
        crate::widgets::register(ui.ctx(), "check:negConvertOrient", r.rect);
        if r.changed() {
            set_form(app, "autoOrient", json!(orient));
        }
        if many {
            let mut roll = f["roll"].as_bool().unwrap_or(false);
            if ui.checkbox(&mut roll, RichText::new(crate::i18n::tr("Roll analysis")).color(t.text_dim)).changed() {
                set_form(app, "roll", json!(roll));
            }
        }
    });
    row(ui, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if many { "Convert Selected" } else { "Convert" };
            if text_button(ui, "negConvert", label, false).clicked() {
                let mut params = form(app);
                // the roll box is only shown (and only meant) for several frames
                if !many && let Some(o) = params.as_object_mut() {
                    o.remove("roll");
                }
                if params.get("autoOrient").is_none() {
                    params["autoOrient"] = json!(many);
                }
                // Make Copy: this form's choice, else the sticky default, with the sticky options
                let copy = params.get("positiveCopy").and_then(Value::as_bool).unwrap_or(app.ui.neg_copy_default);
                params["positiveCopy"] = if copy { json!({"overwrite": app.ui.neg_copy_overwrite}) } else { json!(false) };
                match app.run("develop.negative.convert", params) {
                    Ok(r) => {
                        let errs = r["errors"].as_array().map_or(0, Vec::len);
                        let warn = status_warnings(&r);
                        if errs > 0 || warn.is_some() {
                            let mut msg = if errs > 0 { format!("Converted; {errs} frame(s) failed") } else { "Converted".to_string() };
                            let secs = if warn.is_some() { 6.0 } else { 1.4 };
                            if let Some(w) = warn {
                                msg.push_str(&format!(" · {w}"));
                            }
                            app.toast_for(ui.ctx(), msg, secs);
                        }
                    }
                    Err(e) => app.toast_error(ui.ctx(), e),
                }
            }
        });
    });
    ui.add_space(6.0);
}

/// The roll library's rolls as dropdown items (`group/name`), hidden groups left out. Read through
/// the query command at most every two seconds: the panel redraws far more often than the file changes.
fn roll_items(app: &mut LightcraftApp) -> Vec<(String, String)> {
    use std::sync::{Mutex, PoisonError};
    static CACHE: Mutex<Option<(web_time::Instant, Vec<(String, String)>)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, items)) = c.as_ref()
        && at.elapsed().as_secs_f64() < 2.0
    {
        return items.clone();
    }
    let items: Vec<(String, String)> = app
        .session
        .execute("develop.negative.rolls", &json!({}))
        .ok()
        .and_then(|r| r["rolls"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|r| r["hidden"].as_bool() != Some(true))
        .filter_map(|r| r["roll"].as_str().map(|k| (format!("roll:{k}"), k.to_string())))
        .collect();
    *c = Some((web_time::Instant::now(), items.clone()));
    items
}

/// Which analysis the frame renders with: This Image Only, a roll (with its process mode), or the
/// frame it was matched to; Match and New Roll act on the selection.
fn analysis_rows(app: &mut LightcraftApp, ui: &mut egui::Ui, n: &lightcraft_develop::NegativeSettings, ch: &Value) {
    let shared = n.shared.as_ref();
    let current = match shared {
        Some(sh) if sh.kind == "roll" => format!("roll:{}", sh.name),
        Some(sh) => format!("match:{}", sh.name),
        None => "this".to_string(),
    };
    let mut items = vec![("this".to_string(), "This Image Only".to_string())];
    items.extend(roll_items(app));
    // the photo's own choice is always listed, even when the library no longer has that roll
    if !items.iter().any(|(v, _)| *v == current) {
        let label = match shared {
            Some(sh) if sh.kind == "roll" => sh.name.clone(),
            Some(sh) => format!("Matched to {}", sh.name),
            None => String::new(),
        };
        items.push((current.clone(), label));
    }
    if let Some(v) = choose(ui, "negAnalysis", "Analysis", &current, &items) {
        let r = match v.strip_prefix("roll:") {
            Some(key) => app.run("develop.negative.analysis", json!({"use": "roll", "roll": key})),
            None if v == "this" => app.run("develop.negative.analysis", json!({"use": "this"})),
            None => Ok(Value::Null),
        };
        if let Err(e) = r {
            app.toast_error(ui.ctx(), e);
        }
    }
    if let Some(sh) = shared.filter(|sh| sh.kind == "roll")
        && let Some(v) = choose(ui, "negRollMode", "Roll Process", if sh.mode.is_empty() { "pro" } else { &sh.mode }, &names(&ch["roll_mode"]))
        && let Err(e) = app.run("develop.negative.analysis", json!({"use": "roll", "mode": v}))
    {
        app.toast_error(ui.ctx(), e);
    }
    let many = app.session.selection.ids.len() > 1;
    row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if many
            && text_button(ui, "negMatch", "Match Selected", false)
                .on_hover_text("Give the other selected frames this frame's analysis and settings")
                .clicked()
        {
            match app.run("develop.negative.match", json!({})) {
                Ok(r) => app.toast(ui.ctx(), format!("Matched {} frame(s)", r["matched"].as_array().map_or(0, Vec::len))),
                Err(e) => app.toast_error(ui.ctx(), e),
            }
        }
        let label = if many { "New Roll" } else { "New Calibration" };
        let tip = if many {
            "Build a roll analysis from the selected frames and apply it"
        } else {
            "Save this frame's analysis as a single-frame calibration"
        };
        if text_button(ui, "negRollCreate", label, false).on_hover_text(tip).clicked() {
            match app.run("develop.negative.rollCreate", json!({})) {
                Ok(r) => app.toast(ui.ctx(), format!("Roll {} saved", r["roll"].as_str().unwrap_or(""))),
                Err(e) => app.toast_error(ui.ctx(), e),
            }
        }
    });
}

/// The setting groups a new preset includes unless the user chooses (the engine's list).
fn save_default(report: &Value) -> Vec<String> {
    report["saveDefault"].as_array().map(|a| a.iter().filter_map(|g| g.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// A setting group's name as shown.
fn group_label(g: &str) -> String {
    match g {
        "wb" => "White Balance".into(),
        "color_model" => "Color Model".into(),
        "pre_saturation" => "Pre-Saturation".into(),
        other => {
            let mut c = other.replace('_', " ").chars().collect::<Vec<_>>();
            if let Some(f) = c.first_mut() {
                *f = f.to_ascii_uppercase();
            }
            c.into_iter().collect()
        }
    }
}

/// NLP's Settings box: the photo's preset (an asterisk when it was changed since), every preset to
/// apply, a name to save the current look under, and the default for new conversions.
fn preset_rows(app: &mut LightcraftApp, ui: &mut egui::Ui, d: &DevelopSettings, n: &lightcraft_develop::NegativeSettings, bw: bool) {
    let report = presets(app, d.hash64());
    let mut items = preset_items(&report);
    // B&W film: the B&W presets (paper, toned) first
    if bw {
        items.sort_by_key(|(_, l)| !l.contains("(B&W)"));
    }
    let current = n.preset.clone().unwrap_or_default();
    match items.iter_mut().find(|(v, _)| *v == current) {
        Some(it) if report["current"]["modified"] == true => it.1.push_str(" *"),
        Some(_) => {}
        None if current.is_empty() => items.insert(0, (String::new(), "Custom".to_string())),
        None => items.push((current.clone(), format!("{current} (not in the presets folder)"))),
    }
    if let Some(v) = choose(ui, "negPreset", "Preset", &current, &items)
        && !v.is_empty()
        && let Err(e) = app.run("develop.negative.presetApply", json!({"preset": v}))
    {
        app.toast_error(ui.ctx(), e);
    }
    let is_default =
        report["presets"].as_array().is_some_and(|a| a.iter().any(|p| p["preset"].as_str() == Some(current.as_str()) && p["default"] == true));
    let mut forget = false;
    row(ui, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let id = egui::Id::new("negPresetName");
            let mut name: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            let save = text_button(ui, "negPresetSave", "Save", false).on_hover_text("Save this look as a preset");
            let w = ui.available_width();
            let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text(crate::i18n::tr("New preset name")).desired_width(w));
            crate::widgets::register(ui.ctx(), "field:negPresetName".to_string(), r.rect);
            ui.data_mut(|d| d.insert_temp(id, name.clone()));
            if save.clicked() {
                let include: Vec<String> = ui.data(|d| d.get_temp(egui::Id::new("negPresetInclude"))).unwrap_or_else(|| save_default(&report));
                match app.run("develop.negative.presetSave", json!({"name": name.trim(), "settings": include})) {
                    Ok(r) => {
                        ui.data_mut(|d| d.remove::<String>(id));
                        forget = true;
                        app.toast(ui.ctx(), format!("Preset {} saved", r["preset"].as_str().unwrap_or("")));
                    }
                    Err(e) => app.toast_error(ui.ctx(), e),
                }
            }
        });
    });
    // NLP's new-preset dialog: which settings the preset includes
    let open = app.ui.flyout_open("negPresetInclude");
    if crate::widgets::flyout_row(ui, "negPresetInclude", "Settings to Include", Icon::Radial, open).clicked() {
        app.ui.toggle_flyout("negPresetInclude");
    }
    if open {
        let iid = egui::Id::new("negPresetInclude");
        let mut include: Vec<String> = ui.data(|d| d.get_temp(iid)).unwrap_or_else(|| save_default(&report));
        // single options the default includes (colour model, pre-saturation), then the groups
        let mut groups: Vec<String> = save_default(&report);
        for g in report["groups"]
            .as_array()
            .map(|a| a.iter().filter_map(|g| g["group"].as_str().map(str::to_string)).collect::<Vec<_>>())
            .unwrap_or_default()
        {
            if !groups.contains(&g) {
                groups.push(g);
            }
        }
        egui::Frame::NONE.inner_margin(egui::Margin { left: 24, right: 22, top: 0, bottom: 4 }).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for g in &groups {
                    let mut on = include.contains(g);
                    let r = ui.checkbox(&mut on, RichText::new(crate::i18n::tr(&group_label(g))).size(12.0));
                    crate::widgets::register(ui.ctx(), format!("check:negInclude-{g}"), r.rect);
                    if r.changed() {
                        include.retain(|x| x != g);
                        if on {
                            include.push(g.clone());
                        }
                    }
                }
            });
        });
        ui.data_mut(|d| d.insert_temp(iid, include));
    }
    if !current.is_empty() {
        // NLP's preset menu: Update the preset with the photo's values, Reload the preset's values
        row(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let builtin = current.starts_with("negcraft/");
            let modified = report["current"]["modified"] == true;
            if text_button(ui, "negPresetUpdate", "Update", false)
                .on_hover_text(if builtin {
                    "A built-in preset can't be changed: save a new one"
                } else {
                    "Save this photo's values into its preset"
                })
                .clicked()
            {
                // the file as the panel listed it: a preset another program changed since is not
                // written over (F51)
                let rev = report["presets"]
                    .as_array()
                    .and_then(|a| a.iter().find(|p| p["preset"].as_str() == Some(current.as_str())))
                    .map(|p| p["revision"].clone())
                    .unwrap_or(Value::Null);
                match app.run("develop.negative.presetUpdate", json!({"revision": rev})) {
                    Ok(_) => forget = true,
                    Err(e) => {
                        forget = true;
                        app.toast_error(ui.ctx(), e);
                    }
                }
            }
            if text_button(ui, "negPresetReload", "Reload", modified).on_hover_text("Put the preset's values back").clicked()
                && let Err(e) = app.run("develop.negative.presetReload", json!({}))
            {
                app.toast_error(ui.ctx(), e);
            }
        });
        row(ui, |ui| {
            let (label, tip) = match is_default {
                true => ("Clear Default", "New conversions start from the built-in settings again"),
                false => ("Make Default", "New conversions of this kind of film start from this preset"),
            };
            if text_button(ui, "negPresetDefault", label, is_default).on_hover_text(tip).clicked() {
                let bw = report["presets"]
                    .as_array()
                    .and_then(|a| a.iter().find(|p| p["preset"].as_str() == Some(current.as_str())))
                    .is_some_and(|p| p["bw"] == true);
                let p = if is_default { json!({"bw": bw}) } else { json!({"preset": current}) };
                match app.run("develop.negative.presetDefault", p) {
                    Ok(_) => forget = true,
                    Err(e) => app.toast_error(ui.ctx(), e),
                }
            }
        });
    }
    if forget {
        forget_presets();
    }
}

/// The converted photo's controls.
fn converted(app: &mut LightcraftApp, ui: &mut egui::Ui, id: PhotoId, d: &DevelopSettings) {
    let Some(n) = d.negative.as_ref() else { return };
    // F73: on B&W film the engine never uses its colour-only settings; they are greyed out and
    // say so (known from the settings, or from the photo's last render)
    let bw = n.changes_source() && lightcraft_engine::cmd::negative::renders_bw_seen(&app.session, id, n).unwrap_or(false);
    let colour = !bw;
    let hint = lightcraft_engine::negmode::COLOUR_ONLY_HINT;
    let t = Tokens::get(ui.ctx());
    let ch = lightcraft_engine::negmode::choices();
    let extra = |k: &str| n.tone.extra.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let base = n.analysis.as_ref().map_or("not analysed yet".to_string(), |a| format!("film base: {}", a.base_source));
    // what renders the photo (NLP shows it as the profile name): type, colour model, tone profile
    // (wrapped: a row wider than the panel pushes every row under it past the panel's edge)
    egui::Frame::NONE.inner_margin(egui::Margin { left: 24, right: 22, top: 2, bottom: 4 }).show(ui, |ui| {
        let profile = [extra("color_model"), extra("tone_profile")].into_iter().filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" · ");
        let line = [n.kind.label().to_string(), profile, base].into_iter().filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" · ");
        ui.add(egui::Label::new(RichText::new(line).font(t.font(12.0)).color(t.text_dim)).wrap());
    });
    preset_rows(app, ui, d, n, bw);
    if n.changes_source() {
        analysis_rows(app, ui, n, &ch);
    }
    row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (tool, tip, on) in [
            (BASE_PICKER, "Film base: click the clear film border", true),
            (NEUTRAL_PICKER, if bw { "Neutral: colour film only" } else { "Neutral: click something that should be grey" }, colour),
        ] {
            let picking = app.ui.tool == tool;
            if crate::widgets::icon_button(ui, tool, Icon::Picker, vec2(28.0, 28.0), picking, n.changes_source() && on, tip).clicked() {
                app.ui.tool = if picking { String::new() } else { tool.into() };
            }
        }
        if text_button(ui, "negOverlay", "Analysed Region", app.ui.neg_overlay).on_hover_text("Show the area the analysis uses").clicked() {
            app.ui.neg_overlay = !app.ui.neg_overlay;
        }
        let showing = app.ui.before_after == crate::state::BeforeAfter::Original;
        if crate::widgets::icon_button(
            ui,
            "negAB",
            Icon::BeforeAfter,
            vec2(28.0, 28.0),
            showing,
            true,
            "A/B: show the photo as it was before (set with Before/After)",
        )
        .clicked()
        {
            let _ = app.run("view.showOriginal", json!({}));
        }
    });
    row(ui, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if text_button(ui, "negUnconvert", "Unconvert", false).clicked()
                && let Err(e) = app.run("develop.negative.unconvert", json!({}))
            {
                app.toast_error(ui.ctx(), e);
            }
            if text_button(ui, "negReset", "Reset", false).clicked() {
                let _ = app.run("develop.negative.reset", json!({}));
            }
        });
    });
    if n.changes_source() {
        row(ui, |ui| {
            let overwrite = app.ui.neg_copy_overwrite;
            let copy = text_button(ui, "negCopy", "Positive Copy", false).on_hover_text("Render a 16-bit TIFF copy and stack it on this photo");
            let r = ui
                .checkbox(&mut app.ui.neg_copy_overwrite, RichText::new(crate::i18n::tr("Overwrite old copy")).size(12.0))
                .on_hover_text("Replace this photo's earlier positive copy instead of adding -2, -3");
            crate::widgets::register(ui.ctx(), "check:negCopyOverwrite".to_string(), r.rect);
            if copy.clicked() {
                match app.run("develop.negative.positiveCopy", json!({"overwrite": overwrite})) {
                    Ok(r) => app.toast(
                        ui.ctx(),
                        format!(
                            "{} positive cop{} made",
                            r["copies"].as_array().map_or(0, Vec::len),
                            if r["copies"].as_array().map_or(0, Vec::len) == 1 { "y" } else { "ies" }
                        ),
                    ),
                    Err(e) => app.toast_error(ui.ctx(), e),
                }
            }
        });
        row(ui, |ui| {
            let r = ui
                .checkbox(&mut app.ui.neg_copy_default, RichText::new(crate::i18n::tr("Make a copy on Convert by default")).size(12.0))
                .on_hover_text("Convert also makes a positive copy (NLP's Leave On 'Positive Copy' by default)");
            crate::widgets::register(ui.ctx(), "check:negCopyDefault".to_string(), r.rect);
        });
    }
    let set = |app: &mut LightcraftApp, ctx: &egui::Context, p: Value| {
        if let Err(e) = app.run("develop.negative.set", p) {
            app.toast_error(ctx, e);
        }
    };
    if let Some(v) = choose(
        ui,
        "negMode",
        "Film",
        serde_json::to_value(n.tone.mode).ok().and_then(|v| v.as_str().map(str::to_string)).as_deref().unwrap_or("auto"),
        &enum_items(&NegMode::ALL, NegMode::label),
    ) {
        set(app, ui.ctx(), json!({"mode": v}));
    }
    if let Some(v) = choose_if(ui, colour, hint, "negColorModel", "Color Model", &extra("color_model"), &names(&ch["color_model"])) {
        set(app, ui.ctx(), json!({"colorModel": v}));
    }
    if n.kind == NegType::Negative {
        let now = if n.crop_to.is_empty() { "photo" } else { n.crop_to.as_str() };
        if let Some(v) = choose(ui, "negCropTo", "Crop to", now, &crop_items()) {
            match app.run("develop.negative.cropTo", json!({"target": v})) {
                Ok(r) => {
                    if let Some(w) = status_warnings(&r) {
                        app.toast_for(ui.ctx(), w, 6.0);
                    }
                }
                Err(e) => app.toast_error(ui.ctx(), e),
            }
        }
    }
    if n.kind == NegType::Negative {
        row(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = text_button(ui, "negAutoOrient", "Auto Orient", false)
                    .on_hover_text("Turn the selected frames upright by their faces and mirror a frame whose edge print reads backwards");
                if r.clicked() {
                    run_orient(app, ui.ctx());
                }
            });
        });
    }
    if let Some(v) = choose_if(ui, colour, hint, "negWb", "White Balance", &n.tone.wb, &wb_items(&ch)) {
        set(app, ui.ctx(), json!({"wb": v}));
    }
    if let Some(v) = choose(ui, "negToneProfile", "Tone Profile", &extra("tone_profile"), &names(&ch["tone_profile"])) {
        set(app, ui.ctx(), json!({"options": {"tone_profile": v}}));
    }
    let sharpen = [("leave", "Leave as Set"), ("off", "Off"), ("lab", "Lab (soft)"), ("scanner", "Scanner (crisp)")]
        .map(|(v, l)| (v.to_string(), l.to_string()));
    if let Some(v) = choose(ui, "negSharpen", "Sharpening", lightcraft_engine::cmd::negative::sharpen_preset_of(d), &sharpen)
        && let Err(e) = app.run("develop.negative.sharpen", json!({"preset": v}))
    {
        app.toast_error(ui.ctx(), e);
    }
    sub_title(ui, "Tone");
    for c in TONE {
        control(app, ui, d, c, true);
    }
    // B&W film: its toning (the balance sliders tint the grey picture) comes first, open; the
    // colour sliders follow, greyed out
    let toning_rows = |app: &mut LightcraftApp, ui: &mut egui::Ui| {
        let open = app.ui.flyout_open("negBalance") != bw;
        let title = if bw { "Toning" } else { "Color Balance" };
        if crate::widgets::flyout_row(ui, "negBalance", title, Icon::Radial, open).clicked() {
            app.ui.toggle_flyout("negBalance");
        }
        if open {
            if bw && let Some(v) = choose(ui, "negOpt_toning_bw", "Toning", &extra("toning"), &names(&ch["toning"])) {
                set(app, ui.ctx(), json!({"options": {"toning": v}}));
            }
            for c in BALANCE {
                control(app, ui, d, c, true);
            }
        }
    };
    // F75: the B&W paper and toner (the engine's print stage for B&W film); on colour film they
    // change nothing, so they are greyed out and say so
    let print_rows = |app: &mut LightcraftApp, ui: &mut egui::Ui| {
        // the title says "B&W film only" on colour film, so the rows do not repeat it
        sub_title(ui, if bw { "Paper and Toner" } else { "Paper and Toner · B&W film only" });
        for (key, label) in [("bw_paper", "Paper"), ("bw_toner", "Toner")] {
            let now = Some(extra(key)).filter(|v| !v.is_empty()).unwrap_or_else(|| "none".into());
            if let Some(v) = choose_if(ui, bw, "", &format!("negOpt_{key}"), label, &now, &names(&ch[key])) {
                set(app, ui.ctx(), json!({"options": {key: v}}));
            }
        }
        control(app, ui, d, "negative.tonerStrength", bw);
    };
    if bw {
        print_rows(app, ui);
        toning_rows(app, ui);
    }
    sub_title(ui, if bw { "Color · colour film only" } else { "Color" });
    for c in COLOR {
        control(app, ui, d, c, colour);
    }
    if colour {
        toning_rows(app, ui);
        print_rows(app, ui);
    }
    sub_title(ui, "Conversion");
    control(app, ui, d, "negative.borderBuffer", true);
    control(app, ui, d, "negative.preSaturation", colour);
    let open = app.ui.flyout_open("negAdvanced");
    if crate::widgets::flyout_row(ui, "negAdvanced", "Advanced", Icon::Sliders, open).clicked() {
        app.ui.toggle_flyout("negAdvanced");
    }
    if open {
        for (key, label) in ADVANCED {
            let on = colour || !lightcraft_engine::negmode::BW_IGNORED.contains(key);
            if let Some(v) = choose_if(ui, on, hint, &format!("negOpt_{key}"), label, &extra(key), &names(&ch[*key])) {
                set(app, ui.ctx(), json!({"options": {*key: v}}));
            }
            // Manual curve points: how many (2..14)
            if *key == "curve_fidelity" && extra(key) == "manual" {
                let now = n.tone.extra.get("curve_points").and_then(Value::as_u64).unwrap_or(8).to_string();
                let counts: Vec<(String, String)> = (2..=14).map(|k: u32| (k.to_string(), k.to_string())).collect();
                if let Some(v) = choose(ui, "negOpt_curve_points", "Points", &now, &counts)
                    && let Ok(k) = v.parse::<u32>()
                {
                    set(app, ui.ctx(), json!({"options": {"curve_points": k}}));
                }
            }
        }
    }
    // any negative control not placed above (a new engine slider) still shows up
    let placed: Vec<&str> = TONE
        .iter()
        .chain(COLOR)
        .chain(BALANCE)
        .copied()
        .chain(["negative.borderBuffer", "negative.preSaturation", "negative.tonerStrength"])
        .collect();
    for spec in controls::in_section(Section::Negative).filter(|c| !placed.contains(&c.id)) {
        let on = if lightcraft_engine::negmode::BW_ONLY_CONTROLS.contains(&spec.id) {
            bw
        } else {
            colour || !lightcraft_engine::negmode::BW_IGNORED_CONTROLS.contains(&spec.id)
        };
        control(app, ui, d, spec.id, on);
    }
    ui.add_space(8.0);
}

/// The Negative section (no enable toggle: Unconvert turns the conversion off).
pub fn section(app: &mut LightcraftApp, ui: &mut egui::Ui, id: PhotoId, d: &DevelopSettings) {
    let open = app.ui.section_open("negative");
    let title = if d.negative.is_some() { "Negative" } else { "Negative (not converted)" };
    let (resp, _) = section_header(ui, "negative", title, open, None);
    if resp.clicked() {
        app.ui.toggle_section("negative");
    }
    if open {
        if d.negative.is_some() {
            converted(app, ui, id, d);
        } else {
            convert_form(app, ui);
        }
        batch_rows(app, ui);
    }
    divider(ui);
}

/// One film metadata field: a text line that runs `film.set` when it loses focus (as the Info
/// panel's own fields do), with the field's suggested values as the hint.
fn film_field(app: &mut LightcraftApp, ui: &mut egui::Ui, f: &lightcraft_engine::film::Field, value: &str) {
    let t = Tokens::get(ui.ctx());
    let param = lightcraft_engine::film::camel(f.key);
    ui.label(RichText::new(crate::i18n::tr(f.label)).size(11.5).color(t.text_dim));
    let id = egui::Id::new(("film-field", f.key));
    let mut text: String = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| value.to_string());
    let r = ui.add(egui::TextEdit::singleline(&mut text).hint_text(f.suggestions.join(", ")).desired_width(f32::INFINITY));
    crate::widgets::register(ui.ctx(), format!("field:film.{param}"), r.rect);
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text.clone()));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
    }
    if r.lost_focus()
        && text.trim() != value
        && let Err(e) = app.run("film.set", json!({param: text.trim()}))
    {
        app.toast_error(ui.ctx(), e);
    }
    ui.add_space(4.0);
}

/// The Info panel's Film block: the film metadata fields by section, the conversion in a line, the
/// 35 mm-equivalent focal length, and Caption / Keywords built from them.
pub fn film_info(app: &mut LightcraftApp, ui: &mut egui::Ui, p: &lightcraft_catalog::Photo) {
    use lightcraft_engine::film;
    let t = Tokens::get(ui.ctx());
    ui.add_space(8.0);
    let open = app.ui.flyout_open("filmInfo");
    let filled = p.meta.film.keys().filter(|k| !film::is_marker(k)).count();
    let title = if filled > 0 { format!("Film ({filled})") } else { "Film".to_string() };
    if crate::widgets::flyout_row(ui, "filmInfo", &title, Icon::Filmstrip, open).clicked() {
        app.ui.toggle_flyout("filmInfo");
    }
    if !open {
        return;
    }
    let e = film::to_engine(&p.meta, p.develop.negative.as_ref());
    if let Some(status) = &e.image_status {
        let line = [Some(status.clone()), e.color_model.clone(), e.tone_profile.clone(), e.analysis.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        ui.label(RichText::new(line).size(11.5).color(t.text_dim));
        ui.add_space(4.0);
    }
    let mut section = "";
    for f in film::FIELDS {
        if f.section != section {
            section = f.section;
            ui.add_space(4.0);
            ui.label(RichText::new(crate::i18n::tr(section)).font(t.semibold(12.5)).color(t.text_label));
            ui.add_space(2.0);
        }
        film_field(app, ui, f, p.meta.film.get(f.key).map_or("", String::as_str));
    }
    if let Some(mm) = e.focal_35mm() {
        ui.label(RichText::new(format!("35 mm equivalent: {mm:.0} mm")).size(11.5).color(t.text_dim));
    }
    ui.add_space(4.0);
    // Auto-Caption options (NLP): the groups, the separator, append or replace
    let cid = egui::Id::new("film-caption-options");
    let mut c: lightcraft_engine::export::FilmCaption = ui.data(|d| d.get_temp(cid)).unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (key, label, on) in [
            ("equipment", "Equipment", &mut c.equipment),
            ("shooting", "Shooting", &mut c.shooting),
            ("digitization", "Digitization", &mut c.digitization),
            ("development", "Development", &mut c.development),
            ("settings", "Conversion", &mut c.settings),
            ("append", "Append", &mut c.append),
        ] {
            let r = ui.checkbox(on, RichText::new(crate::i18n::tr(label)).size(11.5));
            crate::widgets::register(ui.ctx(), format!("check:filmCaption-{key}"), r.rect);
        }
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new(crate::i18n::tr("Separator")).size(11.5).color(t.text_dim));
        let r = ui.add(egui::TextEdit::singleline(&mut c.separator).desired_width(48.0));
        crate::widgets::register(ui.ctx(), "field:filmCaptionSeparator", r.rect);
    });
    ui.data_mut(|d| d.insert_temp(cid, c.clone()));
    let params = json!({
        "equipment": c.equipment, "shooting": c.shooting, "digitization": c.digitization, "development": c.development,
        "settings": c.settings, "separator": c.separator, "append": c.append,
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if text_button(ui, "filmCaption", "Caption", false).on_hover_text("Write the caption from the film info").clicked() {
            match app.run("film.caption", params.clone()) {
                Ok(r) if r["captions"].as_array().is_some_and(Vec::is_empty) => app.toast(ui.ctx(), "No film info to caption from"),
                Ok(_) => {}
                Err(e) => app.toast_error(ui.ctx(), e),
            }
        }
        if text_button(ui, "filmCaptionCopy", "Copy Caption", false).on_hover_text("Copy the caption from the film info").clicked() {
            let mut q = params.clone();
            q["apply"] = json!(false);
            q["ids"] = json!([p.id.0]);
            match app.run("film.caption", q) {
                Ok(r) => match r["captions"][0]["caption"].as_str() {
                    Some(text) => {
                        ui.ctx().copy_text(text.to_string());
                        app.toast(ui.ctx(), "Caption copied");
                    }
                    None => app.toast(ui.ctx(), "No film info to caption from"),
                },
                Err(e) => app.toast_error(ui.ctx(), e),
            }
        }
        if text_button(ui, "filmKeywords", "Keywords", false).on_hover_text("Add keywords from the film info").clicked()
            && let Err(e) = app.run("film.keywords", json!({}))
        {
            app.toast_error(ui.ctx(), e);
        }
    });
    ui.add_space(6.0);
}
