//! NegCraft fork: round 3 (a 163-frame B&W test roll: frames left sideways after Batch Crop + WB).
//! Engine D69/D70 picked up (F68), film scans oriented against the stored scan rather than the
//! camera's orientation tag (F69), Batch Crop + WB orienting by default (F70), conversion presets
//! switched to exactly the chosen look (F71). Each test fails
//! without its change. Scratch files go under `target/negcraft-tests`.

use std::path::PathBuf;

use lightcraft_catalog::PhotoId;
use lightcraft_geom::Orientation as Turn;
use serde_json::{Value, json};

use crate::Session;
use crate::cmd::negorient::{Decision, display_parts, settle, with_display};
use crate::tests_negative::{render, scratch, synthetic_negative};
use crate::tests_negative_final::library_of;

/// A three-sample LinearRaw (scanner) DNG of `img` (linear, 0..1) with orientation tag `o`.
fn tagged_dng(img: &lightcraft_raster::Rgb32f, o: Turn) -> Vec<u8> {
    let (w, h) = (img.width, img.height);
    let u16s: Vec<u16> = img.data.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)).collect();
    let raw = lightcraft_raw::RawImage {
        format: lightcraft_raw::RawFormat::Dng,
        width: w,
        height: h,
        cpp: 3,
        data: lightcraft_raw::RawData::U16(u16s),
        cfa: None,
        bits: 16,
        black: Default::default(),
        white: vec![65535.0; 3],
        active_area: lightcraft_raw::Rect::new(0, 0, w, h),
        crop: lightcraft_raw::Rect::new(0, 0, w, h),
        orientation: o,
        color: Default::default(),
        wb_multipliers: None,
        linearized: false,
        opcodes: Default::default(),
        metadata: Default::default(),
    };
    let opts =
        lightcraft_raw::dngwrite::DngWriteOptions { compression: lightcraft_raw::dngwrite::DngCompression::Uncompressed, ..Default::default() };
    lightcraft_raw::dngwrite::write_dng(&raw, &opts).unwrap()
}

fn entry(r: &Value, id: PhotoId) -> Value {
    r["done"].as_array().unwrap().iter().find(|d| d["id"] == id.0).cloned().unwrap_or_else(|| panic!("{id:?} not done: {r}"))
}

fn codes(v: &Value) -> Vec<String> {
    v["warnings"].as_array().unwrap().iter().filter_map(|w| w["code"].as_str().map(str::to_string)).collect()
}

fn diff(a: &lightcraft_raster::Rgba8, b: &lightcraft_raster::Rgba8) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let n = a.data.len() as f64 * 3.0;
    a.data.iter().zip(&b.data).map(|(p, q)| (0..3).map(|c| (p[c] as f64 - q[c] as f64).abs()).sum::<f64>()).sum::<f64>() / n
}

/// F69: a film scan whose camera tag says "turned 90°" while the data are stored upright. Before,
/// Auto Orient left an uncertain frame on top of the tag (sideways). Now it shows the scan as
/// stored (exactly what the same scan without the tag shows), says so, and is one undo step; a
/// frame the user had turned keeps the user's turn.
#[test]
fn an_uncertain_film_scan_shows_the_scan_as_stored_not_the_camera_tag() {
    let img = synthetic_negative(600, 400);
    let (mut s, ids, dir) =
        library_of("round3-stored", &[("tagged.dng", tagged_dng(&img, Turn::Rotate90)), ("plain.dng", tagged_dng(&img, Turn::Normal))]);
    let (tagged, plain) = (ids["tagged.dng"], ids["plain.dng"]);
    s.execute("library.select", &json!({"ids": [tagged.0, plain.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let edge = 300;
    let want = render(&mut s, plain, edge);
    let before = render(&mut s, tagged, edge);
    assert!(before.height > before.width && want.width > want.height, "the tag turns the display: {}×{}", before.width, before.height);
    let out = s.execute("develop.negative.autoOrient", &json!({})).unwrap();
    let t = entry(&out, tagged);
    assert!(codes(&t).contains(&"orientation_uncertain".to_string()), "{t}");
    assert_eq!(t["rotated"], 90, "back to the stored scan (counter-clockwise): {t}");
    assert!(t["warnings"].to_string().contains("shown as the scan is stored"), "{t}");
    let p = entry(&out, plain);
    assert_eq!(p["rotated"], 0, "{p}");
    let after = render(&mut s, tagged, edge);
    assert!(diff(&want, &after) < 2.0, "the stored scan: {}", diff(&want, &after));
    // Rotate and Flip still edit it; Undo takes the run back
    s.undo_step().unwrap();
    assert_eq!(s.develop_of(tagged).unwrap().orientation, Turn::Normal);
    // a frame the user turned is left as the user turned it
    s.execute("library.select", &json!({"ids": [tagged.0]})).unwrap();
    s.execute("photo.rotateLeft", &json!({})).unwrap();
    let mine = render(&mut s, tagged, edge);
    let out = s.execute("develop.negative.autoOrient", &json!({})).unwrap();
    let t = entry(&out, tagged);
    assert_eq!(t["rotated"], 0, "{t}");
    assert!(t["warnings"].to_string().contains("left as it is"), "{t}");
    assert!(diff(&mine, &render(&mut s, tagged, edge)) < 1.0);
    // the same through Batch Crop + WB (Auto Orient on by default, F70); the run that changed
    // nothing made no undo step, so one Undo takes back the user's turn
    s.undo_step().unwrap();
    assert_eq!(s.develop_of(tagged).unwrap().orientation, Turn::Normal);
    s.execute("library.select", &json!({"ids": [tagged.0, plain.0]})).unwrap();
    let out = s.execute("develop.negative.batchCropWb", &json!({})).unwrap();
    assert_eq!(entry(&out, tagged)["orientation"]["rotated"], 90, "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// F69: where a frame's rotation ends up, for every scan orientation and crop flip. The basis is
/// the stored scan (with the run's mirror); a decided turn is counted from it, whatever the tag; an
/// undecided film scan takes the basis unless the user had turned it; other photos stay.
#[test]
fn a_decided_turn_counts_from_the_stored_scan_whatever_the_tag() {
    let d = lightcraft_develop::DevelopSettings { negative: Some(Default::default()), ..Default::default() };
    let all = || [false, true].into_iter().flat_map(|f| (0..4u8).map(move |t| Turn::from_parts(f, t)));
    let o =
        |rotate_ccw: u32, confidence: f64| negative::orient::Orientation { rotate_ccw, confidence, cue: "faces".into(), scores: [0.0; 4], faces: 1 };
    for scan in all() {
        for (fh, fv) in [(false, false), (true, false), (false, true)] {
            for user in all() {
                let mut d = d.clone();
                d.orientation = user;
                (d.crop.flip_h, d.crop.flip_v) = (fh, fv);
                let m = display_parts(scan, &d).0;
                let basis = with_display(&d, scan, (m, 0));
                assert_eq!(display_parts(scan, &basis), (m, 0), "scan {scan:?} user {user:?} flips {fh} {fv}");
                for ccw in [0u32, 90, 180, 270] {
                    // every confident decision applies, upright too
                    let t = settle(&basis, &Decision { orientation: o(ccw, 0.9), apply: true }, true, true).unwrap();
                    // ccw counter-clockwise from the stored scan = (4 − ccw/90) clockwise quarter turns
                    assert_eq!(display_parts(scan, &t), (m, ((4 - ccw / 90) % 4) as u8), "scan {scan:?} user {user:?} flips {fh} {fv} ccw {ccw}");
                }
                let undecided = Decision { orientation: o(0, 0.2), apply: false };
                assert_eq!(settle(&basis, &undecided, true, false).map(|t| display_parts(scan, &t)), Some((m, 0)));
                assert!(settle(&basis, &undecided, true, true).is_none(), "the user's turn is kept");
                assert!(settle(&basis, &undecided, false, false).is_none(), "not a film scan: left as it is");
            }
        }
    }
}

/// F70: `develop.negative.batchCropWb` without parameters orients the frames it does (as ⌘⇧B and
/// the menu); `autoOrient: false` leaves the orientation alone.
#[test]
fn batch_crop_wb_orients_by_default() {
    let img = synthetic_negative(600, 400);
    let (mut s, ids, dir) = library_of("round3-batch", &[("neg.dng", tagged_dng(&img, Turn::Normal))]);
    let id = ids["neg.dng"];
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    let out = s.execute("develop.negative.batchCropWb", &json!({})).unwrap();
    let e = entry(&out, id);
    assert!(e["orientation"].is_object(), "Auto Orient ran: {e}");
    assert!(codes(&e).contains(&"orientation_uncertain".to_string()), "{e}");
    // one undo step for the batch and its Auto Orient
    s.undo_step().unwrap();
    assert!(s.develop_of(id).unwrap().negative.is_none());
    let out = s.execute("develop.negative.batchCropWb", &json!({"autoOrient": false})).unwrap();
    assert!(entry(&out, id).get("orientation").is_none(), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// F68 (engine D70, people cue): DSC_0228 of the test roll has people but no confident frontal face;
/// the engine turns it by the people found. Through the fork (a scratch copy, converted, Auto
/// Orient) the cue is `up` (the engine's D83 landmarks, first since O12) or `people`, and the frame is turned. Skipped without the scan or the YOLOX model
/// (`negcraft/assets/MODELS.md`; found as the engine finds it, `$NEGCRAFT_MODELS` or its source
/// tree).
#[test]
fn the_people_cue_turns_a_sideways_frame_without_a_face() {
    let src = PathBuf::from(
        std::env::var("NEGCRAFT_PEOPLE_NEF").unwrap_or_else(|_| format!("{}/DSC_0228.NEF", std::env::var("NEGCRAFT_FILM_DIR").unwrap_or_default())),
    );
    if !src.is_file() {
        eprintln!("skipped: {} not found (set NEGCRAFT_PEOPLE_NEF)", src.display());
        return;
    }
    let Some(_) = negative::person::PersonModel::shared() else {
        eprintln!("skipped: no person model at {}", negative::person::PersonModel::default_path().display());
        return;
    };
    let dir = scratch("round3-people");
    let copy = dir.join("DSC_0228.NEF");
    std::fs::copy(&src, &copy).unwrap();
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": [copy.to_string_lossy()]})).unwrap();
    let id = s.catalog.photos().next().unwrap().id;
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    let out = s.execute("develop.negative.convert", &json!({"autoOrient": true})).unwrap();
    let o = &out["converted"][0]["orientation"];
    // the engine's D83 landmarks (`up`) decide first now; the people cue when they find nothing
    assert!(o["orientation"]["cue"] == "up" || o["orientation"]["cue"] == "people", "{o}");
    assert!(o["orientation"]["rotate_ccw"] == 90 || o["orientation"]["rotate_ccw"] == 270, "{o}");
    assert!(!codes(o).contains(&"orientation_uncertain".to_string()), "{o}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// F71 (in the app: Rich → Are-Bure-Boke → Rich still looked like Are-Bure-Boke). Choosing a preset gives
/// exactly that preset's look: Are-Bure-Boke's B&W mode, clips, contrast, blacks, whites, grain and
/// vignette do not stay under Rich (A: Rich alone; B: Rich, Are-Bure-Boke, Rich; same settings, same
/// pixels). A value the user set before any preset (grain 30) comes back, an edit no preset touches
/// (exposure, made under Are-Bure-Boke) stays, and the frame, crop and orientation never move. Each
/// choice is one undo step that restores the settings before it exactly.
#[test]
fn switching_presets_gives_exactly_the_chosen_presets_look() {
    let img = synthetic_negative(600, 400);
    // one pixel apart, so the import keeps both (it skips a file it already has)
    let mut other = img.clone();
    other.data[0][0] *= 0.99;
    let (mut s, ids, dir) = library_of("round3-presets", &[("a.dng", tagged_dng(&img, Turn::Normal)), ("b.dng", tagged_dng(&other, Turn::Normal))]);
    let (a, b) = (ids["a.dng"], ids["b.dng"]);
    let home = dir.join("home");
    let h = home.to_string_lossy().to_string();
    let get = |s: &Session, id: PhotoId| s.develop_of(id).unwrap().to_json();
    let frame = |v: &Value| (v["crop"].clone(), v["negative"]["analysis"].clone(), v["orientation"].clone());
    let apply = |s: &mut Session, id: PhotoId, preset: &str| {
        s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
        s.execute("develop.negative.presetApply", &json!({"preset": preset, "home": h})).unwrap();
    };
    for id in [a, b] {
        s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
        s.execute("develop.negative.convert", &json!({"home": h})).unwrap();
        s.execute("develop.set", &json!({"control": "grain.amount", "value": 30.0})).unwrap();
    }
    let converted = get(&s, b);
    apply(&mut s, a, "negcraft/Rich");
    apply(&mut s, b, "negcraft/Rich");
    let after_rich = get(&s, b);
    apply(&mut s, b, "negcraft/Are-Bure-Boke");
    let are_bure_boke = get(&s, b);
    assert_eq!(are_bure_boke["negative"]["tone"]["mode"], "bw", "{}", are_bure_boke["negative"]["tone"]);
    assert_eq!(are_bure_boke["grain"]["amount"], 80.0);
    s.execute("develop.set", &json!({"control": "light.exposure", "value": 0.5})).unwrap();
    let before_rich = get(&s, b);
    apply(&mut s, b, "negcraft/Rich");
    let (va, vb) = (get(&s, a), get(&s, b));
    for k in ["mode", "blacks", "whites", "tone_contrast", "clip_lo", "clip_hi", "color_model", "tone_profile", "saturation_level", "look"] {
        assert_eq!(va["negative"]["tone"][k], vb["negative"]["tone"][k], "{k}: A {} B {}", va["negative"]["tone"], vb["negative"]["tone"]);
    }
    assert_eq!(va["negative"]["tone"], vb["negative"]["tone"]);
    assert_eq!(vb["grain"]["amount"], 30.0, "the user's own grain before any preset comes back");
    assert_eq!((&va["grain"], &va["vignette"]), (&vb["grain"], &vb["vignette"]));
    assert_eq!(vb["light"]["exposure"], 0.5, "an edit no preset touches stays");
    for v in [&after_rich, &are_bure_boke, &vb] {
        assert_eq!(frame(v), frame(&converted), "the frame, crop and orientation stay");
    }
    // same look as A, pixel for pixel (exposure aside)
    s.execute("library.select", &json!({"ids": [b.0]})).unwrap();
    s.execute("develop.set", &json!({"control": "light.exposure", "value": 0.0})).unwrap();
    let (ra, rb) = (render(&mut s, a, 300), render(&mut s, b, 300));
    assert!(diff(&ra, &rb) < 0.5, "B renders as A: {}", diff(&ra, &rb));
    // one undo step per choice, each restoring exactly what was before it
    s.undo_step().unwrap();
    s.undo_step().unwrap();
    assert_eq!(get(&s, b), before_rich, "undo of Rich");
    s.undo_step().unwrap();
    s.undo_step().unwrap();
    assert_eq!(get(&s, b), after_rich, "undo of Are-Bure-Boke");
    // Convert with a named preset switches the same way
    s.execute("develop.negative.convert", &json!({"preset": "negcraft/Are-Bure-Boke", "home": h})).unwrap();
    s.execute("develop.negative.convert", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    let vb = get(&s, b);
    assert_eq!(vb["negative"]["tone"], va["negative"]["tone"], "convert preset=Rich after Are-Bure-Boke");
    assert_eq!(vb["grain"]["amount"], 30.0);
    let _ = std::fs::remove_dir_all(&dir);
}
