//! NegCraft fork: round 4 (a report that some colour profiles "make zero change" on a
//! B&W roll). Colour-only settings on B&W film are named and warned about (F73); unknown
//! `develop.negative.set` parameters are refused with where they belong (F74). Scratch files go
//! under `target/negcraft-tests`.

use lightcraft_catalog::PhotoId;
use serde_json::{Value, json};

use crate::Session;
use crate::negmode::BW_IGNORED;
use crate::tests_negative::{render, synthetic_negative};
use crate::tests_negative_final::{library_of, tiff16};

/// A B&W negative scan: a slightly warm clear base around grey patches of densities 0.15 to 1.2,
/// with a soft gradient so tone changes show.
pub(crate) fn bw_negative(w: usize, h: usize) -> lightcraft_raster::Rgb32f {
    let base = [0.82f32, 0.80, 0.78];
    lightcraft_raster::Rgb32f::from_fn(w, h, |x, y| {
        let (bx, by) = (w / 10, h / 10);
        if x < bx || y < by || x >= w - bx || y >= h - by {
            return base;
        }
        let k = ((x / (w / 8)) * 5 + (y / (h / 6)) * 3) % 9;
        let d = 0.15 + 0.12 * k as f32 + 0.1 * (x as f32 / w as f32);
        base.map(|b| b * 10f32.powf(-d))
    })
}

pub(crate) fn diff(a: &lightcraft_raster::Rgba8, b: &lightcraft_raster::Rgba8) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let n = a.data.len() as f64 * 3.0;
    a.data.iter().zip(&b.data).map(|(p, q)| (0..3).map(|c| (p[c] as f64 - q[c] as f64).abs()).sum::<f64>()).sum::<f64>() / n
}

/// Values to try for engine option `k`: every other choice of an enum (the colour model `bw`
/// left out: it makes the conversion B&W), a clearly different number otherwise.
fn trial_values(k: &str) -> Vec<Value> {
    let ch = crate::negmode::choices();
    if let Some(a) = ch[k].as_array() {
        return a.iter().filter(|v| !(k == "color_model" && *v == "bw")).cloned().collect();
    }
    match k {
        "temp" => vec![json!(80.0), json!(-120.0)],
        "tint" => vec![json!(-60.0), json!(90.0)],
        "pre_saturation" => vec![json!(0.0), json!(8.0)],
        "saturation" => vec![json!(1.8)],
        "saturation_level" => vec![json!(1.0), json!(10.0)],
        "look_amount" => vec![json!(0.2), json!(2.0)],
        other => panic!("no trial values for {other}"),
    }
}

pub(crate) fn converted(tag: &str, img: &lightcraft_raster::Rgb32f) -> (Session, PhotoId, std::path::PathBuf) {
    let (mut s, ids, dir) = library_of(tag, &[("scan.tif", tiff16(img))]);
    let id = ids["scan.tif"];
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({"home": dir.join("home").to_string_lossy()})).unwrap();
    (s, id, dir)
}

/// F73, the list itself: on B&W film (Film: Auto, found B&W by the analysis) every value of every
/// option in `BW_IGNORED` leaves the picture exactly as it was, with a strong Look set as well (so
/// Look Amount has something to scale), while the B&W controls (tone profile, toning, midtones,
/// fade) change it; on colour film the colour-only options do change it. Measured, not assumed.
#[test]
fn bw_ignores_exactly_the_colour_only_options() {
    let (mut s, id, dir) = converted("round4-bw-list", &bw_negative(600, 400));
    let n = s.develop_of(id).unwrap().negative.clone().unwrap();
    let scan = crate::cmd::negative::scan_of(&s, id, &n).unwrap();
    assert!(crate::negmode::renders_bw(&scan, &n).unwrap(), "the analysis finds B&W film");
    let base = render(&mut s, id, 240);
    for &k in BW_IGNORED {
        for v in trial_values(k) {
            let mut opts = json!({k: v});
            if k == "look_amount" {
                opts["look"] = json!("lab");
            }
            s.execute("develop.negative.set", &json!({"options": opts})).unwrap();
            let d = diff(&base, &render(&mut s, id, 240));
            assert!(d < 0.01, "{k} = {v} changed a B&W render by {d:.3}");
            s.undo_step().unwrap();
        }
    }
    for opts in [json!({"tone_profile": "lab-hard"}), json!({"highs_blue_yellow": 60.0}), json!({"mids_magenta_green": 40.0}), json!({"fade": 30.0})]
    {
        s.execute("develop.negative.set", &json!({"options": opts})).unwrap();
        let d = diff(&base, &render(&mut s, id, 240));
        assert!(d > 0.3, "{opts} should change a B&W render: {d:.3}");
        s.undo_step().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    // colour film: the same options are not inert
    let (mut s, id, dir) = converted("round4-colour-list", &synthetic_negative(600, 400));
    let base = render(&mut s, id, 240);
    for opts in [
        json!({"color_model": "lab-warm"}),
        json!({"temp": 80.0}),
        json!({"pre_saturation": 8.0}),
        json!({"saturation_level": 10.0}),
        json!({"look": "lab"}),
    ] {
        s.execute("develop.negative.set", &json!({"options": opts})).unwrap();
        let d = diff(&base, &render(&mut s, id, 240));
        assert!(d > 0.05, "{opts} should change a colour render: {d:.3}");
        s.undo_step().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn warned(v: &Value) -> bool {
    v["warnings"].as_array().is_some_and(|a| a.iter().any(|w| w["code"] == "colour_only_on_bw"))
}

/// F73: a colour-only setting made on B&W film is stored but says it changes nothing (set, a colour
/// preset, convert with an explicit colour model); B&W settings and colour film do not warn.
#[test]
fn colour_only_settings_on_bw_film_warn() {
    let (mut s, _id, dir) = converted("round4-bw-warn", &bw_negative(600, 400));
    let h = dir.join("home").to_string_lossy().to_string();
    let r = s.execute("develop.negative.set", &json!({"colorModel": "lab-warm"})).unwrap();
    assert!(warned(&r), "colour model on B&W: {r}");
    assert!(r["warnings"][0]["message"].as_str().unwrap().contains("color_model"), "{r}");
    let r = s.execute("develop.negative.set", &json!({"options": {"look": "print", "tone_profile": "lab-soft"}})).unwrap();
    assert!(warned(&r) && r["warnings"][0]["message"].as_str().unwrap().contains("look"), "{r}");
    assert!(!r["warnings"][0]["message"].as_str().unwrap().contains("tone_profile"), "{r}");
    let r = s.execute("develop.negative.set", &json!({"values": {"negative.temp": 50.0}})).unwrap();
    assert!(warned(&r), "Temp on B&W: {r}");
    for ok in [json!({"options": {"tone_profile": "lab-hard"}}), json!({"colorModel": "bw"}), json!({"values": {"negative.fade": 20.0}})] {
        let r = s.execute("develop.negative.set", &ok).unwrap();
        assert!(!warned(&r), "{ok}: {r}");
    }
    let r = s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    assert!(warned(&r), "a colour preset on B&W: {r}");
    let r = s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Paper", "home": h})).unwrap();
    assert!(!warned(&r), "a B&W preset: {r}");
    let r = s.execute("develop.negative.convert", &json!({"colorModel": "lab-neutral", "home": h})).unwrap();
    assert!(warned(&r["converted"][0]), "convert with a colour model on B&W: {r}");
    let _ = std::fs::remove_dir_all(&dir);
    let (mut s, _id, dir) = converted("round4-colour-warn", &synthetic_negative(600, 400));
    let r = s.execute("develop.negative.set", &json!({"colorModel": "lab-warm"})).unwrap();
    assert!(!warned(&r), "colour film: {r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// F74: `develop.negative.set` refused nothing: toneProfile=… or look=… at the top level returned
/// ok and stored nothing. Now an unknown parameter is an error naming where it belongs, and `ids`
/// may only name the active photo.
#[test]
fn negative_set_refuses_unknown_parameters() {
    let img = synthetic_negative(600, 400);
    let mut other = img.clone();
    other.data[0][0] *= 0.99;
    let (mut s, ids, dir) = library_of("round4-set-params", &[("a.tif", tiff16(&img)), ("b.tif", tiff16(&other))]);
    let (a, b) = (ids["a.tif"], ids["b.tif"]);
    s.execute("library.select", &json!({"ids": [a.0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let before = s.develop_of(a).unwrap().negative.clone();
    for (p, want) in [
        (json!({"toneProfile": "lab-soft"}), "options.tone_profile"),
        (json!({"look": "lab"}), "options.look"),
        (json!({"colorProcess": "classic"}), "options.color_process"),
        (json!({"preSaturation": 4.0}), "values.negative.preSaturation"),
        (json!({"brightness": 10.0}), "values.negative.brightness"),
        (json!({"bogus": 1}), "not a parameter"),
        (json!({"ids": [b.0], "options": {"tone_profile": "lab-soft"}}), "active photo"),
    ] {
        let e = s.execute("develop.negative.set", &p).unwrap_err().to_string();
        assert!(e.contains(want), "{p}: {e}");
    }
    assert_eq!(s.develop_of(a).unwrap().negative.clone(), before, "nothing stored");
    // the right places still work, and `ids` naming the active photo is accepted
    s.execute("develop.negative.set", &json!({"ids": [a.0], "options": {"tone_profile": "lab-soft"}})).unwrap();
    assert_eq!(s.develop_of(a).unwrap().negative.as_ref().unwrap().tone.extra["tone_profile"], "lab-soft");
    let _ = std::fs::remove_dir_all(&dir);
}
