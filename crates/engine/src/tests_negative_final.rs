//! NegCraft fork: regression tests for nine fork findings (1 to 9) and for the `app.export`
//! folder finding. Each test fails without its fix. Scratch files go under `target/negcraft-tests`.

use std::path::PathBuf;

use lightcraft_catalog::PhotoId;
use serde_json::json;

use crate::Session;
use crate::tests_negative::{render, scratch, session_with_file, synthetic_negative, synthetic_scans};

/// A three-sample LinearRaw (scanner) DNG of `img` (linear, 0..1) with colour tags `color`.
fn linear_dng(img: &lightcraft_raster::Rgb32f, color: lightcraft_raw::ColorData) -> Vec<u8> {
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
        orientation: Default::default(),
        color,
        wb_multipliers: None,
        linearized: false,
        opcodes: Default::default(),
        metadata: Default::default(),
    };
    let o = lightcraft_raw::dngwrite::DngWriteOptions { compression: lightcraft_raw::dngwrite::DngCompression::Uncompressed, ..Default::default() };
    lightcraft_raw::dngwrite::write_dng(&raw, &o).unwrap()
}

/// Mean of channel `c` of `img` over columns `x0..x1` and rows `y0..y1`.
fn band(img: &lightcraft_raster::Rgba8, [x0, x1, y0, y1]: [usize; 4], c: usize) -> f64 {
    let w = img.width;
    let (mut t, mut n) = (0.0, 0.0);
    for y in y0..y1 {
        for x in x0..x1 {
            t += img.data[y * w + x][c] as f64;
            n += 1.0;
        }
    }
    t / n
}

/// Finding 8: a scanner DNG's colour matrix can lift a positive's values past 1. The engine keeps
/// that headroom (`e7058b2`); the fork clipped it at 1 before analysis, so two reds the matrix
/// takes to 1.2 and 1.6 rendered alike even one stop down.
#[test]
fn dng_matrix_headroom_survives_until_the_output() {
    use lightcraft_color::{Mat3, SRGB};
    let (w, h) = (256usize, 128usize);
    // camera reds 0.6 (left) and 0.8 (right), brighter towards the bottom; the matrix doubles red,
    // so the bottom rows are past 1 on both sides
    let img = lightcraft_raster::Rgb32f::from_fn(w, h, |x, y| {
        let g = 0.4 + 0.6 * y as f32 / (h - 1) as f32;
        let red = if x < w / 2 { 0.6 } else { 0.8 };
        [red * g, 0.35 * g, 0.3 * g]
    });
    let color = lightcraft_raw::ColorData {
        illuminant: [21, 0],
        color_matrix: [Some(Mat3::diag(0.5, 1.0, 1.0).mul(&SRGB.from_xyz())), None],
        as_shot_neutral: Some([0.5, 1.0, 1.0]),
        ..Default::default()
    };
    let (mut s, id, file) = session_with_file("headroom", "slide.dng", &linear_dng(&img, color));
    s.execute("develop.negative.convert", &json!({"type": "positive", "crop": false})).unwrap();
    s.execute("develop.negative.set", &json!({"options": {"exposure": -1.0}})).unwrap();
    let out = render(&mut s, id, 256);
    let (ow, oh) = (out.width, out.height);
    let rows = [9 * oh / 10, oh - 2];
    let (l, r) = (band(&out, [ow / 8, 3 * ow / 8, rows[0], rows[1]], 0), band(&out, [5 * ow / 8, 7 * ow / 8, rows[0], rows[1]], 0));
    assert!(r > l + 8.0, "one stop down the two reds past 1 still differ: left {l:.1}, right {r:.1}");
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Whether photo `id`'s content facts in the library (size, dimensions, hash) are those of its file
/// on disk.
fn describes_its_file(s: &Session, id: PhotoId) -> Result<(), String> {
    let ph = s.catalog.photo(id).ok_or("gone")?;
    let lightcraft_catalog::Source::File { path } = &ph.source else { return Err("no file".into()) };
    let info = crate::import::probe_paths(s, std::slice::from_ref(path)).remove(0)?;
    let disk = (info.content_hash.clone(), info.file_size, info.width, info.height);
    let lib = (ph.content_hash.clone(), ph.file_size, ph.width, ph.height);
    if disk == lib { Ok(()) } else { Err(format!("library {lib:?}, disk {disk:?}")) }
}

/// Findings 1 to 3 (positive copies, "overwrite old copies"):
/// 1. scan.tif and scan.jpg in one folder (and a virtual copy) all name their copy
///    `scan-positive.tif`; overwriting from one of them must never replace another's copy.
/// 2. after an overwrite, Undo must not bring back the old file's hash and dimensions.
/// 3. an overwritten copy carries the original's film metadata as it is now.
#[test]
fn positive_copy_overwrite_is_owned_undoable_and_refreshed() {
    let dir = scratch("owned-copies");
    let scans = synthetic_scans(480, 320);
    let mut paths = Vec::new();
    for (name, bytes, _) in scans.iter().take(2) {
        std::fs::write(dir.join(name), bytes).unwrap();
        paths.push(dir.join(name).to_string_lossy().to_string());
    }
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": paths})).unwrap();
    let by_name = |s: &Session, n: &str| s.catalog.photos().find(|p| p.file_name == n).unwrap().id;
    let (tif, jpg) = (by_name(&s, "scan.tif"), by_name(&s, "scan.jpg"));
    s.execute("film.set", &json!({"ids": [tif.0], "filmStock": "Kodak Portra 400"})).unwrap();
    s.execute("develop.negative.convert", &json!({"ids": [tif.0, jpg.0]})).unwrap();
    let copy = |s: &mut Session, id: PhotoId, overwrite: bool| {
        let r = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0], "overwrite": overwrite})).unwrap();
        (PhotoId(r["copies"][0]["id"].as_u64().unwrap()), PathBuf::from(r["copies"][0]["path"].as_str().unwrap()), r["copies"][0]["replaced"] == true)
    };
    let brighten = |s: &mut Session, id: PhotoId, v: i32| {
        s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
        s.execute("develop.negative.set", &json!({"ids": [id.0], "values": {"negative.brightness": v}})).unwrap();
    };
    let (tif_copy, tif_path, _) = copy(&mut s, tif, false);
    assert_eq!(tif_path, dir.join("scan-positive.tif"));
    let tif_bytes = std::fs::read(&tif_path).unwrap();
    let tif_hash = s.catalog.photo(tif_copy).unwrap().content_hash.clone();
    // 1: the JPEG's conversion targets the same name, but that copy is the TIFF's: a copy of its own
    let (jpg_copy, jpg_path, replaced) = copy(&mut s, jpg, true);
    assert!(!replaced && jpg_copy != tif_copy, "the TIFF's copy was taken over");
    assert_eq!(jpg_path, dir.join("scan-positive-2.tif"));
    assert_eq!(std::fs::read(&tif_path).unwrap(), tif_bytes, "the TIFF's copy is untouched");
    assert_eq!(s.catalog.photo(tif_copy).unwrap().content_hash, tif_hash);
    // ... nor a virtual copy of the TIFF with its own conversion
    let v = s.execute("photo.virtualCopy", &json!({"ids": [tif.0]})).unwrap();
    let vc = PhotoId(v["ids"][0].as_u64().unwrap());
    brighten(&mut s, vc, 25);
    let (vc_copy, vc_path, replaced) = copy(&mut s, vc, true);
    assert!(!replaced && ![tif_copy, jpg_copy].contains(&vc_copy));
    assert_eq!(vc_path, dir.join("scan-positive-3.tif"));
    assert_eq!(std::fs::read(&tif_path).unwrap(), tif_bytes);
    // each still replaces its own copy, wherever its name landed
    brighten(&mut s, jpg, -15);
    let (again, again_path, replaced) = copy(&mut s, jpg, true);
    assert_eq!((again, again_path, replaced), (jpg_copy, jpg_path, true));
    // 3: the film metadata changed since the first copy; the overwritten copy has it as it is now
    s.execute("film.set", &json!({"ids": [tif.0], "filmStock": "Kodak Ektar 100"})).unwrap();
    s.execute("library.select", &json!({"ids": [tif_copy.0]})).unwrap();
    s.execute("develop.set", &json!({"control": "light.exposure", "value": 0.5})).unwrap();
    brighten(&mut s, tif, -20);
    let (ow, ow_path, replaced) = copy(&mut s, tif, true);
    assert_eq!((ow, &ow_path, replaced), (tif_copy, &tif_path, true));
    assert_ne!(std::fs::read(&tif_path).unwrap(), tif_bytes, "the file is the new render");
    let film = s.catalog.photo(tif_copy).unwrap().meta.film.clone();
    assert_eq!(film.get("film_stock").map(String::as_str), Some("Kodak Ektar 100"), "{film:?}");
    assert_eq!(film.get("image_status").map(String::as_str), Some("Positive Copy"));
    assert_eq!(s.catalog.photo(tif_copy).unwrap().develop.light.exposure, 0.0, "edits made on the old render are dropped");
    // the owner is the library's own business: not film metadata, not in the sidecar
    let info = s.execute("film.info", &json!({"id": tif_copy.0})).unwrap();
    assert!(info["film"].get("positive_copy_of").is_none(), "{info}");
    let xmp = crate::sidecar::sidecar_packet(s.catalog.photo(tif_copy).unwrap(), &s.catalog);
    assert!(!xmp.contains("positive_copy_of"), "{xmp}");
    // 2: the library describes the file on disk, and keeps doing so through every undo
    describes_its_file(&s, tif_copy).unwrap();
    for step in 0..8 {
        let Ok(label) = s.undo_step() else { break };
        if s.catalog.photo(tif_copy).is_some() {
            describes_its_file(&s, tif_copy).unwrap_or_else(|e| panic!("after undo {step} ({label}): {e}"));
        }
    }
    while s.redo_step().is_ok() {
        if s.catalog.photo(tif_copy).is_some() {
            describes_its_file(&s, tif_copy).unwrap_or_else(|e| panic!("after redo: {e}"));
        }
    }
    assert_eq!(s.catalog.photo(tif_copy).unwrap().meta.film.get("film_stock").map(String::as_str), Some("Kodak Ektar 100"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 9: a positive copy made by `app.export` (the positive copy export preset) ignored the
/// export's size, sharpening and watermark, and turned a 32-bit TIFF into a 16-bit one. Now the
/// export's options are carried, and what a copy can't be is refused.
#[test]
fn positive_copy_exports_carry_size_sharpening_and_watermark() {
    use crate::export::{ExportOptions, SharpenFor};
    let (name, bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, id, file) = session_with_file("copy-options", name, &bytes);
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let base = json!({"positiveCopy": true, "format": "tiff", "bitDepth": 16, "tiffCompression": "zip", "colorSpace": "srgb", "longEdge": 200});
    let with = |extra: serde_json::Value| {
        let mut p = base.clone();
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        ExportOptions::from_json(&p)
    };
    let made = |s: &mut Session, o: &ExportOptions| -> Result<(PhotoId, PathBuf), String> {
        let r = s.export_positive_copies(&[id], o, &json!({}))?;
        Ok((PhotoId(r["copies"][0]["id"].as_u64().unwrap()), PathBuf::from(r["files"][0].as_str().unwrap())))
    };
    // the long edge
    let (c1, p1) = made(&mut s, &with(json!({}))).unwrap();
    let ph = s.catalog.photo(c1).unwrap();
    assert_eq!(ph.width.max(ph.height), 200, "{}×{}", ph.width, ph.height);
    let d = lightcraft_codecs::decode(&std::fs::read(&p1).unwrap(), Default::default()).unwrap();
    assert_eq!(d.image.width.max(d.image.height), 200);
    // a watermark and output sharpening are in the file: each is a different copy, not "identical"
    let wm = with(json!({"watermark": {"text": "NegCraft", "size": 0.2, "opacity": 1.0}}));
    assert!(wm.watermark.is_some());
    let (c2, p2) = made(&mut s, &wm).unwrap();
    assert_ne!(c2, c1);
    assert_ne!(std::fs::read(&p2).unwrap(), std::fs::read(&p1).unwrap(), "the watermark is drawn");
    let sharp = with(json!({"sharpen": "screen", "sharpenAmount": "high"}));
    assert_eq!(sharp.sharpen, SharpenFor::Screen);
    let (c3, p3) = made(&mut s, &sharp).unwrap();
    assert!(![c1, c2].contains(&c3));
    assert_ne!(std::fs::read(&p3).unwrap(), std::fs::read(&p1).unwrap(), "the copy is sharpened");
    // what a positive copy can't be is refused, nothing written
    let before = s.catalog.photos().count();
    let e = made(&mut s, &with(json!({"bitDepth": 32}))).unwrap_err();
    assert!(e.contains("32-bit"), "{e}");
    let e = made(&mut s, &with(json!({"colorSpace": "displayP3"}))).unwrap_err();
    assert!(e.contains("sRGB, Adobe RGB or ProPhoto"), "{e}");
    assert_eq!(s.catalog.photos().count(), before);
    assert!(!file.with_file_name("scan-positive-4.tif").exists());
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Finding 4: preset Update wrote the photo's values over the preset file without looking at it
/// again, discarding a change the CLI (or another window) saved in the meantime. Now Update
/// refuses when the file is not the revision the caller listed, or changes while it updates, and
/// waits a bounded time for another window's lock.
#[test]
fn preset_update_never_discards_a_change_saved_elsewhere() {
    let (name, bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, _id, file) = session_with_file("preset-rev", name, &bytes);
    let home = file.parent().unwrap().join("negcraft-home");
    let h = home.to_string_lossy().to_string();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.presetSave", &json!({"name": "Warm", "settings": ["tone"], "home": h})).unwrap();
    let preset_path = home.join("presets/user/Warm.json");
    let listed = |s: &mut Session| {
        let l = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
        l["presets"].as_array().unwrap().iter().find(|p| p["preset"] == "user/Warm").unwrap()["revision"].as_str().unwrap().to_string()
    };
    let rev = listed(&mut s);
    let builtin = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
    assert!(builtin["presets"].as_array().unwrap().iter().any(|p| p["group"] == "negcraft" && p["revision"].is_null()), "built-ins have no file");
    // the CLI changes the preset (negcraft preset save), then the panel's Update comes with the
    // revision it listed: refused, the CLI's file kept
    let mut theirs: negative::settings::Preset = serde_json::from_slice(&std::fs::read(&preset_path).unwrap()).unwrap();
    theirs.settings["tone_profile"] = json!("cinematic-log");
    negative::settings::save_preset_in(&home, &theirs).unwrap();
    let cli_bytes = std::fs::read(&preset_path).unwrap();
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-hard"}})).unwrap();
    let e = s.execute("develop.negative.presetUpdate", &json!({"home": h, "revision": rev})).unwrap_err();
    assert!(e.to_string().contains("changed on disk"), "{e}");
    assert_eq!(std::fs::read(&preset_path).unwrap(), cli_bytes, "the CLI's change is kept");
    // listed again, the Update goes through
    let fresh = listed(&mut s);
    assert_ne!(fresh, rev);
    let u = s.execute("develop.negative.presetUpdate", &json!({"home": h, "revision": fresh})).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&preset_path).unwrap()).unwrap();
    assert_eq!(saved["settings"]["tone_profile"], "lab-hard");
    assert_eq!(u["revision"].as_str(), Some(listed(&mut s).as_str()));
    // another window holds the preset's lock: busy within a bounded time, nothing written
    let lock = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(home.join("presets/user/Warm.json.lock")).unwrap();
    lock.lock().unwrap();
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-soft"}})).unwrap();
    let before = std::fs::read(&preset_path).unwrap();
    let t = std::time::Instant::now();
    let e = s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap_err();
    assert!(e.to_string().contains("busy") && t.elapsed() < std::time::Duration::from_secs(3), "{e}");
    assert_eq!(std::fs::read(&preset_path).unwrap(), before);
    lock.unlock().unwrap();
    s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&preset_path).unwrap()).unwrap();
    assert_eq!(saved["settings"]["tone_profile"], "lab-soft");
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Finding 5: undoing a roll rename relabelled the photos back, but `rolls.json` kept the new
/// name, so the photos named a roll the library no longer had. Undo and redo now rename the
/// library entry too, under the roll library's lock, and a busy library fails the step (nothing
/// changed) instead of splitting photos and library.
#[test]
fn undoing_a_roll_rename_renames_the_library_entry() {
    let (mut s, ids, dir) = crate::tests_negative::session_with_roll("roll-undo");
    let all: Vec<u64> = ids.iter().map(|i| i.0).collect();
    let lib = dir.join("rolls.json").to_string_lossy().to_string();
    s.execute("library.select", &json!({"ids": all})).unwrap();
    s.execute("develop.negative.convert", &json!({"roll": true, "rollName": "Portra", "library": lib})).unwrap();
    let state = |s: &mut Session| {
        let r = s.execute("develop.negative.rolls", &json!({"library": lib})).unwrap();
        let rolls: Vec<String> = r["rolls"].as_array().unwrap().iter().map(|x| x["roll"].as_str().unwrap().to_string()).collect();
        let labels: Vec<String> = ids.iter().map(|id| crate::tests_negative::neg(s, *id).shared.unwrap().name).collect();
        (rolls, labels)
    };
    let three = |k: &str| vec![k.to_string(); 3];
    assert_eq!(state(&mut s), (vec!["user/Portra".to_string()], three("user/Portra")));
    s.execute("develop.negative.rollEdit", &json!({"roll": "user/Portra", "rename": "Portra 400", "library": lib})).unwrap();
    assert_eq!(state(&mut s), (vec!["user/Portra 400".to_string()], three("user/Portra 400")));
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(state(&mut s), (vec!["user/Portra".to_string()], three("user/Portra")), "undo renames the roll back in the library");
    s.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(state(&mut s), (vec!["user/Portra 400".to_string()], three("user/Portra 400")));
    // a group move, the same way
    s.execute("develop.negative.rollEdit", &json!({"roll": "user/Portra 400", "group": "kodak", "library": lib})).unwrap();
    assert_eq!(state(&mut s), (vec!["kodak/Portra 400".to_string()], three("kodak/Portra 400")));
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(state(&mut s), (vec!["user/Portra 400".to_string()], three("user/Portra 400")));
    // the library is busy (the CLI holds its lock): the undo fails promptly and changes nothing,
    // in the library or the photos; it works once the library is free
    let held = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(format!("{lib}.lock")).unwrap();
    held.lock().unwrap();
    let t = std::time::Instant::now();
    let e = s.execute("edit.undo", &json!({})).unwrap_err();
    assert!(e.to_string().contains("busy") && t.elapsed() < std::time::Duration::from_secs(3), "{e}");
    assert_eq!(state(&mut s), (vec!["user/Portra 400".to_string()], three("user/Portra 400")));
    held.unlock().unwrap();
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(state(&mut s), (vec!["user/Portra".to_string()], three("user/Portra")));
    // a roll made since under the old name: the redo is refused, both sides unchanged
    let mut lib_now = negative::roll::RollLibrary::load(std::path::Path::new(&lib)).unwrap();
    let mut other = lib_now.rolls[0].clone();
    other.name = "Portra 400".into();
    lib_now.put(other);
    lib_now.save(std::path::Path::new(&lib)).unwrap();
    let e = s.execute("edit.redo", &json!({})).unwrap_err();
    assert!(e.to_string().contains("exists"), "{e}");
    assert_eq!(state(&mut s).1, three("user/Portra"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A camera raw (an RGGB Bayer DNG) of `neg` (linear, white-balanced values) as a camera with
/// white-balance multipliers `wb` records it: each photosite is `neg / wb`, and `AsShotNeutral`
/// is `1 / wb`. Exposure 1/125 s, f/8, ISO 100. `frame` changes one corner photosite, so two
/// frames are different files.
fn camera_raw(neg: &lightcraft_raster::Rgb32f, wb: [f64; 3], frame: u16) -> Vec<u8> {
    let (w, h) = (neg.width, neg.height);
    let cfa = lightcraft_raw::Cfa::bayer("RGGB").unwrap();
    let data: Vec<u16> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let c = cfa.pattern[(y % 2) * 2 + x % 2] as usize;
            ((neg.data[i][c] as f64 / wb[c]).clamp(0.0, 1.0) * 65535.0 + 0.5) as u16 + if i == 0 { frame } else { 0 }
        })
        .collect();
    let raw = lightcraft_raw::RawImage {
        format: lightcraft_raw::RawFormat::Dng,
        width: w,
        height: h,
        cpp: 1,
        data: lightcraft_raw::RawData::U16(data),
        cfa: Some(cfa),
        bits: 16,
        black: Default::default(),
        white: vec![65535.0],
        active_area: lightcraft_raw::Rect::new(0, 0, w, h),
        crop: lightcraft_raw::Rect::new(0, 0, w, h),
        orientation: Default::default(),
        color: lightcraft_raw::ColorData {
            illuminant: [21, 0],
            color_matrix: [Some(lightcraft_color::SRGB.from_xyz()), None],
            as_shot_neutral: Some(wb.map(|v| 1.0 / v)),
            ..Default::default()
        },
        wb_multipliers: None,
        linearized: false,
        opcodes: Default::default(),
        metadata: lightcraft_meta::Metadata {
            make: Some("NegCraft".into()),
            model: Some("Synthetic Camera".into()),
            exposure_time: Some(1.0 / 125.0),
            f_number: Some(8.0),
            iso: Some(100),
            ..Default::default()
        },
    };
    let o = lightcraft_raw::dngwrite::DngWriteOptions { compression: lightcraft_raw::dngwrite::DngCompression::Uncompressed, ..Default::default() };
    lightcraft_raw::dngwrite::write_dng(&raw, &o).unwrap()
}

/// Findings 6 and 7 (Photo Merge of converted camera negatives): Match copied the master's
/// `source: camera` onto the merged LinearRaw DNG, which then could not be decoded (the merged
/// photo stayed unconverted); and the master's statistics are white-balanced (the engine balances
/// camera raws) while the merged DNG is unbalanced camera RGB. With a camera white balance of
/// [2, 1, 1.5] the merged conversion must render like the master's, not with a cast.
#[test]
fn merging_camera_negatives_reads_the_merged_dng_in_the_masters_domain() {
    let dir = scratch("merge-camera");
    let wb = [2.0, 1.0, 1.5];
    let neg = synthetic_negative(480, 320);
    let mut paths = Vec::new();
    for i in 0..2 {
        let p = dir.join(format!("NEG_{i}.dng"));
        std::fs::write(&p, camera_raw(&neg, wb, i)).unwrap();
        paths.push(p.to_string_lossy().to_string());
    }
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": paths})).unwrap();
    let mut ids: Vec<(String, PhotoId)> = s.catalog.photos().map(|p| (p.file_name.clone(), p.id)).collect();
    ids.sort();
    let (master, other) = (ids[0].1, ids[1].1);
    // Source set to Camera scan explicitly (the panel's Source menu)
    let r = s.execute("develop.negative.convert", &json!({"ids": [master.0], "source": "camera"})).unwrap();
    assert_eq!(r["converted"][0]["source"], "camera-raw", "{r}");
    assert_eq!(crate::tests_negative::neg(&s, master).source, lightcraft_develop::NegSource::Camera);
    let mn = crate::tests_negative::neg(&s, master);
    let scan = crate::cmd::negative::scan_of(&s, master, &mn).unwrap();
    let cw = scan.camera_wb().unwrap();
    assert!((cw[0] / cw[1] - 2.0).abs() < 0.05 && (cw[2] / cw[1] - 1.5).abs() < 0.05, "the engine balances with {cw:?}");
    let r = s.execute("merge.hdr", &json!({"ids": [master.0, other.0], "autoSettings": true})).unwrap();
    // 6: the conversion carries over
    assert_eq!(r["negative"]["matchedTo"], master.0, "{r}");
    let merged = PhotoId(r["id"].as_u64().unwrap());
    let n = crate::tests_negative::neg(&s, merged);
    assert!(n.changes_source() && n.analysis.is_some(), "{n:?}");
    assert_eq!(n.source, lightcraft_develop::NegSource::Auto, "the merged DNG keeps its own source");
    let g = n.source_gain.expect("the merged DNG is read with gains");
    assert!((g[0] / g[1] - 2.0).abs() < 0.05 && (g[2] / g[1] - 1.5).abs() < 0.05, "{g:?}");
    // 7: the same picture in the same domain renders like the master (no cast)
    let (a, b) = (crate::tests_negative::mean_rgb(&render(&mut s, master, 256)), crate::tests_negative::mean_rgb(&render(&mut s, merged, 256)));
    let worst = (0..3).map(|c| (a[c] - b[c]).abs()).fold(0.0, f64::max);
    assert!(worst < 8.0, "master {a:.1?} vs merged {b:.1?}");
    // one undo step takes the conversion off the merged photo, which then is a plain DNG again
    s.execute("library.select", &json!({"ids": [merged.0]})).unwrap();
    s.execute("edit.undo", &json!({})).unwrap();
    assert!(s.develop_of(merged).unwrap().negative.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------------------------ Batch Crop + WB

/// A 16-bit linear TIFF of `img`.
pub(crate) fn tiff16(img: &lightcraft_raster::Rgb32f) -> Vec<u8> {
    use lightcraft_codecs::{EncodeImage, EncodeMeta, Samples, TiffCompression};
    let u16s: Vec<u16> = img.data.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)).collect();
    lightcraft_codecs::encode_tiff(
        &EncodeImage::new(img.width as u32, img.height as u32, 3, Samples::U16(&u16s)),
        TiffCompression::None,
        &EncodeMeta::default(),
    )
    .unwrap()
}

/// A horizontal 135 colour negative strip, 2400 × 800 (35 mm across), lit by `backlight`: KS
/// sprocket holes in both rebate bands show the bare light, the film between them is the orange
/// base, and the picture between the bands is a negative (the engine test's slide strip, made a
/// negative).
pub(crate) fn negative_strip(backlight: [f32; 3]) -> lightcraft_raster::Rgb32f {
    let (w, h) = (2400usize, 800usize);
    let mm = h as f32 / 35.0;
    let (hole_l, hole_a, pitch) = (1.98 * mm, 2.79 * mm, 4.75 * mm);
    let base = [0.85f32, 0.45, 0.25];
    let band = |y: f32| (y - 2.9 * mm).abs() < hole_a / 2.0 || (y - (35.0 - 2.9) * mm).abs() < hole_a / 2.0;
    lightcraft_raster::Rgb32f::from_fn(w, h, |x, y| {
        let (xf, yf) = (x as f32, y as f32);
        let t: [f32; 3] = if yf < 6.0 * mm || yf > 29.0 * mm {
            let k = (xf / pitch).fract() * pitch;
            if band(yf) && k < hole_l { [1.0; 3] } else { base }
        } else {
            let k = ((x / 61) * 7 + (y / 47) * 3) % 9;
            let d = [0.3 + 0.12 * (k % 3) as f32, 0.4 + 0.1 * ((k / 3) % 3) as f32, 0.5 + 0.08 * (k % 4) as f32];
            [0, 1, 2].map(|c| base[c] * 10f32.powf(-d[c]))
        };
        [0, 1, 2].map(|c| backlight[c] * t[c])
    })
}

/// A lab positive scan (8-bit sRGB JPEG): a black border around a colourful picture, no mask.
pub(crate) fn positive_jpeg(w: usize, h: usize) -> Vec<u8> {
    use lightcraft_codecs::{ChromaSubsampling, EncodeImage, EncodeMeta, Samples};
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            if x < w / 12 || y < h / 12 || x >= w - w / 12 || y >= h - h / 12 {
                return [8u8, 8, 9];
            }
            let k = ((x / 23) + (y / 19)) % 5;
            [(60 + 35 * k) as u8, (90 + 20 * ((k * 3) % 5)) as u8, (70 + 30 * ((k * 2) % 5)) as u8]
        })
        .collect();
    lightcraft_codecs::encode_jpeg(&EncodeImage::new(w as u32, h as u32, 3, Samples::U8(&px)), 95, ChromaSubsampling::S444, &EncodeMeta::default())
        .unwrap()
}

/// A library with the files `files` imported; their ids by file name.
pub(crate) fn library_of(tag: &str, files: &[(&str, Vec<u8>)]) -> (Session, std::collections::HashMap<String, PhotoId>, PathBuf) {
    let dir = scratch(tag);
    let mut paths = Vec::new();
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
        paths.push(dir.join(name).to_string_lossy().to_string());
    }
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": paths})).unwrap();
    let ids = s.catalog.photos().map(|p| (p.file_name.clone(), p.id)).collect();
    (s, ids, dir)
}

/// Batch Crop + WB over a mixed selection: an unconverted camera negative is converted, a converted
/// one keeps its settings but gets the new frame and WB, a lab positive JPEG is cropped and given
/// LightCraft's WB without inversion; `match` copies the active photo's WB mode, Temp and Tint;
/// one Undo restores every photo.
#[test]
fn batch_crop_wb_handles_a_mixed_selection_in_one_undo_step() {
    let neg = synthetic_negative(480, 320);
    let (mut s, ids, dir) = library_of(
        "batch",
        &[
            ("fresh.dng", camera_raw(&neg, [2.0, 1.0, 1.5], 0)),
            ("done.dng", camera_raw(&neg, [2.0, 1.0, 1.5], 1)),
            ("lab.jpg", positive_jpeg(480, 320)),
        ],
    );
    let (fresh, done, lab) = (ids["fresh.dng"], ids["done.dng"], ids["lab.jpg"]);
    // the converted one: its own look, and a hand crop the batch replaces with the detected frame
    s.execute("develop.negative.convert", &json!({"ids": [done.0], "crop": false})).unwrap();
    s.execute("library.select", &json!({"ids": [done.0]})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.brightness": 20}, "options": {"tone_profile": "lab-hard"}})).unwrap();
    let before: Vec<_> = [fresh, done, lab].iter().map(|id| s.develop_of(*id).unwrap()).collect();
    let undo_depth = s.undo.len();
    s.execute("library.select", &json!({"ids": [fresh.0, done.0, lab.0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"wb": "warm"})).unwrap();
    assert_eq!(r["errors"], json!([]), "{r}");
    let action = |id: PhotoId| r["done"].as_array().unwrap().iter().find(|d| d["id"] == id.0).unwrap()["action"].as_str().unwrap().to_string();
    assert_eq!((action(fresh), action(done), action(lab)), ("converted".into(), "recropped".into(), "positive".into()));
    assert_eq!(s.undo.len(), undo_depth + 1, "one undo step");
    // the negatives: cropped to the frame, the WB set, the converted one's own settings kept
    for id in [fresh, done] {
        let d = s.develop_of(id).unwrap();
        let n = d.negative.as_ref().unwrap();
        assert_eq!(n.tone.wb, "warm");
        assert!(n.auto_crop && d.crop.geometry.rect.x0 > 0.05 && d.crop.geometry.rect.x1 < 0.95, "{:?}", d.crop.geometry);
    }
    let dn = crate::tests_negative::neg(&s, done);
    assert_eq!((dn.tone.brightness, dn.tone.extra.get("tone_profile")), (20.0, Some(&json!("lab-hard"))), "every other setting kept");
    // the positive: Edit Only (no inversion), cropped inside its black border, LightCraft's Auto WB
    let d = s.develop_of(lab).unwrap();
    assert_eq!(d.negative.as_ref().unwrap().kind, lightcraft_develop::NegType::EditOnly);
    assert!(d.crop.geometry.rect.x0 > 0.05 && d.crop.geometry.rect.x1 < 0.95, "{:?}", d.crop.geometry);
    assert_eq!(d.wb.mode, lightcraft_develop::WbMode::Auto);
    // one undo restores all three
    s.execute("edit.undo", &json!({})).unwrap();
    for (id, b) in [fresh, done, lab].iter().zip(&before) {
        assert_eq!(&s.develop_of(*id).unwrap(), b, "photo {id:?} restored");
    }
    // match: the active photo's film WB mode and Temp / Tint go to every target
    s.execute("develop.negative.convert", &json!({"ids": [done.0]})).unwrap();
    s.execute("library.select", &json!({"ids": [done.0]})).unwrap();
    s.execute("develop.negative.set", &json!({"wb": "kodak", "values": {"negative.temp": 12, "negative.tint": -7}})).unwrap();
    s.selection = crate::Selection { ids: vec![fresh, done], active: Some(done) };
    s.execute("develop.negative.batchCropWb", &json!({"wb": "match"})).unwrap();
    let f = crate::tests_negative::neg(&s, fresh);
    assert_eq!((f.tone.wb.as_str(), f.tone.temp, f.tone.tint), ("kodak", 12.0, -7.0));
    // bad parameters change nothing
    for bad in [json!({"wb": "sepia"}), json!({"crop": "maybe"}), json!({"choke": 90}), json!({"type": "slide"})] {
        assert!(s.execute("develop.negative.batchCropWb", &bad).is_err(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The batch's default WB is the sprocket light: on a strip whose holes show the bare light the
/// conversion balances on the base measured between the holes; on a holder scan (no holes) it
/// falls back to the film base, with the engine's warning.
#[test]
fn batch_crop_wb_defaults_to_sprocket_light_with_a_fallback_warning() {
    let backlight = [0.95f32, 0.9, 0.8];
    let (holder_name, holder_bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, ids, dir) = library_of("batch-sprocket", &[("strip.tif", tiff16(&negative_strip(backlight))), (holder_name, holder_bytes)]);
    let (strip, holder) = (ids["strip.tif"], ids[holder_name]);
    s.execute("library.select", &json!({"ids": [strip.0, holder.0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"type": "negative"})).unwrap();
    assert_eq!(r["errors"], json!([]), "{r}");
    let warnings = |id: PhotoId| r["done"].as_array().unwrap().iter().find(|d| d["id"] == id.0).unwrap()["warnings"].clone();
    let info = |s: &Session, id: PhotoId| {
        let n = crate::tests_negative::neg(s, id);
        let scan = crate::cmd::negative::scan_of(s, id, &n).unwrap();
        crate::negmode::own_info(&scan, &n, &crate::negmode::convert_options(&n).unwrap()).unwrap()
    };
    assert_eq!(crate::tests_negative::neg(&s, strip).tone.wb, "sprocket");
    let si = info(&s, strip);
    assert_eq!(si.base_source, "sprocket", "{si:?}");
    let bl = si.backlight_rgb.expect("the holes' light is measured");
    assert!((0..3).all(|c| (bl[c] - backlight[c] as f64).abs() < 0.03), "{bl:?}");
    assert!(!warnings(strip).to_string().contains("sprocket_wb_unavailable"), "{}", warnings(strip));
    // the holder scan: no holes, so the film base, and the warning says why
    let hi = info(&s, holder);
    assert_eq!(hi.wb_fallback, Some(negative::color::WbMode::Base));
    let w = warnings(holder);
    let w = w.as_array().unwrap().iter().find(|w| w["code"] == "sprocket_wb_unavailable").unwrap_or_else(|| panic!("{w}"));
    assert!(w["message"].as_str().unwrap().contains("no sprocket holes"), "{w}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Crop targets (F57): "Photo" crops to the picture, "Sprockets" to the film's full width with the
/// holes; switching re-crops from the stored analysis without analysing the tones again; a scan
/// without visible holes says so; one undo step per switch.
#[test]
fn crop_to_photo_or_sprockets_without_reanalysis() {
    let (holder_name, holder_bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, ids, dir) = library_of("crop-to", &[("strip.tif", tiff16(&negative_strip([0.95, 0.9, 0.8]))), (holder_name, holder_bytes)]);
    let (strip, holder) = (ids["strip.tif"], ids[holder_name]);
    s.execute("develop.negative.convert", &json!({"ids": [strip.0, holder.0]})).unwrap();
    let rect = |s: &Session, id: PhotoId| s.develop_of(id).unwrap().crop.geometry.rect;
    let photo = rect(&s, strip);
    // the photo lies inside the hole rows (they end 4.3 mm of 35 from each edge), as the engine's
    // photo mode trims a strip
    assert!(photo.y0 > 0.12 && photo.y1 < 0.88, "{photo:?}");
    let analysis = crate::tests_negative::neg(&s, strip).analysis;
    let r = s.execute("develop.negative.cropTo", &json!({"ids": [strip.0], "target": "sprockets"})).unwrap();
    let film = rect(&s, strip);
    assert!(film.y0 < 0.05 && film.y1 > 0.95, "the holes are in: {film:?}");
    assert!(!r.to_string().contains("sprockets_not_visible"), "{r}");
    let n = crate::tests_negative::neg(&s, strip);
    assert_eq!((n.analysis, n.crop_to.as_str()), (analysis, "sprockets"), "the analysis (the photo) is not redone");
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(rect(&s, strip), photo);
    // a holder scan has no holes: the warning
    let r = s.execute("develop.negative.cropTo", &json!({"ids": [holder.0], "target": "sprockets"})).unwrap();
    assert!(r.to_string().contains("sprockets_not_visible"), "{r}");
    // the batch takes the target too, and convert does
    s.execute("develop.negative.batchCropWb", &json!({"ids": [strip.0], "cropTo": "sprockets", "wb": "neutral"})).unwrap();
    assert!(rect(&s, strip).y0 < 0.05);
    assert!(s.execute("develop.negative.cropTo", &json!({"target": "film"})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// With `NEGCRAFT_CROP_SHOT=<nef>,<out.jpg>`: a scratch copy of the raw converted, rendered cropped
/// to the photo and to the sprockets, saved side by side (the integration screenshot). Skips
/// otherwise.
#[test]
fn crop_targets_screenshot_on_a_real_scan() {
    let Some((src, out)) =
        std::env::var("NEGCRAFT_CROP_SHOT").ok().and_then(|v| v.split_once(',').map(|(a, b)| (PathBuf::from(a), PathBuf::from(b))))
    else {
        eprintln!("skipped: NEGCRAFT_CROP_SHOT not set");
        return;
    };
    let dir = scratch("crop-shot");
    let copy = dir.join(src.file_name().unwrap());
    std::fs::copy(&src, &copy).unwrap();
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": [copy.to_string_lossy()]})).unwrap();
    let id = s.catalog.photos().next().unwrap().id;
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    let r = s.execute("develop.negative.convert", &json!({})).unwrap();
    eprintln!("photo: {}", r["converted"][0]["warnings"]);
    let a = render(&mut s, id, 1200);
    let r = s.execute("develop.negative.cropTo", &json!({"target": "sprockets"})).unwrap();
    eprintln!("sprockets: {}", r["done"][0]["warnings"]);
    let b = render(&mut s, id, 1200);
    let (w, h) = (a.width + 24 + b.width, a.height.max(b.height));
    let mut sheet = lightcraft_raster::Rgba8::new(w, h);
    for p in sheet.data.iter_mut() {
        *p = [30, 30, 30, 255];
    }
    for (img, x0) in [(&a, 0), (&b, a.width + 24)] {
        for y in 0..img.height {
            for x in 0..img.width {
                sheet.data[y * w + x0 + x] = img.data[y * img.width + x];
            }
        }
    }
    let rgb: Vec<u8> = sheet.data.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let jpg = lightcraft_codecs::encode_jpeg(
        &lightcraft_codecs::EncodeImage::new(w as u32, h as u32, 3, lightcraft_codecs::Samples::U8(&rgb)),
        90,
        lightcraft_codecs::ChromaSubsampling::S444,
        &lightcraft_codecs::EncodeMeta::default(),
    )
    .unwrap();
    std::fs::write(&out, jpg).unwrap();
    eprintln!("{}: photo {}×{}, sprockets {}×{}", out.display(), a.width, a.height, b.width, b.height);
    assert_eq!(std::fs::read(&src).unwrap(), std::fs::read(&copy).unwrap(), "the original is read-only");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Are-Bure-Boke (F58): the fork's built-in B&W preset loads by `preset=are-bure-boke` on convert, presetApply
/// and batchCropWb, sets the B&W colour model and its host block (LightCraft grain and vignette),
/// and each run is one undo step.
#[test]
fn are_bure_boke_preset_applies_bw_and_host_grain_and_is_undoable() {
    let neg = synthetic_negative(360, 240);
    let (mut s, ids, dir) =
        library_of("are-bure-boke", &[("a.dng", camera_raw(&neg, [2.0, 1.0, 1.5], 0)), ("b.dng", camera_raw(&neg, [2.0, 1.0, 1.5], 1))]);
    let home = dir.join("home");
    let h = home.to_string_lossy().to_string();
    let (a, b) = (ids["a.dng"], ids["b.dng"]);
    // listed with the starters, as a B&W preset with its host block
    let list = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
    let m = list["presets"].as_array().unwrap().iter().find(|q| q["preset"] == "negcraft/Are-Bure-Boke").expect("Are-Bure-Boke is listed").clone();
    assert_eq!(m["bw"], true);
    assert_eq!(m["settings"]["color_model"], "bw");
    // the engine's tone-only starter of the same name, unchanged
    assert_eq!(m["settings"]["tone_profile"], "lab-hard");
    assert_eq!(m["settings"]["clip_lo"], 12.0);
    assert_eq!(m["settings"]["blacks"], -85.0);
    assert!(m["settings"]["host"]["grain"]["amount"].as_f64().unwrap() > 40.0);
    // convert with preset=are-bure-boke (any case)
    s.execute("library.select", &json!({"ids": [a.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({"preset": "are-bure-boke", "home": h})).unwrap();
    let d = s.develop_of(a).unwrap();
    let n = d.negative.as_ref().unwrap();
    assert_eq!(n.preset.as_deref(), Some("negcraft/Are-Bure-Boke"));
    assert_eq!(n.tone.extra.get("color_model").and_then(|v| v.as_str()), Some("bw"));
    assert_eq!(n.tone.mode, lightcraft_develop::NegMode::Bw);
    assert!(d.grain.amount > 40.0 && d.grain.size > 50.0 && d.grain.roughness > 50.0, "host grain: {:?}", d.grain);
    assert!(d.vignette.amount < 0.0, "a mild vignette: {:?}", d.vignette);
    let img = render(&mut s, a, 200);
    let spread = img.data.iter().map(|p| p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2])).max().unwrap();
    assert!(spread <= 1, "B&W output (channel spread {spread})");
    // the current preset is not marked modified
    let cur = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
    assert_eq!(cur["current"]["modified"], false, "{}", cur["current"]);
    s.undo_step().unwrap();
    let d = s.develop_of(a).unwrap();
    assert!(d.negative.is_none() && d.grain.amount == 0.0 && d.vignette.amount == 0.0, "one undo removes the conversion and the grain");
    // presetApply on a colour conversion: B&W plus grain, one undo back to colour without grain
    s.execute("develop.negative.convert", &json!({"ids": [b.0]})).unwrap();
    s.execute("library.select", &json!({"ids": [b.0]})).unwrap();
    s.execute("develop.negative.presetApply", &json!({"preset": "Are-Bure-Boke", "home": h})).unwrap();
    assert!(s.develop_of(b).unwrap().grain.amount > 40.0);
    s.undo_step().unwrap();
    let d = s.develop_of(b).unwrap();
    assert_eq!(d.grain.amount, 0.0);
    assert_ne!(d.negative.as_ref().unwrap().preset.as_deref(), Some("negcraft/Are-Bure-Boke"));
    // batchCropWb preset=are-bure-boke: the converted frame gets the preset, the batch's WB wins
    s.execute("library.select", &json!({"ids": [a.0, b.0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"preset": "are-bure-boke", "wb": "neutral", "home": h})).unwrap();
    assert_eq!(r["done"].as_array().unwrap().len(), 2, "{r}");
    for id in [a, b] {
        let d = s.develop_of(id).unwrap();
        let n = d.negative.as_ref().unwrap();
        assert_eq!(n.preset.as_deref(), Some("negcraft/Are-Bure-Boke"));
        assert_eq!(n.tone.wb, "neutral");
        assert!(d.grain.amount > 40.0);
    }
    s.undo_step().unwrap();
    assert!(s.develop_of(a).unwrap().negative.is_none(), "one undo step for the batch");
    assert_eq!(s.develop_of(b).unwrap().grain.amount, 0.0);
    // an unknown preset is refused before anything changes
    assert!(s.execute("develop.negative.batchCropWb", &json!({"preset": "nope", "home": h})).is_err());
    // it can be the default for B&W film
    let r = s.execute("develop.negative.presetDefault", &json!({"preset": "are-bure-boke", "home": h})).unwrap();
    assert_eq!(r["defaults"]["bw"], "negcraft/Are-Bure-Boke");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Luminance shares of an 8-bit render: below 3 % and above 97 %.
fn clip_shares(img: &lightcraft_raster::Rgba8) -> (f64, f64) {
    let (mut lo, mut hi) = (0usize, 0usize);
    for p in &img.data {
        let y = (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.0;
        lo += (y < 0.03) as usize;
        hi += (y > 0.97) as usize;
    }
    let n = img.data.len().max(1) as f64;
    (lo as f64 / n, hi as f64 / n)
}

fn blit(sheet: &mut lightcraft_raster::Rgba8, img: &lightcraft_raster::Rgba8, x0: usize, y0: usize) {
    for y in 0..img.height.min(sheet.height.saturating_sub(y0)) {
        for x in 0..img.width.min(sheet.width.saturating_sub(x0)) {
            sheet.data[(y0 + y) * sheet.width + x0 + x] = img.data[y * img.width + x];
        }
    }
}

/// Are-Bure-Boke tuning on real scans (NEGCRAFT_AREBURE=<out.jpg>, frames in NEGCRAFT_AREBURE_FRAMES,
/// comma-separated, copied to scratch first): prints each frame's shares below 3 % and above 97 %
/// and writes a before (default B&W) / after (Are-Bure-Boke) sheet with a 100 % crop of the last frame.
#[test]
fn are_bure_boke_tuning_sheet_on_real_scans() {
    let (Ok(out), Ok(frames)) = (std::env::var("NEGCRAFT_AREBURE"), std::env::var("NEGCRAFT_AREBURE_FRAMES")) else {
        eprintln!("skipped: NEGCRAFT_AREBURE / NEGCRAFT_AREBURE_FRAMES not set");
        return;
    };
    let dir = scratch("are-bure-boke-tune");
    let home = dir.join("home").to_string_lossy().to_string();
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    let srcs: Vec<PathBuf> = frames.split(',').map(PathBuf::from).collect();
    let mut copies = Vec::new();
    for src in &srcs {
        let copy = dir.join(src.file_name().unwrap());
        std::fs::copy(src, &copy).unwrap();
        s.execute("library.import", &json!({"paths": [copy.to_string_lossy()]})).unwrap();
        copies.push(copy);
    }
    let ids: Vec<PhotoId> =
        copies.iter().map(|c| s.catalog.photos().find(|p| p.file_name == c.file_name().unwrap().to_string_lossy()).unwrap().id).collect();
    let edge = 560;
    let mut pairs = Vec::new();
    let (mut sum_lo, mut sum_hi) = (0.0, 0.0);
    for (src, id) in srcs.iter().zip(&ids) {
        s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
        s.execute("develop.negative.convert", &json!({"mode": "bw", "home": home})).unwrap();
        let before = render(&mut s, *id, edge);
        let (blo, bhi) = clip_shares(&render(&mut s, *id, 1600));
        s.execute("develop.negative.presetApply", &json!({"preset": "are-bure-boke", "home": home})).unwrap();
        // tuning overrides (engine options), when given
        if let Some(o) = std::env::var("NEGCRAFT_AREBURE_OPTS").ok().and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok()) {
            s.execute("develop.negative.set", &json!({"options": o})).unwrap();
        }
        if let Some(v) = std::env::var("NEGCRAFT_AREBURE_HOST").ok().and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok()) {
            s.execute("develop.set", &json!({"values": v})).unwrap();
        }
        let after = render(&mut s, *id, edge);
        let big = render(&mut s, *id, 1600);
        let (lo, hi) = clip_shares(&big);
        // the same inside a 4 % margin: without the film edge or holder a crop may keep
        let (mx, my) = (big.width * 4 / 100, big.height * 4 / 100);
        let mut inner = lightcraft_raster::Rgba8::new(big.width - 2 * mx, big.height - 2 * my);
        for y in 0..inner.height {
            for x in 0..inner.width {
                inner.data[y * inner.width + x] = big.data[(my + y) * big.width + mx + x];
            }
        }
        let (ilo, ihi) = clip_shares(&inner);
        eprintln!("  inside a 4 % margin: below 3 % {:.1} %, above 97 % {:.1} %", ilo * 100.0, ihi * 100.0);
        eprintln!("  before: below 3 % {:.1} %, above 97 % {:.1} %", blo * 100.0, bhi * 100.0);
        sum_lo += lo;
        sum_hi += hi;
        eprintln!("{}: below 3 % {:.1} %, above 97 % {:.1} %", src.file_name().unwrap().to_string_lossy(), lo * 100.0, hi * 100.0);
        pairs.push((before, after));
    }
    let k = ids.len().max(1) as f64;
    eprintln!("mean: below 3 % {:.1} %, above 97 % {:.1} %", sum_lo / k * 100.0, sum_hi / k * 100.0);
    // a 100 % crop of the last frame: the grain at full size
    let last = *ids.last().unwrap();
    let full = render(&mut s, last, 6000);
    let (cw, ch) = (2 * edge + 16, 420);
    let mut crop = lightcraft_raster::Rgba8::new(cw.min(full.width), ch.min(full.height));
    let (ox, oy) = ((full.width - crop.width) / 2, (full.height - crop.height) / 2);
    for y in 0..crop.height {
        for x in 0..crop.width {
            crop.data[y * crop.width + x] = full.data[(oy + y) * full.width + ox + x];
        }
    }
    if let Ok(p) = std::env::var("NEGCRAFT_AREBURE_CROP") {
        let rgb: Vec<u8> = crop.data.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let enc = lightcraft_codecs::EncodeImage::new(crop.width as u32, crop.height as u32, 3, lightcraft_codecs::Samples::U8(&rgb));
        let jpg =
            lightcraft_codecs::encode_jpeg(&enc, 92, lightcraft_codecs::ChromaSubsampling::S444, &lightcraft_codecs::EncodeMeta::default()).unwrap();
        std::fs::write(p, jpg).unwrap();
    }
    let row_h = pairs.iter().map(|(a, b)| a.height.max(b.height)).max().unwrap_or(0);
    let (w, h) = (2 * edge + 16 + 32, pairs.len() * (row_h + 16) + crop.height + 48);
    let mut sheet = lightcraft_raster::Rgba8::new(w, h);
    for p in sheet.data.iter_mut() {
        *p = [40, 40, 40, 255];
    }
    for (i, (a, b)) in pairs.iter().enumerate() {
        let y = 16 + i * (row_h + 16);
        blit(&mut sheet, a, 16, y);
        blit(&mut sheet, b, 16 + edge + 16, y);
    }
    blit(&mut sheet, &crop, 16, 16 + pairs.len() * (row_h + 16) + 16);
    let rgb: Vec<u8> = sheet.data.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let jpg = lightcraft_codecs::encode_jpeg(
        &lightcraft_codecs::EncodeImage::new(w as u32, h as u32, 3, lightcraft_codecs::Samples::U8(&rgb)),
        92,
        lightcraft_codecs::ChromaSubsampling::S444,
        &lightcraft_codecs::EncodeMeta::default(),
    )
    .unwrap();
    std::fs::write(&out, jpg).unwrap();
    eprintln!("{out}: {w}×{h}, 100 % crop {}×{} of a {}×{} render", crop.width, crop.height, full.width, full.height);
    for (src, copy) in srcs.iter().zip(&copies) {
        assert_eq!(std::fs::read(src).unwrap(), std::fs::read(copy).unwrap(), "the original is read-only");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A colour-negative strip with edge print between the top hole row and the film edge (the engine's
/// `strip_with_print` test strip, at twice its size so the half-size scan the fork reads keeps the
/// letters legible): `text` in our stroke letters, mirrored or not.
fn strip_with_print(text: &str, mirrored: bool) -> lightcraft_raster::Rgb32f {
    const MM: f32 = 28.0;
    let (w, h) = (3000usize, 1140usize);
    let film = (80.0f32, 80.0 + 35.0 * MM);
    let base = [0.8f32, 0.45, 0.25];
    let light = [0.95f32, 0.93, 0.9];
    let rows = [(film.0 + 2.0 * MM, film.0 + 4.79 * MM), (film.1 - 4.79 * MM, film.1 - 2.0 * MM)];
    let (ch, cw, gap) = ((1.4 * MM) as usize, (1.0 * MM) as usize, (0.4 * MM) as usize);
    let y0 = (film.0 + 0.3 * MM) as usize;
    let mut ink = vec![0f32; w * h];
    let mut x = 120usize;
    for _ in 0..4 {
        for c in text.chars() {
            if c != ' ' {
                let g = negative::edgeprint::draw_char(c, cw, ch, 0.24);
                for gy in 0..ch {
                    for gx in 0..cw {
                        ink[(y0 + gy) * w + x + gx] = g[gy * cw + gx];
                    }
                }
            }
            x += cw + gap;
        }
        x += 4 * cw;
    }
    if mirrored {
        for y in 0..h {
            ink[y * w..(y + 1) * w].reverse();
        }
    }
    let (img0, img1) = (film.0 + 5.5 * MM, film.0 + 29.5 * MM);
    lightcraft_raster::Rgb32f::from_fn(w, h, |x, y| {
        let (xf, yf) = (x as f32, y as f32);
        if yf < film.0 || yf >= film.1 {
            return [0.002; 3];
        }
        let hole = rows.iter().any(|&(a, b)| yf >= a && yf < b) && (xf / (4.75 * MM)).fract() * 4.75 < 1.98;
        if hole {
            return light;
        }
        let d0 = 0.9 * ink[y * w + x];
        let k = ((x / 46) * 7 + (y / 38) * 3) % 9;
        let d = if yf >= img0 && yf < img1 && (120..2880).contains(&x) {
            [0.4 + 0.15 * (k % 3) as f32, 0.5 + 0.12 * ((k / 3) % 3) as f32, 0.6 + 0.1 * (k % 4) as f32]
        } else {
            [d0; 3]
        };
        [0, 1, 2].map(|c| base[c] * 10f32.powf(-d[c]))
    })
}

/// Mean absolute difference of two equally sized renders, 0..255.
fn diff(a: &lightcraft_raster::Rgba8, b: &lightcraft_raster::Rgba8) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let t: f64 = a.data.iter().zip(&b.data).map(|(p, q)| (0..3).map(|c| (p[c] as f64 - q[c] as f64).abs()).sum::<f64>()).sum();
    t / (a.data.len() * 3).max(1) as f64
}

fn mirror_x(img: &lightcraft_raster::Rgba8) -> lightcraft_raster::Rgba8 {
    let mut o = img.clone();
    for y in 0..img.height {
        o.data[y * img.width..(y + 1) * img.width].reverse();
    }
    o
}

fn rot_ccw90(img: &lightcraft_raster::Rgba8) -> lightcraft_raster::Rgba8 {
    let (w, h) = (img.width, img.height);
    let mut o = lightcraft_raster::Rgba8::new(h, w);
    for y in 0..h {
        for x in 0..w {
            // (x, y) → (y, w − 1 − x)
            o.data[(w - 1 - x) * h + y] = img.data[y * w + x];
        }
    }
    o
}

/// Auto Orient's flip (F59): a strip whose edge print reads mirrored is mirrored back through
/// LightCraft's orientation, one that reads correctly is left, one without edge print is flagged
/// `flip_unknown`; a manual Flip on a correct strip is undone; the run is one undo step; Convert
/// and Batch Crop + WB with autoOrient fold it into their own step.
#[test]
fn auto_orient_flips_by_the_edge_print_in_one_undo_step() {
    let (mut s, ids, dir) = library_of(
        "orient-flip",
        &[
            ("mirrored.tif", tiff16(&strip_with_print("FP4R7 2L5J", true))),
            ("right.tif", tiff16(&strip_with_print("FP4R7 2L5J", false))),
            ("plain.tif", tiff16(&synthetic_negative(600, 400))),
        ],
    );
    let (m, r, plain) = (ids["mirrored.tif"], ids["right.tif"], ids["plain.tif"]);
    // an unconverted photo is refused
    s.execute("library.select", &json!({"ids": [m.0]})).unwrap();
    assert!(s.execute("develop.negative.autoOrient", &json!({})).is_err());
    s.execute("library.select", &json!({"ids": [m.0, r.0, plain.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let before = render(&mut s, m, 400);
    let out = s.execute("develop.negative.autoOrient", &json!({})).unwrap();
    let by = |id: PhotoId| out["done"].as_array().unwrap().iter().find(|d| d["id"] == id.0).unwrap().clone();
    assert_eq!(by(m)["flipped"], true, "{}", by(m));
    assert_eq!(by(r)["flipped"], false, "{}", by(r));
    assert_eq!(by(plain)["flipped"], false);
    let codes = |v: &serde_json::Value| v["warnings"].as_array().unwrap().iter().map(|w| w["code"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(codes(&by(plain)).contains(&"flip_unknown".to_string()), "{}", by(plain));
    // no faces: the rotation is uncertain and left as it is
    assert!(codes(&by(m)).contains(&"orientation_uncertain".to_string()));
    assert_eq!(by(m)["rotated"], 0);
    // the display is the mirror image of what it was, and Flip / Rotate still edit it
    let after = render(&mut s, m, 400);
    assert!(diff(&mirror_x(&before), &after) < 2.0, "mirrored display: {}", diff(&mirror_x(&before), &after));
    assert!(crate::negmode::mirrors(s.develop_of(m).unwrap().orientation));
    assert_eq!(s.develop_of(r).unwrap().orientation, lightcraft_geom::Orientation::Normal);
    // one undo step
    s.undo_step().unwrap();
    assert_eq!(s.develop_of(m).unwrap().orientation, lightcraft_geom::Orientation::Normal);
    assert!(diff(&before, &render(&mut s, m, 400)) < 1.0);
    // a manual Flip is the user's: kept (orientation_kept), even on a strip that reads correctly
    s.execute("library.select", &json!({"ids": [r.0]})).unwrap();
    s.execute("photo.flipHorizontal", &json!({})).unwrap();
    let flipped = s.develop_of(r).unwrap().orientation;
    let out = s.execute("develop.negative.autoOrient", &json!({"rotate": false})).unwrap();
    assert_eq!(out["done"][0]["flipped"], false, "{out}");
    assert!(codes(&out["done"][0]).contains(&"orientation_kept".to_string()), "{out}");
    assert_eq!(s.develop_of(r).unwrap().orientation, flipped);
    // keepManual: false re-decides it: taken back
    let out = s.execute("develop.negative.autoOrient", &json!({"rotate": false, "keepManual": false})).unwrap();
    assert_eq!(out["done"][0]["flipped"], true);
    let d = s.develop_of(r).unwrap();
    assert!(!crate::cmd::negorient::display_parts(lightcraft_geom::Orientation::Normal, &d).0, "reads correctly again");
    // Convert with autoOrient: one step with the conversion
    s.undo_step().unwrap();
    s.undo_step().unwrap();
    s.execute("library.select", &json!({"ids": [m.0]})).unwrap();
    s.undo_step().unwrap(); // the conversion
    assert!(s.develop_of(m).unwrap().negative.is_none());
    let out = s.execute("develop.negative.convert", &json!({"autoOrient": true})).unwrap();
    assert_eq!(out["converted"][0]["orientation"]["flipped"], true, "{out}");
    assert!(crate::negmode::mirrors(s.develop_of(m).unwrap().orientation));
    s.undo_step().unwrap();
    let d = s.develop_of(m).unwrap();
    assert!(d.negative.is_none() && d.orientation == lightcraft_geom::Orientation::Normal, "one undo for Convert + Auto Orient");
    // Batch Crop + WB with autoOrient: the same
    let out = s.execute("develop.negative.batchCropWb", &json!({"autoOrient": true, "type": "negative"})).unwrap();
    assert_eq!(out["done"][0]["orientation"]["flipped"], true, "{out}");
    s.undo_step().unwrap();
    let d = s.develop_of(m).unwrap();
    assert!(d.negative.is_none() && d.orientation == lightcraft_geom::Orientation::Normal, "one undo for the batch");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Frames turned by hand after a batch would be re-decided by the next Auto Orient
/// or Batch Crop + WB. A frame whose last orientation edit was Rotate or Flip is kept (and still
/// read, so its neighbours decide as before); undoing that edit hands it back to Auto Orient.
#[test]
fn auto_orient_keeps_hand_rotations_and_flips() {
    let (mut s, ids, dir) = library_of(
        "orient-keep",
        &[("mirrored.tif", tiff16(&strip_with_print("FP4R7 2L5J", true))), ("right.tif", tiff16(&strip_with_print("FP4R7 2L5J", false)))],
    );
    let (m, r) = (ids["mirrored.tif"], ids["right.tif"]);
    s.execute("library.select", &json!({"ids": [m.0, r.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    // the mirrored strip turned by hand, before any flip
    s.execute("library.select", &json!({"ids": [m.0]})).unwrap();
    s.execute("photo.rotateLeft", &json!({})).unwrap();
    let turned = s.develop_of(m).unwrap().orientation;
    assert_ne!(turned, lightcraft_geom::Orientation::Normal);
    s.execute("library.select", &json!({"ids": [m.0, r.0]})).unwrap();
    let out = s.execute("develop.negative.autoOrient", &json!({})).unwrap();
    let by = |out: &serde_json::Value, id: PhotoId| out["done"].as_array().unwrap().iter().find(|d| d["id"] == id.0).unwrap().clone();
    let codes = |v: &serde_json::Value| v["warnings"].as_array().unwrap().iter().map(|w| w["code"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(by(&out, m)["flipped"], false, "{out}");
    assert_eq!(by(&out, m)["rotated"], 0, "{out}");
    assert!(codes(&by(&out, m)).contains(&"orientation_kept".to_string()), "{out}");
    assert!(!codes(&by(&out, r)).contains(&"orientation_kept".to_string()), "{out}");
    assert_eq!(s.develop_of(m).unwrap().orientation, turned);
    // Batch Crop + WB with Auto Orient keeps it too
    s.execute("library.select", &json!({"ids": [m.0]})).unwrap();
    s.execute("develop.negative.batchCropWb", &json!({"autoOrient": true, "type": "negative"})).unwrap();
    assert_eq!(s.develop_of(m).unwrap().orientation, turned, "batch kept the hand rotation");
    // undo the batch and the rotation: Auto Orient decides the frame again
    s.undo_step().unwrap();
    s.undo_step().unwrap();
    assert_eq!(s.develop_of(m).unwrap().orientation, lightcraft_geom::Orientation::Normal);
    let out = s.execute("develop.negative.autoOrient", &json!({})).unwrap();
    assert_eq!(by(&out, m)["flipped"], true, "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The history rule behind [`auto_orient_keeps_hand_rotations_and_flips`]: the newest step that
/// changed the orientation decides; steps that leave it alone are skipped.
#[test]
fn hand_set_reads_the_newest_orientation_change() {
    use lightcraft_catalog::HistoryStep;
    use lightcraft_geom::Orientation as O;
    let step = |label: &str, o: O| {
        let d = lightcraft_develop::DevelopSettings { orientation: o, ..Default::default() };
        HistoryStep { label: label.into(), settings: std::sync::Arc::new(d) }
    };
    let hand = crate::cmd::negorient::hand_set;
    assert!(!hand(&[]));
    assert!(!hand(&[step("Convert Negative", O::Normal)]));
    assert!(hand(&[step("Convert Negative", O::Normal), step("Rotate", O::Rotate270)]));
    assert!(hand(&[step("Auto Orient", O::FlipH), step("Flip", O::Normal), step("Crop", O::Normal), step("Batch Crop + WB", O::Normal)]));
    assert!(!hand(&[step("Rotate", O::Rotate90), step("Auto Orient", O::FlipH)]));
    assert!(!hand(&[step("Rotate", O::Rotate90), step("Reset", O::Normal)]));
    // Flip toggles the crop's mirror, not the orientation
    let mut flipped = lightcraft_develop::DevelopSettings::default();
    flipped.crop.flip_h = true;
    let flip = HistoryStep { label: "Flip".into(), settings: std::sync::Arc::new(flipped) };
    assert!(hand(&[step("Convert Negative", O::Normal), flip.clone()]));
    // a later step that keeps the mirror (a crop) leaves it the user's
    let later = HistoryStep { label: "Crop".into(), settings: flip.settings.clone() };
    assert!(hand(&[step("Convert Negative", O::Normal), flip, later]));
}

/// Auto Orient's rotation lands on the display as detected, also with a manual Flip on (the
/// orientation then turns the other way) and with a crop (it turns with the photo).
#[test]
fn auto_orient_turns_the_display_counter_clockwise_through_flips_and_crops() {
    let (mut s, ids, dir) = library_of("orient-turn", &[("neg.tif", tiff16(&synthetic_negative(600, 400)))]);
    let id = ids["neg.tif"];
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({"crop": false})).unwrap();
    for flip in [false, true] {
        let mut d = (*s.develop_of(id).unwrap()).clone();
        d.crop.flip_h = flip;
        d.crop.geometry.rect = lightcraft_geom::Rect { x0: 0.1, y0: 0.2, x1: 0.7, y1: 0.9 };
        let job = s.preview_job(id, 300, 300, true, &d).unwrap();
        let before = job.run().rendered.unwrap().image;
        let mut t = d.clone();
        crate::cmd::negorient::turn_display(&mut t, 90);
        let job = s.preview_job(id, 300, 300, true, &t).unwrap();
        let after = job.run().rendered.unwrap().image;
        let want = rot_ccw90(&before);
        assert_eq!((after.width, after.height), (want.width, want.height), "flip {flip}");
        assert!(diff(&want, &after) < 3.0, "flip {flip}: {}", diff(&want, &after));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Auto Orient on real scans (NEGCRAFT_ORIENT=<out.jpg>, frames in NEGCRAFT_ORIENT_FRAMES,
/// comma-separated, copied to scratch first): converts them, runs Auto Orient on the selection,
/// prints what it decided per frame and writes a before / after sheet.
#[test]
fn auto_orient_sheet_on_real_scans() {
    let (Ok(out), Ok(frames)) = (std::env::var("NEGCRAFT_ORIENT"), std::env::var("NEGCRAFT_ORIENT_FRAMES")) else {
        eprintln!("skipped: NEGCRAFT_ORIENT / NEGCRAFT_ORIENT_FRAMES not set");
        return;
    };
    let dir = scratch("orient-real");
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    let srcs: Vec<PathBuf> = frames.split(',').map(PathBuf::from).collect();
    let mut ids = Vec::new();
    for src in &srcs {
        let copy = dir.join(src.file_name().unwrap());
        std::fs::copy(src, &copy).unwrap();
        s.execute("library.import", &json!({"paths": [copy.to_string_lossy()]})).unwrap();
        let name = copy.file_name().unwrap().to_string_lossy().to_string();
        ids.push(s.catalog.photos().find(|p| p.file_name == name).unwrap().id);
    }
    s.execute("library.select", &json!({"ids": ids.iter().map(|i| i.0).collect::<Vec<_>>()})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let edge = 300;
    let before: Vec<_> = ids.iter().map(|&id| render(&mut s, id, edge)).collect();
    let t = std::time::Instant::now();
    let r = s.execute("develop.negative.autoOrient", &json!({})).unwrap();
    eprintln!("autoOrient: {} frames in {:.1} s", ids.len(), t.elapsed().as_secs_f64());
    for (src, d) in srcs.iter().zip(r["done"].as_array().unwrap()) {
        let o = &d["orientation"];
        let w: Vec<&str> = d["warnings"].as_array().unwrap().iter().filter_map(|w| w["code"].as_str()).collect();
        eprintln!(
            "{}: rotated {} ccw, flipped {}, cue {} conf {:.2} faces {}, edge print votes {} {:?}",
            src.file_name().unwrap().to_string_lossy(),
            d["rotated"],
            d["flipped"],
            o["cue"],
            o["confidence"].as_f64().unwrap_or(0.0),
            o["faces"],
            d["edgePrint"]["votes"],
            w
        );
    }
    let after: Vec<_> = ids.iter().map(|&id| render(&mut s, id, edge)).collect();
    let cell = edge + 12;
    let (w, h) = (12 + ids.len() * cell, 12 + 2 * cell);
    let mut sheet = lightcraft_raster::Rgba8::new(w, h);
    for p in sheet.data.iter_mut() {
        *p = [40, 40, 40, 255];
    }
    for (i, (a, b)) in before.iter().zip(&after).enumerate() {
        blit(&mut sheet, a, 12 + i * cell, 12);
        blit(&mut sheet, b, 12 + i * cell, 12 + cell);
    }
    let rgb: Vec<u8> = sheet.data.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let jpg = lightcraft_codecs::encode_jpeg(
        &lightcraft_codecs::EncodeImage::new(w as u32, h as u32, 3, lightcraft_codecs::Samples::U8(&rgb)),
        90,
        lightcraft_codecs::ChromaSubsampling::S444,
        &lightcraft_codecs::EncodeMeta::default(),
    )
    .unwrap();
    std::fs::write(&out, jpg).unwrap();
    eprintln!("{out}: {w}×{h}");
    let _ = std::fs::remove_dir_all(&dir);
}
