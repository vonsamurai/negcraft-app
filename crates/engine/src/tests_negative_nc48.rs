//! NegCraft fork: the NC48 and NC49 fixes.
//! #4: a pasted conversion's preset base is rebuilt for the photo it is pasted on. #5: a photo
//! given its preset before NC43 (a name, no base) loses that preset's look when another is chosen.
//! (#7, the base kept with its nulls in the sidecar, is in `sidecar.rs`; #2 and #3, Auto Orient, in
//! `tests_negative_round7.rs`.) Scratch files go under `target/negcraft-tests`.

use lightcraft_catalog::PhotoId;
use serde_json::{Value, json};

use crate::Session;
use crate::tests_negative::synthetic_negative;
use crate::tests_negative_final::{library_of, tiff16};
use crate::tests_negative_round4::converted;

fn grain(s: &Session, id: PhotoId) -> f64 {
    s.develop_of(id).unwrap().grain.amount
}

fn negative(s: &Session, id: PhotoId) -> lightcraft_develop::NegativeSettings {
    s.develop_of(id).unwrap().negative.clone().unwrap()
}

fn select(s: &mut Session, id: PhotoId) {
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
}

/// #4: photo A has Are-Bure-Boke (its grain 80; before it, A's grain was 0). Photo B has its own grain
/// 30 and no preset. A's conversion alone (the Negative group) pasted on B carries Are-Bure-Boke's name
/// but not its grain; choosing Rich on B then puts back B's grain from before the preset (30, its
/// own), not A's (0). The same through Sync. Fails before: B's base was A's, so Rich set B's grain
/// to 0.
#[test]
fn a_pasted_preset_base_is_the_recipients() {
    let (mut s, ids, dir) =
        library_of("nc48-paste-base", &[("a.tif", tiff16(&synthetic_negative(600, 400))), ("b.tif", tiff16(&synthetic_negative(640, 420)))]);
    let h = dir.join("home").to_string_lossy().to_string();
    let (a, b) = (ids["a.tif"], ids["b.tif"]);
    for id in [a, b] {
        select(&mut s, id);
        s.execute("develop.negative.convert", &json!({"home": h})).unwrap();
    }
    select(&mut s, b);
    s.execute("develop.set", &json!({"values": {"grain.amount": 30.0}})).unwrap();
    select(&mut s, a);
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Are-Bure-Boke", "home": h})).unwrap();
    assert_eq!(grain(&s, a), 80.0);
    s.execute("develop.copy", &json!({"groups": ["negative"]})).unwrap();
    select(&mut s, b);
    s.execute("develop.paste", &json!({})).unwrap();
    assert_eq!(negative(&s, b).preset.as_deref(), Some("negcraft/Are-Bure-Boke"), "the name travels with the settings");
    assert_eq!(grain(&s, b), 30.0, "the Negative group does not carry the grain");
    let base = negative(&s, b).preset_base.unwrap();
    assert_eq!(base["host"]["grain"]["amount"], json!(30.0), "B's own grain is its value before the preset: {base}");
    // the conversion's options did come from A: their values before Are-Bure-Boke are A's
    assert_eq!(base["engine"], negative(&s, a).preset_base.unwrap()["engine"]);
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    assert_eq!(grain(&s, b), 30.0, "Rich gives B back its own grain");
    // Sync (the same through extract_groups): B's base again
    s.undo_step().unwrap();
    s.undo_step().unwrap();
    assert_eq!(negative(&s, b).preset, None);
    s.execute("library.select", &json!({"ids": [a.0, b.0], "active": a.0})).unwrap();
    s.execute("develop.sync", &json!({"groups": ["negative"]})).unwrap();
    assert_eq!(negative(&s, b).preset_base.unwrap()["host"]["grain"]["amount"], json!(30.0));
    // a paste of a conversion without a preset over B's own Are-Bure-Boke: B keeps the way back from
    // the grain its own Are-Bure-Boke set
    select(&mut s, b);
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Are-Bure-Boke", "home": h})).unwrap();
    assert_eq!(grain(&s, b), 80.0);
    select(&mut s, a);
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    let mut na = negative(&s, a);
    na.preset = None;
    na.preset_base = None;
    let mut da = (*s.develop_of(a).unwrap()).clone();
    da.negative = Some(na);
    s.set_develop(a, da, "test: no preset").unwrap();
    s.execute("develop.copy", &json!({"groups": ["negative"]})).unwrap();
    select(&mut s, b);
    s.execute("develop.paste", &json!({})).unwrap();
    assert_eq!(negative(&s, b).preset, None);
    assert_eq!(grain(&s, b), 80.0, "B's grain is not part of the paste");
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    assert_eq!(grain(&s, b), 30.0, "B's Are-Bure-Boke grain goes back to B's own: {:?}", negative(&s, b).preset_base);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The photo's settings with the conversion's base removed: a photo given its preset before NC43.
fn make_legacy(s: &mut Session, id: PhotoId) {
    let mut d = (*s.develop_of(id).unwrap()).clone();
    if let Some(n) = d.negative.as_mut() {
        assert!(n.preset_base.is_some());
        n.preset_base = None;
    }
    s.set_develop(id, d, "test: pre-NC43 record").unwrap();
}

/// The tone and grain a photo shows, without the name of its preset.
fn look(s: &Session, id: PhotoId) -> (Value, f64) {
    let mut t = serde_json::to_value(negative(s, id).tone).unwrap();
    t.as_object_mut().unwrap().remove("preset");
    (t, grain(s, id))
}

/// #5: a photo whose Are-Bure-Boke was applied before NC43 (the name, no base). Choosing Rich gives
/// exactly Rich's look: the values from before Are-Bure-Boke are found in the photo's history (grain
/// 30 set by hand, the conversion's own tone), as on a photo that never had Are-Bure-Boke. With its
/// history cleared they go back to their defaults (grain 0, the engine's tone) instead. Fails
/// before: Are-Bure-Boke's grain 80 and its B&W tone stayed under Rich's name.
#[test]
fn a_pre_nc43_preset_is_taken_back() {
    let img = synthetic_negative(600, 400);
    // the reference: grain 30, then Rich, never Are-Bure-Boke
    let (mut r, rid, dir_r) = converted("nc48-legacy-ref", &img);
    let hr = dir_r.join("home").to_string_lossy().to_string();
    r.execute("develop.set", &json!({"values": {"grain.amount": 30.0}})).unwrap();
    r.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": hr})).unwrap();
    // the legacy photo: grain 30, Are-Bure-Boke (pre-NC43: no base), then Rich
    let (mut s, id, dir) = converted("nc48-legacy", &img);
    let h = dir.join("home").to_string_lossy().to_string();
    s.execute("develop.set", &json!({"values": {"grain.amount": 30.0}})).unwrap();
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Are-Bure-Boke", "home": h})).unwrap();
    let are_bure_boke = look(&s, id);
    make_legacy(&mut s, id);
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    let rich = look(&r, rid);
    assert_ne!(rich, are_bure_boke);
    assert_eq!(look(&s, id), rich, "Are-Bure-Boke's look is gone: Rich exactly");
    assert_eq!(negative(&s, id).preset_base, negative(&r, rid).preset_base);
    // the same photo with its history cleared: Are-Bure-Boke's fields go back to their defaults
    s.undo_step().unwrap();
    s.execute("history.clear", &json!({})).unwrap();
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    let (tone, g) = look(&s, id);
    assert_eq!(g, 0.0, "the grain Are-Bure-Boke set goes back to NegCraft's default");
    let (mut f, fid, dir_f) = converted("nc48-legacy-fresh", &img);
    f.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": dir_f.join("home").to_string_lossy()})).unwrap();
    assert_eq!(tone, look(&f, fid).0, "Are-Bure-Boke's tone goes back to the engine's defaults, then Rich");
    let _ = std::fs::remove_dir_all(&dir_r);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir_f);
}

/// #2: a photo the user turned sideways by hand, read confidently upright (0 degrees) on its stored
/// scan: Auto Orient applies that reading and takes the hand turn back; a reading that is not
/// confident still keeps it. Fails before: a confident 0 was not applied, so the sideways turn
/// stayed.
#[test]
fn a_confident_upright_takes_back_a_hand_turn() {
    use crate::cmd::negorient::{decide, settle};
    use lightcraft_geom::Orientation as Turn;
    let o = |confidence: f64, cue: &str| negative::orient::Orientation {
        rotate_ccw: 0,
        confidence,
        cue: cue.into(),
        scores: [9.0, 1.0, 0.0, 1.0],
        faces: 1,
    };
    // the basis: the stored scan as it is; the photo shows it turned a quarter (by hand)
    let basis = lightcraft_develop::DevelopSettings { negative: Some(Default::default()), ..Default::default() };
    let turned = (false, 1u8);
    let d = decide(&[(Some(o(0.9, "faces")), turned)], false);
    let d = d[0].as_ref().unwrap();
    assert!(d.apply, "a confident upright applies: {d:?}");
    let t = settle(&basis, d, true, true).expect("the photo is set upright");
    assert_eq!(t.orientation, Turn::Normal, "the hand turn is taken back");
    let weak = decide(&[(Some(o(0.2, "sky")), turned)], false);
    let weak = weak[0].as_ref().unwrap();
    assert!(!weak.apply);
    assert!(settle(&basis, weak, true, true).is_none(), "an uncertain reading keeps the hand turn");
}

/// #1, the engine's half: Batch Crop + WB run as a background job (a session of its own on a
/// worker thread) gives the same settings and history as the command run directly, applied as one
/// undo step on the app's session, which is untouched until then; a photo edited meanwhile is left
/// as it is; a cancelled job changes nothing. (The app's half is in the UI tests.)
#[test]
fn a_background_batch_is_the_batch() {
    let files = [("a.tif", tiff16(&synthetic_negative(600, 400))), ("b.tif", tiff16(&synthetic_negative(640, 420)))];
    let (mut direct, ids_d, dir_d) = library_of("nc48-batch-direct", &files);
    let (mut s, ids, dir) = library_of("nc48-batch-task", &files);
    let params = |dir: &std::path::Path| json!({"home": dir.join("home").to_string_lossy(), "autoOrient": true});
    for (sess, ids) in [(&mut direct, &ids_d), (&mut s, &ids)] {
        sess.execute("library.select", &json!({"ids": [ids["a.tif"].0, ids["b.tif"].0]})).unwrap();
    }
    let want = direct.execute(crate::negtask::BATCH, &params(&dir_d)).unwrap();
    let job = s.neg_batch_job(&params(&dir), crate::negtask::Progress::default()).unwrap();
    assert_eq!(job.len(), 2);
    let undo_before = s.undo.len();
    let out = std::thread::spawn(move || job.run()).join().unwrap().unwrap();
    assert!(ids.values().all(|&id| s.develop_of(id).unwrap().negative.is_none()), "the app's session is untouched until the commit");
    let got = s.commit_neg_batch(out).unwrap();
    assert_eq!(got["done"].as_array().unwrap().len(), want["done"].as_array().unwrap().len(), "{got}");
    assert_eq!(got["skipped"], json!([]));
    for name in ["a.tif", "b.tif"] {
        let (a, b) = (direct.catalog.photo(ids_d[name]).unwrap(), s.catalog.photo(ids[name]).unwrap());
        assert_eq!(a.develop, b.develop, "{name}: the same settings");
        let labels = |p: &lightcraft_catalog::Photo| p.history.iter().map(|h| h.label.clone()).collect::<Vec<_>>();
        assert_eq!(labels(a), labels(b), "{name}: the same history");
    }
    assert_eq!(s.undo.len(), undo_before + 1, "one undo step");
    s.undo_step().unwrap();
    assert!(ids.values().all(|&id| s.develop_of(id).unwrap().negative.is_none()));
    // an edit while the batch runs: that photo is left as the user made it
    let job = s.neg_batch_job(&params(&dir), crate::negtask::Progress::default()).unwrap();
    let out = job.run().unwrap();
    s.execute("library.select", &json!({"ids": [ids["a.tif"].0]})).unwrap();
    s.execute("develop.set", &json!({"values": {"light.exposure": 0.5}})).unwrap();
    let got = s.commit_neg_batch(out).unwrap();
    assert_eq!(got["skipped"], json!([ids["a.tif"].0]));
    assert!(s.develop_of(ids["a.tif"]).unwrap().negative.is_none() && s.develop_of(ids["b.tif"]).unwrap().negative.is_some());
    // cancelled: an error, nothing to apply
    s.execute("library.select", &json!({"ids": [ids["a.tif"].0, ids["b.tif"].0]})).unwrap();
    let progress = crate::negtask::Progress::default();
    progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let job = s.neg_batch_job(&params(&dir), progress.clone()).unwrap();
    assert_eq!(job.run().err().as_deref(), Some(crate::negtask::CANCELLED));
    let _ = std::fs::remove_dir_all(&dir_d);
    let _ = std::fs::remove_dir_all(&dir);
}

/// NC48: the batch's pool is bounded by the memory available when it starts, not by the cores
/// alone (a 36 GB Mac with 11 cores: 6 workers; with 3 GiB available, 3; with none, 1).
#[test]
fn the_batch_pool_follows_available_memory() {
    use crate::negmode::workers_for;
    let gib = 1usize << 30;
    assert_eq!(workers_for(11, Some(36 * gib), Some(20 * gib)), 6);
    assert_eq!(workers_for(11, Some(36 * gib), Some(3 * gib)), 3);
    assert_eq!(workers_for(11, Some(36 * gib), Some(0)), 1);
    assert_eq!(workers_for(4, Some(64 * gib), None), 4);
    assert_eq!(workers_for(32, Some(256 * gib), Some(200 * gib)), 8);
}

// ---- NC49

/// NC49: a job started in library A is never applied to library B, whose photo ids start
/// again from 1 (here B's photo 1 has the same settings A's had). Fails before: B's photo took A's
/// result.
#[test]
fn a_job_from_another_library_is_dropped() {
    let img = tiff16(&synthetic_negative(600, 400));
    let (mut s, ids, dir) = library_of("nc48-r2-lib-a", &[("a.tif", img.clone())]);
    let id = ids["a.tif"];
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    let job =
        s.neg_batch_job(&json!({"home": dir.join("home").to_string_lossy(), "autoOrient": false}), crate::negtask::Progress::default()).unwrap();
    let out = job.run().unwrap();
    // library B: one photo, the same id and the same settings
    let dir_b = crate::tests_negative::scratch("nc48-r2-lib-b");
    std::fs::write(dir_b.join("b.tif"), &img).unwrap();
    s.open_library(dir_b.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": [dir_b.join("b.tif").to_string_lossy()]})).unwrap();
    let b = s.catalog.photos().next().unwrap().id;
    assert_eq!(b, id, "ids start again in the new catalog");
    let err = s.commit_neg_batch(out).unwrap_err().to_string();
    assert!(err.contains("library changed"), "{err}");
    assert!(s.develop_of(b).unwrap().negative.is_none(), "B's photo is untouched");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir_b);
}

/// NC49: the pool's memory is bounded, not only its threads: 8 workers on 100 MP scans with
/// 8 GiB available hold at most what fits (3 at a time at 2.6 GiB each), never 8; a scan that could
/// never fit is refused before its work starts. Synthetic sizes, no big files. Fails before: the
/// reads took no memory, so all 8 ran at once (22 GiB).
#[test]
fn the_batch_pool_holds_no_more_memory_than_it_has() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let gib = 1usize << 30;
    let gate = crate::memory::WorkGate::new(8 * gib);
    let each = crate::negmode::peak_bytes(10_000, 10_000);
    assert!(each > 2 * gib && each < 3 * gib, "100 MP: {each}");
    let (held, peak, running, most) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    let out = crate::negmode::par_map((0..8).collect::<Vec<usize>>(), 8, |i| {
        crate::negmode::gated(&gate, each, "scan", || {
            let h = held.fetch_add(each, Ordering::SeqCst) + each;
            peak.fetch_max(h, Ordering::SeqCst);
            let r = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(r, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(40));
            running.fetch_sub(1, Ordering::SeqCst);
            held.fetch_sub(each, Ordering::SeqCst);
            Ok(i)
        })
    });
    assert!(out.iter().all(Result::is_ok));
    assert!(peak.load(Ordering::SeqCst) <= 8 * gib, "held {} GiB", peak.load(Ordering::SeqCst) / gib);
    assert_eq!(most.load(Ordering::SeqCst), 3, "three 100 MP scans at a time (3 x 2.6 GiB in 8 GiB)");
    let huge = crate::negmode::peak_bytes(20_000, 20_000);
    let r = crate::negmode::gated(&gate, huge, "huge.tif", || Ok(()));
    assert!(r.unwrap_err().contains("too large for the memory available"), "refused before it runs");
    assert_eq!(crate::negmode::batch_budget(Some(64 * gib), Some(8 * gib)), 8 * gib);
    assert_eq!(crate::negmode::batch_budget(Some(36 * gib), Some(30 * gib)), 18 * gib);
}

/// NC49, through the batch: a scan whose size could never fit in the memory available is
/// refused before it is decoded (a per-frame error), the others are done.
#[test]
fn a_scan_too_large_for_memory_is_refused_before_decoding() {
    let (mut s, ids, dir) =
        library_of("nc48-r2-huge", &[("a.tif", tiff16(&synthetic_negative(600, 400))), ("b.tif", tiff16(&synthetic_negative(640, 420)))]);
    let (a, b) = (ids["a.tif"], ids["b.tif"]);
    // b says it is 1 gigapixel (28 GB to convert): more than any machine here has free
    s.catalog
        .apply(lightcraft_catalog::Op::SetContent { id: b, width: 40_000, height: 25_000, file_size: 1, content_hash: None, preview_only: None })
        .unwrap();
    s.execute("library.select", &json!({"ids": [a.0, b.0]})).unwrap();
    let r = s.execute(crate::negtask::BATCH, &json!({"home": dir.join("home").to_string_lossy(), "autoOrient": false})).unwrap();
    assert_eq!(r["done"].as_array().unwrap().len(), 1, "{r}");
    let e = &r["errors"][0];
    assert_eq!(e["id"], b.0);
    assert!(e["error"].as_str().unwrap().contains("too large for the memory available"), "{r}");
    assert!(s.develop_of(b).unwrap().negative.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// NC49: grain 30, Are-Bure-Boke (grain 80), a pre-NC43 record, then the
/// grain set to 45 by hand: Rich keeps 45 (the user's, set after the preset) and still takes back
/// Are-Bure-Boke's tone. Fails before: Rich put the grain back to 30.
#[test]
fn a_pre_nc43_switch_keeps_what_the_user_changed_after_the_preset() {
    let img = synthetic_negative(600, 400);
    let (mut r, rid, dir_r) = converted("nc48-r2-legacy-ref", &img);
    r.execute("develop.set", &json!({"values": {"grain.amount": 45.0}})).unwrap();
    r.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": dir_r.join("home").to_string_lossy()})).unwrap();
    let (mut s, id, dir) = converted("nc48-r2-legacy", &img);
    let h = dir.join("home").to_string_lossy().to_string();
    s.execute("develop.set", &json!({"values": {"grain.amount": 30.0}})).unwrap();
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Are-Bure-Boke", "home": h})).unwrap();
    make_legacy(&mut s, id);
    s.execute("develop.set", &json!({"values": {"grain.amount": 45.0}})).unwrap();
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    assert_eq!(grain(&s, id), 45.0, "the grain set after the preset stays");
    assert_eq!(look(&s, id).0, look(&r, rid).0, "Are-Bure-Boke's tone is gone: Rich's");
    let _ = std::fs::remove_dir_all(&dir_r);
    let _ = std::fs::remove_dir_all(&dir);
}

/// NC49: a background job keeps the photos' history while it runs, so a preset switch that
/// reads it (a pre-NC43 record) decides as the direct command does, and only the steps the job
/// added come back. Fails before: the worker cleared the history first (grain 0 against 30).
#[test]
fn a_background_job_reads_the_history_as_the_command_does() {
    let img = tiff16(&synthetic_negative(600, 400));
    let mut runs = Vec::new();
    for background in [false, true] {
        let (mut s, ids, dir) = library_of(&format!("nc48-r2-history-{background}"), &[("a.tif", img.clone())]);
        let id = ids["a.tif"];
        let h = dir.join("home").to_string_lossy().to_string();
        s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
        s.execute("develop.negative.convert", &json!({"home": h})).unwrap();
        s.execute("develop.set", &json!({"values": {"grain.amount": 30.0}})).unwrap();
        s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Are-Bure-Boke", "home": h})).unwrap();
        make_legacy(&mut s, id);
        let steps = s.catalog.photo(id).unwrap().history.len();
        let p = json!({"home": h, "autoOrient": false, "preset": "negcraft/Rich"});
        if background {
            let out = s.neg_batch_job(&p, crate::negtask::Progress::default()).unwrap().run().unwrap();
            s.commit_neg_batch(out).unwrap();
        } else {
            s.execute(crate::negtask::BATCH, &p).unwrap();
        }
        let ph = s.catalog.photo(id).unwrap();
        runs.push((grain(&s, id), ph.develop.clone(), ph.history.len() - steps));
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert_eq!(runs[0].0, 30.0, "the direct command takes the grain back to 30");
    assert_eq!(runs[1].0, runs[0].0, "the background job too");
    assert_eq!(runs[1].1, runs[0].1, "the same settings");
    assert_eq!(runs[1].2, runs[0].2, "the same steps added to the history, the old ones kept");
}

/// NC49: a finished job is not applied while a slider is held (an interaction is open, even
/// with its value unchanged): the commit is refused and nothing changes; once it ends, the job
/// applies as one undo step. Fails before: it was applied inside the interaction.
#[test]
fn a_job_waits_for_a_held_slider() {
    let (mut s, ids, dir) = library_of("nc48-r2-interaction", &[("a.tif", tiff16(&synthetic_negative(600, 400)))]);
    let id = ids["a.tif"];
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    let p = json!({"home": dir.join("home").to_string_lossy(), "autoOrient": false});
    let out = s.neg_batch_job(&p, crate::negtask::Progress::default()).unwrap().run().unwrap();
    s.begin_interaction("Exposure").unwrap();
    assert!(!s.neg_job_ready());
    let err = s.commit_neg_batch(out).unwrap_err().to_string();
    assert!(err.contains("in progress"), "{err}");
    assert!(s.develop_of(id).unwrap().negative.is_none(), "nothing applied inside the interaction");
    s.end_interaction().unwrap();
    assert!(s.neg_job_ready());
    let out = s.neg_batch_job(&p, crate::negtask::Progress::default()).unwrap().run().unwrap();
    let undo = s.undo.len();
    s.commit_neg_batch(out).unwrap();
    assert!(s.develop_of(id).unwrap().negative.is_some());
    assert_eq!(s.undo.len(), undo + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- NC50: engine D88 pickup

/// Engine D88 through the fork: the strip vote breaks where the capture times jump more than 30
/// minutes or a time is missing (scans of other days are other strips), and not where sprocket
/// holes come into or out of view (the test roll's DSC_0274-0279: one strip in a holder in four minutes,
/// holes clipped, none, in view). Fails before (the fork's `strip_verdicts`): the frame between two
/// mirrored frames shot days apart took their decision.
#[test]
fn the_strip_vote_follows_capture_time_not_holes() {
    use crate::cmd::negorient::{FrameVote, run_votes};
    let f = |own: Option<bool>, holder: bool, taken: Option<i64>| Some(FrameVote { horizontal: true, own, holder: Some(holder), taken });
    let seq: Vec<Option<usize>> = (0..3).map(Some).collect();
    // one strip in four minutes, holes in view, then not, then in view: the middle frame is flipped
    let one_strip = [f(Some(true), false, Some(0)), f(None, true, Some(120)), f(Some(true), false, Some(240))];
    assert_eq!(run_votes(&seq, &one_strip)[1], Some((true, "strip")));
    // the same frames shot days apart: three strips, no vote for the middle one
    let days = [f(Some(true), false, Some(0)), f(None, false, Some(86_400)), f(Some(true), false, Some(172_800))];
    assert_eq!(run_votes(&seq, &days)[1], None);
    // no capture time: continuity unknown, no vote
    let untimed = [f(Some(true), false, None), f(None, false, None), f(Some(true), false, None)];
    assert_eq!(run_votes(&seq, &untimed)[1], None);
    // an unread frame in between (a number missing from the selection) ends the strip too
    let gap: Vec<Option<usize>> = vec![Some(0), None, Some(1), Some(2)];
    assert_eq!(run_votes(&gap, &one_strip)[1], None);
}
