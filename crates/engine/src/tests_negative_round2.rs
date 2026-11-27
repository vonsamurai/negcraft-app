//! NegCraft fork: regression tests, second round (fork items 4, 5, 6, 2 and 1).
//! Each test fails without its fix. Scratch files go under `target/negcraft-tests`.

use lightcraft_catalog::PhotoId;
use lightcraft_develop::NegType;
use serde_json::{Value, json};

use crate::Session;
use crate::tests_negative::neg;
use crate::tests_negative_final::{library_of, positive_jpeg, tiff16};

/// The `done` entry of photo `id` in a batch result.
fn entry(r: &Value, id: PhotoId) -> Value {
    r["done"].as_array().unwrap().iter().find(|d| d["id"] == id.0).cloned().unwrap_or_else(|| panic!("{id:?} not done: {r}"))
}

fn srgb8(img: &lightcraft_raster::Rgb32f) -> Vec<u8> {
    use lightcraft_codecs::{ChromaSubsampling, EncodeImage, EncodeMeta, Samples};
    let px: Vec<u8> =
        img.data.iter().flat_map(|p| p.map(|v| (lightcraft_color::transfer::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8)).collect();
    lightcraft_codecs::encode_jpeg(
        &EncodeImage::new(img.width as u32, img.height as u32, 3, Samples::U8(&px)),
        95,
        ChromaSubsampling::S444,
        &EncodeMeta::default(),
    )
    .unwrap()
}

/// Patches of `w`×`h` cells: cell `k` (0..9) of the picture.
fn cells(w: usize, h: usize, f: impl Fn(usize) -> [f32; 3]) -> lightcraft_raster::Rgb32f {
    lightcraft_raster::Rgb32f::from_fn(w, h, |x, y| f(((x / (w / 8)) * 7 + (y / (h / 6)) * 3) % 9))
}

/// A colour negative scanned cropped to the picture: no rebate, every pixel through the orange mask.
fn cropped_colour_negative() -> lightcraft_raster::Rgb32f {
    let base = [0.85f32, 0.45, 0.25];
    cells(480, 320, |k| {
        let d = [0.3 + 0.12 * (k % 3) as f32, 0.4 + 0.1 * ((k / 3) % 3) as f32, 0.5 + 0.08 * (k % 4) as f32];
        [0, 1, 2].map(|c| base[c] * 10f32.powf(-d[c]))
    })
}

/// A B&W negative cropped to the picture: clear (neutral) film, densities 0.15 to 1.0 (no shadows).
fn cropped_bw_negative() -> lightcraft_raster::Rgb32f {
    cells(480, 320, |k| [0.8 * 10f32.powf(-(0.15 + 0.105 * k as f32)); 3])
}

/// A positive scan cropped to the picture: true blacks, whites and colours, no border.
fn cropped_positive() -> lightcraft_raster::Rgb32f {
    cells(480, 320, |k| match k {
        0 => [0.001, 0.001, 0.0012],
        1 => [0.85, 0.84, 0.8],
        k => [0.05 + 0.08 * (k % 4) as f32, 0.08 + 0.06 * ((k * 3) % 5) as f32, 0.04 + 0.07 * ((k * 2) % 5) as f32],
    })
}

/// A dim, low-contrast picture without a border, blacks or a mask: no evidence either way.
fn cropped_unknown() -> lightcraft_raster::Rgb32f {
    cells(480, 320, |k| [0.03 + 0.012 * k as f32; 3])
}

/// Item 4: with `type: auto`, a scan cropped to the picture (no rebate) is not a positive for
/// lack of a rebate. A colour negative (orange mask in the frame) and a B&W negative (inverted
/// histogram) are converted as negatives; a cropped positive with true blacks and a lab JPEG with
/// its black border stay positive scans; a scan with no evidence takes the Convert form's type,
/// Negative by default. Each entry says why.
#[test]
fn batch_types_unconverted_scans_by_evidence_not_by_a_missing_rebate() {
    let (mut s, ids, dir) = library_of(
        "round2-type",
        &[
            ("colour.tif", tiff16(&cropped_colour_negative())),
            ("colour.jpg", srgb8(&cropped_colour_negative())),
            ("bw.tif", tiff16(&cropped_bw_negative())),
            ("print.jpg", srgb8(&cropped_positive())),
            ("lab.jpg", positive_jpeg(480, 320)),
            ("dim.jpg", srgb8(&cropped_unknown())),
        ],
    );
    let all: Vec<u64> = ids.values().map(|i| i.0).collect();
    s.execute("library.select", &json!({"ids": all})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"wb": "neutral"})).unwrap();
    assert_eq!(r["errors"], json!([]), "{r}");
    let e = |name: &str| entry(&r, ids[name]);
    for name in ["colour.tif", "colour.jpg", "bw.tif"] {
        assert_eq!(e(name)["action"], "converted", "{name}: {}", e(name));
        assert_eq!(neg(&s, ids[name]).kind, NegType::Negative, "{name}");
    }
    assert_eq!(e("colour.tif")["evidence"], "orange mask in the frame");
    assert!(e("bw.tif")["evidence"].as_str().unwrap().starts_with("inverted histogram"), "{}", e("bw.tif"));
    for name in ["print.jpg", "lab.jpg"] {
        assert_eq!(e(name)["action"], "positive", "{name}: {}", e(name));
        assert_eq!(neg(&s, ids[name]).kind, NegType::EditOnly, "{name}");
    }
    assert_eq!(e("print.jpg")["evidence"], "true blacks in the frame");
    assert_eq!(e("lab.jpg")["evidence"], "border darker than the picture");
    // no evidence: the default (Negative)
    assert_eq!((e("dim.jpg")["action"].as_str(), neg(&s, ids["dim.jpg"]).kind), (Some("converted"), NegType::Negative), "{}", e("dim.jpg"));
    assert!(e("dim.jpg")["evidence"].as_str().unwrap().starts_with("unknown"), "{}", e("dim.jpg"));
    // no evidence and the Convert form says Positive: honoured; evidence still wins over the form
    s.execute("edit.undo", &json!({})).unwrap();
    s.execute("library.select", &json!({"ids": [ids["dim.jpg"].0, ids["colour.tif"].0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"wb": "neutral", "convert": {"type": "positive"}})).unwrap();
    assert_eq!(r["errors"], json!([]), "{r}");
    assert_eq!(neg(&s, ids["dim.jpg"]).kind, NegType::Positive, "{}", entry(&r, ids["dim.jpg"]));
    assert_eq!(neg(&s, ids["colour.tif"]).kind, NegType::Negative, "{}", entry(&r, ids["colour.tif"]));
    // an explicit type still decides
    s.execute("edit.undo", &json!({})).unwrap();
    s.execute("library.select", &json!({"ids": [ids["colour.tif"].0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"type": "positive"})).unwrap();
    assert_eq!(entry(&r, ids["colour.tif"])["action"], "positive");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 5: a photo already converted as Positive keeps its conversion (type, analysis, every
/// other setting); the batch only re-detects its frame and sets its WB, as for a converted negative.
#[test]
fn batch_keeps_a_positive_conversion_and_its_analysis() {
    let (mut s, ids, dir) = library_of("round2-positive", &[("slide.jpg", positive_jpeg(480, 320))]);
    let id = ids["slide.jpg"];
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({"type": "positive", "crop": false})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.brightness": 15}, "options": {"tone_profile": "lab-soft"}})).unwrap();
    let before = neg(&s, id);
    assert!(before.analysis.is_some());
    let r = s.execute("develop.negative.batchCropWb", &json!({"wb": "warm"})).unwrap();
    assert_eq!(r["errors"], json!([]), "{r}");
    assert_eq!(entry(&r, id)["action"], "recropped", "{r}");
    let n = neg(&s, id);
    assert_eq!(n.kind, NegType::Positive, "still a Positive conversion");
    assert!(n.analysis.is_some(), "its analysis is kept");
    assert_eq!(n.tone.wb, "warm");
    assert_eq!((n.tone.brightness, n.tone.extra.get("tone_profile")), (15.0, Some(&json!("lab-soft"))), "every other setting kept");
    let d = s.develop_of(id).unwrap();
    assert!(n.auto_crop && d.crop.geometry.rect.x0 > 0.05 && d.crop.geometry.rect.x1 < 0.95, "cropped to the frame: {:?}", d.crop.geometry);
    // it still renders through the converted source (the engine's positive path)
    let scan = crate::cmd::negative::scan_of(&s, id, &n).unwrap();
    crate::negmode::render_info(&scan, &n, &crate::negmode::convert_options(&n).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A horizontal 135 slide strip, 2400 × 800 (35 mm across), lit by `backlight`: KS holes in both
/// rebate bands show the bare light, the slide's rebate is dense, three neutral grey patches
/// (transmittance 0.2, 0.4, 0.6, centred at x = 0.25, 0.5, 0.75, y = 0.5) in a coloured scene.
fn slide_strip(backlight: [f32; 3]) -> lightcraft_raster::Rgb32f {
    let (w, h) = (2400usize, 800usize);
    let mm = h as f32 / 35.0;
    let (hole_l, hole_a, pitch) = (1.98 * mm, 2.79 * mm, 4.75 * mm);
    let band = |y: f32| (y - 2.9 * mm).abs() < hole_a / 2.0 || (y - (35.0 - 2.9) * mm).abs() < hole_a / 2.0;
    lightcraft_raster::Rgb32f::from_fn(w, h, |x, y| {
        let (xf, yf) = (x as f32, y as f32);
        let t: [f32; 3] = if yf < 6.0 * mm || yf > 29.0 * mm {
            let k = (xf / pitch).fract() * pitch;
            if band(yf) && k < hole_l { [1.0; 3] } else { [0.02; 3] }
        } else if (300..500).contains(&y) && [500usize, 1100, 1700].iter().any(|&x0| (x0..x0 + 200).contains(&x)) {
            [[0.2; 3], [0.4; 3], [0.6; 3]][(x - 500) / 600]
        } else {
            let k = ((x / 61) + (y / 47)) % 5;
            [0.15 + 0.12 * k as f32, 0.3 + 0.05 * ((k * 3) % 5) as f32, 0.2 + 0.1 * ((k * 2) % 5) as f32]
        };
        [0, 1, 2].map(|c| backlight[c] * t[c])
    })
}

/// Mean colour of the rendered (working-space) source around normalized point (u, v).
fn mean_at(img: &lightcraft_raster::Rgb32f, u: f64, v: f64) -> [f64; 3] {
    let (cx, cy) = ((u * img.width as f64) as usize, (v * img.height as f64) as usize);
    let r = img.width / 60;
    let mut acc = [0f64; 3];
    let mut n = 0.0;
    for y in cy - r..cy + r {
        for x in cx - r..cx + r {
            let p = img.get(x, y);
            for c in 0..3 {
                acc[c] += p[c] as f64;
            }
            n += 1.0;
        }
    }
    acc.map(|a| a / n)
}

/// Item 6: under sprocket WB the neutral picker reads the slide's pixels over the backlight, as
/// the render does: on a grey patch (already neutral under the sprocket light) it picks no
/// correction, and after the pick the patch still renders neutral.
#[test]
fn neutral_picker_under_sprocket_wb_reads_the_normalised_pixels() {
    let backlight = [0.9f32, 0.75, 0.55];
    let (mut s, ids, dir) = library_of("round2-picker", &[("slide.tif", tiff16(&slide_strip(backlight)))]);
    let id = ids["slide.tif"];
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({"type": "positive", "wb": "sprocket", "crop": false})).unwrap();
    let n = neg(&s, id);
    let scan = crate::cmd::negative::scan_of(&s, id, &n).unwrap();
    let info = crate::negmode::own_info(&scan, &n, &crate::negmode::convert_options(&n).unwrap()).unwrap();
    assert!(info.backlight_rgb.is_some() && info.wb_fallback.is_none(), "the holes' light is measured: {info:?}");
    let spread = |s: &Session| {
        let n = neg(s, id);
        let (img, _) = crate::negmode::develop(&scan, 1200, &n).unwrap();
        let m = mean_at(&img, 0.5, 0.5);
        (m[0].max(m[1]).max(m[2]) - m[0].min(m[1]).min(m[2])) / m.iter().sum::<f64>() * 3.0
    };
    let before = spread(&s);
    assert!(before < 0.02, "the grey renders neutral under the sprocket light: {before}");
    let r = s.execute("develop.negative.neutral", &json!({"x": 0.5, "y": 0.5})).unwrap();
    let (temp, tint) = (r["temp"].as_f64().unwrap(), r["tint"].as_f64().unwrap());
    let after = spread(&s);
    assert!(temp.abs() < 1.0 && tint.abs() < 1.0, "a neutral patch needs no correction: temp {temp}, tint {tint}");
    assert!(after < 0.02, "still neutral after the pick: {after} (temp {temp}, tint {tint})");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 1: the preset Update and a CLI save share one lock, the engine's (`<file>.lock`, taken
/// by every engine preset save), and the Update's revision check and write happen under it. A save
/// in progress elsewhere (the lock held for a moment) delays the Update, which then goes through; a
/// lock held throughout makes it busy, the file untouched; a CLI save waits for the same lock.
#[test]
fn preset_update_and_cli_saves_share_the_engines_lock() {
    let (name, bytes, _) = crate::tests_negative::synthetic_scans(480, 320).remove(0);
    let (mut s, _id, file) = crate::tests_negative::session_with_file("round2-preset", name, &bytes);
    let home = file.parent().unwrap().join("negcraft-home");
    let h = home.to_string_lossy().to_string();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.presetSave", &json!({"name": "Warm", "settings": ["tone"], "home": h})).unwrap();
    let preset_path = home.join("presets/user/Warm.json");
    let lock_path = home.join("presets/user/Warm.json.lock");
    let hold = |ms: u64| {
        let lock = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&lock_path).unwrap();
        lock.lock().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            drop(lock);
        })
    };
    // a save elsewhere holds the lock for 150 ms: the Update waits for it, then saves
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-hard"}})).unwrap();
    let t = hold(150);
    let u = s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap();
    t.join().unwrap();
    let saved: Value = serde_json::from_slice(&std::fs::read(&preset_path).unwrap()).unwrap();
    assert_eq!(saved["settings"]["tone_profile"], "lab-hard");
    assert_eq!(u["revision"].as_str().map(String::from), negative::settings::preset_revision(&preset_path));
    // held throughout: busy, nothing written; the engine's (CLI) save is refused the same way
    let t = hold(1500);
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-soft"}})).unwrap();
    let before = std::fs::read(&preset_path).unwrap();
    let e = s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap_err();
    assert!(e.to_string().contains("busy"), "{e}");
    let theirs: negative::settings::Preset = serde_json::from_slice(&before).unwrap();
    assert!(matches!(negative::settings::save_preset_in(&home, &theirs), Err(negative::Error::PresetBusy(_))), "a CLI save takes the same lock");
    assert_eq!(std::fs::read(&preset_path).unwrap(), before);
    t.join().unwrap();
    s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap();
    let saved: Value = serde_json::from_slice(&std::fs::read(&preset_path).unwrap()).unwrap();
    assert_eq!(saved["settings"]["tone_profile"], "lab-soft");
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

fn orientation(rotate_ccw: u32, confidence: f64, cue: &str, scores: [f64; 4]) -> negative::orient::Orientation {
    negative::orient::Orientation { rotate_ccw, confidence, cue: cue.into(), scores, faces: 0 }
}

/// Item 2: three sideways portraits (faces at 90°, confident) and an
/// upright landscape with no faces (the scene cue only, or nothing). The landscape is never turned
/// by the portraits' majority, with or without `rollPrior`, and stays flagged; the majority only
/// breaks a tie on a frame whose own faces allow that rotation, and only when asked for.
#[test]
fn auto_orient_never_turns_a_frame_without_its_own_evidence() {
    let portrait = orientation(90, 0.9, "faces", [0.0, 9.0, 0.0, 0.0]);
    // the scene cue leans upright but also scores the majority's rotation (the engine's own rule
    // would take that as evidence)
    let landscape = orientation(0, 0.2, "sky", [0.3, 0.2, 0.1, 0.25]);
    let blank = orientation(0, 0.0, "none", [0.0; 4]);
    // faces found both ways up, not confident: the majority may break this tie
    let tie = orientation(0, 0.0, "faces", [3.0, 3.0, 0.0, 0.0]);
    let upright = (false, 0u8);
    let frames: Vec<_> = [&portrait, &portrait, &portrait, &landscape, &blank, &tie].iter().map(|o| (Some((*o).clone()), upright)).collect();
    for roll_prior in [false, true] {
        let d = crate::cmd::negorient::decide(&frames, roll_prior);
        for i in 0..3 {
            let p = d[i].as_ref().unwrap();
            assert!(p.apply && p.orientation.rotate_ccw == 90, "portrait {i}: {p:?}");
        }
        for (i, what) in [(3, "landscape"), (4, "blank frame")] {
            let f = d[i].as_ref().unwrap();
            assert!(!f.apply && !f.orientation.confident(), "{what} (rollPrior {roll_prior}): {f:?}");
        }
        let t = d[5].as_ref().unwrap();
        assert_eq!((t.apply, t.orientation.rotate_ccw), (roll_prior, if roll_prior { 90 } else { 0 }), "tie (rollPrior {roll_prior}): {t:?}");
    }
    // a frame whose detection failed has no decision
    assert!(crate::cmd::negorient::decide(&[(None, upright)], true)[0].is_none());
}

/// Round-2 fix check on #1: Update read the preset, then its revision. A CLI save in between paired
/// the old preset's contents (which settings it holds) with the new file's revision, so the checked
/// save went through and dropped the CLI's change. Now the contents and the revision come from one
/// read under the preset lock: with the listed revision the Update refuses; without one it builds on
/// the CLI's file (its settings, values from the photo).
#[test]
fn preset_update_reads_contents_and_revision_together() {
    use negative::settings::Preset;
    let (name, bytes, _) = crate::tests_negative::synthetic_scans(480, 320).remove(0);
    let (mut s, _id, file) = crate::tests_negative::session_with_file("round2-preset-read", name, &bytes);
    let home = file.parent().unwrap().join("negcraft-home");
    let h = home.to_string_lossy().to_string();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.presetSave", &json!({"name": "Warm", "settings": ["tone"], "home": h})).unwrap();
    let preset_path = home.join("presets/user/Warm.json");
    let ours: Preset = serde_json::from_slice(&std::fs::read(&preset_path).unwrap()).unwrap();
    assert!(ours.settings.as_object().unwrap().len() > 2, "{}", ours.settings);
    // the CLI's save: the preset now holds two settings only
    let cli = {
        let (home, path) = (home.clone(), preset_path.clone());
        move || {
            let mut theirs: Preset = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            theirs.settings = json!({"tone_profile": "cinematic-log", "pre_saturation": 2.0});
            negative::settings::save_preset_in(&home, &theirs).unwrap();
        }
    };
    let key = home.clone();
    let hook = |f: Box<dyn FnOnce() + Send>| *crate::cmd::negpreset::AFTER_FIND.lock().unwrap() = Some((key.clone(), f));
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-hard"}})).unwrap();
    // 1: with the revision the panel listed, the CLI's save in between is refused, its file kept
    let listed = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
    let rev = listed["presets"].as_array().unwrap().iter().find(|p| p["preset"] == "user/Warm").unwrap()["revision"].as_str().unwrap().to_string();
    hook(Box::new(cli));
    let e = s.execute("develop.negative.presetUpdate", &json!({"home": h, "revision": rev})).unwrap_err();
    assert!(e.to_string().contains("changed on disk"), "{e}");
    let cli_bytes = std::fs::read(&preset_path).unwrap();
    assert_eq!(serde_json::from_slice::<Preset>(&cli_bytes).unwrap().settings["tone_profile"], "cinematic-log");
    // 2: without a listed revision, a CLI save in between: Update builds on the CLI's file
    hook(Box::new(move || {
        let path = preset_path.clone();
        let mut theirs: Preset = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        theirs.settings = json!({"tone_profile": "cinematic-log", "wb": "kodak"});
        negative::settings::save_preset_in(&home, &theirs).unwrap();
    }));
    let u = s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap();
    let path = file.parent().unwrap().join("negcraft-home/presets/user/Warm.json");
    let saved: Preset = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let keys: Vec<&String> = saved.settings.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["tone_profile", "wb"], "the CLI's settings, not the ones read before its save: {}", saved.settings);
    assert_eq!(saved.settings["tone_profile"], "lab-hard", "values from the photo");
    assert_eq!(u["revision"].as_str().map(String::from), negative::settings::preset_revision(&path));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}
