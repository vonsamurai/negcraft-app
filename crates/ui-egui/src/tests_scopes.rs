//! NegCraft fork: the scope selector, colour samplers, canvas/mat/frame and convert-on-import,
//! driven through the control channel on a headless app.

use std::time::Duration;

use serde_json::{Value, json};

use crate::headless::Headless;
use crate::tests_negative_panel::{negative_tiff, scratch};
use crate::{LightcraftApp, Services};

const T: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_secs(120);

fn app(tag: &str, n: usize) -> (Headless, Vec<u64>) {
    let dir = scratch(tag);
    let paths: Vec<String> = (0..n)
        .map(|i| {
            let f = dir.join(format!("neg{i}.tif"));
            std::fs::write(&f, negative_tiff(500 + 20 * i, 360)).unwrap();
            f.to_string_lossy().to_string()
        })
        .collect();
    let mut s = lightcraft_engine::Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.negative_home = Some(dir.join("home"));
    let r = s.execute("library.import", &json!({"paths": paths})).unwrap();
    let ids: Vec<u64> = r["imported"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
    s.execute("library.select", &json!({"ids": [ids[0]]})).unwrap();
    let a = LightcraftApp::new(s, Services { png: None, ..Default::default() });
    let mut h = Headless::new(a, [1400.0, 1000.0], 1.0);
    let r = h.request("ui.set", json!({"view": "detail", "right": "edit"}), T);
    assert_eq!(r["ok"], true, "{r}");
    h.settle(SETTLE);
    (h, ids)
}

fn exec(h: &mut Headless, command: &str, params: Value) -> Value {
    let r = h.request("engine.execute", json!({"command": command, "params": params}), T);
    h.settle(SETTLE);
    r
}

fn ok(h: &mut Headless, command: &str, params: Value) -> Value {
    let r = exec(h, command, params);
    assert_eq!(r["ok"], true, "{command}: {r}");
    r["result"].clone()
}

fn err(h: &mut Headless, command: &str, params: Value) {
    let r = exec(h, command, params);
    assert_ne!(r["ok"], true, "{command} should fail: {r}");
}

#[test]
fn scope_selector_switches_and_rejects_unknown_scopes() {
    let (mut h, _) = app("scope", 1);
    h.app.ui.histogram = true;
    for id in ["waveform", "parade", "vectorscope", "zones", "histogram"] {
        ok(&mut h, "view.scope", json!({"kind": id}));
        assert_eq!(h.app.ui.scope, id);
        if matches!(id, "waveform" | "parade" | "vectorscope") {
            // built on the window's context before the UI pass, and paintable by the headless
            // screenshot (which runs the UI on a context of its own)
            let (_, kind, tex, _) = h.app.renderer.scope_tex.clone().unwrap_or_else(|| panic!("{id}: no scope texture"));
            assert_eq!(kind, id);
            assert!(h.app.renderer.cpu_textures().contains_key(&tex.id()), "{id}");
        }
    }
    err(&mut h, "view.scope", json!({"kind": "nope"}));
    assert_eq!(h.app.ui.scope, "histogram", "a bad scope changes nothing");
    assert!(h.app.renderer.main_scopes.is_some(), "the main render filled the scopes");
}

#[test]
fn samplers_add_read_rename_remove_and_validate() {
    let (mut h, _) = app("samples", 1);
    let r = ok(&mut h, "samples.add", json!({"x": 0.5, "y": 0.5}));
    assert_eq!(r["name"], "S1");
    ok(&mut h, "samples.add", json!({"x": 0.05, "y": 0.05, "name": "Edge"}));
    err(&mut h, "samples.add", json!({"x": 1.5, "y": 0.5}));
    err(&mut h, "samples.add", json!({"x": 0.5}));
    let list = ok(&mut h, "samples.list", json!({}));
    let rows = list["samples"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let rgb = row["rgbPct"].as_array().unwrap_or_else(|| panic!("a reading: {row}"));
        assert!(rgb.iter().all(|v| (0.0..=100.0).contains(&v.as_f64().unwrap())), "{row}");
        assert!(row["lab"][0].as_f64().is_some(), "{row}");
    }
    assert!(list["zones"].is_array(), "{list}");
    ok(&mut h, "samples.rename", json!({"index": 0, "name": "Mid"}));
    assert_eq!(h.app.ui.samples[0].name, "Mid");
    err(&mut h, "samples.rename", json!({"index": 9, "name": "x"}));
    ok(&mut h, "samples.remove", json!({"index": 1}));
    err(&mut h, "samples.remove", json!({"index": 1}));
    // the cap
    for _ in 0..crate::state::MAX_SAMPLES - 1 {
        ok(&mut h, "samples.add", json!({"x": 0.3, "y": 0.3}));
    }
    err(&mut h, "samples.add", json!({"x": 0.3, "y": 0.3}));
    ok(&mut h, "samples.clear", json!({}));
    assert!(h.app.ui.samples.is_empty());
}

#[test]
fn canvas_mat_and_frame_validate_their_values() {
    let (mut h, _) = app("canvas", 1);
    let r = ok(&mut h, "view.canvas", json!({"mat": true, "matPct": 10, "matColor": [250, 250, 250], "frame": true, "canvas": [30, 30, 30]}));
    assert_eq!(r["mat"], true, "{r}");
    let st = h.app.ui.canvas_style;
    assert!(st.mat && st.frame && st.canvas == Some([30, 30, 30]) && st.mat_pct == 10.0);
    err(&mut h, "view.canvas", json!({"matPct": 99}));
    err(&mut h, "view.canvas", json!({"canvas": [300, 0, 0]}));
    err(&mut h, "view.canvas", json!({"frameColor": [1, 2]}));
    assert_eq!(h.app.ui.canvas_style.mat_pct, 10.0, "a bad value changes nothing");
    ok(&mut h, "view.canvas", json!({"canvas": null}));
    assert_eq!(h.app.ui.canvas_style.canvas, None);
    ok(&mut h, "view.mat", json!({"on": false}));
    assert!(!h.app.ui.canvas_style.mat);
}

#[test]
fn imported_negatives_convert_in_the_background() {
    let (mut h, ids) = app("convert", 2);
    let ctx = h.view.ctx.clone();
    assert!(crate::import::convert_now(&mut h.app, &ctx, &ids), "a batch started");
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()), "the batch finished");
    for id in &ids {
        let d = h.app.session.develop_of(lightcraft_catalog::PhotoId(*id)).unwrap();
        assert!(d.negative.is_some(), "photo {id} converted");
    }
    assert_eq!(h.app.session.selection.active.map(|p| p.0), ids.first().copied(), "the first stays selected");
    assert!(!crate::import::convert_now(&mut h.app, &ctx, &[]), "nothing to convert");
}

#[test]
fn a_second_roll_waits_for_the_first_and_the_selection_stays() {
    let (mut h, ids) = app("queue", 3);
    ok(&mut h, "library.select", json!({"ids": [ids[2]]}));
    let ctx = h.view.ctx.clone();
    assert!(crate::import::convert_now(&mut h.app, &ctx, &ids[..1]), "the first batch started");
    assert_eq!(h.app.session.selection.active.map(|p| p.0), Some(ids[2]), "the selection is put back");
    // the next roll arrives while the first converts: it waits in the queue, then runs
    let library = h.app.session.library_gen;
    // a roll from a library no longer open is dropped, never applied to this one's ids
    h.app.neg_convert_queue.push_back((library.wrapping_add(1), vec![ids[2]]));
    h.app.neg_convert_queue.push_back((library, vec![ids[1], ids[1]]));
    if h.app.neg_batch.is_some() {
        assert!(!crate::import::drain_conversions(&mut h.app, &ctx), "one batch at a time");
        assert_eq!(h.app.neg_convert_queue.len(), 2, "still queued");
    }
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none() && h.app.neg_convert_queue.is_empty()), "the queue drained");
    assert!(h.step_until(SETTLE, |h| h.app.neg_batch.is_none()), "the second batch finished");
    for id in &ids[..2] {
        assert!(h.app.session.develop_of(lightcraft_catalog::PhotoId(*id)).unwrap().negative.is_some(), "photo {id} converted");
    }
    assert!(h.app.session.develop_of(lightcraft_catalog::PhotoId(ids[2])).unwrap().negative.is_none(), "the third was never asked for");
    assert_eq!(h.app.session.selection.active.map(|p| p.0), Some(ids[2]));
}

#[test]
fn bad_arguments_and_state_are_refused_or_clamped() {
    let (mut h, _) = app("args", 1);
    err(&mut h, "view.mat", json!({"on": "false"}));
    err(&mut h, "view.mat", json!({"on": null}));
    err(&mut h, "view.scope", json!({"kind": null}));
    err(&mut h, "view.scope", json!({"kind": 7}));
    err(&mut h, "view.sampler", json!({"on": 1}));
    err(&mut h, "view.canvas", json!({"frame": "yes"}));
    err(&mut h, "samples.add", json!({"x": 0.5, "y": 0.5, "name": 3}));
    ok(&mut h, "samples.add", json!({"x": 0.5, "y": 0.5}));
    err(&mut h, "samples.remove", json!({"index": -1}));
    err(&mut h, "samples.remove", json!({"index": 4294967296u64}));
    assert_eq!(h.app.ui.samples.len(), 1);
    // ui.set can't sneak in an unknown scope or too many / out-of-range samplers
    let many: Vec<Value> = (0..20).map(|i| json!({"name": format!("s{i}"), "x": 0.5, "y": 0.5})).collect();
    let r = h.request("ui.set", json!({"scope": "bogus", "samples": many}), T);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(h.app.ui.scope, "histogram");
    assert_eq!(h.app.ui.samples.len(), crate::state::MAX_SAMPLES);
    let r = h.request("ui.set", json!({"samples": [{"name": "far", "x": 7.0, "y": 0.5}]}), T);
    assert_eq!(r["ok"], true, "{r}");
    assert!(h.app.ui.samples.is_empty());
    // the sampler takes the photo's clicks: it brings the Edit panel back from Masking
    let r = h.request("ui.set", json!({"right": "masking"}), T);
    assert_eq!(r["ok"], true, "{r}");
    ok(&mut h, "view.sampler", json!({"on": true}));
    assert_eq!(h.app.ui.right, crate::state::RightPanel::Edit);
}

#[test]
fn readings_belong_to_the_photo_on_screen() {
    let (mut h, ids) = app("stale", 2);
    ok(&mut h, "samples.add", json!({"x": 0.5, "y": 0.5}));
    let a = ok(&mut h, "samples.list", json!({}));
    assert!(a["samples"][0]["rgbPct"].is_array(), "{a}");
    // the renderer forgets everything (another library): no reading from the old pixels
    h.app.renderer.forget_all();
    assert!(h.app.renderer.main_image.is_none() && h.app.renderer.scope_tex.is_none());
    let b = ok(&mut h, "samples.list", json!({}));
    assert!(b["samples"][0]["rgbPct"].is_null() || h.app.renderer.main_image.is_some(), "{b}");
    // another photo: the readings follow it, never the previous one's
    ok(&mut h, "library.select", json!({"ids": [ids[1]]}));
    let img = h.app.renderer.main_image_of(h.app.session.selection.active);
    let main = h.app.renderer.textures.get(&crate::render::Slot::Main).map(|t| t.photo.0);
    assert!(img.is_none() || main == Some(ids[1]), "a reading only for the photo the loupe shows");
}
