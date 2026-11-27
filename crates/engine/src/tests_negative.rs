//! NegCraft fork, end to end through the engine: convert a real camera scan of a negative, render
//! it headless, change a negative slider, save/re-import the XMP sidecar, unconvert.
//!
//! The scan is a camera raw of a B&W negative that you supply: set `NEGCRAFT_TEST_NEF` to its path
//! (the author's is a Nikon D3200 NEF of an HP5 frame; it is a private photograph and is not in the
//! repo). The file is read only: it is copied into a scratch folder under `target/` first, so the
//! sidecar written by the test lands next to the copy. The tests skip, saying so, when the variable
//! is unset or the file isn't there.

use std::path::PathBuf;

use lightcraft_catalog::PhotoId;
use lightcraft_develop::NegType;
use serde_json::json;

use crate::{Session, negmode};

pub(crate) fn nef() -> Option<PathBuf> {
    let Ok(p) = std::env::var("NEGCRAFT_TEST_NEF").map(PathBuf::from) else {
        eprintln!("skipped: NEGCRAFT_TEST_NEF not set (a camera raw of a B&W negative)");
        return None;
    };
    if p.is_file() {
        Some(p)
    } else {
        eprintln!("skipped: {} not found (set NEGCRAFT_TEST_NEF)", p.display());
        None
    }
}

pub(crate) fn scratch(tag: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/negcraft-tests").join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A session with a fresh library and a copy of the scan imported and selected.
pub(crate) fn session_with_scan(tag: &str) -> Option<(Session, PhotoId, PathBuf)> {
    let src = nef()?;
    let dir = scratch(tag);
    let copy = dir.join("negative.NEF");
    std::fs::copy(&src, &copy).unwrap();
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": [copy.to_string_lossy()]})).unwrap();
    let id = s.catalog.photos().next().unwrap().id;
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    Some((s, id, dir))
}

pub(crate) fn render(s: &mut Session, id: PhotoId, edge: usize) -> lightcraft_raster::Rgba8 {
    let job = s.render_job(id, edge, edge, false, true).unwrap();
    job.run().rendered.unwrap().image
}

pub(crate) fn mean_rgb(img: &lightcraft_raster::Rgba8) -> [f64; 3] {
    let mut acc = [0f64; 3];
    for p in &img.data {
        for c in 0..3 {
            acc[c] += p[c] as f64;
        }
    }
    acc.map(|v| v / img.data.len().max(1) as f64)
}

#[test]
fn real_scan_converts_renders_and_round_trips() {
    let Some((mut s, id, dir)) = session_with_scan("render") else { return };
    // before: the ordinary (orange/inverted-looking) camera rendering
    let before = render(&mut s, id, 768);

    // defaults: the engine's (border buffer included), so the statistics cover the same pixels as `negcraft convert`
    let r = s.execute("develop.negative.convert", &json!({})).unwrap();
    assert!(r["errors"].as_array().unwrap().is_empty(), "{r}");
    let d = s.develop_of(id).unwrap();
    let n = d.negative.clone().unwrap();
    assert_eq!(n.kind, NegType::Negative);
    let a = n.analysis.clone().unwrap();
    let [l, t, rr, b] = a.bounds;
    assert!(0.0 <= l && l < rr && rr <= 1.0 && 0.0 <= t && t < b && b <= 1.0, "{a:?}");
    assert!((rr - l) > 0.4 && (b - t) > 0.4, "a whole frame was found: {a:?}");
    assert!(n.auto_crop && d.crop.geometry.rect.x0 > 0.0, "cropped to the detected frame");

    // the conversion matches the engine's own CLI path (same frame, same maths)
    let pos = render(&mut s, id, 768);
    assert_ne!(pos.data, before.data);
    let conv = negative::convert_file(&dir.join("negative.NEF"), &negative::ConvertOptions::default(), None, None).unwrap();
    let scan =
        crate::negmode::scan(&dir.join("negative.NEF").to_string_lossy(), crate::negmode::ReadAs::of(&negative::ConvertOptions::default())).unwrap();
    let reference = conv.positive.into_oriented(scan.orientation);
    let reference = lightcraft_raster::resample::resize(&reference, pos.width, pos.height, lightcraft_raster::resample::Filter::Box);
    let mut diff = 0f64;
    for (p, q) in pos.data.iter().zip(&reference.data) {
        for c in 0..3 {
            diff += (p[c] as f64 - (q[c].clamp(0.0, 1.0) as f64 * 255.0)).abs();
        }
    }
    let diff = diff / (pos.data.len() * 3) as f64;
    {
        let mut g1: Vec<u8> = pos.data.iter().map(|p| p[1]).collect();
        let mut g2: Vec<u8> = reference.data.iter().map(|p| (p[1].clamp(0.0, 1.0) * 255.0) as u8).collect();
        g1.sort();
        g2.sort();
        let pc = |v: &Vec<u8>, q: usize| v[v.len() * q / 100];
        eprintln!(
            "green p5/50/95: LightCraft {} {} {}, negcraft {} {} {}",
            pc(&g1, 5),
            pc(&g1, 50),
            pc(&g1, 95),
            pc(&g2, 5),
            pc(&g2, 50),
            pc(&g2, 95)
        );
    }
    if let Ok(out) = std::env::var("NEGCRAFT_TEST_DUMP") {
        let png = |img: &lightcraft_raster::Rgba8, name: &str| {
            let b = lightcraft_codecs::encode_png(&lightcraft_codecs::EncodeImage::rgba8(img), &lightcraft_codecs::EncodeMeta::default()).unwrap();
            std::fs::write(std::path::Path::new(&out).join(name), b).unwrap();
        };
        png(&before, "before.png");
        png(&pos, "lightcraft.png");
        png(&reference.map(|p| p.map(|v| lightcraft_color::transfer::srgb_to_linear(v.clamp(0.0, 1.0)))).to_srgb8(), "negcraft.png");
    }
    let m = mean_rgb(&pos);
    eprintln!("negative: {}×{} positive, mean RGB {m:.1?}, mean |LightCraft − negcraft| {diff:.2} levels, analysis {a:?}", pos.width, pos.height);
    assert!(diff < 3.0, "LightCraft's render departs from the engine's conversion by {diff:.2} levels on average");
    assert!((40.0..215.0).contains(&((m[0] + m[1] + m[2]) / 3.0)), "{m:?}");
    assert!((m[0] - m[2]).abs() < 12.0, "a B&W frame renders neutral, not orange or cyan: {m:?}");

    // a wider border buffer leaves more of the frame's edges out of the statistics
    let bb = s.develop_of(id).unwrap().negative.as_ref().unwrap().border_buffer;
    s.execute("develop.negative.set", &json!({"values": {"negative.borderBuffer": bb + 10.0}})).unwrap();
    let buffered = render(&mut s, id, 768);
    assert_ne!(buffered.data, pos.data, "the border buffer changes the analysis");
    let m5 = mean_rgb(&buffered);
    eprintln!("border buffer {bb} → {} %: mean RGB {m:.1?} → {m5:.1?}", bb + 10.0);

    // a negative slider re-renders the source (source cache key) …
    s.execute("develop.set", &json!({"control": "negative.brightness", "value": 30})).unwrap();
    let brighter = render(&mut s, id, 768);
    let mb = mean_rgb(&brighter);
    assert!(mb[1] > m5[1] + 5.0, "Brightness +30 brightens the midtones: {m5:?} → {mb:?}");
    // … and so does the border buffer (analysed region → statistics)
    s.execute("develop.negative.set", &json!({"values": {"negative.borderBuffer": 20}, "options": {"tone_profile": "lab-soft"}})).unwrap();
    assert_eq!(s.develop_of(id).unwrap().negative.as_ref().unwrap().tone.extra.get("tone_profile"), Some(&json!("lab-soft")));
    let q = s.execute("develop.negative.region", &json!({})).unwrap();
    assert!(q["quad"].is_array(), "{q}");

    // film-base eyedropper: the black holder outside the frame is refused, the frame's own
    // brightest-in-negative area (the film base the analysis found) is accepted
    let d = s.develop_of(id).unwrap();
    let bounds = d.negative.as_ref().unwrap().analysis.as_ref().unwrap().bounds;
    let holder = s.execute("develop.negative.sampleBase", &json!({"x": 0.5, "y": (bounds[1] * 0.5).max(0.005)}));
    assert!(holder.as_ref().is_err_and(|e| e.to_string().contains("not film base")), "{holder:?}");
    assert_eq!(s.develop_of(id).unwrap().negative, d.negative, "a refused sample changes nothing");

    // XMP: saved in the neg: namespace, restored by a fresh library
    s.execute("photo.saveMetadataToFile", &json!({})).unwrap();
    let xmp = std::fs::read_to_string(dir.join("negative.xmp")).unwrap();
    assert!(xmp.contains("<neg:type>negative</neg:type>"), "{xmp}");
    assert!(xmp.contains("<neg:tone.brightness>30.0</neg:tone.brightness>"), "{xmp}");
    let saved = s.develop_of(id).unwrap();
    drop(s);
    let mut s2 = Session::new().with_fs();
    s2.open_library(dir.join("lib2"), false).unwrap();
    s2.execute("library.import", &json!({"paths": [dir.join("negative.NEF").to_string_lossy()]})).unwrap();
    let p2 = s2.catalog.photos().next().unwrap().clone();
    assert_eq!(p2.develop.negative, saved.negative, "conversion restored from the sidecar");

    // an upstream LightCraft rewriting lc:settings without `negative` loses nothing
    let stripped = {
        let mut v: serde_json::Value = serde_json::to_value(&*saved).unwrap();
        v.as_object_mut().unwrap().remove("negative");
        serde_json::to_string(&v).unwrap()
    };
    let mut upstream = (*saved).clone();
    upstream.negative = None;
    let packet = xmp.replace(&serde_json::to_string(&*saved).unwrap().replace('<', "&lt;").replace('>', "&gt;"), &stripped);
    let sc = crate::sidecar::parse_sidecar(&packet, true).unwrap();
    match sc.develop {
        Some(crate::sidecar::DevelopPatch::Full(d)) => assert_eq!(d.negative, saved.negative),
        other => panic!("{other:?}"),
    }

    // unconvert: the ordinary photo again, auto crop removed
    s2.execute("library.select", &json!({"ids": [p2.id.0]})).unwrap();
    s2.execute("develop.negative.unconvert", &json!({})).unwrap();
    let d = s2.develop_of(p2.id).unwrap();
    assert!(d.negative.is_none() && d.crop.geometry == lightcraft_geom::CropGeometry::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn negative_controls_and_commands_refuse_unconverted_photos() {
    let mut s = Session::with_demo();
    let id = s.active().unwrap();
    let e = s.execute("develop.set", &json!({"control": "negative.contrast", "value": 13})).unwrap_err();
    assert!(e.to_string().contains("not converted"), "{e}");
    assert!(s.execute("develop.negative.set", &json!({"values": {"negative.contrast": 13}})).is_err());
    let e = s.execute("develop.negative.convert", &json!({})).unwrap_err();
    assert!(e.to_string().contains("not a film scan"), "{e}");
    // Edit Only needs no scan: the panel state is stored, the source stays ordinary
    s.execute("develop.negative.convert", &json!({"type": "edit-only"})).unwrap();
    let d = s.develop_of(id).unwrap();
    assert_eq!(d.negative.as_ref().map(|n| n.kind), Some(NegType::EditOnly));
    assert_eq!(crate::negmode::source_key(&d), 0);
    s.execute("develop.set", &json!({"control": "negative.contrast", "value": 13})).unwrap();
    assert_eq!(s.develop_of(id).unwrap().negative.as_ref().unwrap().tone.tone_contrast, 13.0);
    let e = s.execute("develop.negative.set", &json!({"values": {"light.exposure": 1}})).unwrap_err();
    assert!(e.to_string().contains("not a negative control"), "{e}");
    let e = s.execute("develop.negative.set", &json!({"values": {"negative.fade": 10}, "mode": "sepia"})).unwrap_err();
    assert!(e.to_string().contains("mode"), "{e}");
    s.execute("develop.negative.reset", &json!({})).unwrap();
    assert_eq!(s.develop_of(id).unwrap().negative.as_ref().unwrap().tone, crate::negmode::fresh_settings().tone);
    s.execute("develop.negative.unconvert", &json!({})).unwrap();
    assert!(s.develop_of(id).unwrap().negative.is_none());
    // every negative command is in the registry (and therefore an MCP tool)
    for c in [
        "develop.negative.convert",
        "develop.negative.set",
        "develop.negative.sampleBase",
        "develop.negative.unconvert",
        "develop.negative.reset",
        "develop.negative.rollAnalyze",
        "develop.negative.region",
        "develop.negative.choices",
        "develop.negative.positiveCopy",
        "develop.negative.presets",
        "develop.negative.presetApply",
        "develop.negative.presetSave",
        "develop.negative.presetDefault",
        "film.set",
        "film.info",
        "film.caption",
        "film.keywords",
        "develop.negative.neutral",
        "develop.negative.sharpen",
        "develop.negative.match",
        "develop.negative.analysis",
        "develop.negative.rollCreate",
        "develop.negative.rolls",
        "develop.negative.rollEdit",
        "develop.negative.warnings",
    ] {
        assert!(crate::cmd::find_command(c).is_some(), "{c}");
    }
}

/// Rotate keeps the crop on the same part of the image (NegCraft fork fix; the auto crop of a
/// converted negative made it visible).
#[test]
fn rotate_turns_the_crop_with_the_photo() {
    use lightcraft_geom::Rect;
    let mut s = Session::with_demo();
    let id = s.active().unwrap();
    let crop = Rect { x0: 0.1, y0: 0.2, x1: 0.5, y1: 0.9 };
    let mut d = (*s.develop_of(id).unwrap()).clone();
    d.crop.geometry.rect = crop;
    s.set_develop(id, d, "Crop").unwrap();
    s.execute("photo.rotateRight", &json!({})).unwrap();
    let r = s.develop_of(id).unwrap().crop.geometry.rect;
    // a quarter turn clockwise: (x, y) → (1 − y, x)
    let want = Rect { x0: 0.1, y0: 0.1, x1: 0.8, y1: 0.5 };
    for (a, b) in [(r.x0, want.x0), (r.y0, want.y0), (r.x1, want.x1), (r.y1, want.y1)] {
        assert!((a - b).abs() < 1e-12, "{r:?} vs {want:?}");
    }
    s.execute("photo.rotateLeft", &json!({})).unwrap();
    let back = s.develop_of(id).unwrap().crop.geometry.rect;
    assert!((back.x0 - crop.x0).abs() < 1e-12 && (back.y1 - crop.y1).abs() < 1e-12, "{back:?}");
    for _ in 0..4 {
        s.execute("photo.rotateRight", &json!({})).unwrap();
    }
    let full = s.develop_of(id).unwrap().crop.geometry.rect;
    assert!((full.x1 - crop.x1).abs() < 1e-12 && (full.y0 - crop.y0).abs() < 1e-12, "{full:?}");
}

/// A linear scan of a colour negative: orange rebate around coloured patches with a little texture.
pub(crate) fn synthetic_negative(w: usize, h: usize) -> lightcraft_raster::Rgb32f {
    let base = [0.85f32, 0.45, 0.25];
    lightcraft_raster::Rgb32f::from_fn(w, h, |x, y| {
        let (bx, by) = (w / 10, h / 10);
        if x < bx || y < by || x >= w - bx || y >= h - by {
            return base;
        }
        // patches large enough that a one-pixel difference in the detected frame barely shows
        let k = ((x / (w / 12).max(1)) * 7 + (y / (h / 9).max(1)) * 3) % 9;
        let d = [0.3 + 0.12 * (k % 3) as f32, 0.4 + 0.1 * ((k / 3) % 3) as f32, 0.5 + 0.08 * (k % 4) as f32];
        // faint, coarse texture: the app takes its statistics from the half-size image, and fine
        // pixel noise (unlike film grain) would average away there and move the black/white points
        let n = ((x / 6 + y / 4) % 7) as f32 * 0.0003;
        [0, 1, 2].map(|c| base[c] * 10f32.powf(-d[c]) + n)
    })
}

/// A session with a fresh library and the file `name` (made of `bytes`) imported and selected.
pub(crate) fn session_with_file(tag: &str, name: &str, bytes: &[u8]) -> (Session, PhotoId, PathBuf) {
    let dir = scratch(tag);
    let file = dir.join(name);
    std::fs::write(&file, bytes).unwrap();
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": [file.to_string_lossy()]})).unwrap();
    let id = s.catalog.photos().next().unwrap().id;
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    (s, id, file)
}

/// The three non-camera sources, generated here: a 16-bit linear TIFF, an 8-bit sRGB JPEG and a
/// scanner (LinearRaw) DNG.
pub(crate) fn synthetic_scans(w: usize, h: usize) -> Vec<(&'static str, Vec<u8>, &'static str)> {
    use lightcraft_codecs::{ChromaSubsampling, EncodeImage, EncodeMeta, Samples, TiffCompression};
    let img = synthetic_negative(w, h);
    let u16s: Vec<u16> = img.data.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)).collect();
    let tiff =
        lightcraft_codecs::encode_tiff(&EncodeImage::new(w as u32, h as u32, 3, Samples::U16(&u16s)), TiffCompression::None, &EncodeMeta::default())
            .unwrap();
    let u8s: Vec<u8> =
        img.data.iter().flat_map(|p| p.map(|v| (lightcraft_color::transfer::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8)).collect();
    let jpeg = lightcraft_codecs::encode_jpeg(
        &EncodeImage::new(w as u32, h as u32, 3, Samples::U8(&u8s)),
        97,
        ChromaSubsampling::S444,
        &EncodeMeta::default(),
    )
    .unwrap();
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
        color: Default::default(),
        wb_multipliers: None,
        linearized: false,
        opcodes: Default::default(),
        metadata: Default::default(),
    };
    let o = lightcraft_raw::dngwrite::DngWriteOptions { compression: lightcraft_raw::dngwrite::DngCompression::Uncompressed, ..Default::default() };
    let dng = lightcraft_raw::dngwrite::write_dng(&raw, &o).unwrap();
    vec![("scan.tif", tiff, "tiff"), ("scan.jpg", jpeg, "jpeg"), ("scan.dng", dng, "scanner-dng")]
}

/// TIFF, JPEG and scanner-DNG scans convert through the same commands as a camera raw, and render
/// what `negcraft convert` renders for the same file.
#[test]
fn tiff_jpeg_and_scanner_dng_scans_convert() {
    for (name, bytes, kind) in synthetic_scans(640, 420) {
        let (mut s, id, file) = session_with_file(&format!("input-{kind}"), name, &bytes);
        let before = render(&mut s, id, 512);
        let r = s.execute("develop.negative.convert", &json!({})).unwrap();
        assert_eq!(r["errors"].as_array().map(Vec::len), Some(0), "{name}: {r}");
        assert_eq!(r["converted"][0]["source"], kind, "{name}");
        assert_eq!(r["converted"][0]["detector"], "frame", "{name}: the generic frame detector finds the rebate");
        let d = s.develop_of(id).unwrap();
        let a = d.negative.as_ref().unwrap().analysis.clone().unwrap();
        assert!(a.film_base.is_some() && a.bounds[0] > 0.05 && a.bounds[2] < 0.95, "{name}: {a:?}");
        // LightCraft gives raw files capture sharpening and colour noise reduction by default (a DNG
        // is a raw file); they act on the positive. Off here: this compares the conversion itself.
        s.execute("develop.set", &json!({"control": "detail.sharpenAmount", "value": 0})).unwrap();
        s.execute("develop.set", &json!({"control": "detail.nrColor", "value": 0})).unwrap();
        let pos = render(&mut s, id, 512);
        assert_ne!(pos.data, before.data, "{name}");
        let conv = negative::convert(&file, &negative::ConvertOptions::default(), &negative::Job::default()).unwrap();
        let reference = lightcraft_raster::resample::resize(&conv.positive, pos.width, pos.height, lightcraft_raster::resample::Filter::Box);
        let mut diff = 0f64;
        for (p, q) in pos.data.iter().zip(&reference.data) {
            for c in 0..3 {
                diff += (p[c] as f64 - (q[c].clamp(0.0, 1.0) as f64 * 255.0)).abs();
            }
        }
        let diff = diff / (pos.data.len() * 3) as f64;
        if let Ok(out) = std::env::var("NEGCRAFT_TEST_DUMP") {
            let png = |img: &lightcraft_raster::Rgba8, n: &str| {
                let b =
                    lightcraft_codecs::encode_png(&lightcraft_codecs::EncodeImage::rgba8(img), &lightcraft_codecs::EncodeMeta::default()).unwrap();
                std::fs::write(std::path::Path::new(&out).join(n), b).unwrap();
            };
            png(&pos, &format!("{kind}-lightcraft.png"));
            png(
                &reference.map(|p| p.map(|v| lightcraft_color::transfer::srgb_to_linear(v.clamp(0.0, 1.0)))).to_srgb8(),
                &format!("{kind}-negcraft.png"),
            );
        }
        let rm = [0, 1, 2].map(|c| reference.data.iter().map(|p| p[c].clamp(0.0, 1.0) as f64 * 255.0).sum::<f64>() / reference.data.len() as f64);
        eprintln!(
            "{name}: {}×{} positive, mean RGB {:.1?} (negcraft {rm:.1?}), mean |LightCraft − negcraft| {diff:.2} levels, analysis {a:?}",
            pos.width,
            pos.height,
            mean_rgb(&pos)
        );
        assert!(diff < 6.0, "{name}: LightCraft's render departs from the engine's conversion by {diff:.2} levels on average");
        // a Source setting that contradicts the file is refused, and changes nothing
        let e = s.execute("develop.negative.convert", &json!({"source": "camera"})).unwrap_err();
        assert!(e.to_string().contains("does not match the file"), "{name}: {e}");
        assert_eq!(s.develop_of(id).unwrap().negative, d.negative, "{name}");
        // choke grows the frame; an 8-bit scan is flagged
        let r = s.execute("develop.negative.convert", &json!({"choke": 3})).unwrap();
        let b = s.develop_of(id).unwrap().negative.as_ref().unwrap().analysis.as_ref().unwrap().bounds;
        assert!(b[0] < a.bounds[0] && b[2] > a.bounds[2], "{name}: choke {b:?} vs {:?}", a.bounds);
        let codes: Vec<&str> = r["converted"][0]["warnings"].as_array().unwrap().iter().filter_map(|w| w["code"].as_str()).collect();
        assert_eq!(codes.contains(&"8-bit"), kind == "jpeg", "{name}: {codes:?}");
        s.execute("develop.negative.unconvert", &json!({})).unwrap();
        assert!(s.develop_of(id).unwrap().negative.is_none(), "{name}");
    }
}

/// Three frames of one synthetic roll as 16-bit linear TIFFs, in one library: the same film (base),
/// each exposed differently, the last one with a cast. Returns the session, the ids in file order
/// and the scratch folder.
pub(crate) fn session_with_roll(tag: &str) -> (Session, Vec<PhotoId>, PathBuf) {
    use lightcraft_codecs::{EncodeImage, EncodeMeta, Samples, TiffCompression};
    let dir = scratch(tag);
    let (w, h) = (480usize, 320usize);
    let mut paths = Vec::new();
    for (i, gain) in [[1.0f32, 1.0, 1.0], [0.8, 0.8, 0.8], [0.9, 1.0, 0.75]].iter().enumerate() {
        let img = synthetic_negative(w, h);
        let (bx, by) = (w / 10, h / 10);
        let u16s: Vec<u16> = img
            .data
            .iter()
            .enumerate()
            .flat_map(|(k, p)| {
                let (x, y) = (k % w, k / w);
                let rebate = x < bx || y < by || x >= w - bx || y >= h - by;
                // the exposure (and cast) of the picture, not of the film base
                [0, 1, 2].map(|c| ((if rebate { p[c] } else { p[c] * gain[c] }).clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)
            })
            .collect();
        let bytes = lightcraft_codecs::encode_tiff(
            &EncodeImage::new(w as u32, h as u32, 3, Samples::U16(&u16s)),
            TiffCompression::None,
            &EncodeMeta::default(),
        )
        .unwrap();
        let path = dir.join(format!("frame{}.tif", i + 1));
        std::fs::write(&path, bytes).unwrap();
        paths.push(path.to_string_lossy().to_string());
    }
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    s.execute("library.import", &json!({"paths": paths})).unwrap();
    let mut photos: Vec<(String, PhotoId)> = s.catalog.photos().map(|p| (p.file_name.clone(), p.id)).collect();
    photos.sort();
    let ids: Vec<PhotoId> = photos.into_iter().map(|p| p.1).collect();
    assert_eq!(ids.len(), 3);
    (s, ids, dir)
}

pub(crate) fn neg(s: &Session, id: PhotoId) -> lightcraft_develop::NegativeSettings {
    s.develop_of(id).unwrap().negative.clone().unwrap()
}

/// Match: the other frames get the master's settings and analysis and stay editable; Undo takes it
/// back; the conversion survives the sidecar.
#[test]
fn match_copies_the_master_analysis_and_settings() {
    let (mut s, ids, _dir) = session_with_roll("match");
    let all: Vec<u64> = ids.iter().map(|i| i.0).collect();
    // only the master is converted and adjusted
    s.execute("library.select", &json!({"ids": [all[0]]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.contrast": 20, "negative.temp": 12}, "options": {"tone_profile": "lab-soft"}}))
        .unwrap();
    let master = neg(&s, ids[0]);
    assert!(s.execute("develop.negative.match", &json!({})).unwrap_err().to_string().contains("together with the master"), "one photo selected");
    s.execute("library.select", &json!({"ids": all})).unwrap();
    let r = s.execute("develop.negative.match", &json!({"master": all[0]})).unwrap();
    assert_eq!(r["matched"], json!([all[1], all[2]]), "{r}");
    for id in &ids[1..] {
        let n = neg(&s, *id);
        assert_eq!(n.tone, master.tone, "the master's settings");
        let sh = n.shared.clone().expect("a stored analysis");
        assert_eq!((sh.kind.as_str(), sh.name.as_str()), ("match", "frame1.tif"));
        assert!(n.analysis.is_some() && n.auto_crop, "the target is cropped to its own frame");
        assert_eq!(crate::negmode::analysis_label(&n), "match: frame1.tif");
        // what it renders with is the master's analysis, not its own
        let o = crate::negmode::convert_options(&n).unwrap();
        let path = match &s.catalog.photo(*id).unwrap().source {
            lightcraft_catalog::Source::File { path } => path.clone(),
            _ => unreachable!(),
        };
        let scan = crate::negmode::scan(&path, crate::negmode::ReadAs::of(&o)).unwrap();
        let own = crate::negmode::own_info(&scan, &n, &o).unwrap();
        let used = crate::negmode::render_info(&scan, &n, &o).unwrap();
        let mo = crate::negmode::convert_options(&master).unwrap();
        let mpath = match &s.catalog.photo(ids[0]).unwrap().source {
            lightcraft_catalog::Source::File { path } => path.clone(),
            _ => unreachable!(),
        };
        let mscan = crate::negmode::scan(&mpath, crate::negmode::ReadAs::of(&mo)).unwrap();
        let minfo = crate::negmode::own_info(&mscan, &master, &mo).unwrap();
        assert_eq!(used.density_lo, minfo.density_lo);
        assert_ne!(used.density_lo, own.density_lo, "a differently exposed frame has other points of its own");
    }
    // the master itself is untouched; a matched frame still takes edits
    assert_eq!(neg(&s, ids[0]), master);
    s.execute("library.select", &json!({"ids": [all[1]]})).unwrap();
    let before = render(&mut s, ids[1], 256);
    s.execute("develop.negative.set", &json!({"values": {"negative.brightness": 25}})).unwrap();
    assert_ne!(render(&mut s, ids[1], 256).data, before.data);
    assert_eq!(neg(&s, ids[1]).shared.map(|sh| sh.kind), Some("match".into()), "an edit keeps the matched analysis");
    // This Image Only gives the frame its own analysis back
    s.execute("develop.negative.analysis", &json!({"use": "this"})).unwrap();
    assert!(neg(&s, ids[1]).shared.is_none());
    // the sidecar carries the matched analysis
    let p3 = s.catalog.photo(ids[2]).unwrap().clone();
    let xmp = crate::sidecar::sidecar_packet(&p3, &s.catalog);
    let parsed = crate::sidecar::parse_sidecar(&xmp, false).unwrap();
    match parsed.develop {
        Some(crate::sidecar::DevelopPatch::Full(d)) => assert_eq!(d.negative, p3.develop.negative, "{xmp}"),
        _ => panic!("no develop settings in the sidecar: {xmp}"),
    }
    // a photo that is not converted can't be the master
    s.execute("library.select", &json!({"ids": all})).unwrap();
    s.execute("develop.negative.unconvert", &json!({"ids": [all[0]]})).unwrap();
    assert!(s.execute("develop.negative.match", &json!({"master": all[0]})).unwrap_err().to_string().contains("not converted"));
}

/// Roll analysis: built at convert time or from converted frames, kept in the roll library, chosen
/// per image with a process mode; the capture checks flag the frame whose base differs.
#[test]
fn roll_analysis_library_and_per_image_choice() {
    let (mut s, ids, dir) = session_with_roll("roll");
    let all: Vec<u64> = ids.iter().map(|i| i.0).collect();
    let lib = dir.join("rolls.json").to_string_lossy().to_string();
    s.execute("library.select", &json!({"ids": all})).unwrap();
    // Convert with Roll Analysis: every frame renders with the new roll
    let r = s.execute("develop.negative.convert", &json!({"roll": true, "rollName": "Test roll", "library": lib})).unwrap();
    assert_eq!(r["roll"], json!({"roll": "user/Test roll", "frames": 3}), "{r}");
    for id in &ids {
        let n = neg(&s, *id);
        assert_eq!(crate::negmode::analysis_label(&n), "roll: user/Test roll (pro)");
    }
    let listed = s.execute("develop.negative.rolls", &json!({"library": lib})).unwrap();
    assert_eq!(listed["rolls"][0]["roll"], "user/Test roll");
    assert_eq!((listed["rolls"][0]["frames"].as_u64(), listed["rolls"][0]["singleFrame"].as_bool()), (Some(3), Some(false)));
    // the roll changes how the odd frame renders; the modes differ from each other
    s.execute("library.select", &json!({"ids": [all[2]]})).unwrap();
    let pro = render(&mut s, ids[2], 256);
    s.execute("develop.negative.analysis", &json!({"use": "this"})).unwrap();
    let own = render(&mut s, ids[2], 256);
    assert_ne!(pro.data, own.data, "the roll's balance replaces the frame's own");
    assert!(s.execute("develop.negative.analysis", &json!({"use": "roll"})).is_err(), "no roll to keep: one must be named");
    s.execute("develop.negative.analysis", &json!({"use": "roll", "roll": "Test roll", "mode": "darkroom", "library": lib})).unwrap();
    let dark = render(&mut s, ids[2], 256);
    assert_ne!(dark.data, pro.data);
    assert_eq!(crate::negmode::analysis_label(&neg(&s, ids[2])), "roll: user/Test roll (darkroom)");
    // the mode alone changes without naming the roll (and without the library)
    s.execute("develop.negative.analysis", &json!({"use": "roll", "mode": "pro", "library": dir.join("missing.json").to_string_lossy()})).unwrap();
    assert_eq!(render(&mut s, ids[2], 256).data, pro.data, "back to the first render: the roll data is stored with the photo");
    assert!(s.execute("develop.negative.analysis", &json!({"use": "roll", "roll": "nope", "library": lib})).is_err());
    assert!(s.execute("develop.negative.analysis", &json!({"use": "roll", "mode": "glossy"})).is_err());
    // a single-frame calibration from one converted frame, in its own group, not applied
    s.execute("library.select", &json!({"ids": [all[0]]})).unwrap();
    let c = s.execute("develop.negative.rollCreate", &json!({"name": "Chart", "group": "calibrations", "apply": false, "library": lib})).unwrap();
    assert_eq!((c["roll"].as_str(), c["singleFrame"].as_bool(), c["applied"].as_u64()), (Some("calibrations/Chart"), Some(true), Some(0)), "{c}");
    assert_eq!(crate::negmode::analysis_label(&neg(&s, ids[0])), "roll: user/Test roll (pro)", "not applied");
    // library edits: rename, group, hide, remove; photos keep the analysis they were given
    let e = s.execute("develop.negative.rollEdit", &json!({"roll": "calibrations/Chart", "rename": "Test roll", "group": "user", "library": lib}));
    assert!(e.is_ok(), "rename within its own group: {e:?}");
    assert!(
        s.execute("develop.negative.rollEdit", &json!({"roll": "calibrations/Test roll", "group": "user", "library": lib})).is_err(),
        "a name collision is refused"
    );
    let r = s.execute("develop.negative.rollEdit", &json!({"roll": "user/Test roll", "rename": "Portra", "library": lib})).unwrap();
    // the photos that use the roll take its new name (only the label: the next asserts check renders)
    assert_eq!(r["relabelled"].as_u64(), Some(3), "{r}");
    for id in &ids {
        let n = neg(&s, *id);
        assert!(crate::negmode::analysis_label(&n).starts_with("roll: user/Portra ("), "{}", crate::negmode::analysis_label(&n));
        assert_eq!(n.shared.as_ref().map(|sh| sh.data["name"].clone()), Some(json!("Portra")));
    }
    let r = s.execute("develop.negative.rollEdit", &json!({"hideGroup": "calibrations", "library": lib})).unwrap();
    assert_eq!(r["hiddenGroups"], json!(["calibrations"]));
    let r = s.execute("develop.negative.rollEdit", &json!({"roll": "calibrations/Test roll", "remove": true, "library": lib})).unwrap();
    assert_eq!(r["rolls"], json!(["user/Portra"]));
    assert!(s.execute("develop.negative.rollEdit", &json!({"library": lib})).is_err(), "nothing to change");
    // a bad mode is refused before anything is saved: the roll of that name is not replaced
    let saved = std::fs::read(&lib).unwrap();
    s.execute("library.select", &json!({"ids": [all[0]]})).unwrap();
    assert!(s.execute("develop.negative.rollCreate", &json!({"name": "Portra", "mode": "typo", "library": lib})).is_err());
    let e = s.execute("develop.negative.convert", &json!({"ids": all, "roll": true, "rollName": "Portra", "rollMode": "typo", "library": lib}));
    assert!(e.is_err());
    assert!(s.execute("develop.negative.rollEdit", &json!({"showGroup": "never hidden", "library": lib})).is_err(), "nothing to change");
    assert_eq!(std::fs::read(&lib).unwrap(), saved, "refused commands leave the library file as it was");
    assert!(s.execute("develop.negative.rollEdit", &json!({"roll": "user/Portra", "rename": "a/b", "library": lib})).is_err());
    assert_eq!(render(&mut s, ids[2], 256).data, pro.data, "renaming a roll changes no photo");
    // a damaged library file is an error, not a crash, and is left alone
    let broken = dir.join("broken.json");
    std::fs::write(&broken, b"{ not json").unwrap();
    assert!(s.execute("develop.negative.rolls", &json!({"library": broken.to_string_lossy()})).is_err());
    assert!(s.execute("develop.negative.rollCreate", &json!({"library": broken.to_string_lossy()})).is_err());
    assert_eq!(std::fs::read(&broken).unwrap(), b"{ not json");
    // another program holding the library's lock is a prompt, readable
    // error ("busy"), never a hang, and the library is left as it was
    let held = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(format!("{lib}.lock")).unwrap();
    held.lock().unwrap();
    let before = std::fs::read(&lib).unwrap();
    let t0 = std::time::Instant::now();
    let e = s.execute("develop.negative.rollEdit", &json!({"roll": "user/Portra", "rename": "Busy", "library": lib})).unwrap_err();
    assert!(t0.elapsed() < std::time::Duration::from_secs(3), "gave up quickly: {:?}", t0.elapsed());
    assert!(e.to_string().contains("busy"), "{e}");
    s.execute("library.select", &json!({"ids": [all[0]]})).unwrap();
    assert!(s.execute("develop.negative.rollCreate", &json!({"name": "Busy", "library": lib})).unwrap_err().to_string().contains("busy"));
    assert_eq!(std::fs::read(&lib).unwrap(), before);
    held.unlock().unwrap();
    assert!(s.execute("develop.negative.rollEdit", &json!({"roll": "user/Portra", "rename": "Busy", "library": lib})).is_ok(), "free again");
    // capture checks: same film base on every frame, no camera settings in these files
    s.execute("library.select", &json!({"ids": all})).unwrap();
    let w = s.execute("develop.negative.warnings", &json!({})).unwrap();
    assert_eq!((w["frames"].as_u64(), w["warnings"].as_array().map(Vec::len)), (Some(3), Some(0)), "{w}");
    // sample a much darker "base" on one frame: it is refused, so darken through the settings instead
    let mut d = (*s.develop_of(ids[1]).unwrap()).clone();
    let a = d.negative.as_mut().unwrap().analysis.as_mut().unwrap();
    a.film_base = a.film_base.map(|b| b.map(|v| v * 0.5));
    s.set_develop(ids[1], d, "test").unwrap();
    let w = s.execute("develop.negative.warnings", &json!({})).unwrap();
    let hits: Vec<(&str, u64)> = w["warnings"].as_array().unwrap().iter().map(|x| (x["code"].as_str().unwrap(), x["id"].as_u64().unwrap())).collect();
    assert_eq!(hits, vec![("exposure-drift", all[1])], "{w}");
    assert_eq!(w["warnings"][0]["file"], "frame2.tif");
}

/// The neutral picker sets the film Temp / Tint that make the clicked area grey; the sharpening
/// presets set LightCraft's Detail values; `colorModel` is the engine's colour model, not the film mode.
#[test]
fn neutral_picker_sharpening_presets_and_colour_model() {
    let (name, bytes, _) = synthetic_scans(640, 420).remove(0);
    let (mut s, id, _file) = session_with_file("neutral", name, &bytes);
    let e = s.execute("develop.negative.neutral", &json!({"x": 0.5, "y": 0.5})).unwrap_err();
    assert!(e.to_string().contains("not converted"), "{e}");
    s.execute("develop.negative.convert", &json!({"colorModel": "lab-warm", "mode": "color"})).unwrap();
    let n = neg(&s, id);
    assert_eq!((n.tone.extra.get("color_model"), n.tone.mode), (Some(&json!("lab-warm")), lightcraft_develop::NegMode::Color));
    assert!(s.execute("develop.negative.set", &json!({"colorModel": "frontier"})).is_err(), "only the engine's own colour models");
    s.execute("develop.negative.set", &json!({"colorModel": "basic"})).unwrap();
    // one patch of the picture: after the pick its mean is neutral
    let patch = |img: &lightcraft_raster::Rgba8| {
        let (cx, cy) = (img.width / 2, img.height / 2);
        let mut acc = [0f64; 3];
        for y in cy - 3..cy + 3 {
            for x in cx - 3..cx + 3 {
                let p = img.data[y * img.width + x];
                for c in 0..3 {
                    acc[c] += p[c] as f64 / 36.0;
                }
            }
        }
        acc
    };
    let spread = |m: [f64; 3]| m.iter().cloned().fold(f64::MIN, f64::max) - m.iter().cloned().fold(f64::MAX, f64::min);
    let before = patch(&render(&mut s, id, 512));
    let r = s.execute("develop.negative.neutral", &json!({"x": 0.5, "y": 0.5})).unwrap();
    let n = neg(&s, id);
    assert_eq!((r["temp"].as_f64(), r["tint"].as_f64()), (Some(n.tone.temp), Some(n.tone.tint)));
    assert!(n.tone.temp != 0.0 || n.tone.tint != 0.0, "a coloured patch needs a correction: {r}");
    assert!(n.tone.temp.abs() <= 200.0 && n.tone.tint.abs() <= 200.0);
    let after = patch(&render(&mut s, id, 512));
    eprintln!("neutral pick: patch {before:.1?} -> {after:.1?} (temp {}, tint {})", n.tone.temp, n.tone.tint);
    assert!(spread(after) < spread(before) * 0.35 && spread(after) < 14.0, "{before:?} -> {after:?}");
    // the Temp / Tint controls hold the engine's whole range
    s.execute("develop.set", &json!({"control": "negative.temp", "value": 180})).unwrap();
    assert_eq!(neg(&s, id).tone.temp, 180.0);
    // B&W has no balance to pick
    s.execute("develop.negative.set", &json!({"mode": "bw"})).unwrap();
    assert!(s.execute("develop.negative.neutral", &json!({"x": 0.5, "y": 0.5})).unwrap_err().to_string().contains("B&W"));
    // sharpening presets
    use crate::cmd::negative::sharpen_preset_of;
    assert_eq!(sharpen_preset_of(&s.develop_of(id).unwrap()), "off", "LightCraft does not sharpen a TIFF by default");
    s.execute("develop.set", &json!({"control": "detail.sharpenAmount", "value": 40})).unwrap();
    assert_eq!(sharpen_preset_of(&s.develop_of(id).unwrap()), "leave", "a raw file's default (40) is none of the presets");
    for preset in ["off", "lab", "scanner"] {
        s.execute("develop.negative.sharpen", &json!({"preset": preset})).unwrap();
        assert_eq!(sharpen_preset_of(&s.develop_of(id).unwrap()), preset);
    }
    let d = s.develop_of(id).unwrap();
    assert_eq!(s.execute("develop.negative.sharpen", &json!({"preset": "leave"})).unwrap()["changed"], 0);
    assert_eq!(s.develop_of(id).unwrap(), d);
    assert!(s.execute("develop.negative.sharpen", &json!({"preset": "crunchy"})).is_err());
    assert!(s.execute("develop.negative.sharpen", &json!({})).is_err());
}

/// Film metadata: set and checked, searchable, captioned, kept in the sidecar; a positive copy is
/// rendered, added to the library on top of the original and carries the film metadata.
#[test]
fn film_metadata_and_positive_copies() {
    let (name, bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, id, file) = session_with_file("film", name, &bytes);
    // film metadata needs no conversion
    let r = s.execute("film.set", &json!({"filmStock": "Kodak Portra 400", "filmIso": 400, "shotIso": "800", "pushPull": "+1", "cameraModel": "Pentax 67", "filmFormat": "6x7", "focalLength": "105mm", "developer": "C-41"})).unwrap();
    assert_eq!(r["changed"], 1);
    assert!(s.execute("film.set", &json!({"filmIso": "fast"})).unwrap_err().to_string().contains("whole number"));
    assert!(s.execute("film.set", &json!({"filmColour": "x"})).unwrap_err().to_string().contains("not a film field"));
    assert!(s.execute("film.set", &json!({})).is_err());
    let film = s.catalog.photo(id).unwrap().meta.film.clone();
    assert_eq!(
        (film.get("film_iso").map(String::as_str), film.get("push_pull").map(String::as_str), film.get("focal_length").map(String::as_str)),
        (Some("400"), Some("1"), Some("105"))
    );
    assert!(s.develop_of(id).unwrap().negative.is_none(), "film metadata does not convert the photo");
    let info = s.execute("film.info", &json!({})).unwrap();
    assert_eq!(info["film"]["film_stock"], "Kodak Portra 400");
    assert!(info["caption"].as_str().unwrap().starts_with("Kodak Portra 400 @ 800, +1 dev"), "{info}");
    assert!((info["focalLength35mm"].as_f64().unwrap() - 50.7).abs() < 0.5, "{info}");
    assert_eq!(info["conversion"]["imageStatus"], json!(null));
    assert!(info["fields"].as_array().unwrap().len() >= 20);
    // push / pull is a small number of stops: the smallest integer is refused, not wrapped around
    for bad in [json!(-2147483648i64), json!("-2147483648"), json!(7), json!("+9")] {
        assert!(s.execute("film.set", &json!({"pushPull": bad})).is_err(), "{bad}");
    }
    assert_eq!(s.catalog.photo(id).unwrap().meta.film.get("push_pull").map(String::as_str), Some("1"));
    // caption and keywords
    let c = s.execute("film.caption", &json!({"apply": false})).unwrap();
    assert_eq!((c["changed"].as_u64(), s.catalog.photo(id).unwrap().meta.caption.as_str()), (Some(0), ""));
    s.execute("photo.setMeta", &json!({"caption": "Table Mountain"})).unwrap();
    s.execute("film.caption", &json!({"append": true, "separator": " / "})).unwrap();
    let cap = s.catalog.photo(id).unwrap().meta.caption.clone();
    assert!(cap.starts_with("Table Mountain / Kodak Portra 400 @ 800, +1 dev"), "{cap}");
    s.execute("film.caption", &json!({"append": true, "separator": " / "})).unwrap();
    assert_eq!(s.catalog.photo(id).unwrap().meta.caption, cap, "appending twice does not repeat the text");
    s.execute("film.keywords", &json!({})).unwrap();
    let kw = s.catalog.photo(id).unwrap().meta.keywords.clone();
    assert!(kw.contains(&"Kodak Portra 400".to_string()) && kw.contains(&"film".to_string()), "{kw:?}");
    assert_eq!(s.execute("film.keywords", &json!({})).unwrap()["changed"], 0);
    // search: text tokens and smart-album rules
    let p = s.catalog.photo(id).unwrap().clone();
    for (q, hit) in [("film:portra", true), ("stock:portra", true), ("stock:ektar", false), ("pentax", true), ("film:hasselblad", false)] {
        let f = lightcraft_catalog::Filter { text: q.into(), ..Default::default() };
        assert_eq!(f.matches(&p, &s.catalog), hit, "{q}");
    }
    // the sidecar carries the film metadata, converted or not
    let xmp = crate::sidecar::sidecar_packet(&p, &s.catalog);
    assert!(xmp.contains("<neg:film.film_stock>Kodak Portra 400</neg:film.film_stock>"), "{xmp}");
    let sc = crate::sidecar::parse_sidecar(&xmp, false).unwrap();
    assert_eq!(sc.film.as_ref(), Some(&p.meta.film));
    assert!(!matches!(&sc.develop, Some(crate::sidecar::DevelopPatch::Full(d)) if d.negative.is_some()), "film metadata alone is not a conversion");
    let mut fresh = (*p).clone();
    fresh.meta.film.clear();
    crate::sidecar::merge_into(&mut fresh, &sc, "2026-10-08T00:00:00");
    assert_eq!(fresh.meta.film, p.meta.film);
    // a positive copy needs a conversion
    assert!(s.execute("develop.negative.positiveCopy", &json!({})).unwrap_err().to_string().contains("not a converted negative"));
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let info = s.execute("film.info", &json!({})).unwrap();
    assert_eq!(
        (info["conversion"]["imageStatus"].as_str(), info["conversion"]["analysis"].as_str()),
        (Some("Converted"), Some("this image only")),
        "{info}"
    );
    for bad in [
        json!({"format": "png"}),
        json!({"bitDepth": 12}),
        json!({"compression": "lzw"}),
        json!({"quality": 300}),
        json!({"colorSpace": "cmyk"}),
        json!({"placement": "subfolder", "subfolder": "../x"}),
    ] {
        assert!(s.execute("develop.negative.positiveCopy", &bad).is_err(), "{bad}");
    }
    // the user's import preset for rendered files is not applied to a copy (it is already rendered)
    s.presets.push(lightcraft_develop::Preset {
        id: "user.bright".into(),
        name: "Bright".into(),
        group: "User Presets".into(),
        settings: json!({"light": {"exposure": 1.0}}),
        favorite: false,
        builtin: false,
    });
    s.import_defaults.other_preset = Some("user.bright".into());
    let positive = render(&mut s, id, 256);
    let r = s.execute("develop.negative.positiveCopy", &json!({})).unwrap();
    let copy = PhotoId(r["copies"][0]["id"].as_u64().unwrap());
    let path = PathBuf::from(r["copies"][0]["path"].as_str().unwrap());
    assert_eq!(path, file.with_file_name("scan-positive.tif"));
    assert!(path.is_file());
    let cp = s.catalog.photo(copy).unwrap().clone();
    assert!(cp.develop.negative.is_none(), "the copy is an ordinary positive");
    assert_eq!(cp.develop.light.exposure, 0.0, "no import preset on a rendered copy");
    // nor is it remembered as the copy's import look, which Reset would bring back
    assert!(cp.import_look.is_none());
    s.execute("develop.reset", &json!({"ids": [copy.0]})).unwrap();
    assert_eq!(s.catalog.photo(copy).unwrap().develop.light.exposure, 0.0, "Reset keeps the copy plain");
    assert_eq!(s.import_defaults.other_preset.as_deref(), Some("user.bright"), "the user's import preset is kept");
    assert_eq!(cp.meta.film.get("image_status").map(String::as_str), Some("Positive Copy"));
    assert_eq!(cp.meta.film.get("film_stock"), p.meta.film.get("film_stock"));
    let stack = s.catalog.stack_of(id).expect("stacked with the original");
    assert_eq!(stack.photos, vec![copy, id], "the copy on top");
    // the file is the positive: it looks like the converted render, not like the negative
    let shown = render(&mut s, copy, 256);
    let d = |a: &lightcraft_raster::Rgba8, b: &lightcraft_raster::Rgba8| {
        let (ma, mb) = (mean_rgb(a), mean_rgb(b));
        (0..3).map(|c| (ma[c] - mb[c]).abs()).fold(0.0, f64::max)
    };
    assert!(d(&shown, &positive) < 4.0, "copy {:?} vs positive {:?}", mean_rgb(&shown), mean_rgb(&positive));
    // the same photo copied again is the same file again: nothing new is made or left behind
    let e = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0]})).unwrap_err();
    assert!(e.to_string().contains("identical positive copy"), "{e}");
    assert!(!file.with_file_name("scan-positive-2.tif").exists());
    // after an edit a second copy is a new file (never overwriting); a JPEG in a subfolder is not stacked
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.brightness": 20}})).unwrap();
    let r2 = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0]})).unwrap();
    assert_eq!(PathBuf::from(r2["copies"][0]["path"].as_str().unwrap()), file.with_file_name("scan-positive-2.tif"));
    assert!(path.is_file(), "the first copy is still there");
    // a copy whose file was removed outside the app is made again unchanged: identical bytes, so the
    // library's photo for them gets its file back (the new file is not taken for a duplicate and removed)
    let p2 = PathBuf::from(r2["copies"][0]["path"].as_str().unwrap());
    std::fs::remove_file(&p2).unwrap();
    let again = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0]})).unwrap();
    assert_eq!((&again["copies"][0]["id"], &again["copies"][0]["path"]), (&r2["copies"][0]["id"], &r2["copies"][0]["path"]));
    assert!(p2.is_file(), "the recreated copy stays on disk");
    assert!(!file.with_file_name("scan-positive-3.tif").exists(), "nothing else left behind");
    // removed, then the negative changed: new bytes are a new file and a new photo;
    // the old record (hash, previews, edits) is never adopted for them
    std::fs::remove_file(&p2).unwrap();
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.brightness": 35}})).unwrap();
    let fresh = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0]})).unwrap();
    assert_ne!(fresh["copies"][0]["id"], r2["copies"][0]["id"], "{fresh}");
    assert_eq!(PathBuf::from(fresh["copies"][0]["path"].as_str().unwrap()), file.with_file_name("scan-positive-3.tif"));
    assert!(!p2.exists(), "the old record's path is not reused");
    let r3 = s
        .execute(
            "develop.negative.positiveCopy",
            &json!({"ids": [id.0], "format": "jpeg", "quality": 80, "placement": "subfolder", "colorSpace": "adobeRgb"}),
        )
        .unwrap();
    let jpg = PathBuf::from(r3["copies"][0]["path"].as_str().unwrap());
    assert_eq!(jpg, file.with_file_name("positives").join("scan-positive.jpg"));
    assert!(jpg.is_file() && std::fs::read(&jpg).unwrap().starts_with(&[0xFF, 0xD8]));
    let jid = PhotoId(r3["copies"][0]["id"].as_u64().unwrap());
    assert!(s.catalog.stack_of(jid).is_none());
    // overwrite (NLP's "overwrite old copies"): the first copy's file is replaced in place, the same
    // library photo is reloaded with plain settings, and no new name is taken
    let before = std::fs::read(&path).unwrap();
    s.execute("library.select", &json!({"ids": [copy.0]})).unwrap();
    s.execute("develop.set", &json!({"control": "light.exposure", "value": 0.5})).unwrap();
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.brightness": -20}})).unwrap();
    let ow = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0], "overwrite": true})).unwrap();
    assert_eq!((ow["copies"][0]["id"].as_u64(), ow["copies"][0]["path"].as_str()), (Some(copy.0), path.to_str()), "{ow}");
    assert_ne!(std::fs::read(&path).unwrap(), before, "the file is the new render");
    assert!(!file.with_file_name("scan-positive-4.tif").exists(), "no new name");
    assert_eq!(s.catalog.photo(copy).unwrap().develop.light.exposure, 0.0, "edits made on the old render are dropped");
    // the library shows the new file (Brightness -20), not a cached render of the old one
    let (old_mean, new_mean) = (mean_rgb(&shown), mean_rgb(&render(&mut s, copy, 256)));
    assert!((0..3).all(|c| new_mean[c] < old_mean[c] - 2.0), "{old_mean:?} -> {new_mean:?}");
    // the same again: identical bytes, the same photo, the file stays
    let same = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0], "overwrite": true})).unwrap();
    assert_eq!(same["copies"][0]["id"].as_u64(), Some(copy.0), "{same}");
    assert!(path.is_file());
    // a file at that name that is not a positive copy in the library is never overwritten
    let foreign = file.with_file_name("positives").join("scan-positive.tif");
    std::fs::write(&foreign, b"not ours").unwrap();
    let r4 = s.execute("develop.negative.positiveCopy", &json!({"ids": [id.0], "overwrite": true, "placement": "subfolder", "bitDepth": 8})).unwrap();
    assert_eq!(std::fs::read(&foreign).unwrap(), b"not ours");
    assert_eq!(PathBuf::from(r4["copies"][0]["path"].as_str().unwrap()), file.with_file_name("positives").join("scan-positive-2.tif"));
    // the original file is untouched
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
}

/// Conversion presets: the starter presets and the user's files, applied without touching a
/// frame's analysis, saved from a photo, and separate defaults that start a first conversion.
#[test]
fn conversion_presets_and_defaults() {
    use negative::tone::ToneProfile;
    let (mut s, ids, dir) = session_with_roll("presets");
    let home = dir.join("home");
    let h = home.to_string_lossy().to_string();
    let profile = |s: &Session, id: PhotoId| negmode::convert_options(&neg(s, id)).unwrap().tone_profile;
    let l = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
    let names: Vec<&str> = l["presets"].as_array().unwrap().iter().map(|p| p["preset"].as_str().unwrap()).collect();
    assert!(names.contains(&"negcraft/Rich") && names.contains(&"negcraft/Paper"), "{names:?}");
    assert_eq!((&l["defaults"]["color"], &l["defaults"]["bw"], &l["current"]), (&json!(null), &json!(null), &json!(null)));
    assert!(!home.exists(), "listing writes nothing");

    // a plain conversion has no preset; applying one changes the settings, not the analysis
    s.execute("library.select", &json!({"ids": [ids[0].0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let before = neg(&s, ids[0]);
    assert_eq!((before.preset.clone(), profile(&s, ids[0])), (None, ToneProfile::LabStandard));
    let plain = mean_rgb(&render(&mut s, ids[0], 240));
    let r = s.execute("develop.negative.presetApply", &json!({"preset": "Rich", "home": h})).unwrap();
    assert_eq!((r["preset"].as_str(), r["applied"].as_array().unwrap().len()), (Some("negcraft/Rich"), 1));
    let n = neg(&s, ids[0]);
    assert_eq!((n.preset.as_deref(), profile(&s, ids[0])), (Some("negcraft/Rich"), ToneProfile::LabHard));
    assert_eq!(n.tone.extra["color_model"], "lab-warm");
    assert_eq!((n.analysis.clone(), n.auto_crop), (before.analysis.clone(), before.auto_crop), "the frame keeps its analysis");
    let rich = mean_rgb(&render(&mut s, ids[0], 240));
    assert!((0..3).any(|c| (rich[c] - plain[c]).abs() > 1.0), "the preset changes the picture: {plain:?} {rich:?}");
    let cur = |s: &mut Session| s.execute("develop.negative.presets", &json!({"home": h})).unwrap()["current"].clone();
    assert_eq!(cur(&mut s), json!({"preset": "negcraft/Rich", "modified": false}));
    // a slider the preset does not hold leaves it unmodified; one it holds marks it
    s.execute("develop.negative.set", &json!({"values": {"negative.contrast": 20}})).unwrap();
    assert_eq!(cur(&mut s)["modified"], false);
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-soft"}})).unwrap();
    assert_eq!(cur(&mut s)["modified"], true);
    // the preset name survives the sidecar
    let map: std::collections::BTreeMap<String, Vec<String>> =
        negmode::xmp_props(&neg(&s, ids[0])).into_iter().map(|(k, v)| (format!("neg:{k}"), vec![v])).collect();
    assert_eq!(negmode::from_xmp_props(&map), Some(neg(&s, ids[0])));

    // save the photo's look: a file in the given folder, without what belongs to one file or frame
    let saved = s.execute("develop.negative.presetSave", &json!({"name": "Mine", "home": h})).unwrap();
    assert_eq!((saved["preset"].as_str(), saved["bw"].as_bool()), (Some("user/Mine"), Some(false)));
    assert_eq!(PathBuf::from(saved["path"].as_str().unwrap()), home.join("presets/user/Mine.json"));
    assert!(home.join("presets/user/Mine.json").is_file());
    let set = saved["settings"].as_object().unwrap();
    assert_eq!((set["tone_profile"].as_str(), set["tone_contrast"].as_f64()), (Some("lab-soft"), Some(20.0)));
    for own in ["source", "film_type", "border_buffer", "base_point", "rotate", "max_width", "clip_lo"] {
        assert!(!set.contains_key(own), "{own} is not part of a saved look");
    }
    assert_eq!(cur(&mut s), json!({"preset": "user/Mine", "modified": false}));
    for bad in
        [json!({"name": "x", "group": "negcraft"}), json!({"name": "a/b"}), json!({"name": " "}), json!({"name": "x", "group": ".."}), json!({})]
    {
        let mut p = bad.clone();
        p["home"] = json!(h);
        assert!(s.execute("develop.negative.presetSave", &p).is_err(), "{bad}");
    }
    assert!(s.execute("develop.negative.presetSave", &json!({"name": "x", "settings": ["nope"], "home": h})).is_err());
    assert_eq!(std::fs::read_dir(home.join("presets")).unwrap().count(), 1, "refused presets write nothing");
    // two names that make the same file name: the second is refused, the first is not replaced
    s.execute("develop.negative.presetSave", &json!({"name": "Warm:Print", "home": h})).unwrap();
    let e = s.execute("develop.negative.presetSave", &json!({"name": "Warm?Print", "home": h})).unwrap_err();
    assert!(e.to_string().contains("would replace"), "{e}");
    let l = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
    let names: Vec<&str> = l["presets"].as_array().unwrap().iter().map(|p| p["preset"].as_str().unwrap()).collect();
    assert!(names.contains(&"user/Warm:Print") && !names.contains(&"user/Warm?Print"), "{names:?}");
    assert_eq!(neg(&s, ids[0]).preset.as_deref(), Some("user/Warm:Print"), "the refused save changed nothing");
    // saving a preset again under its own name replaces it
    s.execute("develop.negative.presetSave", &json!({"name": "Mine", "home": h})).unwrap();

    // defaults: colour and B&W are separate; `default` starts a first conversion only
    assert!(s.execute("develop.negative.presetDefault", &json!({"preset": "nope", "home": h})).is_err());
    let d = s.execute("develop.negative.presetDefault", &json!({"preset": "Mine", "home": h})).unwrap();
    assert_eq!(d["defaults"], json!({"color": "user/Mine", "bw": null}));
    s.execute("library.select", &json!({"ids": [ids[1].0]})).unwrap();
    s.execute("develop.negative.convert", &json!({"preset": "default", "home": h})).unwrap();
    assert_eq!((neg(&s, ids[1]).preset.as_deref(), profile(&s, ids[1])), (Some("user/Mine"), ToneProfile::LabSoft));
    assert!(neg(&s, ids[1]).analysis.is_some());
    // a B&W conversion has no default yet: the built-in options
    s.execute("library.select", &json!({"ids": [ids[2].0]})).unwrap();
    s.execute("develop.negative.convert", &json!({"preset": "default", "mode": "bw", "home": h})).unwrap();
    assert_eq!((neg(&s, ids[2]).preset, profile(&s, ids[2])), (None, ToneProfile::LabStandard));
    // converting again keeps the photo's choices; a named preset is applied every time, with the
    // other parameters on top
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-hard"}})).unwrap();
    s.execute("develop.negative.convert", &json!({"preset": "default", "home": h})).unwrap();
    assert_eq!(profile(&s, ids[2]), ToneProfile::LabHard);
    s.execute("develop.negative.convert", &json!({"preset": "negcraft/Soft", "wb": "warm", "home": h})).unwrap();
    let n = neg(&s, ids[2]);
    assert_eq!((n.preset.as_deref(), profile(&s, ids[2]), n.tone.wb.as_str()), (Some("negcraft/Soft"), ToneProfile::LabSoft, "warm"));
    let e = s.execute("develop.negative.convert", &json!({"preset": "nope", "home": h})).unwrap_err();
    assert!(e.to_string().contains("no preset"), "{e}");
    assert!(s.execute("develop.negative.presetApply", &json!({"preset": "nope", "home": h})).is_err());
    // clearing a default goes back to the built-in options
    let d = s.execute("develop.negative.presetDefault", &json!({"home": h})).unwrap();
    assert_eq!(d["defaults"], json!({"color": null, "bw": null}));
    // one undo step per apply, over several photos
    s.execute("library.select", &json!({"ids": [ids[0].0, ids[1].0]})).unwrap();
    let r = s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Cine", "home": h})).unwrap();
    assert_eq!(r["applied"].as_array().unwrap().len(), 2);
    assert_eq!(neg(&s, ids[1]).preset.as_deref(), Some("negcraft/Cine"));
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((neg(&s, ids[0]).preset.as_deref(), neg(&s, ids[1]).preset.as_deref()), (Some("user/Mine"), Some("user/Mine")));

    // NLP's preset menu: the settings a new preset includes are chosen; Update takes the photo's
    // values into its preset; Reload puts the preset's values back. The asterisk follows.
    s.execute("library.select", &json!({"ids": [ids[0].0]})).unwrap();
    let l = s.execute("develop.negative.presets", &json!({"home": h})).unwrap();
    let groups: Vec<&str> = l["groups"].as_array().unwrap().iter().filter_map(|g| g["group"].as_str()).collect();
    assert!(groups.contains(&"tone") && groups.contains(&"wb") && groups.contains(&"advanced"), "{groups:?}");
    assert!(l["saveDefault"].as_array().unwrap().contains(&json!("tone")));
    s.execute("develop.negative.presetSave", &json!({"name": "Tone only", "settings": ["tone"], "home": h})).unwrap();
    let file = |name: &str| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(home.join(format!("presets/user/{name}.json"))).unwrap()).unwrap()
    };
    let keys = |v: &serde_json::Value| -> Vec<String> { v["settings"].as_object().unwrap().keys().cloned().collect() };
    let held = keys(&file("Tone only"));
    assert!(
        held.contains(&"tone_profile".to_string()) && !held.contains(&"wb".to_string()) && !held.contains(&"color_model".to_string()),
        "{held:?}"
    );
    assert_eq!(cur(&mut s), json!({"preset": "user/Tone only", "modified": false}));
    // a setting the preset does not hold: no asterisk; one it holds: asterisk
    s.execute("develop.negative.set", &json!({"wb": "warm"})).unwrap();
    assert_eq!(cur(&mut s)["modified"], false);
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-hard"}})).unwrap();
    assert_eq!(cur(&mut s)["modified"], true);
    // Update: the preset takes the new value, holds the same settings, and the asterisk goes
    let u = s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap();
    assert_eq!(u["preset"], "user/Tone only");
    assert_eq!((file("Tone only")["settings"]["tone_profile"].as_str(), keys(&file("Tone only"))), (Some("lab-hard"), held.clone()));
    assert_eq!(cur(&mut s)["modified"], false);
    // Reload: a later change goes back to the preset's value
    s.execute("develop.negative.set", &json!({"options": {"tone_profile": "lab-soft"}})).unwrap();
    assert_eq!(cur(&mut s)["modified"], true);
    let r = s.execute("develop.negative.presetReload", &json!({"home": h})).unwrap();
    assert_eq!(r["applied"], json!([ids[0].0]));
    assert_eq!((profile(&s, ids[0]), cur(&mut s)["modified"].clone()), (ToneProfile::LabHard, json!(false)));
    assert_eq!(neg(&s, ids[0]).tone.wb, "warm", "a setting the preset does not hold is left alone");
    // the built-in presets are not updated; nothing to reload without a preset
    s.execute("develop.negative.presetApply", &json!({"preset": "negcraft/Rich", "home": h})).unwrap();
    let e = s.execute("develop.negative.presetUpdate", &json!({"home": h})).unwrap_err();
    assert!(e.to_string().contains("negcraft"), "{e}");
    s.execute("develop.negative.unconvert", &json!({})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    assert!(s.execute("develop.negative.presetReload", &json!({"home": h})).is_err());
    assert!(s.execute("develop.negative.presetUpdate", &json!({"home": h})).is_err());
}

/// A virtual copy has its own conversion; host Copy / Paste and Sync of the Negative group carry the
/// settings and leave each frame its own analysis (an unconverted target is analysed when it renders).
#[test]
fn virtual_copies_copy_paste_and_sync() {
    let (mut s, ids, _dir) = session_with_roll("vcopy");
    s.execute("library.select", &json!({"ids": [ids[0].0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.contrast": 20}, "options": {"tone_profile": "lab-soft"}})).unwrap();
    let master = neg(&s, ids[0]);
    // the copy starts as its original and then goes its own way
    let v = PhotoId(s.execute("photo.virtualCopy", &json!({"ids": [ids[0].0]})).unwrap()["ids"][0].as_u64().unwrap());
    assert_eq!(neg(&s, v), master);
    s.execute("library.select", &json!({"ids": [v.0]})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.brightness": 40}})).unwrap();
    assert_eq!((neg(&s, v).tone.brightness, neg(&s, ids[0]).tone.brightness), (40.0, 0.0));
    let (a, b) = (mean_rgb(&render(&mut s, ids[0], 240)), mean_rgb(&render(&mut s, v, 240)));
    assert!(b.iter().sum::<f64>() > a.iter().sum::<f64>() + 6.0, "the copy renders its own conversion: {a:?} {b:?}");
    s.execute("develop.negative.unconvert", &json!({})).unwrap();
    assert!(s.develop_of(v).unwrap().negative.is_none() && s.develop_of(ids[0]).unwrap().negative.is_some());

    // copy / paste onto a converted frame: the look moves, the frame keeps its analysis
    s.execute("library.select", &json!({"ids": [ids[1].0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.sampleBase", &json!({"x": 0.5, "y": 0.5})).unwrap();
    let own = neg(&s, ids[1]);
    assert_ne!(own.analysis, master.analysis, "this frame has its own film base");
    s.execute("library.select", &json!({"ids": [ids[0].0]})).unwrap();
    s.execute("develop.copy", &json!({"groups": ["negative"]})).unwrap();
    s.execute("develop.paste", &json!({"ids": [ids[1].0]})).unwrap();
    let pasted = neg(&s, ids[1]);
    assert_eq!((&pasted.tone, &pasted.analysis, pasted.auto_crop), (&master.tone, &own.analysis, own.auto_crop));
    // sync onto an unconverted frame: converted with the master's look, analysed when it renders
    s.execute("library.select", &json!({"ids": [ids[0].0, ids[2].0], "active": ids[0].0})).unwrap();
    s.execute("develop.sync", &json!({"groups": ["negative"]})).unwrap();
    let synced = neg(&s, ids[2]);
    assert_eq!((&synced.tone, &synced.analysis), (&master.tone, &None));
    let img = mean_rgb(&render(&mut s, ids[2], 240));
    assert!(img.iter().all(|c| (20.0..235.0).contains(c)), "a positive picture: {img:?}");
    assert_eq!(neg(&s, ids[0]), master, "the master is untouched");
}

/// Regressions: a single frame with `roll` makes a
/// calibration; Match keeps how each target's own file is read; a preset that would make a file
/// undecodable is refused; B&W on a frame matched as colour renders B&W; a sidecar's conversion
/// replaces the photo's (no stale match or preset).
#[test]
fn review_round_one_regressions() {
    use lightcraft_develop::NegSource;
    let (mut s, ids, dir) = session_with_roll("review1");
    let all: Vec<u64> = ids.iter().map(|i| i.0).collect();
    let lib = dir.join("rolls.json").to_string_lossy().to_string();
    let home = dir.join("home");
    let h = home.to_string_lossy().to_string();
    // one target with `roll`: a single-frame calibration, saved and applied (it was ignored)
    s.execute("library.select", &json!({"ids": [all[0]]})).unwrap();
    let r = s.execute("develop.negative.convert", &json!({"source": "tiff-jpeg", "roll": true, "rollName": "One", "library": lib})).unwrap();
    assert_eq!(r["roll"], json!({"roll": "user/One", "frames": 1}), "{r}");
    let listed = s.execute("develop.negative.rolls", &json!({"library": lib})).unwrap();
    assert_eq!((listed["rolls"][0]["roll"].as_str(), listed["rolls"][0]["singleFrame"].as_bool()), (Some("user/One"), Some(true)));
    assert_eq!(neg(&s, ids[0]).shared.map(|sh| sh.name), Some("user/One".into()));
    assert!(dir.join("rolls.json.lock").exists(), "library changes take the lock");
    s.execute("develop.negative.analysis", &json!({"use": "this"})).unwrap();

    // Match: the target keeps how its own file is read
    s.execute("library.select", &json!({"ids": [all[1]]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("library.select", &json!({"ids": all, "active": all[0]})).unwrap();
    s.execute("develop.negative.match", &json!({})).unwrap();
    assert_eq!((neg(&s, ids[0]).source, neg(&s, ids[1]).source), (NegSource::TiffJpeg, NegSource::Auto));
    assert_eq!(neg(&s, ids[1]).shared.map(|sh| sh.kind), Some("match".into()));

    // a preset that says the file is a camera raw is refused on a TIFF, and changes nothing
    std::fs::create_dir_all(home.join("presets/user")).unwrap();
    std::fs::write(
        home.join("presets/user/Cam.json"),
        serde_json::to_vec(&json!({"name": "Cam", "group": "user", "bw": false, "settings": {"source": "camera", "tone_profile": "lab-soft"}}))
            .unwrap(),
    )
    .unwrap();
    let before = neg(&s, ids[1]);
    let e = s.execute("develop.negative.presetApply", &json!({"preset": "Cam", "ids": [all[1]], "home": h})).unwrap_err();
    assert!(e.to_string().contains("preset user/Cam"), "{e}");
    assert_eq!(neg(&s, ids[1]), before);
    let ok = mean_rgb(&render(&mut s, ids[1], 240));
    assert!(ok.iter().all(|c| (10.0..245.0).contains(c)), "still renders: {ok:?}");

    // B&W asked for on a frame matched as colour: the picture is B&W
    assert!((0..3).any(|c| (ok[c] - ok[(c + 1) % 3]).abs() > 2.0), "a colour picture first: {ok:?}");
    s.execute("library.select", &json!({"ids": [all[1]]})).unwrap();
    s.execute("develop.negative.set", &json!({"colorModel": "bw"})).unwrap();
    let grey = mean_rgb(&render(&mut s, ids[1], 240));
    assert!((0..3).all(|c| (grey[c] - grey[(c + 1) % 3]).abs() < 1.0), "B&W: {grey:?}");
    assert_eq!(neg(&s, ids[1]).shared.map(|sh| sh.kind), Some("match".into()), "the match is kept for when colour is asked again");

    // a sidecar with a plain conversion replaces a matched one with a preset: nothing stale is left
    let mut plain = neg(&s, ids[2]);
    assert!(plain.shared.is_some());
    plain.shared = None;
    plain.preset = None;
    let mut ph: lightcraft_catalog::Photo = (**s.catalog.photo(ids[2]).unwrap()).clone();
    let mut d = (*ph.develop).clone();
    d.negative.as_mut().unwrap().preset = Some("user/Old".into());
    ph.develop = std::sync::Arc::new(d);
    let sc = crate::sidecar::SidecarData { develop: Some(crate::sidecar::DevelopPatch::Partial(json!({"negative": plain}))), ..Default::default() };
    assert!(crate::sidecar::merge_into(&mut ph, &sc, "2026-10-08T00:00:00Z"));
    assert_eq!(ph.develop.negative, Some(plain.clone()));
    // the sidecar's conversion is clamped like any other value, not installed as is
    let mut wild = serde_json::to_value(&plain).unwrap();
    wild["tone"]["exposure"] = json!(99.0);
    let sc = crate::sidecar::SidecarData { develop: Some(crate::sidecar::DevelopPatch::Partial(json!({"negative": wild}))), ..Default::default() };
    assert!(crate::sidecar::merge_into(&mut ph, &sc, "2026-10-08T00:00:01Z"));
    let n = ph.develop.negative.clone().unwrap();
    assert_eq!(n.tone.exposure, 5.0, "clamped to the control's range");
    assert!(negmode::convert_options(&n).is_ok(), "and it still renders");
    assert_eq!((n.shared, n.preset), (None, None), "still replaced, not merged");
}

/// A 16-bit TIFF negative whose film (rebate and picture) is turned `deg` degrees clockwise on a
/// dark holder: the frame detector measures the tilt.
fn tilted_negative_tiff(w: usize, h: usize, deg: f64) -> Vec<u8> {
    use lightcraft_codecs::{EncodeImage, EncodeMeta, Samples, TiffCompression};
    let flat = synthetic_negative(w, h);
    let (s, c) = deg.to_radians().sin_cos();
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let u16s: Vec<u16> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = ((i % w) as f64 - cx, (i / w) as f64 - cy);
            // where this pixel was before the film turned clockwise by `deg`
            let (u, v) = (c * x + s * y + cx, -s * x + c * y + cy);
            // the film (rebate + picture) fills 86 % of the frame; outside it, the dark holder
            let inside = u >= w as f64 * 0.07 && u < w as f64 * 0.93 && v >= h as f64 * 0.07 && v < h as f64 * 0.93;
            let p = if inside {
                // the flat negative scaled into the film area
                let fx = (((u - w as f64 * 0.07) / 0.86) as usize).min(w - 1);
                let fy = (((v - h as f64 * 0.07) / 0.86) as usize).min(h - 1);
                flat.data[fy * w + fx]
            } else {
                [0.004, 0.004, 0.004]
            };
            p.map(|v| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)
        })
        .collect();
    lightcraft_codecs::encode_tiff(&EncodeImage::new(w as u32, h as u32, 3, Samples::U16(&u16s)), TiffCompression::None, &EncodeMeta::default())
        .unwrap()
}

/// Auto-level: the frame's measured tilt becomes LightCraft's crop angle, so the app renders what the
/// engine's `auto_level` conversion renders (the engine turns the scan, then crops).
#[test]
fn auto_level_straightens_the_crop_like_the_engine() {
    let bytes = tilted_negative_tiff(900, 600, 2.0);
    let (mut s, id, file) = session_with_file("autolevel", "tilted.tif", &bytes);
    // off by default: measured, not applied
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let d = s.develop_of(id).unwrap();
    let level = d.negative.as_ref().unwrap().analysis.as_ref().unwrap().level_deg;
    assert!((level.abs() - 2.0).abs() < 0.5, "the tilt is measured: {level}");
    assert_eq!(d.crop.geometry.angle, 0.0);
    // on: the crop turns by the tilt
    s.execute("develop.negative.convert", &json!({"autoLevel": true})).unwrap();
    let d = s.develop_of(id).unwrap();
    assert_eq!(d.crop.geometry.angle, level, "Normal orientation: the engine's level is LightCraft's clockwise angle");
    let pos = render(&mut s, id, 480);
    let o = negative::ConvertOptions { auto_level: true, ..Default::default() };
    let conv = negative::convert(&file, &o, &negative::Job::default()).unwrap();
    assert!((conv.level_deg - level).abs() < 0.3, "engine {} vs app {level}", conv.level_deg);
    let diff_to = |img: &lightcraft_raster::Rgba8| {
        let reference = lightcraft_raster::resample::resize(&conv.positive, img.width, img.height, lightcraft_raster::resample::Filter::Box);
        let mut diff = 0f64;
        for (p, q) in img.data.iter().zip(&reference.data) {
            for c in 0..3 {
                diff += (p[c] as f64 - (q[c].clamp(0.0, 1.0) as f64 * 255.0)).abs();
            }
        }
        diff / (img.data.len() * 3) as f64
    };
    let good = diff_to(&pos);
    // the same crop turned the other way is clearly further from the engine's
    let mut wrong = (*s.develop_of(id).unwrap()).clone();
    wrong.crop.geometry.angle = -level;
    s.set_develop(id, wrong, "test").unwrap();
    let bad = diff_to(&render(&mut s, id, 480));
    eprintln!("auto-level {level:.2}°: |app − engine| {good:.2} levels (the other way: {bad:.2})");
    assert!(good < 6.0, "{good}");
    assert!(bad > good + 1.0, "the angle's sign matters: right {good:.2}, wrong {bad:.2}");
    // a mirrored view reverses the turn
    let g = negmode::levelled_crop([0.1, 0.1, 0.9, 0.9], 2.0, lightcraft_geom::Orientation::Normal, lightcraft_geom::Orientation::FlipH);
    assert_eq!(g.angle, -2.0);
    let g = negmode::levelled_crop([0.1, 0.1, 0.9, 0.9], 2.0, lightcraft_geom::Orientation::FlipH, lightcraft_geom::Orientation::FlipH);
    assert_eq!(g.angle, 2.0);
    // Unconvert takes the levelled auto crop away too
    s.execute("develop.negative.convert", &json!({"autoLevel": true})).unwrap();
    s.execute("develop.negative.unconvert", &json!({})).unwrap();
    assert!(s.develop_of(id).unwrap().crop.geometry.is_identity());
}

/// A mono (one sample per pixel) 16-bit LinearRaw DNG, as monochrome film scanners write: it converts
/// as a scanner DNG, renders grey, and renders what the engine renders for the same file.
#[test]
fn mono_16_bit_scanner_dng_converts() {
    let (w, h) = (640usize, 420usize);
    let img = synthetic_negative(w, h);
    // a B&W negative: one channel (the green record of the synthetic film)
    let u16s: Vec<u16> = img.data.iter().map(|p| (p[1].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16).collect();
    let raw = lightcraft_raw::RawImage {
        format: lightcraft_raw::RawFormat::Dng,
        width: w,
        height: h,
        cpp: 1,
        data: lightcraft_raw::RawData::U16(u16s),
        cfa: None,
        bits: 16,
        black: Default::default(),
        white: vec![65535.0],
        active_area: lightcraft_raw::Rect::new(0, 0, w, h),
        crop: lightcraft_raw::Rect::new(0, 0, w, h),
        orientation: Default::default(),
        color: Default::default(),
        wb_multipliers: None,
        linearized: false,
        opcodes: Default::default(),
        metadata: Default::default(),
    };
    let o = lightcraft_raw::dngwrite::DngWriteOptions { compression: lightcraft_raw::dngwrite::DngCompression::Uncompressed, ..Default::default() };
    let dng = lightcraft_raw::dngwrite::write_dng(&raw, &o).unwrap();
    let (mut s, id, file) = session_with_file("mono-dng", "mono.dng", &dng);
    let r = s.execute("develop.negative.convert", &json!({})).unwrap();
    assert_eq!(r["errors"].as_array().map(Vec::len), Some(0), "{r}");
    assert_eq!((r["converted"][0]["source"].as_str(), r["converted"][0]["bits"].as_u64()), (Some("scanner-dng"), Some(16)), "{r}");
    s.execute("develop.set", &json!({"control": "detail.sharpenAmount", "value": 0})).unwrap();
    s.execute("develop.set", &json!({"control": "detail.nrColor", "value": 0})).unwrap();
    let pos = render(&mut s, id, 512);
    let m = mean_rgb(&pos);
    assert!((0..3).all(|c| (m[c] - m[(c + 1) % 3]).abs() < 1.5), "a mono scan renders grey: {m:?}");
    assert!(m[0] > 30.0 && m[0] < 225.0, "{m:?}");
    let conv = negative::convert(&file, &negative::ConvertOptions::default(), &negative::Job::default()).unwrap();
    let reference = lightcraft_raster::resample::resize(&conv.positive, pos.width, pos.height, lightcraft_raster::resample::Filter::Box);
    let mut diff = 0f64;
    for (p, q) in pos.data.iter().zip(&reference.data) {
        for c in 0..3 {
            diff += (p[c] as f64 - (q[c].clamp(0.0, 1.0) as f64 * 255.0)).abs();
        }
    }
    let diff = diff / (pos.data.len() * 3) as f64;
    eprintln!("mono DNG: mean {m:.1?}, |app − engine| {diff:.2} levels");
    assert!(diff < 6.0, "{diff}");
}

/// Final parity round: NLP's "Positive TIFF Copy" export preset (the same copies as the panel's
/// button, made through `app.export`), and the export-time film caption and keywords with the
/// platform presets.
#[test]
fn export_presets_make_positive_copies_and_film_captions() {
    use crate::export::{ExportOptions, FilmCaption, export_metadata, export_photo};
    let (name, bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, id, file) = session_with_file("expreset", name, &bytes);
    s.execute("film.set", &json!({"filmStock": "Kodak Portra 400", "filmIso": 400, "shotIso": "800", "pushPull": "+1", "cameraModel": "Pentax 67", "developer": "C-41"}))
        .unwrap();
    let names: Vec<String> = s.all_export_presets().into_iter().map(|(p, _)| p.name).collect();
    for n in ["Negative: Positive Copy (TIFF)", "Film: Flickr", "Film: Facebook", "Film: Instagram"] {
        assert!(names.iter().any(|x| x == n), "{n} in {names:?}");
    }
    // the positive copy preset: refused for a photo that is not converted, then a copy next to the original
    let p = s.export_params(&json!({"preset": "Negative: Positive Copy (TIFF)"})).unwrap();
    let o = ExportOptions::from_json(&p);
    assert!(o.positive_copy);
    let err = s.export_positive_copies(&[id], &o, &p).unwrap_err();
    assert!(err.contains("not a converted negative"), "{err}");
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let before = s.catalog.photos().count();
    let r = s.export_positive_copies(&[id], &o, &p).unwrap();
    let path = PathBuf::from(r["files"][0].as_str().unwrap());
    assert_eq!(path, file.with_file_name("scan-positive.tif"));
    assert!(path.is_file());
    assert_eq!(s.catalog.photos().count(), before + 1, "the copy is in the library");
    let copy = PhotoId(r["copies"][0]["id"].as_u64().unwrap());
    let cp = s.catalog.photo(copy).unwrap().clone();
    assert_eq!(cp.meta.film.get("image_status").map(String::as_str), Some("Positive Copy"));
    assert!(cp.width < s.catalog.photo(id).unwrap().width, "the copy is the cropped picture, without the film border");
    // a format a positive copy can't have is refused, not silently changed
    let png = ExportOptions { format: crate::export::ExportFormat::Png, ..o.clone() };
    assert!(s.export_positive_copies(&[id], &png, &p).unwrap_err().contains("TIFF or a JPEG"));
    // the options survive the Export dialog's round trip, and plain exports don't mention them
    let back = ExportOptions::from_json(&o.to_json());
    assert_eq!(back, o);
    let plain = ExportOptions::default().to_json();
    for k in ["positiveCopy", "filmCaption", "filmKeywords"] {
        assert!(plain.get(k).is_none(), "{k}: {plain}");
    }
    // platform presets: the caption with the "@ ISO" and ", +N dev" rules, and the film keywords
    let flickr = ExportOptions::from_json(&s.export_params(&json!({"preset": "Film: Flickr"})).unwrap());
    assert_eq!((flickr.film_caption.as_ref(), flickr.film_keywords), (Some(&FilmCaption::default()), true));
    let ph = s.catalog.photo(id).unwrap().clone();
    let m = export_metadata(&ph, &flickr).unwrap();
    let cap = m.caption.clone().unwrap();
    assert!(cap.starts_with("Kodak Portra 400 @ 800, +1 dev"), "{cap}");
    assert!(m.keywords.iter().any(|k| k == "Kodak Portra 400") && m.keywords.iter().any(|k| k == "film"), "{:?}", m.keywords);
    let e = export_photo(&mut s, id, &flickr, 1).unwrap();
    let read = lightcraft_meta::extract(&e.bytes);
    assert_eq!(read.caption.as_deref(), Some(cap.as_str()));
    assert!(read.keywords.iter().any(|k| k == "Kodak Portra 400"), "{:?}", read.keywords);
    assert!(s.catalog.photo(id).unwrap().meta.caption.is_empty(), "the export does not change the photo's own caption");
    // groups, separator and append (the copy is now selected, as after the panel's button)
    assert_eq!(s.selection.active, Some(copy));
    s.execute("photo.setMeta", &json!({"ids": [id.0], "caption": "Table Mountain"})).unwrap();
    let ph = s.catalog.photo(id).unwrap().clone();
    let own = export_metadata(&ph, &ExportOptions::default()).unwrap();
    assert_eq!(own.caption.as_deref(), Some("Table Mountain"), "without the option the photo's caption is written");
    let c = FilmCaption { equipment: true, development: false, separator: " / ".into(), append: true, ..Default::default() };
    let appended = c.caption_of(&ph).unwrap();
    assert!(appended.starts_with("Table Mountain / Kodak Portra 400 @ 800, +1 dev"), "{appended}");
    assert!(!appended.contains("C-41"), "development left out: {appended}");
    let with_dev = FilmCaption { development: true, ..c.clone() }.caption_of(&ph).unwrap();
    assert!(with_dev.contains("C-41"), "{with_dev}");
    let replace = FilmCaption { append: false, ..c }.caption_of(&ph).unwrap();
    assert!(replace.starts_with("Kodak Portra 400"), "{replace}");
    // a photo without film metadata keeps its own caption
    let mut bare = (*ph).clone();
    bare.meta.film.clear();
    std::sync::Arc::make_mut(&mut bare.develop).negative = None;
    assert_eq!(export_metadata(&bare, &flickr).unwrap().caption.as_deref(), Some("Table Mountain"));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Brightness accepts values past its ±100 slider, like NLP's (typed 50 against a slider of 30):
/// up to the engine's `BRIGHTNESS_TYPED_MAX`, rendered by the engine, kept in the sidecar.
#[test]
fn brightness_takes_typed_values_past_the_slider() {
    assert_eq!(lightcraft_develop::controls::NEG_BRIGHTNESS_TYPED_MAX, negative::tone::BRIGHTNESS_TYPED_MAX);
    let (name, bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, id, file) = session_with_file("brightness", name, &bytes);
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let mut means = Vec::new();
    for v in [100.0, 150.0, 900.0] {
        s.execute("develop.set", &json!({"control": "negative.brightness", "value": v})).unwrap();
        means.push((neg(&s, id).tone.brightness, mean_rgb(&render(&mut s, id, 128)).iter().sum::<f64>()));
    }
    assert_eq!(means[0].0, 100.0);
    assert_eq!(means[1].0, 150.0, "past the slider");
    assert!((means[2].0 - negative::tone::BRIGHTNESS_TYPED_MAX).abs() < 1e-9, "clamped to the typed maximum: {}", means[2].0);
    assert!(means[1].1 > means[0].1 + 1.0, "150 renders brighter than 100: {means:?}");
    // the sidecar keeps it, and reading it back does not pull it to the slider
    s.execute("develop.set", &json!({"control": "negative.brightness", "value": 150})).unwrap();
    let p = s.catalog.photo(id).unwrap().clone();
    let xmp = crate::sidecar::sidecar_packet(&p, &s.catalog);
    let sc = crate::sidecar::parse_sidecar(&xmp, false).unwrap();
    let mut fresh = (*p).clone();
    std::sync::Arc::make_mut(&mut fresh.develop).negative = None;
    crate::sidecar::merge_into(&mut fresh, &sc, "2026-10-08T00:00:00");
    assert_eq!(fresh.develop.negative.as_ref().map(|n| n.tone.brightness), Some(150.0));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Type Positive (slide film): the scan is not inverted. A frame dark on the left and light on
/// the right stays that way as Positive, and swaps as Negative.
#[test]
fn positive_type_renders_without_inverting() {
    use lightcraft_codecs::{EncodeImage, EncodeMeta, Samples, TiffCompression};
    let (w, h) = (480usize, 320usize);
    let px: Vec<u16> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let v: [f32; 3] = if x < w / 12 || y < h / 12 || x >= w - w / 12 || y >= h - h / 12 {
                [0.01, 0.01, 0.012] // unexposed slide film is black
            } else if x < w / 2 {
                [0.08, 0.07, 0.06]
            } else {
                [0.62, 0.58, 0.5]
            };
            v.map(|c| (c * 65535.0) as u16)
        })
        .collect();
    let tif =
        lightcraft_codecs::encode_tiff(&EncodeImage::new(w as u32, h as u32, 3, Samples::U16(&px)), TiffCompression::None, &EncodeMeta::default())
            .unwrap();
    let (mut s, id, file) = session_with_file("positive", "slide.tif", &tif);
    let sides = |s: &mut Session| {
        let img = render(s, id, 256);
        let (iw, ih) = (img.width, img.height);
        let lum = |x0: usize, x1: usize| {
            let mut t = 0.0;
            let mut n = 0.0;
            for y in ih / 3..2 * ih / 3 {
                for x in x0..x1 {
                    let p = img.data[y * iw + x];
                    t += (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
                    n += 1.0;
                }
            }
            t / n
        };
        (lum(iw / 6, iw / 3), lum(2 * iw / 3, 5 * iw / 6))
    };
    s.execute("develop.negative.convert", &json!({"type": "positive"})).unwrap();
    assert_eq!(neg(&s, id).kind, NegType::Positive);
    let (l, r) = sides(&mut s);
    assert!(r > l + 40.0, "Positive keeps the light side light: left {l:.0}, right {r:.0}");
    s.execute("develop.negative.unconvert", &json!({})).unwrap();
    s.execute("develop.negative.convert", &json!({"type": "negative"})).unwrap();
    let (l, r) = sides(&mut s);
    assert!(l > r + 40.0, "Negative inverts it: left {l:.0}, right {r:.0}");
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// Copy Settings survives a restart (NLP's copied settings do): the clipboard is saved with the
/// library's view and pasted after reopening, the target keeping its own analysis.
#[test]
fn copied_negative_settings_survive_a_restart() {
    let (mut s, ids, dir) = session_with_roll("clipboard");
    s.execute("library.select", &json!({"ids": [ids[0].0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.set", &json!({"values": {"negative.contrast": 20}, "options": {"tone_profile": "lab-soft"}})).unwrap();
    let master = neg(&s, ids[0]);
    s.execute("develop.copy", &json!({"groups": ["negative"]})).unwrap();
    s.execute("library.select", &json!({"ids": [ids[1].0]})).unwrap();
    s.execute("develop.negative.convert", &json!({})).unwrap();
    s.execute("develop.negative.sampleBase", &json!({"x": 0.5, "y": 0.5})).unwrap();
    let own = neg(&s, ids[1]);
    s.close_library().unwrap();
    drop(s);
    let mut s = Session::new().with_fs();
    s.open_library(dir.join("lib"), false).unwrap();
    assert!(s.clipboard.is_some(), "the clipboard came back");
    s.execute("develop.paste", &json!({"ids": [ids[1].0]})).unwrap();
    let pasted = neg(&s, ids[1]);
    assert_eq!((&pasted.tone, &pasted.analysis), (&master.tone, &own.analysis));
    // a session's own clipboard is not replaced by the saved one when a library opens
    s.execute("library.select", &json!({"ids": [ids[2].0]})).unwrap();
    s.execute("develop.copy", &json!({"groups": ["light"]})).unwrap();
    let mine = s.clipboard.clone();
    s.close_library().unwrap();
    s.open_library(dir.join("lib"), false).unwrap();
    assert_eq!(s.clipboard, mine);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Perspective on a converted negative is the host's Transform: Upright analyses the converted
/// (positive) source, and the manual Vertical / Horizontal sliders change the render. The
/// conversion is source-level, so the frame's analysis is untouched.
#[test]
fn host_perspective_tools_work_on_converted_negatives() {
    let (name, bytes, _) = synthetic_scans(480, 320).remove(0);
    let (mut s, id, file) = session_with_file("perspective", name, &bytes);
    s.execute("develop.negative.convert", &json!({})).unwrap();
    let before = neg(&s, id);
    let flat = render(&mut s, id, 160);
    let r = s.execute("geometry.upright", &json!({"mode": "full"})).unwrap();
    assert_eq!(r["mode"], "full", "{r}");
    s.execute("geometry.upright", &json!({"mode": "off"})).unwrap();
    s.execute("develop.set", &json!({"control": "geometry.vertical", "value": 40})).unwrap();
    let keyed = render(&mut s, id, 160);
    let diff: f64 = flat.data.iter().zip(&keyed.data).map(|(a, b)| (0..3).map(|c| (a[c] as f64 - b[c] as f64).abs()).sum::<f64>()).sum::<f64>()
        / (flat.data.len().min(keyed.data.len()) as f64 * 3.0);
    assert!(diff > 2.0, "Vertical changes the converted render: mean difference {diff:.2}");
    assert_eq!(neg(&s, id), before, "the conversion is untouched");
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}
