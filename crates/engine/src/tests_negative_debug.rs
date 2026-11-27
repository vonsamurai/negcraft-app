//! Regression tests for the October 10 independent debugging report (D01–D05).
use crate::{
    negmode,
    tests_negative::{neg, scratch, synthetic_scans},
    tests_negative_final::{library_of, negative_strip, tiff16},
};
use serde_json::json;

#[test]
fn replacement_scan_never_reuses_previous_pixels_statistics() {
    let dir = scratch("debug-cache");
    let path = dir.join("replace.tif");
    let image = crate::tests_negative::synthetic_negative(256, 160);
    let first = tiff16(&image);
    let mut other = image;
    other.map_in_place(|p| p.map(|v| v.powf(2.0)));
    let second = tiff16(&other);
    let o = negmode::convert_options(&negmode::fresh_settings()).unwrap();
    let read = negmode::ReadAs::of(&o);
    std::fs::write(&path, &first).unwrap();
    let before = negmode::scan(path.to_str().unwrap(), read).unwrap();
    let mut a = before.auto_analysis(false);
    a.bounds = [0.1, 0.1, 0.9, 0.9];
    a.analysed = None;
    a.film_base = None;
    let old = negmode::stats(&before, &a, &o).unwrap();
    std::fs::write(&path, &second).unwrap();
    let after = negmode::scan(path.to_str().unwrap(), read).unwrap();
    assert_ne!(before.half.data, after.half.data);
    let fresh = negmode::Scan::from_bytes("fresh.tif", &second, read).unwrap();
    let expected = negmode::stats(&fresh, &a, &o).unwrap();
    let actual = negmode::stats(&after, &a, &o).unwrap();
    assert_ne!(old.density_hi, expected.density_hi);
    assert_eq!(actual.density_hi, expected.density_hi);
}

#[test]
fn sampled_base_provenance_invalidates_sprocket_statistics() {
    let bytes = tiff16(&negative_strip([0.90, 0.75, 0.55]));
    let mut n = negmode::fresh_settings();
    n.tone.wb = "sprocket".into();
    let o = negmode::convert_options(&n).unwrap();
    let scan = negmode::Scan::from_bytes("provenance.tif", &bytes, negmode::ReadAs::of(&o)).unwrap();
    assert!(scan.sprocket(o.film_type).usable().is_some());
    let mut a = scan.auto_analysis(false);
    a.film_base = Some([0.7, 0.4, 0.2]);
    a.base_source = "rebate".into();
    let detected = negmode::stats(&scan, &a, &o).unwrap();
    assert_eq!(detected.base_source, "sprocket");
    a.base_source = "sampled".into();
    let sampled = negmode::stats(&scan, &a, &o).unwrap();
    for (actual, expected) in sampled.film_base_rgb.into_iter().zip(a.film_base.unwrap()) {
        assert!((actual - expected).abs() < 1e-6, "{actual} vs {expected}");
    }
    assert_ne!(sampled.film_base_rgb, detected.film_base_rgb);
}

#[test]
fn batch_matches_positive_master_white_balance() {
    let scans = synthetic_scans(256, 160);
    let (mut s, ids, _) = library_of("debug-positive-wb", &[("a.tif", scans[0].1.clone()), ("b.jpg", scans[1].1.clone())]);
    let (a, b) = (ids["a.tif"], ids["b.jpg"]);
    s.execute("library.select", &json!({"ids":[a.0,b.0],"active":a.0})).unwrap();
    s.execute("develop.negative.convert", &json!({"type":"positive","wb":"base"})).unwrap();
    s.execute("develop.negative.set", &json!({"wb":"warm","values":{"negative.temp":25,"negative.tint":-12}})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"wb":"match","crop":"keep","autoOrient":false})).unwrap();
    assert_eq!(r["errors"], json!([]));
    let target = neg(&s, b);
    assert_eq!((target.tone.wb.as_str(), target.tone.temp, target.tone.tint), ("warm", 25.0, -12.0));
    s.undo_step().unwrap();
    assert_eq!(neg(&s, b).tone.wb, "base");
}

#[test]
fn mixed_batch_uses_custom_preset_home_for_new_conversions() {
    let scans = synthetic_scans(256, 160);
    let (mut s, ids, dir) = library_of("debug-preset-home", &[("a.tif", scans[0].1.clone()), ("b.jpg", scans[1].1.clone())]);
    let (a, b) = (ids["a.tif"], ids["b.jpg"]);
    let home = dir.join("presets-home");
    negative::settings::save_preset_in(
        &home,
        &negative::settings::Preset { name: "OnlyHere".into(), group: "debug".into(), bw: false, settings: json!({"brightness":20}) },
    )
    .unwrap();
    s.execute("develop.negative.convert", &json!({"ids":[a.0]})).unwrap();
    s.execute("library.select", &json!({"ids":[a.0,b.0]})).unwrap();
    let r = s.execute("develop.negative.batchCropWb", &json!({"preset":"debug/OnlyHere","home":home,"type":"negative","autoOrient":false})).unwrap();
    assert_eq!(r["errors"], json!([]), "{r}");
    assert_eq!(r["done"].as_array().unwrap().len(), 2);
    for id in [a, b] {
        assert_eq!(neg(&s, id).tone.brightness, 20.0);
    }
}

#[test]
fn match_keeps_unconverted_targets_own_decoder_and_gamma() {
    let scans = synthetic_scans(256, 160);
    let (mut s, ids, _) = library_of("debug-match-source", &[("master.dng", scans[2].1.clone()), ("target.tif", scans[0].1.clone())]);
    let (a, b) = (ids["master.dng"], ids["target.tif"]);
    s.execute("develop.negative.convert", &json!({"ids":[a.0],"source":"scanner-dng","inputGamma":"1.8"})).unwrap();
    s.execute("library.select", &json!({"ids":[a.0,b.0],"active":a.0})).unwrap();
    let r = s.execute("develop.negative.match", &json!({"master":a.0})).unwrap();
    assert_eq!(r["errors"], json!([]));
    let n = neg(&s, b);
    let o = negmode::convert_options(&n).unwrap();
    assert_eq!(o.source, negative::source::SourceSetting::Auto);
    assert_eq!(o.input_gamma, negative::source::InputGamma::Auto);
    // An already converted target keeps its explicit input interpretation.
    s.execute("library.select", &json!({"ids":[b.0]})).unwrap();
    s.execute("develop.negative.set", &json!({"source":"tiff-jpeg","inputGamma":"2.2"})).unwrap();
    s.execute("develop.negative.match", &json!({"master":a.0,"ids":[b.0]})).unwrap();
    let o = negmode::convert_options(&neg(&s, b)).unwrap();
    assert_eq!(o.source, negative::source::SourceSetting::TiffJpeg);
    assert_eq!(o.input_gamma, negative::source::InputGamma::G22);
}

#[test]
fn invalid_nested_options_are_rejected_atomically() {
    let scans = synthetic_scans(256, 160);
    let (mut s, id, _) = crate::tests_negative::session_with_file("debug-options", "a.tif", &scans[0].1);
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let before = s.develop_of(id).unwrap();
    for options in [json!({"brighntess":99}), json!({"film_type":"positive"}), json!({"rotate":90}), json!({"brightness":20,"source":"camera"})] {
        let r = s.execute("develop.negative.set", &json!({"options":options}));
        assert!(r.is_err(), "accepted {options}: {r:?}");
        assert_eq!(s.develop_of(id).unwrap(), before);
        assert!(s.execute("develop.negative.convert", &json!({"options":options})).is_err());
        assert_eq!(s.develop_of(id).unwrap(), before);
    }
    s.execute("develop.negative.set", &json!({"options":{"brightness":20}})).unwrap();
    assert_eq!(neg(&s, id).tone.brightness, 20.0);
}
