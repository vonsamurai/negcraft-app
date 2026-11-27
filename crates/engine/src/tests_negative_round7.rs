//! NegCraft fork: round 7 (NC47). Words in the picture (engine D84) and the holder-sitting vote
//! (engine D85) through Auto Orient. Scratch files go under `target/negcraft-tests`.

use std::path::PathBuf;

use serde_json::json;

use crate::Session;
use crate::tests_negative::scratch;

/// D85 through the fork (the test roll, scanned in a holder in one sitting): DSC_0170 and 0171 read
/// mirrored from words in the picture (a shirt, D84); DSC_0172, next to them, has no reading
/// of its own and takes the sitting's decision, as the engine's CLI decides it on the whole roll.
/// The selection is the run: three consecutive frames, shot minutes apart. (Before NC47's fix
/// this took DSC_0167, two numbers away: the missing frames now end the run.)
/// Skipped without the scans or the text models. Fails before NC47: the frame without a reading
/// was not flipped (the fork had no sitting vote, and did not take the picture's words).
#[test]
fn a_holder_sitting_flips_a_frame_without_a_reading_of_its_own() {
    let Some(r) = orient_run("round7-sitting", &["DSC_0170", "DSC_0171", "DSC_0172"]) else { return };
    for (name, cue) in [("DSC_0170", "scene"), ("DSC_0171", "scene"), ("DSC_0172", "sitting")] {
        assert_eq!((r[name]["flipped"].clone(), r[name]["flipCue"].clone()), (json!(true), json!(cue)), "{name}: {}", r[name]);
    }
}

/// The selection DSC_0167, 0170, 0171 is not one run as scanned (0168 and
/// 0169 are not in it), so 0170 and 0171's sitting does not reach across the missing frames to
/// 0167, which has no reading of its own: it is left unflipped (the engine's whole-roll run flips
/// it, with 0168 and 0169 read). Skipped without the scans or the text models. Fails before: the
/// sorted selection made 0167 the neighbour of 0170 and the sitting flipped it.
#[test]
fn frames_missing_from_the_selection_end_the_run() {
    let Some(r) = orient_run("nc47-gap", &["DSC_0167", "DSC_0170", "DSC_0171"]) else { return };
    for name in ["DSC_0170", "DSC_0171"] {
        assert_eq!((r[name]["flipped"].clone(), r[name]["flipCue"].clone()), (json!(true), json!("scene")), "{name}: {}", r[name]);
    }
    assert_eq!(r["DSC_0167"]["flipped"], json!(false), "{}", r["DSC_0167"]);
    assert_ne!(r["DSC_0167"]["flipCue"], json!("sitting"), "{}", r["DSC_0167"]);
}

/// Copies of the test roll's scans `names` converted with Auto Orient in one selection: each frame's
/// orientation report by name. `None` (skipped) without the scans or the text models.
fn orient_run(tag: &str, names: &[&str]) -> Option<serde_json::Map<String, serde_json::Value>> {
    let dir = std::env::var("NEGCRAFT_FILM_DIR").unwrap_or_default();
    let srcs: Vec<PathBuf> = names.iter().map(|n| PathBuf::from(&dir).join(format!("{n}.NEF"))).collect();
    if let Some(m) = srcs.iter().find(|p| !p.is_file()) {
        eprintln!("skipped: {} not found", m.display());
        return None;
    }
    if negative::ocr::TextModel::shared().is_none() || negative::ocr::TextDetector::shared().is_none() || negative::ocr::words().is_none() {
        eprintln!("skipped: the engine's text models or word list are missing (negcraft/assets/MODELS.md)");
        return None;
    }
    let dir = scratch(tag);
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
    let mut r = serde_json::Map::new();
    for c in out["converted"].as_array().unwrap() {
        let p = s.catalog.photo(lightcraft_catalog::PhotoId(c["id"].as_u64().unwrap())).unwrap();
        let name = p.file_name.split('.').next().unwrap().to_string();
        r.insert(name, c["orientation"].clone());
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(r.len(), names.len(), "{out}");
    Some(r)
}
