//! NegCraft fork: the Negative panel driven through its widgets (headless app UI): the preset box
//! (settings to include, Update, Reload), on a scratch library and a scratch presets folder.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::headless::Headless;
use crate::{LightcraftApp, Services};

const T: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_secs(120);

pub(crate) fn scratch(tag: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/negcraft-tests").join(format!("ui-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A 16-bit linear TIFF negative: an orange film base around a picture of coloured patches.
pub(crate) fn negative_tiff(w: usize, h: usize) -> Vec<u8> {
    use lightcraft_codecs::{EncodeImage, EncodeMeta, Samples, TiffCompression};
    let base = [0.85f32, 0.45, 0.25];
    let u16s: Vec<u16> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let (bx, by) = (w / 10, h / 10);
            let p = if x < bx || y < by || x >= w - bx || y >= h - by {
                base
            } else {
                let k = ((x / (w / 12)) * 7 + (y / (h / 9)) * 3) % 9;
                let d = [0.3 + 0.12 * (k % 3) as f32, 0.4 + 0.1 * ((k / 3) % 3) as f32, 0.5 + 0.08 * (k % 4) as f32];
                [0, 1, 2].map(|c| base[c] * 10f32.powf(-d[c]))
            };
            p.map(|v| (v * 65535.0 + 0.5) as u16)
        })
        .collect();
    lightcraft_codecs::encode_tiff(&EncodeImage::new(w as u32, h as u32, 3, Samples::U16(&u16s)), TiffCompression::None, &EncodeMeta::default())
        .unwrap()
}

/// The app on a scratch library holding one negative, the Negative section open; the engine's
/// presets folder is a scratch folder too.
fn app_with_negative(tag: &str) -> (Headless, PathBuf) {
    let dir = scratch(tag);
    let file = dir.join("neg.tif");
    std::fs::write(&file, negative_tiff(600, 400)).unwrap();
    let mut s = lightcraft_engine::Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.negative_home = Some(dir.join("home"));
    s.execute("library.import", &json!({"paths": [file.to_string_lossy()]})).unwrap();
    let id = s.catalog.photos().next().unwrap().id;
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    let app = LightcraftApp::new(s, Services { png: None, ..Default::default() });
    let mut h = Headless::new(app, [1400.0, 1100.0], 1.0);
    let r = h.request("ui.set", json!({"view": "detail", "right": "edit", "openSections": ["negative"]}), T);
    assert_eq!(r["ok"], true, "{r}");
    h.settle(SETTLE);
    (h, dir)
}

/// The app on a scratch library holding `n` negatives (all selected), the Negative section open.
fn app_with_negatives(tag: &str, n: usize) -> (Headless, PathBuf) {
    let dir = scratch(tag);
    let paths: Vec<String> = (0..n)
        .map(|i| {
            // different sizes: the import skips a file it already has
            let file = dir.join(format!("neg{i}.tif"));
            std::fs::write(&file, negative_tiff(600 + 20 * i, 400)).unwrap();
            file.to_string_lossy().to_string()
        })
        .collect();
    let mut s = lightcraft_engine::Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.negative_home = Some(dir.join("home"));
    s.execute("library.import", &json!({"paths": paths})).unwrap();
    s.execute("library.selectAll", &json!({})).unwrap();
    let app = LightcraftApp::new(s, Services { png: None, ..Default::default() });
    let mut h = Headless::new(app, [1400.0, 1100.0], 1.0);
    let r = h.request("ui.set", json!({"view": "detail", "right": "edit", "openSections": ["negative"]}), T);
    assert_eq!(r["ok"], true, "{r}");
    h.settle(SETTLE);
    (h, dir)
}

fn click(h: &mut Headless, id: &str) {
    let r = h.request("ui.clickWidget", json!({"id": id}), T);
    assert_eq!(r["ok"], true, "{id}: {r}");
    h.settle(SETTLE);
}

fn exec(h: &mut Headless, command: &str, params: Value) -> Value {
    let r = h.request("engine.execute", json!({"command": command, "params": params}), T);
    assert_eq!(r["ok"], true, "{command}: {r}");
    r["result"].clone()
}

fn tone_profile(h: &Headless) -> String {
    let id = h.app.session.selection.active.unwrap();
    let d = h.app.session.develop_of(id).unwrap();
    d.negative.as_ref().and_then(|n| n.tone.extra.get("tone_profile").and_then(Value::as_str).map(str::to_string)).unwrap_or_default()
}

#[test]
fn preset_box_includes_chosen_settings_updates_and_reloads() {
    let (mut h, dir) = app_with_negative("presets");
    click(&mut h, "button:negConvert");
    assert!(h.app.session.develop_of(h.app.session.selection.active.unwrap()).unwrap().negative.is_some(), "converted");
    // a new preset holding only the tone settings: untick every other default setting
    click(&mut h, "flyout:negPresetInclude");
    for g in ["color_model", "pre_saturation", "wb", "exposure", "color", "advanced"] {
        click(&mut h, &format!("check:negInclude-{g}"));
    }
    click(&mut h, "field:negPresetName");
    let r = h.request("ui.text", json!({"text": "UI Tone"}), T);
    assert_eq!(r["ok"], true, "{r}");
    click(&mut h, "button:negPresetSave");
    let file = dir.join("home/presets/user/UI Tone.json");
    let read = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
    let keys: Vec<String> = read()["settings"].as_object().unwrap().keys().cloned().collect();
    assert!(keys.contains(&"tone_profile".to_string()), "{keys:?}");
    for not in ["wb", "color_model", "pre_saturation", "exposure", "look", "curve_fidelity"] {
        assert!(!keys.contains(&not.to_string()), "{not} was unticked: {keys:?}");
    }
    let current = |h: &mut Headless| exec(h, "develop.negative.presets", json!({}))["current"].clone();
    assert_eq!(current(&mut h), json!({"preset": "user/UI Tone", "modified": false}));
    // a value the preset holds changes: the asterisk; Update takes it into the preset
    exec(&mut h, "develop.negative.set", json!({"options": {"tone_profile": "lab-hard"}}));
    assert_eq!(current(&mut h)["modified"], true);
    click(&mut h, "button:negPresetUpdate");
    assert_eq!(read()["settings"]["tone_profile"], "lab-hard");
    assert_eq!(current(&mut h)["modified"], false);
    // Reload: a later change goes back to the preset's value
    exec(&mut h, "develop.negative.set", json!({"options": {"tone_profile": "lab-soft"}}));
    click(&mut h, "button:negPresetReload");
    assert_eq!(tone_profile(&h), "lab-hard");
    assert_eq!(current(&mut h)["modified"], false);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Info panel's Film block: the caption options (groups, separator, append) drive Caption and
/// Copy Caption, which puts the text on the clipboard without changing the photo.
#[test]
fn film_caption_options_write_and_copy() {
    let (mut h, dir) = app_with_negative("caption");
    exec(
        &mut h,
        "film.set",
        json!({"filmStock": "Kodak Portra 400", "shotIso": "800", "pushPull": "+1", "cameraModel": "Pentax 67", "developer": "C-41"}),
    );
    let r = h.request("ui.set", json!({"right": "info", "openFlyouts": ["filmInfo"]}), T);
    assert_eq!(r["ok"], true, "{r}");
    // a tall window: the whole Film block is on screen
    h.size = egui::vec2(1400.0, 2800.0);
    h.settle(SETTLE);
    let rect = h.app.widgets.iter().find(|w| w.0 == "button:filmCaptionCopy").map(|w| w.1);
    assert!(rect.is_some_and(|r| r.max.y < 2800.0), "{rect:?}");
    let id = h.app.session.selection.active.unwrap();
    let caption = |h: &Headless| h.app.session.catalog.photo(id).unwrap().meta.caption.clone();
    // Copy Caption: the default groups (equipment, development), the clipboard only
    click(&mut h, "button:filmCaptionCopy");
    let copied = h.view.copied.clone().expect("copied");
    assert!(copied.starts_with("Kodak Portra 400 @ 800, +1 dev") && copied.contains("C-41"), "{copied}");
    assert_eq!(caption(&h), "", "copying leaves the photo alone");
    // development off, separator " / ", append to the photo's own caption
    click(&mut h, "check:filmCaption-development");
    click(&mut h, "field:filmCaptionSeparator");
    assert_eq!(h.request("ui.key", json!({"key": "A", "cmd": true}), T)["ok"], true);
    assert_eq!(h.request("ui.text", json!({"text": " / "}), T)["ok"], true);
    h.settle(SETTLE);
    exec(&mut h, "photo.setMeta", json!({"caption": "Table Mountain"}));
    click(&mut h, "check:filmCaption-append");
    click(&mut h, "button:filmCaption");
    let c = caption(&h);
    assert!(c.starts_with("Table Mountain / Kodak Portra 400 @ 800, +1 dev"), "{c}");
    assert!(!c.contains("C-41"), "development unticked: {c}");
    click(&mut h, "button:filmCaptionCopy");
    assert_eq!(h.view.copied.as_deref(), Some(c.as_str()), "appending again does not repeat the text");
    let _ = std::fs::remove_dir_all(&dir);
}

/// File > Export with Preset > "Negative: Positive Copy (TIFF)" goes through `app.export` and makes
/// the same library copy as the panel's button; an unconverted photo is refused.
#[test]
fn positive_copy_export_preset_through_app_export() {
    let (mut h, dir) = app_with_negative("expreset");
    let run = |h: &mut Headless| {
        h.request("engine.execute", json!({"command": "app.export", "params": {"preset": "Negative: Positive Copy (TIFF)", "background": true}}), T)
    };
    let r = run(&mut h);
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap_or("").contains("not a converted negative"), "{r}");
    click(&mut h, "button:negConvert");
    let n = h.app.session.catalog.photos().count();
    let r = run(&mut h);
    assert_eq!(r["ok"], true, "{r}");
    let path = PathBuf::from(r["result"]["files"][0].as_str().unwrap());
    assert_eq!(path, dir.join("neg-positive.tif"));
    assert!(path.is_file());
    assert_eq!(h.app.session.catalog.photos().count(), n + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

fn brightness(h: &Headless) -> f64 {
    let id = h.app.session.selection.active.unwrap();
    h.app.session.develop_of(id).unwrap().negative.as_ref().map_or(f64::NAN, |n| n.tone.brightness)
}

/// The Negative sliders take the host's editing conveniences: ↑/↓ nudges (⇧ five times), drag
/// (stopping at the slider), a typed value past it (Brightness, as NLP), double-click to reset,
/// and undo.
#[test]
fn negative_sliders_nudge_drag_reset_and_undo() {
    let (mut h, dir) = app_with_negative("sliders");
    click(&mut h, "button:negConvert");
    h.size = egui::vec2(1400.0, 2800.0);
    h.settle(SETTLE);
    let slider = "slider:negative.brightness";
    let key = |h: &mut Headless, shift: bool| {
        assert_eq!(h.request("ui.hoverWidget", json!({"id": slider}), T)["ok"], true);
        assert_eq!(h.request("ui.key", json!({"key": "ArrowUp", "shift": shift}), T)["ok"], true);
        h.settle(SETTLE);
    };
    key(&mut h, false);
    assert_eq!(brightness(&h), 1.0);
    key(&mut h, true);
    assert_eq!(brightness(&h), 6.0);
    // dragging past the end stops at the slider's maximum
    let r = h.request("ui.dragWidget", json!({"id": slider, "fx": 0.5, "dx": 2000.0}), T);
    assert_eq!(r["ok"], true, "{r}");
    h.settle(SETTLE);
    assert_eq!(brightness(&h), 100.0);
    // a typed value past the slider is kept and nudges from where it is
    exec(&mut h, "develop.set", json!({"control": "negative.brightness", "value": 150}));
    key(&mut h, false);
    assert_eq!(brightness(&h), 151.0);
    // double-click resets; undo brings the value back
    let r = h.request("ui.clickWidget", json!({"id": slider, "count": 2}), T);
    assert_eq!(r["ok"], true, "{r}");
    h.settle(SETTLE);
    assert_eq!(brightness(&h), 0.0);
    // (the double-click's first click is a click on the track: its own undo step)
    let undo = |h: &mut Headless| {
        exec(h, "edit.undo", json!({}));
        h.settle(SETTLE);
        brightness(h)
    };
    assert_eq!((undo(&mut h), undo(&mut h), undo(&mut h)), (0.0, 151.0, 150.0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// NLP's "Leave On 'Positive Copy' by default": the sticky box makes Convert also make a copy
/// (with the sticky Overwrite choice), and it is kept with the UI state.
#[test]
fn make_copy_by_default_copies_on_convert() {
    let (mut h, dir) = app_with_negative("makecopy");
    let id = h.app.session.selection.active.unwrap();
    // the form's Straighten box asks Convert for the engine's auto-level
    click(&mut h, "check:negConvertLevel");
    assert_eq!(h.app.ui.neg_convert["autoLevel"], true);
    click(&mut h, "check:negConvertLevel");
    let n = h.app.session.catalog.photos().count();
    click(&mut h, "button:negConvert");
    assert_eq!(h.app.session.catalog.photos().count(), n, "no copy unless asked");
    h.size = egui::vec2(1400.0, 2800.0);
    h.settle(SETTLE);
    click(&mut h, "check:negCopyDefault");
    click(&mut h, "check:negCopyOverwrite");
    assert!(h.app.ui.neg_copy_default && h.app.ui.neg_copy_overwrite);
    let saved = serde_json::to_value(&h.app.ui).unwrap();
    assert_eq!((saved["negCopyDefault"].as_bool(), saved["negCopyOverwrite"].as_bool()), (Some(true), Some(true)), "kept with the UI state");
    // the Convert form now starts with its Positive copy box ticked
    click(&mut h, "button:negUnconvert");
    assert!(h.app.session.develop_of(id).unwrap().negative.is_none());
    click(&mut h, "button:negConvert");
    assert_eq!(h.app.session.catalog.photos().count(), n + 1, "Convert made a copy");
    assert_eq!(h.app.session.selection.active, Some(id), "the converted frame stays active");
    assert!(h.app.session.develop_of(id).unwrap().negative.is_some());
    let copy = dir.join("neg-positive.tif");
    assert!(copy.is_file());
    // again, with Overwrite: the same copy is replaced, not a -2 added
    click(&mut h, "button:negUnconvert");
    click(&mut h, "button:negConvert");
    assert_eq!(h.app.session.catalog.photos().count(), n + 1);
    assert!(!dir.join("neg-positive-2.tif").exists());
    // the form's own box overrides the default for this Convert
    click(&mut h, "button:negUnconvert");
    click(&mut h, "check:negConvertCopy");
    click(&mut h, "button:negConvert");
    assert_eq!(h.app.session.catalog.photos().count(), n + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Batch Crop + WB: the Negative panel's row opens its popover (crop, straighten, choke, WB with
/// "Sprocket light" and "Match active photo"), and ⌘⇧B runs the command on the selection with
/// those choices: the negative is converted, cropped to its frame, with the sprocket light WB.
/// With `NEGCRAFT_SHOT=<png>` the open popover is saved there.
#[test]
fn batch_crop_wb_popover_and_shortcut() {
    let (mut h, dir) = app_with_negative("batch");
    click(&mut h, "flyout:negBatch");
    assert_eq!(h.app.ui.neg_batch["wb"], "sprocket", "the batch defaults to the sprocket light");
    assert_eq!(h.app.ui.neg_batch["autoOrient"], true, "Auto Orient is on in the popover");
    click(&mut h, "check:negBatchLevel");
    assert_eq!(h.app.ui.neg_batch["straighten"], true);
    if let Ok(path) = std::env::var("NEGCRAFT_SHOT") {
        let img = h.snapshot(SETTLE);
        let rgba: Vec<[u8; 4]> = img.pixels.iter().map(|c| c.to_array()).collect();
        let raster = lightcraft_raster::Rgba8 { width: img.size[0], height: img.size[1], data: rgba };
        let png = lightcraft_codecs::encode_png(&lightcraft_codecs::EncodeImage::rgba8(&raster), &lightcraft_codecs::EncodeMeta::default()).unwrap();
        std::fs::write(path, png).unwrap();
    }
    let id = h.app.session.selection.active.unwrap();
    assert!(h.app.session.develop_of(id).unwrap().negative.is_none());
    assert_eq!(h.request("ui.key", json!({"key": "B", "cmd": true, "shift": true}), T)["ok"], true);
    // the batch runs in the background (NC48): wait for it to land
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()), "the batch finished");
    h.settle(SETTLE);
    let d = h.app.session.develop_of(id).unwrap();
    let n = d.negative.as_ref().expect("⌘⇧B converted the selection");
    assert_eq!(n.tone.wb, "sprocket");
    assert!(n.auto_crop && d.crop.geometry.rect.x0 > 0.05, "{:?}", d.crop.geometry);
    // the holder scan has no holes: the status line says the sprocket light fell back
    let shown = h.app.ui.toast_log.join("\n");
    assert!(shown.contains("sprocket-light WB unavailable"), "{shown}");
    // …and Auto Orient ran with it: no faces, no edge print, so the frame is flagged
    assert!(shown.contains("orientation uncertain on 1 frame") && shown.contains("no readable edge print"), "{shown}");
    // one undo step takes it back
    exec(&mut h, "edit.undo", json!({}));
    assert!(h.app.session.develop_of(id).unwrap().negative.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Auto Orient (F59): the Convert form's checkbox (off for one frame, on once ticked), the
/// converted panel's button, and the status line for an uncertain frame; each is one undo step.
#[test]
fn auto_orient_checkbox_button_and_status_line() {
    let (mut h, dir) = app_with_negative("orient");
    let id = h.app.session.selection.active.unwrap();
    // one frame: off until ticked
    assert!(h.app.ui.neg_convert.get("autoOrient").is_none());
    click(&mut h, "check:negConvertOrient");
    assert_eq!(h.app.ui.neg_convert["autoOrient"], true);
    click(&mut h, "button:negConvert");
    assert!(h.app.session.develop_of(id).unwrap().negative.is_some());
    let shown = h.app.ui.toast_log.join("\n");
    assert!(shown.contains("orientation uncertain on 1 frame"), "{shown}");
    // the converted panel's button runs it again
    h.app.ui.toast_log.clear();
    click(&mut h, "button:negAutoOrient");
    // it runs in the background: wait for it to land
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()), "Auto Orient finished");
    let shown = h.app.ui.toast_log.join("\n");
    assert!(shown.contains("Auto Orient: 0 frame(s) changed") && shown.contains("orientation uncertain"), "{shown}");
    // Convert + Auto Orient was one step
    exec(&mut h, "edit.undo", json!({}));
    assert!(h.app.session.develop_of(id).unwrap().negative.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// F60, checked again (round 3): the Convert button on several selected frames runs Auto Orient
/// without the box being touched, in the same undo step.
#[test]
fn convert_selected_on_several_frames_runs_auto_orient() {
    let (mut h, dir) = app_with_negatives("convert-many", 3);
    let ids: Vec<_> = h.app.session.selection.ids.to_vec();
    assert_eq!(ids.len(), 3);
    assert!(h.app.ui.neg_convert.get("autoOrient").is_none(), "the box untouched");
    click(&mut h, "button:negConvert");
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_some()), "converted");
    let shown = h.app.ui.toast_log.join("\n");
    assert!(shown.contains("orientation uncertain on 3 frame"), "Auto Orient ran on every frame: {shown}");
    exec(&mut h, "edit.undo", json!({}));
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "one undo step");
    let _ = std::fs::remove_dir_all(&dir);
}

/// F70: the menu's Photo › Negative › Batch Crop + WB (no parameters) runs as ⌘⇧B does, with the
/// popover's choices: Auto Orient on unless the popover turns it off.
#[test]
fn menu_batch_crop_wb_runs_like_the_shortcut() {
    let (mut h, dir) = app_with_negatives("batch-menu", 2);
    let ids: Vec<_> = h.app.session.selection.ids.to_vec();
    let r = crate::menubar::run_item(&mut h.app, "develop.negative.batchCropWb", Value::Null).unwrap();
    let done = r["done"].as_array().unwrap();
    assert_eq!(done.len(), 2, "{r}");
    assert!(done.iter().all(|d| d["orientation"].is_object()), "Auto Orient ran: {r}");
    exec(&mut h, "edit.undo", json!({}));
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "one undo step");
    // the popover's choices are the menu's
    h.app.ui.neg_batch = json!({"crop": true, "choke": 0.0, "straighten": false, "autoOrient": false, "wb": "sprocket"});
    let r = crate::menubar::run_item(&mut h.app, "develop.negative.batchCropWb", Value::Null).unwrap();
    assert!(r["done"].as_array().unwrap().iter().all(|d| d.get("orientation").is_none()), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// NC48: ⌘⇧B, the menu and the panel's button run Batch Crop + WB in the
/// background: the call returns at once with the photos untouched and a progress panel up, the
/// window keeps drawing frames while the worker converts, and the result lands as one undo step
/// with the usual status line. Cancel changes nothing. Fails before: the batch ran inside the
/// call, freezing the window until every frame was done.
#[test]
fn batch_crop_wb_runs_in_the_background() {
    let (mut h, dir) = app_with_negatives("batch-background", 3);
    let ids: Vec<_> = h.app.session.selection.ids.to_vec();
    let ctx = h.view.ctx.clone();
    crate::panels::negative::run_batch(&mut h.app, &ctx);
    assert!(h.app.neg_batch.is_some(), "a background task is running");
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "the call returned before converting");
    let frames = h.frames();
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()), "the batch finished");
    assert!(h.frames() > frames + 1, "the window drew frames while the batch ran");
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_some()), "converted");
    let shown = h.app.ui.toast_log.join("\n");
    assert!(shown.contains("Batch Crop + WB: 3 photo(s)"), "{shown}");
    let last = h.app.last_neg_batch.clone().unwrap();
    assert!(last["done"].as_array().unwrap().iter().all(|d| d["orientation"].is_object()), "Auto Orient ran: {last}");
    exec(&mut h, "edit.undo", json!({}));
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "one undo step");
    // Cancel: nothing changes
    crate::panels::negative::run_batch(&mut h.app, &ctx);
    h.app.neg_batch.as_ref().unwrap().progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()));
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "cancelled: nothing changed");
    assert_eq!(h.app.last_neg_batch, Some(json!({"cancelled": true})));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Wait (bounded) until a background job's worker has sent its result, without drawing a frame,
/// so nothing is applied yet.
fn wait_for_worker(h: &Headless) {
    let t0 = std::time::Instant::now();
    let sent = h.app.neg_batch.as_ref().unwrap().sent.clone();
    while !sent.load(std::sync::atomic::Ordering::Acquire) {
        assert!(t0.elapsed() < SETTLE, "the worker sent its result within {SETTLE:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The Negative panel's Auto Orient runs in the background like Batch Crop +
/// WB: the click returns at once, the window keeps drawing, the result lands as one undo step with
/// its status line. Fails before: it ran inside the click.
#[test]
fn auto_orient_runs_in_the_background() {
    let (mut h, dir) = app_with_negatives("orient-background", 2);
    let ids: Vec<_> = h.app.session.selection.ids.to_vec();
    exec(&mut h, "develop.negative.convert", json!({"autoOrient": false}));
    let before: Vec<_> = ids.iter().map(|&id| h.app.session.develop_of(id).unwrap()).collect();
    let ctx = h.view.ctx.clone();
    crate::panels::negative::run_orient(&mut h.app, &ctx);
    let task = h.app.neg_batch.as_ref().expect("a background task is running");
    assert_eq!(task.command, lightcraft_engine::negtask::ORIENT);
    let frames = h.frames();
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()), "Auto Orient finished");
    assert!(h.frames() > frames + 1, "the window drew frames meanwhile");
    let last = h.app.last_neg_batch.clone().unwrap();
    assert_eq!(last["done"].as_array().unwrap().len(), 2, "{last}");
    assert!(h.app.ui.toast_log.join("\n").contains("Auto Orient: "), "status line");
    // its photos were flagged uncertain at least: the history has an Auto Orient step when it changed anything
    let changed = ids.iter().zip(&before).any(|(&id, b)| h.app.session.develop_of(id).unwrap() != *b);
    if changed {
        exec(&mut h, "edit.undo", json!({}));
        assert!(ids.iter().zip(&before).all(|(&id, b)| h.app.session.develop_of(id).unwrap() == *b), "one undo step");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cancel pressed after the worker's last frame (its result already sent) still
/// discards the result. Fails before: the result was applied.
#[test]
fn a_late_cancel_still_discards_the_batch() {
    let (mut h, dir) = app_with_negatives("batch-late-cancel", 2);
    let ids: Vec<_> = h.app.session.selection.ids.to_vec();
    let ctx = h.view.ctx.clone();
    crate::panels::negative::run_batch(&mut h.app, &ctx);
    wait_for_worker(&h);
    h.app.neg_batch.as_ref().unwrap().progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()));
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "nothing applied");
    assert_eq!(h.app.last_neg_batch, Some(json!({"cancelled": true})));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A batch that finishes while a slider is held waits (nothing applied, the
/// task says it is waiting) and is applied once the slider is let go, as its own undo step. Fails
/// before: it was applied inside the drag, whose end then took it back.
#[test]
fn a_finished_batch_waits_for_a_held_slider() {
    let (mut h, dir) = app_with_negatives("batch-held-slider", 2);
    let ids: Vec<_> = h.app.session.selection.ids.to_vec();
    let ctx = h.view.ctx.clone();
    crate::panels::negative::run_batch(&mut h.app, &ctx);
    wait_for_worker(&h);
    h.app.session.begin_interaction("Exposure").unwrap();
    for _ in 0..10 {
        h.step();
    }
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "nothing applied while the slider is held");
    assert_eq!(h.app.neg_batch.as_ref().map(|t| t.status()["waiting"].clone()), Some(json!(true)));
    h.app.session.end_interaction().unwrap();
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()));
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_some()), "applied once it was let go");
    exec(&mut h, "edit.undo", json!({}));
    assert!(ids.iter().all(|&id| h.app.session.develop_of(id).unwrap().negative.is_none()), "one undo step");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A 16-bit linear TIFF of a B&W negative: a slightly warm clear base around grey patches.
fn bw_negative_tiff(w: usize, h: usize) -> Vec<u8> {
    use lightcraft_codecs::{EncodeImage, EncodeMeta, Samples, TiffCompression};
    let base = [0.82f32, 0.80, 0.78];
    let u16s: Vec<u16> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let (bx, by) = (w / 10, h / 10);
            let p = if x < bx || y < by || x >= w - bx || y >= h - by {
                base
            } else {
                let k = ((x / (w / 8)) * 5 + (y / (h / 6)) * 3) % 9;
                let d = 0.15 + 0.12 * k as f32 + 0.1 * (x as f32 / w as f32);
                base.map(|b| b * 10f32.powf(-d))
            };
            p.map(|v| (v * 65535.0 + 0.5) as u16)
        })
        .collect();
    lightcraft_codecs::encode_tiff(&EncodeImage::new(w as u32, h as u32, 3, Samples::U16(&u16s)), TiffCompression::None, &EncodeMeta::default())
        .unwrap()
}

/// F73 (a report that some colour profiles "make zero change" on a B&W roll): on B&W film
/// (Film: Auto, found B&W) the Color Model, White Balance and the colour sliders are greyed out and
/// say "colour film only", and Toning comes first; on colour film they work.
#[test]
fn colour_only_controls_are_greyed_out_on_bw_film() {
    let color_model = |h: &Headless| {
        let id = h.app.session.selection.active.unwrap();
        h.app.session.develop_of(id).unwrap().negative.as_ref().and_then(|n| n.tone.extra.get("color_model").cloned()).unwrap_or_default()
    };
    let temp = |h: &Headless| {
        let id = h.app.session.selection.active.unwrap();
        h.app.session.develop_of(id).unwrap().negative.as_ref().map_or(f64::NAN, |n| n.tone.temp)
    };
    for (bw, bytes) in [(true, bw_negative_tiff(600, 400)), (false, negative_tiff(600, 400))] {
        let dir = scratch(if bw { "bw-greyed" } else { "colour-live" });
        let file = dir.join("scan.tif");
        std::fs::write(&file, bytes).unwrap();
        let mut s = lightcraft_engine::Session::new().with_fs();
        s.open_library(dir.join("lib"), false).unwrap();
        s.negative_home = Some(dir.join("home"));
        s.execute("library.import", &json!({"paths": [file.to_string_lossy()]})).unwrap();
        s.execute("library.selectAll", &json!({})).unwrap();
        s.execute("develop.negative.convert", &json!({})).unwrap();
        let app = LightcraftApp::new(s, Services { png: None, ..Default::default() });
        let mut h = Headless::new(app, [1400.0, 2800.0], 1.0);
        let r = h.request("ui.set", json!({"view": "detail", "right": "edit", "openSections": ["negative"]}), T);
        assert_eq!(r["ok"], true, "{r}");
        h.settle(SETTLE);
        // the photo has rendered, so the panel knows the film; draw again with it
        h.settle(SETTLE);
        let (cm, t0) = (color_model(&h), temp(&h));
        let r = h.request("ui.clickWidget", json!({"id": "icon:negColorModelNext"}), T);
        assert_eq!(r["ok"], true, "{r}");
        h.settle(SETTLE);
        let r = h.request("ui.dragWidget", json!({"id": "slider:negative.temp", "fx": 0.5, "dx": 200.0}), T);
        assert_eq!(r["ok"], true, "{r}");
        h.settle(SETTLE);
        let widgets = h.request("ui.widgets", json!({"filter": "negOpt_toning_bw"}), T);
        if bw {
            assert_eq!(color_model(&h), cm, "Color Model is greyed out on B&W film");
            assert_eq!(temp(&h), t0, "Temp is greyed out on B&W film");
            assert!(widgets.to_string().contains("negOpt_toning_bw"), "Toning is shown first on B&W film: {widgets}");
        } else {
            assert_ne!(color_model(&h), cm, "Color Model works on colour film");
            assert_ne!(temp(&h), t0, "Temp works on colour film");
            assert!(!widgets.to_string().contains("negOpt_toning_bw"), "{widgets}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// F75 (the reverse of F73): the engine's B&W paper, toner and toner strength (D79, D80) act only
/// on B&W film. On colour film they are greyed out and say "B&W film only"; on B&W film they work.
/// Fails before F75: the controls did not exist.
#[test]
fn bw_print_controls_are_greyed_out_on_colour_film() {
    let tone = |h: &Headless| {
        let id = h.app.session.selection.active.unwrap();
        h.app.session.develop_of(id).unwrap().negative.clone().unwrap().tone
    };
    let paper = |h: &Headless| tone(h).extra.get("bw_paper").cloned().unwrap_or_default();
    for (bw, bytes) in [(true, bw_negative_tiff(600, 400)), (false, negative_tiff(600, 400))] {
        let dir = scratch(if bw { "bw-print-live" } else { "colour-print-greyed" });
        let file = dir.join("scan.tif");
        std::fs::write(&file, bytes).unwrap();
        let mut s = lightcraft_engine::Session::new().with_fs();
        s.open_library(dir.join("lib"), false).unwrap();
        s.negative_home = Some(dir.join("home"));
        s.execute("library.import", &json!({"paths": [file.to_string_lossy()]})).unwrap();
        s.execute("library.selectAll", &json!({})).unwrap();
        s.execute("develop.negative.convert", &json!({})).unwrap();
        let app = LightcraftApp::new(s, Services { png: None, ..Default::default() });
        let mut h = Headless::new(app, [1400.0, 3200.0], 1.0);
        let r = h.request("ui.set", json!({"view": "detail", "right": "edit", "openSections": ["negative"]}), T);
        assert_eq!(r["ok"], true, "{r}");
        h.settle(SETTLE);
        h.settle(SETTLE);
        let widgets = h.request("ui.widgets", json!({"filter": "bw_"}), T).to_string();
        assert!(widgets.contains("negOpt_bw_paper") && widgets.contains("negOpt_bw_toner"), "Paper and Toner are shown: {widgets}");
        let (p0, s0) = (paper(&h), tone(&h).bw_toner_strength);
        let r = h.request("ui.clickWidget", json!({"id": "icon:negOpt_bw_paperNext"}), T);
        assert_eq!(r["ok"], true, "{r}");
        h.settle(SETTLE);
        let r = h.request("ui.dragWidget", json!({"id": "slider:negative.tonerStrength", "fx": 0.9, "dx": -300.0}), T);
        assert_eq!(r["ok"], true, "{r}");
        h.settle(SETTLE);
        if bw {
            assert_ne!(paper(&h), p0, "Paper works on B&W film");
            assert_ne!(tone(&h).bw_toner_strength, s0, "Toner Strength works on B&W film");
        } else {
            assert_eq!(paper(&h), p0, "Paper is greyed out on colour film");
            assert_eq!(tone(&h).bw_toner_strength, s0, "Toner Strength is greyed out on colour film");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
