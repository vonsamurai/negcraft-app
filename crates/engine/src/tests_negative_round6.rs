//! NegCraft fork: round 6 (NC46). Auto Orient reads a film scan through the engine's own
//! conversion, so its rotation and flip decisions are the engine CLI's. Scratch files go under
//! `target/negcraft-tests`.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::Session;
use crate::tests_negative::scratch;

/// The engine's own decision on `file` (its CLI's: `--rotate auto --flip auto`, one file): the
/// rotation applied (ccw, on the frame after the flip) and whether it mirrored the frame.
fn engine_decision(file: &std::path::Path) -> (u32, bool) {
    let o = negative::ConvertOptions { auto_rotate: true, flip: negative::FlipMode::Auto, ..Default::default() };
    let c = negative::convert(file, &o, &negative::Job::default()).unwrap();
    (c.info.rotation, c.flipped)
}

/// What Auto Orient decided for one frame: the rotation it applies from the stored scan (with the
/// mirror; 0 when it leaves the frame as stored) and whether the frame now shows mirrored.
fn fork_decision(s: &Session, report: &Value) -> (u32, bool) {
    let o = &report["orientation"];
    let applied =
        if o["confidence"].as_f64().unwrap_or(0.0) >= negative::orient::MIN_CONFIDENCE { o["rotate_ccw"].as_u64().unwrap() as u32 } else { 0 };
    let id = lightcraft_catalog::PhotoId(report["id"].as_u64().unwrap());
    let d = s.develop_of(id).unwrap();
    let scan = crate::cmd::negative::scan_of(s, id, d.negative.as_ref().unwrap()).unwrap();
    (applied % 360, crate::cmd::negorient::display_parts(scan.orientation, &d).0)
}

/// NC46 (round-5 end to end, the test roll): read on LightCraft's render, Auto Orient turned DSC_0258
/// (a person lying down, upright as scanned; the reference export at 0) to 270 by a borderline
/// people cue (0.8), and left DSC_0279 sideways (the people cue lost when read mirrored); the
/// engine leaves 0258 and turns 0279 upright. Read through the engine's own conversion, the fork
/// decides both as the engine does. Skipped without the scans or the models (`negcraft/assets`).
/// Fails before NC46: 0258 is turned.
#[test]
fn auto_orient_decides_as_the_engine_on_0258_and_0279() {
    let dir = std::env::var("NEGCRAFT_FILM_DIR").unwrap_or_default();
    let srcs: Vec<PathBuf> = ["DSC_0258", "DSC_0279"].iter().map(|n| PathBuf::from(&dir).join(format!("{n}.NEF"))).collect();
    if let Some(m) = srcs.iter().find(|p| !p.is_file()) {
        eprintln!("skipped: {} not found", m.display());
        return;
    }
    if negative::person::PersonModel::shared().is_none() || negative::upright::faces_model().is_none() || negative::ocr::TextModel::shared().is_none()
    {
        eprintln!("skipped: the engine's models are missing (negcraft/assets/MODELS.md)");
        return;
    }
    let dir = scratch("round6-engine-orient");
    let copies: Vec<PathBuf> = srcs
        .iter()
        .map(|p| {
            let c = dir.join(p.file_name().unwrap());
            std::fs::copy(p, &c).unwrap();
            c
        })
        .collect();
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": copies.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>(), "mode": "add"})).unwrap();
    s.execute("library.selectAll", &json!({})).unwrap();
    let out = s.execute("develop.negative.convert", &json!({"autoOrient": true})).unwrap();
    for (copy, name) in copies.iter().zip(["DSC_0258", "DSC_0279"]) {
        let entry = out["converted"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| s.catalog.photo(lightcraft_catalog::PhotoId(c["id"].as_u64().unwrap())).is_some_and(|p| p.file_name.starts_with(name)))
            .unwrap();
        let fork = fork_decision(&s, &entry["orientation"]);
        let engine = engine_decision(copy);
        assert_eq!(fork, engine, "{name}: fork (rotation, mirrored) vs the engine's: {}", entry["orientation"]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
