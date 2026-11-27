//! NegCraft fork: round 5 (engine O12 and `looks`). The engine's B&W papers and toners (D79, D80)
//! act only on B&W film: on colour film they are named and warned about (F75), the reverse of F73.
//! The new starter presets are listed, and choosing a preset still gives exactly its look with a
//! paper and toner (F71). Scratch files go under `target/negcraft-tests`.

use serde_json::{Value, json};

use crate::negmode::BW_ONLY;
use crate::tests_negative::{render, synthetic_negative};
use crate::tests_negative_round4::{bw_negative, converted, diff};

fn warned(v: &Value, code: &str) -> bool {
    v["warnings"].as_array().is_some_and(|a| a.iter().any(|w| w["code"] == code))
}

fn tone(s: &crate::Session, id: lightcraft_catalog::PhotoId) -> lightcraft_develop::NegTone {
    s.develop_of(id).unwrap().negative.clone().unwrap().tone
}

/// F75, the list itself: on colour film every paper, every toner and a toner strength leave the
/// picture exactly as it was; on B&W film (Film: Auto, found B&W) each of them changes it.
/// Measured, not assumed.
#[test]
fn colour_film_ignores_the_bw_print_options() {
    let trials = [json!({"bw_paper": "warm"}), json!({"bw_paper": "cold"}), json!({"bw_toner": "sepia"}), json!({"bw_toner": "split"})];
    let (mut s, id, dir) = converted("round5-colour-print", &synthetic_negative(600, 400));
    let base = render(&mut s, id, 240);
    for opts in trials.iter().chain(&[json!({"bw_toner": "selenium", "bw_toner_strength": 30.0})]) {
        assert!(opts.as_object().unwrap().keys().all(|k| BW_ONLY.contains(&k.as_str())));
        s.execute("develop.negative.set", &json!({"options": opts})).unwrap();
        let d = diff(&base, &render(&mut s, id, 240));
        assert!(d < 0.01, "{opts} changed a colour render by {d:.3}");
        s.undo_step().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    let (mut s, id, dir) = converted("round5-bw-print", &bw_negative(600, 400));
    let base = render(&mut s, id, 240);
    for opts in &trials {
        s.execute("develop.negative.set", &json!({"options": opts})).unwrap();
        let d = diff(&base, &render(&mut s, id, 240));
        assert!(d > 0.3, "{opts} should change a B&W render: {d:.3}");
        s.undo_step().unwrap();
    }
    // the strength scales the toner
    s.execute("develop.negative.set", &json!({"options": {"bw_toner": "sepia"}})).unwrap();
    let full = render(&mut s, id, 240);
    s.execute("develop.negative.set", &json!({"values": {"negative.tonerStrength": 30.0}})).unwrap();
    assert_eq!(tone(&s, id).bw_toner_strength, 30.0);
    let d = diff(&full, &render(&mut s, id, 240));
    assert!(d > 0.3, "Toner Strength should change a toned B&W render: {d:.3}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// F75: a B&W paper, toner or toner strength set on colour film is stored but says it changes
/// nothing (set, by option or slider); on B&W film it does not warn, and neither does a colour
/// setting on colour film. A B&W preset (its colour model makes the film B&W) does not warn either.
/// Fails before F75: nothing warned.
#[test]
fn bw_print_settings_on_colour_film_warn() {
    let (mut s, _id, dir) = converted("round5-colour-warn", &synthetic_negative(600, 400));
    let h = dir.join("home").to_string_lossy().to_string();
    let r = s.execute("develop.negative.set", &json!({"options": {"bw_toner": "sepia", "tone_profile": "lab-soft"}})).unwrap();
    assert!(warned(&r, "bw_only_on_colour"), "toner on colour film: {r}");
    let m = r["warnings"][0]["message"].as_str().unwrap();
    assert!(m.contains("bw_toner") && m.contains("B&W film only") && !m.contains("tone_profile"), "{r}");
    let r = s.execute("develop.negative.set", &json!({"values": {"negative.tonerStrength": 40.0}})).unwrap();
    assert!(warned(&r, "bw_only_on_colour") && r["warnings"][0]["message"].as_str().unwrap().contains("bw_toner_strength"), "{r}");
    let r = s.execute("develop.negative.set", &json!({"options": {"bw_paper": "warm"}})).unwrap();
    assert!(warned(&r, "bw_only_on_colour"), "paper on colour film: {r}");
    let r = s.execute("develop.negative.set", &json!({"options": {"look": "print"}})).unwrap();
    assert!(r.get("warnings").is_none(), "a colour setting on colour film: {r}");
    let r = s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Sepia", "home": h})).unwrap();
    assert!(!warned(&r, "bw_only_on_colour") && !warned(&r, "colour_only_on_bw"), "Sepia makes the film B&W: {r}");
    let _ = std::fs::remove_dir_all(&dir);
    let (mut s, _id, dir) = converted("round5-bw-nowarn", &bw_negative(600, 400));
    for p in [json!({"options": {"bw_toner": "split", "bw_paper": "cold"}}), json!({"values": {"negative.tonerStrength": 60.0}})] {
        let r = s.execute("develop.negative.set", &p).unwrap();
        assert!(r.get("warnings").is_none(), "{p} on B&W film: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The engine's new starters (Sepia, Selenium, Split tone) are listed as B&W presets, and the
/// paper and toner menus offer the engine's values. F71 with a paper and toner: Sepia then Rich
/// gives exactly Rich's look (the toner, paper and strength go back to what they were before
/// Sepia; same settings, same pixels as Rich alone). A regression guard: F71's switch already
/// covers any option a preset sets.
#[test]
fn sepia_then_rich_is_exactly_rich() {
    let ch = crate::negmode::choices();
    assert_eq!(ch["bw_paper"], json!(["none", "neutral", "warm", "cold"]));
    assert_eq!(ch["bw_toner"], json!(["none", "sepia", "selenium", "split"]));
    assert_eq!(ch["bwOnly"], json!(BW_ONLY));
    let (mut a, ida, dir_a) = converted("round5-rich", &synthetic_negative(600, 400));
    let ha = dir_a.join("home").to_string_lossy().to_string();
    let list = a.execute("develop.negative.presets", &json!({"home": ha})).unwrap();
    for name in ["Sepia", "Selenium", "Split tone", "Warm paper", "Cool matte"] {
        let p = list["presets"].as_array().unwrap().iter().find(|p| p["preset"] == format!("negcraft/{name}"));
        assert!(p.is_some_and(|p| p["bw"] == true), "{name} is a B&W starter: {list}");
    }
    a.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": ha})).unwrap();
    let (mut b, idb, dir_b) = converted("round5-sepia-rich", &synthetic_negative(600, 400));
    let hb = dir_b.join("home").to_string_lossy().to_string();
    b.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Sepia", "home": hb})).unwrap();
    let t = tone(&b, idb);
    assert_eq!((t.extra["bw_toner"].as_str(), t.extra["bw_paper"].as_str(), t.bw_toner_strength), (Some("sepia"), Some("neutral"), 80.0));
    let sepia = render(&mut b, idb, 240);
    b.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": hb})).unwrap();
    let t = tone(&b, idb);
    assert_eq!((t.extra["bw_toner"].as_str(), t.extra["bw_paper"].as_str(), t.bw_toner_strength), (Some("none"), Some("none"), 100.0));
    let mut ta = serde_json::to_value(tone(&a, ida)).unwrap();
    let mut tb = serde_json::to_value(t).unwrap();
    for v in [&mut ta, &mut tb] {
        // the preset each photo carries (the same) and nothing else may differ
        v.as_object_mut().unwrap().remove("preset");
    }
    assert_eq!(ta, tb, "Sepia then Rich has Rich's settings");
    let (ra, rb) = (render(&mut a, ida, 240), render(&mut b, idb, 240));
    assert_eq!(diff(&ra, &rb), 0.0, "Sepia then Rich renders as Rich");
    assert!(diff(&sepia, &rb) > 1.0, "and not as Sepia");
    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}

/// F73 follow-up (seen in the round-5 end-to-end run): Batch Crop + WB with no parameters on B&W
/// film (two different scans: identical files import once) converts with its default white balance (sprocket light) and must not warn that `wb`
/// changes nothing (the user asked for none); an explicit `wb` still warns. Fails before: every B&W
/// frame of the batch carried `colour_only_on_bw`.
#[test]
fn batch_default_wb_does_not_warn_on_bw_film() {
    let (mut s, ids, dir) = crate::tests_negative_final::library_of(
        "round5-batch-bw",
        &[
            ("a.tif", crate::tests_negative_final::tiff16(&bw_negative(600, 400))),
            ("b.tif", crate::tests_negative_final::tiff16(&bw_negative(640, 420))),
        ],
    );
    let h = dir.join("home").to_string_lossy().to_string();
    s.execute("library.select", &json!({"ids": [ids["a.tif"].0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"home": h, "autoOrient": false})).unwrap();
    let w = &r["done"][0]["warnings"];
    assert!(!w.to_string().contains("colour_only_on_bw"), "no colour setting was asked for: {r}");
    s.execute("library.select", &json!({"ids": [ids["b.tif"].0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"home": h, "autoOrient": false, "wb": "warm"})).unwrap();
    assert!(r["done"][0]["warnings"].to_string().contains("colour_only_on_bw"), "an explicit WB on B&W film warns: {r}");
    let _ = std::fs::remove_dir_all(&dir);
}
