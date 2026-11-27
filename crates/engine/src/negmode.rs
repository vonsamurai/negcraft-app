//! NegCraft fork: film scans as a source mode.
//!
//! A photo whose settings carry [`NegativeSettings`] (type Negative or Positive) is decoded here
//! instead of by [`crate::files`]: no embedded-JPEG fitted look, no HueSat, no DNG profile tables.
//!
//! **Negative / Positive**: linear RGB in the scan's own channel space, read by the `negative` crate
//! (camera raws: white-balanced camera RGB, rawpy-compatible, pedestal columns trimmed; scanner
//! DNGs, TIFF and JPEG scans: `negative::source`) → per-frame statistics with [`negative::analyze`]
//! on the frame of the half-size image (the engine leaves the border buffer out) → the engine's
//! [`negative::Renderer`] applied to the whole image at the requested size → the display-referred
//! positive, re-linearised into Rec.2020 and handed to the ordinary pipeline as a *rendered* source
//! ([`SourceInfo::default`]: LightCraft's display tone map is the identity at default settings, so an
//! unedited conversion looks exactly like the engine's output and every LightCraft slider edits it).
//!
//! The statistics always come from the half-size image, whatever the requested size: a 512 px
//! thumbnail, the 2560 px loupe and a full-size export get the same black/white points and gamma
//! (LightCraft's resolution-independence rule).
//!
//! Caches: the last decoded scan (raw, half-size image, detection preview, auto analysis) and the
//! last few statistics. Tone sliders then cost one pass over the image; a border-buffer or clip
//! change redoes the statistics on the half-size region only.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use lightcraft_color::transfer::srgb_to_linear;
use lightcraft_color::{REC2020, SRGB};
use lightcraft_develop::{DevelopSettings, NegAnalysis, NegativeSettings};
use lightcraft_geom::{CropGeometry, Orientation, Point, Rect};
use lightcraft_pipeline::SourceInfo;
use lightcraft_raster::Rgb32f;
use lightcraft_raster::resample::{Filter, fit};
use negative::convert::Detected;
use negative::cv::Gray;
use negative::raw::Negative;
use negative::source::{Capture, InputGamma, SourceKind, SourceSetting};
use negative::{ConvertOptions, CropMode, FilmType, FrameInfo, InvertInfo};

/// Engine options the fork sets itself (from [`NegativeSettings`] or LightCraft), never from
/// [`lightcraft_develop::NegTone::extra`].
pub(crate) const FORK_OWNED: &[&str] = &["rotate", "max_width", "film_type", "source", "border_buffer", "crop", "choke", "auto_level", "base_point"];

/// The engine options for `n`: the engine's defaults, overlaid with the photo's tone options by
/// name ([`lightcraft_develop::NegTone`] uses the engine's field names: a serde round trip, so keys
/// the engine doesn't know are ignored and options the photo doesn't have keep the defaults), then
/// the fork-owned ones.
pub fn convert_options(n: &NegativeSettings) -> Result<ConvertOptions, String> {
    use serde_json::{Value, json};
    let mut v = serde_json::to_value(ConvertOptions::default()).map_err(|e| e.to_string())?;
    let Some(o) = v.as_object_mut() else { return Err("engine options are not an object".into()) };
    if let Value::Object(tone) = serde_json::to_value(&n.tone).map_err(|e| e.to_string())? {
        for (k, val) in tone {
            if !FORK_OWNED.contains(&k.as_str()) {
                o.insert(k, val);
            }
        }
    }
    o.insert("film_type".into(), serde_json::to_value(n.kind).map_err(|e| e.to_string())?);
    o.insert("source".into(), serde_json::to_value(n.source).map_err(|e| e.to_string())?);
    o.insert("border_buffer".into(), json!(n.border_buffer));
    o.insert("rotate".into(), json!(0));
    let o: ConvertOptions = serde_json::from_value(v).map_err(|e| format!("negative options: {e}"))?;
    o.validate().map_err(|e| e.to_string())?;
    Ok(o)
}

/// Overlay engine settings (a preset's: engine option names and values) on `n`. The engine checks
/// names and values first, so a bad preset changes nothing. Options a photo keeps for itself (crop,
/// rotation, output size, base point) are left alone and returned.
pub fn apply_options(n: &mut NegativeSettings, settings: &serde_json::Value) -> Result<Vec<String>, String> {
    let Some(m) = settings.as_object() else { return Err("preset settings are not an object".into()) };
    let mut o = convert_options(n)?;
    negative::settings::apply(&mut o, settings).map_err(|e| e.to_string())?;
    let mut next = n.clone();
    let mut tone = serde_json::to_value(&next.tone).map_err(|e| e.to_string())?;
    let mut kept = Vec::new();
    for (k, v) in m {
        match k.as_str() {
            "film_type" => next.kind = serde_json::from_value(v.clone()).map_err(|e| format!("film_type: {e}"))?,
            "source" => next.source = serde_json::from_value(v.clone()).map_err(|e| format!("source: {e}"))?,
            "border_buffer" => {
                let b = v.as_f64().filter(|b| b.is_finite()).ok_or("border_buffer must be a number")?;
                next.border_buffer = lightcraft_develop::controls::find("negative.borderBuffer").map_or(b, |c| c.clamp(b));
            }
            k if FORK_OWNED.contains(&k) => kept.push(k.to_string()),
            _ => {
                if let Some(t) = tone.as_object_mut() {
                    t.insert(k.clone(), v.clone());
                }
            }
        }
    }
    next.tone = serde_json::from_value(tone).map_err(|e| e.to_string())?;
    convert_options(&next)?;
    *n = next;
    Ok(kept)
}

/// New conversion settings from the engine's *current* defaults (every engine option is stored
/// with the photo, so its look doesn't change when the engine's defaults do).
pub fn fresh_settings() -> NegativeSettings {
    let d = ConvertOptions::default();
    let mut tone = serde_json::to_value(&d).ok().and_then(|v| serde_json::from_value::<lightcraft_develop::NegTone>(v).ok()).unwrap_or_default();
    tone.extra.retain(|k, _| !FORK_OWNED.contains(&k.as_str()));
    NegativeSettings { tone, border_buffer: d.border_buffer, ..NegativeSettings::default() }
}

/// Names the engine accepts for its enum options (for the UI's menus and agents), keyed by the
/// engine's option name; `wb`, `tone_profile`, `color_model` and `mode` have their own controls, the
/// rest are set through `options`. Serialised from the engine's own enums, so a name here is always
/// one the engine reads.
pub fn choices() -> serde_json::Value {
    use negative::color::{ClipMethod, ColorModel, ColorProcess, Look, ProcessOrder, Toning, WbDensity, WbMode, WbType};
    use negative::invert::CurveFidelity;
    use negative::roll::RollMode;
    use negative::tone::ToneProfile;
    fn ser<T: serde::Serialize>(v: &[T]) -> serde_json::Value {
        serde_json::Value::Array(v.iter().filter_map(|m| serde_json::to_value(m).ok()).collect())
    }
    serde_json::json!({
        "wb": WbMode::ALL.iter().map(|m| m.name()).collect::<Vec<_>>(),
        "tone_profile": ToneProfile::ALL.iter().map(|m| m.name()).collect::<Vec<_>>(),
        "color_model": ser(&[ColorModel::Basic, ColorModel::LabWarm, ColorModel::LabNeutral, ColorModel::Bw, ColorModel::None]),
        "mode": ["auto", "color", "bw"],
        "type": ["negative", "positive", "edit-only"],
        "source": ["auto", "camera", "scanner-dng", "tiff-jpeg"],
        "input_gamma": ser(&[InputGamma::Auto, InputGamma::Linear, InputGamma::G18, InputGamma::G22]),
        "look": ser(&[Look::None, Look::Natural, Look::Lab, Look::Print, Look::Clean]),
        "color_process": ser(&[ColorProcess::Refined, ColorProcess::Classic]),
        "curve_fidelity": ser(&[CurveFidelity::Auto, CurveFidelity::Smooth, CurveFidelity::Precise, CurveFidelity::Manual]),
        "process_order": ser(&[ProcessOrder::ColorsFirst, ProcessOrder::TonesFirst]),
        "wb_density": ser(&[WbDensity::Neutral, WbDensity::Add, WbDensity::Subtract]),
        "wb_type": ser(&[WbType::LinearFixed, WbType::LinearDynamic, WbType::MidtoneWeighted, WbType::HighlightWeighted, WbType::ShadowWeighted]),
        "toning": ser(&[Toning::Standard, Toning::Vintage]),
        "clip_method": ser(&[ClipMethod::ProtectColor, ClipMethod::Linear]),
        "roll_mode": ser(&[RollMode::Pro, RollMode::Basic, RollMode::Darkroom]),
        "bw_paper": ser(&negative::print::BwPaper::ALL),
        "bw_toner": ser(&negative::print::BwToner::ALL),
        "bwIgnored": BW_IGNORED,
        "bwOnly": BW_ONLY,
    })
}

/// NegCraft fork (F73): engine options a B&W conversion does not use. The engine renders B&W film
/// from one luminance density, so its white balance (mode, Temp/Tint, WB density and type and the
/// order they act in), its colour model's separation, tint and look, pre-saturation, saturation, the
/// Look and the colour process (always Classic) never reach the picture. Checked against the
/// engine's renderer by `tests_negative_round3::bw_ignores_exactly_the_colour_only_options`.
/// The colour model `bw` is not colour-only: it makes the conversion B&W.
pub const BW_IGNORED: &[&str] = &[
    "color_model",
    "pre_saturation",
    "wb",
    "temp",
    "tint",
    "wb_density",
    "wb_type",
    "process_order",
    "saturation",
    "saturation_level",
    "look",
    "look_amount",
    "color_process",
];

/// The develop controls of [`BW_IGNORED`] options (the Negative panel's sliders).
pub const BW_IGNORED_CONTROLS: &[&str] = &["negative.temp", "negative.tint", "negative.saturation", "negative.lookAmount", "negative.preSaturation"];

/// What the user is told when a colour-only setting is made on B&W film.
pub const COLOUR_ONLY_HINT: &str = "colour film only";

/// NegCraft fork (F75): engine options only a B&W conversion uses (the engine's D79/D80 papers
/// and toners act only when the frame renders B&W; on colour film they change nothing, checked by
/// `tests_negative_round5::colour_film_ignores_the_bw_print_options`).
pub const BW_ONLY: &[&str] = &["bw_paper", "bw_toner", "bw_toner_strength"];

/// The develop controls of [`BW_ONLY`] options (the Negative panel's sliders).
pub const BW_ONLY_CONTROLS: &[&str] = &["negative.tonerStrength"];

/// What the user is told when a B&W-only setting is made on colour film.
pub const BW_ONLY_HINT: &str = "B&W film only";

/// Whether conversion `n` of `scan` renders as B&W film: the Film setting or the B&W colour model,
/// else what the frame's analysis found (Film: Auto).
pub fn renders_bw(scan: &Scan, n: &NegativeSettings) -> Result<bool, String> {
    let o = convert_options(n)?;
    match o.forces_bw() {
        Some(b) => Ok(b),
        None => Ok(render_info(scan, n, &o)?.is_bw),
    }
}

/// The [`BW_IGNORED`] options whose value differs between `before` and `after` (a colour model
/// set to `bw` does not count). Empty when either cannot be read.
pub fn colour_only_changes(before: &NegativeSettings, after: &NegativeSettings) -> Vec<String> {
    let (Ok(a), Ok(b)) = (convert_options(before), convert_options(after)) else { return Vec::new() };
    let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) = (serde_json::to_value(a), serde_json::to_value(b)) else {
        return Vec::new();
    };
    BW_IGNORED
        .iter()
        .filter(|k| a.get(**k) != b.get(**k))
        .filter(|k| !(**k == "color_model" && b.get(**k).and_then(|v| v.as_str()) == Some("bw")))
        .map(|k| k.to_string())
        .collect()
}

/// The warning for colour-only settings `keys` made on B&W film (`None` when there are none).
pub fn colour_only_warning(keys: &[String]) -> Option<negative::warnings::Warning> {
    (!keys.is_empty()).then(|| negative::warnings::Warning {
        code: "colour_only_on_bw".into(),
        file: None,
        message: format!("B&W film: {} {} nothing ({COLOUR_ONLY_HINT})", keys.join(", "), if keys.len() == 1 { "changes" } else { "change" }),
    })
}

/// The [`BW_ONLY`] options whose value differs between `before` and `after`. Empty when either
/// cannot be read.
pub fn bw_only_changes(before: &NegativeSettings, after: &NegativeSettings) -> Vec<String> {
    let (Ok(a), Ok(b)) = (convert_options(before), convert_options(after)) else { return Vec::new() };
    let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) = (serde_json::to_value(a), serde_json::to_value(b)) else {
        return Vec::new();
    };
    BW_ONLY.iter().filter(|k| a.get(**k) != b.get(**k)).map(|k| k.to_string()).collect()
}

/// The warning for B&W-only settings `keys` made on colour film (`None` when there are none).
pub fn bw_only_warning(keys: &[String]) -> Option<negative::warnings::Warning> {
    (!keys.is_empty()).then(|| negative::warnings::Warning {
        code: "bw_only_on_colour".into(),
        file: None,
        message: format!("colour film: {} {} nothing ({BW_ONLY_HINT})", keys.join(", "), if keys.len() == 1 { "changes" } else { "change" }),
    })
}

/// Whether each conversion last rendered as B&W, by file and settings ([`seen_bw`]).
static BW_SEEN: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());

fn bw_key(path: &str, n: &NegativeSettings) -> u64 {
    fnv(format!("{path}|{}", serde_json::to_string(n).unwrap_or_default()).as_bytes())
}

/// Whether conversion `n` of the file at `path` renders as B&W, without decoding anything: the
/// settings when they force it, else what its last render found (`None` before it has rendered).
/// For the panel, which must not decode a scan to draw a row.
pub fn seen_bw(path: &str, n: &NegativeSettings) -> Option<bool> {
    if let Ok(o) = convert_options(n)
        && let Some(b) = o.forces_bw()
    {
        return Some(b);
    }
    let key = bw_key(path, n);
    BW_SEEN.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|e| e.0 == key).map(|e| e.1)
}

fn remember_bw(path: &str, n: &NegativeSettings, bw: bool) {
    let key = bw_key(path, n);
    let mut v = BW_SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    v.retain(|e| e.0 != key);
    v.push((key, bw));
    let len = v.len();
    if len > 256 {
        v.drain(..len - 256);
    }
}

/// The engine options [`choices`] lists that are set through `options` (no control of their own).
pub const OPTION_CHOICES: &[&str] =
    &["input_gamma", "look", "color_process", "curve_fidelity", "process_order", "wb_density", "wb_type", "toning", "clip_method"];

/// Settings of `d` that change how its source is decoded, or `None` for an ordinary photo.
pub fn source_settings(d: &DevelopSettings) -> Option<&NegativeSettings> {
    d.negative.as_ref().filter(|n| n.changes_source())
}

/// Part of the decoded-source cache key: 0 for an ordinary photo, else a hash of the negative
/// settings (every slider of the Negative section re-renders the source).
pub fn source_key(d: &DevelopSettings) -> u64 {
    match source_settings(d) {
        Some(n) => fnv(serde_json::to_string(n).unwrap_or_default().as_bytes()) | 1,
        None => 0,
    }
}

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Facts the pipeline interprets a negative-mode source against.
pub fn source_info(_n: &NegativeSettings) -> SourceInfo {
    // the engine's output is display-referred (tone already applied), for negatives and slides
    SourceInfo::default()
}

// ------------------------------------------------------------------------------------ decoding

/// How a file is read: part of the scan cache key (a TIFF read as gamma 1.8 is another scan).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadAs {
    pub source: SourceSetting,
    pub gamma: InputGamma,
    /// [`NegativeSettings::source_gain`] (the bits of each `f32`, so the key compares exactly).
    pub gain: Option<[u32; 3]>,
}

impl ReadAs {
    pub fn of(o: &ConvertOptions) -> ReadAs {
        ReadAs { source: o.source, gamma: o.input_gamma, gain: None }
    }

    /// How photo settings `n` (converted with `o`) read their file: [`ReadAs::of`] plus the
    /// file's own gains (F53).
    pub fn for_settings(o: &ConvertOptions, n: &NegativeSettings) -> ReadAs {
        let gain = n.source_gain.filter(|g| g.iter().all(|v| v.is_finite() && *v > 0.0)).map(|g| g.map(|v| (v as f32).to_bits()));
        ReadAs { gain, ..ReadAs::of(o) }
    }
}

/// One decoded scan.
pub struct Scan {
    /// What the file is: camera raw, scanner DNG, TIFF or JPEG.
    pub kind: SourceKind,
    /// Bits per sample in the file.
    pub bits: u8,
    /// Camera make / model, when the file names one.
    pub camera: Option<String>,
    /// Camera exposure settings (camera raws).
    pub capture: Capture,
    /// Orientation still to apply to the pixels here (the LightCraft source is upright). TIFF and
    /// JPEG scans are read upright already.
    pub orientation: Orientation,
    /// Half-size linear RGB in the scan's own channel space, in stored orientation.
    pub half: Rgb32f,
    /// Camera raws: the decoder (the full demosaic is made on demand).
    neg: Option<Negative>,
    /// Other sources: the full-size linear image.
    full: Option<Rgb32f>,
    /// A tagged TIFF/JPEG's primaries to sRGB: applied to positives (a negative keeps the scanner's
    /// values, as in the engine).
    to_srgb: Option<[[f32; 3]; 3]>,
    /// Camera raws: the holder detector's 8-bit preview (same size as `half`).
    gray: Option<Gray>,
    name: String,
    /// How the file was read (part of the statistics' cache key: a gain makes other statistics).
    read: ReadAs,
    /// The frame detection of the scan read as a negative `[0]` and as a positive `[1]`, and the
    /// negative's frame placed on its own edges `[2]` ([`Scan::auto_analysis`]).
    auto: [OnceLock<NegAnalysis>; 3],
    /// The sprocket holes measured on the whole half-size scan, read as a negative `[0]` and as a
    /// positive `[1]` (in the colour the render works in): the engine's sprocket-light WB (D55).
    sprocket: [OnceLock<negative::sprocket::SprocketLight>; 2],
    /// Statistics belong to these decoded pixels, never another revision at the same path.
    stats: Mutex<Vec<(u64, InvertInfo)>>,
}

/// Smallest scan side the analysis accepts.
const MIN_SIDE: usize = 64;

impl Scan {
    pub fn from_bytes(name: &str, bytes: &[u8], read: ReadAs) -> Result<Scan, String> {
        let kind = negative::source::detect(bytes)
            .ok_or_else(|| format!("{name}: not a film scan this can read (camera raw, scanner DNG, TIFF or JPEG)"))?;
        let agrees = match read.source {
            SourceSetting::Auto => true,
            SourceSetting::Camera => kind == SourceKind::CameraRaw,
            SourceSetting::ScannerDng => kind == SourceKind::ScannerDng,
            SourceSetting::TiffJpeg => matches!(kind, SourceKind::Tiff | SourceKind::Jpeg),
        };
        if !agrees {
            return Err(format!("{name}: the Source setting ({}) does not match the file ({})", setting_name(read.source), kind_name(kind)));
        }
        let auto = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
        if kind == SourceKind::CameraRaw {
            let neg = Negative::from_bytes(bytes).map_err(|e| format!("negative mode: {e}"))?;
            let orientation = neg.raw.orientation;
            let (half, gray) = neg.half_and_preview().map_err(|e| e.to_string())?;
            let m = &neg.raw.metadata;
            let camera = m.model.clone().or_else(|| m.make.clone());
            let taken = m
                .capture_time
                .as_ref()
                .map(|t| negative::source::seconds(t.year.into(), t.month.into(), t.day.into(), t.hour.into(), t.minute.into(), t.second.into()));
            let capture = Capture { exposure_time: m.exposure_time, f_number: m.f_number, iso: m.iso, taken };
            let bits = u8::try_from(neg.raw.bits).unwrap_or(16);
            return Ok(Scan {
                kind,
                bits,
                camera,
                capture,
                orientation,
                half,
                neg: Some(neg),
                full: None,
                to_srgb: None,
                gray: Some(gray),
                name: name.to_string(),
                read,
                auto,
                sprocket: Default::default(),
                stats: Mutex::new(Vec::new()),
            });
        }
        let mut l = negative::source::load_bytes(bytes, read.source, read.gamma).map_err(|e| format!("{name}: {e}"))?;
        // F53: the file's own gains (a merged DNG of camera raws: the camera's white balance and
        // the merge's scale), clipped to 0..1 as the engine's camera path clips its balanced values;
        // a colour matrix for positives then starts from the balanced values
        if let Some(g) = read.gain.map(|g| g.map(f32::from_bits)) {
            l.image.map_in_place(|v| [0, 1, 2].map(|c| (v[c] * g[c]).clamp(0.0, 1.0)));
            if let Some(m) = l.to_srgb.as_mut() {
                for row in m.iter_mut() {
                    for (c, x) in row.iter_mut().enumerate() {
                        *x /= g[c];
                    }
                }
            }
        }
        let (w, h) = (l.image.width, l.image.height);
        if w < MIN_SIDE || h < MIN_SIDE {
            return Err(format!("{name}: {w}×{h} is too small to convert"));
        }
        // a scanner DNG is stored as scanned; its orientation tag is applied like a camera raw's
        let orientation = match kind {
            SourceKind::ScannerDng => lightcraft_raw::probe_info(bytes).map(|i| i.orientation).unwrap_or_default(),
            _ => Orientation::Normal,
        };
        let half = fit(&l.image, w.div_ceil(2), h.div_ceil(2), Filter::Box);
        Ok(Scan {
            kind,
            bits: l.bits,
            camera: l.camera,
            capture: l.capture,
            orientation,
            half,
            neg: None,
            full: Some(l.image),
            to_srgb: l.to_srgb,
            gray: None,
            name: name.to_string(),
            read,
            auto,
            sprocket: Default::default(),
            stats: Mutex::new(Vec::new()),
        })
    }

    /// The sprocket holes and their light (the engine's `sprocket::measure` on the whole half-size
    /// scan, in the colour the render works in for `film_type`). Measured once per scan.
    pub fn sprocket(&self, film_type: FilmType) -> &negative::sprocket::SprocketLight {
        let positive = film_type == FilmType::Positive;
        self.sprocket[usize::from(positive)].get_or_init(|| {
            if positive && self.to_srgb.is_some() {
                let mut c = self.half.clone();
                self.in_render_space(&mut c, FilmType::Positive);
                negative::sprocket::measure(&c)
            } else {
                negative::sprocket::measure(&self.half)
            }
        })
    }

    /// `img` as the engine reads it for `o` before analysis and render: the render space, and with
    /// `wb: sprocket` on a positive, the scan over the bare backlight (true transmittance).
    fn prepared(&self, img: &mut Rgb32f, o: &ConvertOptions) {
        self.in_render_space(img, o.film_type);
        if o.wb == negative::color::WbMode::Sprocket
            && o.film_type == FilmType::Positive
            && let Some(bl) = self.sprocket(o.film_type).usable()
        {
            let inv = bl.map(|v| 1.0 / v.max(1e-6) as f32);
            img.map_in_place(|p| [p[0] * inv[0], p[1] * inv[1], p[2] * inv[2]]);
        }
    }

    /// With `wb: sprocket` and no usable holes: the warning the engine gives (`sprocket_wb_unavailable`,
    /// with the reason, and for clipped holes the hint to lower the scan exposure). `None` otherwise.
    pub fn sprocket_warning(&self, o: &ConvertOptions) -> Option<negative::warnings::Warning> {
        if o.wb != negative::color::WbMode::Sprocket || o.film_type == FilmType::EditOnly {
            return None;
        }
        let sp = self.sprocket(o.film_type);
        if sp.usable().is_some() {
            return None;
        }
        Some(negative::warnings::Warning {
            code: "sprocket_wb_unavailable".into(),
            file: Some(self.name.clone()),
            message: format!("sprocket-light WB unavailable ({}): {}", sp.status, sprocket_reason(&sp.status)),
        })
    }

    /// The `sprockets` crop around photo bounds `photo` (normalized source coordinates): the
    /// engine's `filmcrop::film_crop` on the half-size scan (the film's full width with the holes
    /// and edge print, one frame along the strip, the holder removed), and the engine's
    /// `sprockets_not_visible` warning when it was not placed from the holes (F57).
    pub fn film_bounds(&self, photo: [f64; 4], base: Option<[f64; 3]>) -> ([f64; 4], Option<negative::warnings::Warning>) {
        let q = self.orientation.inverse().map_norm_rect(Rect { x0: photo[0], y0: photo[1], x1: photo[2], y1: photo[3] });
        let sp = self.sprocket(FilmType::Negative);
        let fc = negative::filmcrop::film_crop(&self.half, [q.x0, q.y0, q.x1, q.y1], sp.holes(), base.or(sp.rebate_rgb));
        let [l, t, r, b] = fc.crop_frac;
        let m = self.orientation.map_norm_rect(Rect { x0: l, y0: t, x1: r, y1: b });
        let warning = (!fc.from_holes).then(|| negative::warnings::Warning {
            code: "sprockets_not_visible".into(),
            file: Some(self.name.clone()),
            message: "no sprocket holes visible: the sprockets crop runs to the film edges or the holder window".into(),
        });
        ([m.x0, m.y0, m.x1, m.y1], warning)
    }

    /// A camera raw's white-balance multipliers (camera as-shot, the smallest 1), as the engine
    /// balances the scan with them; `None` for other sources.
    pub fn camera_wb(&self) -> Option<[f32; 3]> {
        self.neg.as_ref().map(|n| n.wb)
    }

    /// A camera raw's `BaselineExposure` (EV); 0 for other sources.
    pub fn baseline_exposure(&self) -> f64 {
        self.neg.as_ref().map_or(0.0, |n| n.raw.color.baseline_exposure)
    }

    /// `img` (this scan's values) as the engine analyses and renders it for `film_type`: a
    /// positive's tagged primaries go to sRGB. As in the engine (`e7058b2`, D53), values a matrix
    /// lifts past 1 are kept (only values below 0 are cut): exposure and the tone controls can
    /// still bring that detail back, and the render clips at its output.
    fn in_render_space(&self, img: &mut Rgb32f, film_type: FilmType) {
        if let (Some(m), FilmType::Positive) = (self.to_srgb, film_type) {
            img.map_in_place(|v| [0, 1, 2].map(|r| (m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2]).max(0.0)));
        }
    }

    /// The frame analysis (bounds and film base), in normalized source coordinates: the engine's
    /// crop policy ([`negative::convert::detect_with`]) on the half-size image, then on a negative
    /// its frame placed on the frame's own edges (engine D72/D74, [`Scan::levelled_analysis`] at
    /// level 0). `positive`: a slide (dark borders instead of film base).
    pub fn auto_analysis(&self, positive: bool) -> NegAnalysis {
        if positive {
            return self.detected(true);
        }
        self.auto[2].get_or_init(|| self.on_edges(self.detected(false), 0.0)).clone()
    }

    /// [`Scan::auto_analysis`] for a crop straightened by `level` degrees (the analysis's
    /// `level_deg`, the engine's `auto_level`): the engine finds the frame's edges on the levelled
    /// scan, so a negative's edge crop is found again there.
    pub fn levelled_analysis(&self, positive: bool, level: f64) -> NegAnalysis {
        if positive || level == 0.0 || !level.is_finite() {
            return self.auto_analysis(positive);
        }
        self.on_edges(self.detected(false), level)
    }

    /// The detector's frame, before the edge crop: the engine's crop policy
    /// ([`negative::convert::detect_with`]) and, on a strip scan, the photo inside the holes.
    fn detected(&self, positive: bool) -> NegAnalysis {
        let slot = if positive { &self.auto[1] } else { &self.auto[0] };
        slot.get_or_init(|| {
            let holder = self.gray.as_ref().and_then(|g| negative::frame::analyze(&self.name, g, &self.half).ok());
            let converted;
            let img = if positive && self.to_srgb.is_some() {
                let mut c = self.half.clone();
                self.in_render_space(&mut c, FilmType::Positive);
                converted = c;
                &converted
            } else {
                &self.half
            };
            let mut d = negative::convert::detect_with(&self.name, holder, img, CropMode::Auto, None, positive, true);
            // the engine's photo mode (F57): a detector crop that took in the sprocket holes (a
            // strip scan) is trimmed to the photo inside the hole rows, one frame along the strip
            if let Some(g) = self.sprocket(if positive { FilmType::Positive } else { FilmType::Negative }).holes()
                && let Some(b) = negative::filmcrop::photo_in_strip(img, d.frame.crop_frac, g)
            {
                d.frame.crop_frac = b;
            }
            analysis_of(&d, self.orientation)
        })
        .clone()
    }

    /// The engine's edge crop of a negative without sprocket holes (convert.rs, D72/D74): the
    /// frame's own edges replace a detector crop they differ from materially; on the D3200
    /// holder's own frame they only trim its border, and the analysis still reads the whole holder
    /// frame (`analysed`). Not on a scan where the frame detector found no border. `level`: the
    /// tilt the crop is straightened by (the edges are found on the levelled scan, as the engine's).
    /// The edges are found on the full-size image, as the engine's: on the half-size one they
    /// land up to a grid cell away (DSC_0156: 4.2 levels from the engine's render instead of 2.0);
    /// a camera raw's full demosaic costs about 0.3 s, once per scan (F72).
    fn on_edges(&self, mut a: NegAnalysis, level: f64) -> NegAnalysis {
        let holder_frame = a.detector == "holder" && !a.full_bleed;
        let no_border = a.detector == "frame" && a.confidence <= 0.0;
        if !matches!(a.detector.as_str(), "holder" | "frame") || no_border || self.sprocket(FilmType::Negative).holes().is_some() {
            return a;
        }
        let Ok(full) = level_image(self, usize::MAX) else { return a };
        let img = if level != 0.0 { negative::autocrop::rotate(&full, -level) } else { full };
        let Some(edges) = negative::edgeframe::frame_by_edges(&img) else { return a };
        let crop = self.to_stored(a.bounds);
        let found = if holder_frame {
            negative::edgeframe::trim_within(edges, crop)
        } else {
            (negative::edgeframe::iou(edges, crop) < negative::edgeframe::REPLACE_BELOW).then_some(edges)
        };
        if let Some(f) = found {
            if holder_frame {
                a.analysed = Some(a.bounds);
            }
            let r = self.orientation.map_norm_rect(Rect { x0: f[0], y0: f[1], x1: f[2], y1: f[3] });
            a.bounds = [r.x0, r.y0, r.x1, r.y1];
        }
        a
    }

    /// Normalized source `bounds` in the stored scan's terms (the detector's).
    fn to_stored(&self, bounds: [f64; 4]) -> [f64; 4] {
        let q = self.orientation.inverse().map_norm_rect(Rect { x0: bounds[0], y0: bounds[1], x1: bounds[2], y1: bounds[3] });
        [q.x0, q.y0, q.x1, q.y1]
    }

    /// `bounds` (normalized source coordinates) grown (+) or shrunk (−) by `pct` % of the frame's
    /// short side: the engine's choke.
    pub fn choke(&self, bounds: [f64; 4], pct: f64) -> [f64; 4] {
        if pct == 0.0 || !pct.is_finite() {
            return bounds;
        }
        let q = self.orientation.inverse().map_norm_rect(Rect { x0: bounds[0], y0: bounds[1], x1: bounds[2], y1: bounds[3] });
        let c = negative::autocrop::choke([q.x0, q.y0, q.x1, q.y1], self.half.width, self.half.height, pct);
        let r = self.orientation.map_norm_rect(Rect { x0: c[0], y0: c[1], x1: c[2], y1: c[3] });
        [r.x0, r.y0, r.x1, r.y1]
    }

    /// Normalized source rect → pixel rect of the half-size (sensor) image, at least 16 × 16.
    fn half_rect(&self, r: [f64; 4]) -> Result<(usize, usize, usize, usize), String> {
        let q = self.orientation.inverse().map_norm_rect(Rect { x0: r[0], y0: r[1], x1: r[2], y1: r[3] });
        let (w, h) = (self.half.width as f64, self.half.height as f64);
        let x0 = (q.x0.clamp(0.0, 1.0) * w).floor() as usize;
        let y0 = (q.y0.clamp(0.0, 1.0) * h).floor() as usize;
        let x1 = ((q.x1.clamp(0.0, 1.0) * w).ceil() as usize).min(self.half.width);
        let y1 = ((q.y1.clamp(0.0, 1.0) * h).ceil() as usize).min(self.half.height);
        if x1 < x0 + 16 || y1 < y0 + 16 {
            return Err(format!("analysed region {r:?} is too small"));
        }
        Ok((x0, y0, x1 - x0, y1 - y0))
    }

    /// The half-size image inside normalized source `bounds` (stored orientation, the scan's own
    /// values): what the frame checks read.
    pub fn crop_of(&self, bounds: [f64; 4]) -> Result<Rgb32f, String> {
        let (x, y, w, h) = self.half_rect(bounds)?;
        Ok(self.half.crop(x, y, w, h))
    }

    /// Median luma of the half-size image outside normalized source `bounds` (every 4th pixel):
    /// the frame's surround (border, rebate, holder). `None` when the bounds leave under 2 % of
    /// the scan outside.
    pub fn surround_luma(&self, bounds: [f64; 4]) -> Option<f32> {
        let (x, y, w, h) = self.half_rect(bounds).ok()?;
        let inside = |xx: usize, yy: usize| (x..x + w).contains(&xx) && (y..y + h).contains(&yy);
        let (hw, hh) = (self.half.width, self.half.height);
        let mut v: Vec<f32> = (0..hh)
            .step_by(4)
            .flat_map(|yy| (0..hw).step_by(4).map(move |xx| (xx, yy)))
            .filter(|&(xx, yy)| !inside(xx, yy))
            .map(|(xx, yy)| negative::luma(self.half.get(xx, yy)))
            .collect();
        let total = hw.div_ceil(4) * hh.div_ceil(4);
        if v.len() < 64 || v.len() * 50 < total {
            return None;
        }
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied()
    }

    /// Median luma of the half-size image inside normalized source `bounds` (every 4th pixel).
    pub fn median_luma(&self, bounds: [f64; 4]) -> Result<f32, String> {
        let (x, y, w, h) = self.half_rect(bounds)?;
        let mut v: Vec<f32> = (y..y + h)
            .step_by(4)
            .flat_map(|yy| (x..x + w).step_by(4).map(move |xx| (xx, yy)))
            .map(|(xx, yy)| negative::luma(self.half.get(xx, yy)))
            .collect();
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().ok_or_else(|| "empty region".to_string())
    }

    /// Median linear colour around normalized source point `p` (radius 0.5 % of the long edge).
    pub fn sample(&self, p: Point) -> Result<[f64; 3], String> {
        let (sx, sy) = self.orientation.inverse().map(p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0), 1.0, 1.0);
        let (w, h) = (self.half.width, self.half.height);
        let r = ((w.max(h) as f64 * 0.005).round() as usize).max(3);
        let (cx, cy) = (((sx * w as f64) as usize).min(w - 1), ((sy * h as f64) as usize).min(h - 1));
        let mut px: Vec<[f32; 3]> = Vec::new();
        for y in cy.saturating_sub(r)..(cy + r + 1).min(h) {
            for x in cx.saturating_sub(r)..(cx + r + 1).min(w) {
                let v = self.half.get(x, y);
                if v.iter().all(|&c| c < negative::SAT_LINEAR) {
                    px.push(v);
                }
            }
        }
        if px.len() < 4 {
            return Err("the sampled area is clipped: pick an unexposed part of the film border".into());
        }
        let med = |c: usize| {
            let mut v: Vec<f32> = px.iter().map(|p| p[c]).collect();
            v.sort_by(f32::total_cmp);
            v[v.len() / 2] as f64
        };
        Ok([med(0), med(1), med(2)])
    }
}

/// Whether an orientation mirrors the image (a rotation's direction is reversed through it).
pub fn mirrors(o: Orientation) -> bool {
    matches!(o, Orientation::FlipH | Orientation::FlipV | Orientation::Transpose | Orientation::Transverse)
}

/// The engine's levelled crop as LightCraft's crop: the engine turns the scan by `-level_deg`
/// (counter-clockwise positive) about its centre, keeping its size, and crops `bounds` there;
/// LightCraft turns the image by `angle` (clockwise positive) about its centre and crops a rectangle
/// normalised to the same size. So the angle is `level_deg`, its sign reversed when the way from the
/// sensor to the user's view mirrors the image (`scan` = the file's own orientation, `user` = the
/// photo's), and the rectangle is the bounds seen the user's way. `bounds` are in source
/// coordinates (the file's orientation applied), as stored.
pub fn levelled_crop(bounds: [f64; 4], level_deg: f64, scan: Orientation, user: Orientation) -> CropGeometry {
    let sign = if mirrors(scan) != mirrors(user) { -1.0 } else { 1.0 };
    let rect = user.map_norm_rect(Rect { x0: bounds[0], y0: bounds[1], x1: bounds[2], y1: bounds[3] });
    let angle = if level_deg.is_finite() { (sign * level_deg).clamp(-45.0, 45.0) } else { 0.0 };
    CropGeometry { rect, angle }
}

/// A detected frame (sensor coordinates) as stored analysis (source coordinates).
pub fn analysis_of(d: &Detected, orientation: Orientation) -> NegAnalysis {
    let f = &d.frame;
    let [l, t, r, b] = f.crop_frac;
    let q = orientation.map_norm_rect(Rect { x0: l, y0: t, x1: r, y1: b });
    NegAnalysis {
        bounds: [q.x0, q.y0, q.x1, q.y1],
        film_base: f.film_base_rgb,
        base_source: if f.film_base_rgb.is_some() { "rebate" } else { "frame" }.into(),
        confidence: f.confidence,
        full_bleed: f.is_full_bleed,
        detector: d.detector.into(),
        level_deg: d.level_deg,
        analysed: f.analysed_frac.map(|[l, t, r, b]| {
            let q = orientation.map_norm_rect(Rect { x0: l, y0: t, x1: r, y1: b });
            [q.x0, q.y0, q.x1, q.y1]
        }),
    }
}

fn setting_name(s: SourceSetting) -> &'static str {
    match s {
        SourceSetting::Auto => "Auto",
        SourceSetting::Camera => "Camera scan",
        SourceSetting::ScannerDng => "Scanner DNG",
        SourceSetting::TiffJpeg => "TIFF / JPEG",
    }
}

/// A source kind in words (messages, the panel's status line).
pub fn kind_name(k: SourceKind) -> &'static str {
    match k {
        SourceKind::CameraRaw => "camera raw",
        SourceKind::ScannerDng => "scanner DNG",
        SourceKind::Tiff => "TIFF",
        SourceKind::Jpeg => "JPEG",
    }
}

/// Stored analysis as an engine [`FrameInfo`] (for roll functions such as `shared_base`).
pub fn frame_info_of(file: &str, a: &NegAnalysis) -> FrameInfo {
    FrameInfo {
        file: file.into(),
        crop_frac: a.bounds,
        confidence: a.confidence,
        is_full_bleed: a.full_bleed,
        strip_orient: None,
        film_base_rgb: a.film_base,
        // the stored analysis is the photo (engine 40ba8d6: a sprockets frame carries its photo)
        photo_frac: None,
        // engine D74: a trimmed holder frame is analysed whole
        analysed_frac: a.analysed,
        debug: Default::default(),
    }
}

type FileId = (String, u64, u128);

fn file_id(path: &str) -> Result<FileId, String> {
    let m = std::fs::metadata(path).map_err(|e| format!("{path}: {e}"))?;
    let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    Ok((path.to_string(), m.len(), t))
}

static SCANS: Mutex<Option<((FileId, ReadAs), Arc<Scan>)>> = Mutex::new(None);
/// Scans decoded ahead for a batch ([`prefetch`], NC48): looked up before the one-scan cache.
#[allow(clippy::type_complexity)]
static PREFETCHED: Mutex<Vec<((FileId, ReadAs), Arc<Scan>, crate::memory::Permit<'static>)>> = Mutex::new(Vec::new());

/// The decoded scan at `path`, read as `read` (the last one is kept).
pub fn scan(path: &str, read: ReadAs) -> Result<Arc<Scan>, String> {
    let id = (file_id(path)?, read);
    if let Some((_, s, _)) = PREFETCHED.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(k, _, _)| *k == id) {
        return Ok(s.clone());
    }
    if let Some((k, s)) = SCANS.lock().unwrap_or_else(PoisonError::into_inner).as_ref()
        && *k == id
    {
        return Ok(s.clone());
    }
    // decode under the same memory gate as ordinary sources (raw + half-size image + preview)
    let gate = crate::memory::work_gate();
    let weight = (id.0.1 as usize).saturating_mul(6);
    let _permit = if crate::memory::is_background() { gate.acquire(weight) } else { gate.acquire_urgent(weight) };
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let s = Arc::new(Scan::from_bytes(path, &bytes, read)?);
    drop(bytes);
    crate::memory::release();
    *SCANS.lock().unwrap_or_else(PoisonError::into_inner) = Some((id, s.clone()));
    Ok(s)
}

/// Frames a batch works on at once (NC48): bounded by the cores, the machine's memory and the
/// memory available when the batch starts ([`workers_for`]). `LIGHTCRAFT_BATCH_WORKERS` sets it.
pub fn batch_workers() -> usize {
    if let Some(n) = std::env::var("LIGHTCRAFT_BATCH_WORKERS").ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n >= 1) {
        return n.min(64);
    }
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    workers_for(cores, crate::memory::total_ram(), crate::memory::available_ram())
}

/// The batch's pool for `cores`, physical memory `total` and memory available now `avail`: a
/// worker per core, at most one per 1.5 GiB of a quarter of the memory and one per 1 GiB available
/// now (a full-size decode and conversion of a 24 MP raw peaks near 0.7 GiB; measured, NC48), 1 to 8.
pub(crate) fn workers_for(cores: usize, total: Option<usize>, avail: Option<usize>) -> usize {
    let by_total = total.map_or(2, |ram| ram / 4 / (3usize << 29));
    let by_avail = avail.map_or(usize::MAX, |a| a >> 30);
    cores.min(by_total).min(by_avail).clamp(1, 8)
}

/// `f` on each item on up to `workers` threads, results in the items' order. A panic in one item
/// is that item's error (the others go on).
pub fn par_map<T: Send, R: Send>(items: Vec<T>, workers: usize, f: impl Fn(T) -> Result<R, String> + Sync) -> Vec<Result<R, String>> {
    let n = items.len();
    let work: Vec<Mutex<Option<T>>> = items.into_iter().map(|t| Mutex::new(Some(t))).collect();
    let out: Vec<Mutex<Option<Result<R, String>>>> = (0..n).map(|_| Mutex::new(None)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for _ in 0..workers.clamp(1, n.max(1)) {
            sc.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(slot) = work.get(i) else { break };
                    let Some(item) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() else { continue };
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(item)))
                        .unwrap_or_else(|_| Err("internal error (recovered)".into()));
                    if let Some(o) = out.get(i) {
                        *o.lock().unwrap_or_else(PoisonError::into_inner) = Some(r);
                    }
                }
            });
        }
    });
    out.into_iter().map(|o| o.into_inner().unwrap_or_else(PoisonError::into_inner).unwrap_or_else(|| Err("not run".into()))).collect()
}

/// Decode the scans `items` (path, how it is read) on `workers` threads and keep them for
/// [`scan`] until [`clear_prefetched`], with a negative's frame detection, edge crop and sprocket
/// holes already measured (the same functions, cached on the scan, so what [`scan`]'s callers
/// get is the same). A scan that fails is left to [`scan`] to decode (and report).
pub fn prefetch(items: Vec<(String, ReadAs, usize)>, workers: usize) {
    // each scan kept holds its estimated bytes in the batch's gate until it is
    // forgotten; the chunk stops at the first that does not fit, leaving room for the frame being
    // converted (the rest are decoded when their turn comes)
    let gate = batch_gate();
    let room = items.iter().map(|i| i.2).max().unwrap_or(0);
    let mut held = Vec::new();
    for (path, read, bytes) in items {
        let (used, limit) = gate.usage();
        if used.saturating_add(bytes).saturating_add(room) > limit {
            break;
        }
        let Some(permit) = gate.try_acquire(bytes) else { break };
        held.push(((path, read), permit));
    }
    let (items, permits): (Vec<_>, Vec<_>) = held.into_iter().unzip();
    let decoded = par_map(items, workers, |(path, read)| {
        let id = (file_id(&path)?, read);
        let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
        let s = Scan::from_bytes(&path, &bytes, read)?;
        drop(bytes);
        if s.kind == SourceKind::CameraRaw {
            s.auto_analysis(false);
            s.sprocket(FilmType::Negative);
        }
        Ok((id, Arc::new(s)))
    });
    let mut p = PREFETCHED.lock().unwrap_or_else(PoisonError::into_inner);
    // a scan that could not be read gives its bytes back at once (its permit is dropped)
    p.extend(decoded.into_iter().zip(permits).filter_map(|(d, permit)| d.ok().map(|(id, s)| (id, s, permit))));
}

/// Bytes a full-size decode and conversion of a `width`×`height` scan holds at its peak: 28 per
/// pixel (NC48, measured: about 0.66 GiB more per worker on 24 MP camera raws); an unknown size
/// counts as 24 MP.
pub fn peak_bytes(width: u32, height: u32) -> usize {
    let px = (width as usize).saturating_mul(height as usize);
    let px = if px == 0 { 24_000_000 } else { px };
    px.saturating_mul(28)
}

/// The memory gate every batch decode and engine read reserves its [`peak_bytes`] in: its
/// limit is set when a batch starts ([`begin_batch`]).
pub fn batch_gate() -> &'static crate::memory::WorkGate {
    static GATE: std::sync::OnceLock<crate::memory::WorkGate> = std::sync::OnceLock::new();
    GATE.get_or_init(|| crate::memory::WorkGate::new(batch_budget(crate::memory::total_ram(), crate::memory::available_ram())))
}

/// A batch's memory: what is available now, at most half the machine's (4 GiB when the platform
/// says neither).
pub fn batch_budget(total: Option<usize>, avail: Option<usize>) -> usize {
    match (total, avail) {
        (Some(t), Some(a)) => a.min(t / 2),
        (Some(t), None) => t / 4,
        (None, Some(a)) => a,
        (None, None) => 4 << 30,
    }
    .max(1 << 30)
}

/// Set the batch gate's limit from the memory available now (a batch starting).
pub fn begin_batch() {
    batch_gate().set_limit(batch_budget(crate::memory::total_ram(), crate::memory::available_ram()));
}

/// `f` with `bytes` held in `gate` for its whole run: waits until they fit,
/// refused before `f` runs when they never could.
pub fn gated<R>(gate: &crate::memory::WorkGate, bytes: usize, what: &str, f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    let _permit = reserve(gate, bytes, what)?;
    f()
}

/// Whether one frame's `bytes` could ever fit in `gate`: refused before anything is decoded when
/// not.
pub fn fits(gate: &crate::memory::WorkGate, bytes: usize, what: &str) -> Result<(), String> {
    let limit = gate.usage().1;
    if bytes > limit {
        let gib = |b: usize| b as f64 / (1u64 << 30) as f64;
        return Err(format!("{what}: too large for the memory available now ({:.1} GiB needed, {:.1} GiB available)", gib(bytes), gib(limit)));
    }
    Ok(())
}

/// Hold `bytes` in `gate` for one frame's work, waiting until they fit; refused ([`fits`]) when
/// they never could.
pub fn reserve<'a>(gate: &'a crate::memory::WorkGate, bytes: usize, what: &str) -> Result<crate::memory::Permit<'a>, String> {
    fits(gate, bytes, what)?;
    Ok(gate.acquire(bytes))
}

/// Forget the scans [`prefetch`] kept.
pub fn clear_prefetched() {
    PREFETCHED.lock().unwrap_or_else(PoisonError::into_inner).clear();
    crate::memory::release();
}

/// The file at `path` loaded as the engine's own `negative::convert` loads it (its `source::load`),
/// with the orientation the fork's [`Scan`] gives it: one decode, for a worker thread (NC48). A
/// camera raw is decoded once here (the engine's loader probes it first, then decodes it); anything
/// else goes through the engine's loader.
pub fn engine_loaded(path: &str, o: &ConvertOptions) -> Result<(negative::source::Loaded, Orientation), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if matches!(o.source, SourceSetting::Auto | SourceSetting::Camera)
        && let Ok(neg) = Negative::from_bytes(&bytes)
    {
        let image = neg.linear_full().map_err(|e| e.to_string())?;
        let m = &neg.raw.metadata;
        // as the engine's loader names the camera (`source::join_make_model`)
        let camera = match (m.make.clone(), m.model.clone()) {
            (Some(a), Some(b)) if b.to_lowercase().starts_with(&a.split_whitespace().next().unwrap_or("").to_lowercase()) => Some(b),
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (Some(a), None) | (None, Some(a)) => Some(a),
            _ => None,
        };
        let taken = m
            .capture_time
            .as_ref()
            .map(|t| negative::source::seconds(t.year.into(), t.month.into(), t.day.into(), t.hour.into(), t.minute.into(), t.second.into()));
        let capture = Capture { exposure_time: m.exposure_time, f_number: m.f_number, iso: m.iso, taken };
        let orientation = neg.raw.orientation;
        let loaded = negative::source::Loaded {
            kind: SourceKind::CameraRaw,
            image,
            bits: neg.raw.bits as u8,
            camera,
            software: None,
            negative: Some(neg),
            linearised_by: "camera raw".into(),
            capture,
            to_srgb: None,
        };
        return Ok((loaded, orientation));
    }
    let loaded = negative::source::load_bytes(&bytes, o.source, o.input_gamma).map_err(|e| format!("{path}: {e}"))?;
    // as [`Scan::from_bytes`]: a scanner DNG's orientation tag is applied like a camera raw's
    let orientation = match loaded.kind {
        SourceKind::ScannerDng => lightcraft_raw::probe_info(&bytes).map(|i| i.orientation).unwrap_or_default(),
        _ => Orientation::Normal,
    };
    Ok((loaded, orientation))
}

/// Per-frame statistics: [`negative::analyze`] on the frame of the half-size image (the engine
/// leaves out `o.border_buffer` % on each side: the analysed region).
pub fn stats(scan: &Scan, a: &NegAnalysis, o: &ConvertOptions) -> Result<InvertInfo, String> {
    let region = a.read_area();
    let key = fnv(format!("{:?}|{region:?}|{:?}|{:?}|{o:?}", scan.read, a.film_base, a.base_source).as_bytes());
    if let Some((_, i)) = scan.stats.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|e| e.0 == key) {
        return Ok(i.clone());
    }
    let (x, y, w, h) = scan.half_rect(region)?;
    let mut crop = scan.half.crop(x, y, w, h);
    scan.prepared(&mut crop, o);
    // sprocket light (the engine's D55): a negative's density on the film base measured between
    // the holes, unless the user sampled a base; without usable holes the engine's fallback
    let sprocket = (o.wb == negative::color::WbMode::Sprocket && o.film_type != FilmType::EditOnly).then(|| scan.sprocket(o.film_type));
    let detected = matches!(a.base_source.as_str(), "rebate" | "frame");
    let sprocket_base = sprocket.filter(|sp| o.film_type == FilmType::Negative && detected && sp.usable().is_some()).and_then(|sp| sp.rebate_rgb);
    let mut info = negative::analyze(&crop, sprocket_base.or(a.film_base), o);
    if sprocket_base.is_some() {
        info.base_source = "sprocket".into();
    }
    if let Some(sp) = sprocket {
        info.backlight_rgb = sp.backlight_rgb;
        info.backlight_confidence = sp.confidence;
        let has_base = o.film_type == FilmType::Negative && (a.film_base.is_some() || sp.rebate_rgb.is_some());
        info.wb_fallback = sp.usable().is_none().then_some(if has_base { negative::color::WbMode::Base } else { negative::color::WbMode::Neutral });
    }
    let mut st = scan.stats.lock().unwrap_or_else(PoisonError::into_inner);
    st.retain(|e| e.0 != key);
    st.push((key, info.clone()));
    if st.len() > 8 {
        st.remove(0);
    }
    Ok(info)
}

/// Linear RGB of the scan for a source of at most `max_edge` pixels (stored orientation): the
/// half-size image (fitted) up to its own size, the full image beyond (camera raws: the AHD demosaic).
fn level_image(scan: &Scan, max_edge: usize) -> Result<Rgb32f, String> {
    let half_long = scan.half.width.max(scan.half.height);
    if max_edge <= half_long {
        return Ok(fit(&scan.half, max_edge, max_edge, Filter::Box));
    }
    let full = match (&scan.neg, &scan.full) {
        (Some(neg), _) => neg.linear_full().map_err(|e| e.to_string())?,
        (None, Some(f)) if f.width.max(f.height) > max_edge => return Ok(fit(f, max_edge, max_edge, Filter::Box)),
        (None, Some(f)) => f.clone(),
        (None, None) => return Err(format!("{}: the scan has no pixels", scan.name)),
    };
    Ok(if full.width.max(full.height) > max_edge { fit(&full, max_edge, max_edge, Filter::Box) } else { full })
}

/// Display-encoded positive (sRGB transfer, camera primaries taken as sRGB) → linear Rec.2020.
fn display_to_working(img: Rgb32f) -> Rgb32f {
    let m = SRGB.to_space(&REC2020).to_f32();
    let mut img = img;
    img.map_in_place(|p| {
        let l = p.map(srgb_to_linear);
        [0, 1, 2].map(|r| (m[r][0] * l[0] + m[r][1] * l[1] + m[r][2] * l[2]).max(0.0))
    });
    img
}

/// The analysis to convert with: the stored one, else (synced / pasted settings) the scan's own.
pub fn effective_analysis(scan: &Scan, n: &NegativeSettings) -> NegAnalysis {
    match &n.analysis {
        Some(a) => a.clone(),
        None => scan.auto_analysis(n.kind == lightcraft_develop::NegType::Positive),
    }
}

/// The frame's own statistics under `n` (its analysis, border buffer and clip settings).
pub fn own_info(scan: &Scan, n: &NegativeSettings, o: &ConvertOptions) -> Result<InvertInfo, String> {
    stats(scan, &effective_analysis(scan, n), o)
}

/// The analysis `n` renders with: the frame's own statistics, or what [`NegativeSettings::shared`]
/// fixes ([`apply_shared`]).
pub fn render_info(scan: &Scan, n: &NegativeSettings, o: &ConvertOptions) -> Result<InvertInfo, String> {
    // a shared analysis was taken as colour or as B&W film. When the photo's settings now say the
    // other (Film: B&W, or the B&W colour model, on a frame matched as colour), it does not apply:
    // the frame renders with its own analysis, as the settings ask
    let fits = |i: &InvertInfo| o.forces_bw().is_none_or(|bw| bw == i.is_bw);
    // a matched frame doesn't need its own statistics
    if let Some(sh) = n.shared.as_ref().filter(|sh| sh.kind == "match")
        && let Ok(info) = serde_json::from_value::<InvertInfo>(sh.data.clone())
        && fits(&info)
    {
        return Ok(info);
    }
    let own = own_info(scan, n, o)?;
    if n.shared.is_none() {
        return Ok(own);
    }
    let shared = apply_shared(n, own.clone());
    Ok(if fits(&shared) { shared } else { own })
}

/// Match: the master's analysis as it is. A roll: the roll applied to the frame's `own` statistics
/// in its mode. Stored data this build can't read (a damaged sidecar, a newer schema) falls back to
/// the frame's own analysis: the photo still renders.
pub fn apply_shared(n: &NegativeSettings, own: InvertInfo) -> InvertInfo {
    let Some(sh) = &n.shared else { return own };
    match sh.kind.as_str() {
        "match" => serde_json::from_value::<InvertInfo>(sh.data.clone()).unwrap_or(own),
        "roll" => match serde_json::from_value::<negative::roll::RollAnalysis>(sh.data.clone()) {
            Ok(r) => r.apply(&own, negative::roll::RollMode::parse(&sh.mode).unwrap_or_default()),
            Err(_) => own,
        },
        _ => own,
    }
}

/// `v` without null object members (absent and null read the same): what is stored with a photo, so
/// the settings in the catalog equal the settings read back from its sidecar.
pub fn compact(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(m) => Value::Object(m.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, compact(v))).collect()),
        Value::Array(a) => Value::Array(a.into_iter().map(compact).collect()),
        v => v,
    }
}

/// Which analysis `n` renders with, in words: "this image only", "roll: <name> (<mode>)" or
/// "match: <file>" (the panel's status line, the film metadata).
pub fn analysis_label(n: &NegativeSettings) -> String {
    match &n.shared {
        Some(sh) if sh.kind == "match" => format!("match: {}", sh.name),
        Some(sh) if sh.kind == "roll" => format!("roll: {} ({})", sh.name, if sh.mode.is_empty() { "pro" } else { &sh.mode }),
        _ => "this image only".into(),
    }
}

/// Neutral picker: the film Temp / Tint that make the area around normalized source point `p`
/// neutral under `n` (the engine's `neutral_in`, on the half-size scan). A B&W conversion has no
/// balance to pick.
pub fn neutral(scan: &Scan, p: Point, n: &NegativeSettings) -> Result<(f64, f64), String> {
    let o = convert_options(n)?;
    let info = render_info(scan, n, &o)?;
    if info.is_bw {
        return Err("a B&W conversion has no white balance to pick".into());
    }
    let (sx, sy) = scan.orientation.inverse().map(p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0), 1.0, 1.0);
    // the pixels as the render reads them (`Scan::prepared`): a positive's render space and, under
    // sprocket WB, the scan over the bare backlight (F63)
    let prepared;
    let img = if o.film_type == FilmType::Positive && (scan.to_srgb.is_some() || o.wb == negative::color::WbMode::Sprocket) {
        let mut c = scan.half.clone();
        scan.prepared(&mut c, &o);
        prepared = c;
        &prepared
    } else {
        &scan.half
    };
    negative::convert::neutral_in(img, &info, &o, [sx.clamp(0.0, 1.0), sy.clamp(0.0, 1.0)]).map_err(|e| e.to_string())
}

/// Decode `scan` per `n` into a source of at most `max_edge` pixels (upright).
pub fn develop(scan: &Scan, max_edge: usize, n: &NegativeSettings) -> Result<(Rgb32f, SourceInfo), String> {
    let o = convert_options(n)?;
    develop_with(scan, max_edge, n, &o)
}

fn develop_with(scan: &Scan, max_edge: usize, n: &NegativeSettings, o: &ConvertOptions) -> Result<(Rgb32f, SourceInfo), String> {
    let t0 = web_time::Instant::now();
    let mut img = level_image(scan, max_edge)?;
    scan.prepared(&mut img, o);
    let info = render_info(scan, n, o)?;
    remember_bw(&scan.name, n, info.is_bw);
    let img = display_to_working(negative::Renderer::new(&info, o).render(&img));
    let img = img.into_oriented(scan.orientation);
    if lightcraft_pipeline::profiling() {
        eprintln!("[profile] negative source {}×{} (max {max_edge}): {:.1} ms", img.width, img.height, t0.elapsed().as_secs_f64() * 1e3);
    }
    Ok((img, source_info(n)))
}

/// The negative-mode loader: decode the file at `path` per `n`.
pub fn load(path: &str, max_edge: usize, n: &NegativeSettings) -> Result<(Rgb32f, SourceInfo), String> {
    let o = convert_options(n)?;
    let s = scan(path, ReadAs::for_settings(&o, n))?;
    develop_with(&s, max_edge, n, &o)
}

/// The analysed region of `n` as a quad in normalized coordinates of the frame after the user's
/// orientation `o` (for the loupe overlay).
pub fn analysed_quad(n: &NegativeSettings, o: Orientation) -> Option<[Point; 4]> {
    n.analysis.as_ref()?;
    let [l, t, r, b] = n.analysed_region();
    Some([(l, t), (r, t), (r, b), (l, b)].map(|(x, y)| {
        let (u, v) = o.map(x, y, 1.0, 1.0);
        Point::new(u, v)
    }))
}

// ------------------------------------------------------------------------------------ XMP

/// Schema version written as `neg:version`.
pub const XMP_VERSION: u32 = 1;

/// `n` as simple `neg:` properties: one per leaf field, nested objects joined with `.`
/// (`neg:tone.tone_contrast`), arrays as JSON (`neg:analysis.film_base` = `[0.51,0.32,0.18]`), strings
/// as-is unless they would read back as JSON. Driven by the serde schema: a new field is persisted
/// without code here.
pub fn xmp_props(n: &NegativeSettings) -> Vec<(String, String)> {
    fn walk(prefix: &str, v: &serde_json::Value, out: &mut Vec<(String, String)>) {
        use serde_json::Value;
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                    walk(&key, v, out);
                }
            }
            Value::Null => {}
            Value::String(s) if serde_json::from_str::<Value>(s).is_err() => out.push((prefix.to_string(), s.clone())),
            v => out.push((prefix.to_string(), v.to_string())),
        }
    }
    let mut out = vec![("version".to_string(), XMP_VERSION.to_string())];
    let mut v = serde_json::to_value(n).unwrap_or_default();
    // the preset base is one JSON value: its nulls are values ("no aspect"),
    // which a leaf per field would drop; older leaf-walked bases still read back
    let base = v.as_object_mut().and_then(|m| m.remove("preset_base")).filter(|b| !b.is_null());
    walk("", &v, &mut out);
    if let Some(b) = base {
        out.push(("preset_base".to_string(), b.to_string()));
    }
    out
}

/// Read [`xmp_props`] back from a parsed packet's properties (`neg:*`). `None`: no conversion stored.
pub fn from_xmp_props(props: &std::collections::BTreeMap<String, Vec<String>>) -> Option<NegativeSettings> {
    use serde_json::{Map, Value};
    let mut root = Map::new();
    let mut any = false;
    for (k, vals) in props.range("neg:".to_string()..).take_while(|(k, _)| k.starts_with("neg:")) {
        // `neg:film.*` is the photo's film metadata ([`crate::film`]), not part of the conversion
        let Some(path) = k.strip_prefix("neg:").filter(|p| *p != "version" && !p.starts_with("film.")) else { continue };
        let Some(text) = vals.first() else { continue };
        let text = text.trim();
        let value = serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.to_string()));
        let parts: Vec<&str> = path.split('.').collect();
        if parts.iter().all(|p| parts_ok(p)) && insert_path(&mut root, &parts, value) {
            any = true;
        }
    }
    if !any {
        return None;
    }
    serde_json::from_value(Value::Object(root)).ok()
}

/// Insert `value` at `path` (creating objects on the way); false when a scalar is in the way.
fn insert_path(node: &mut serde_json::Map<String, serde_json::Value>, path: &[&str], value: serde_json::Value) -> bool {
    match path {
        [] => false,
        [last] => {
            node.insert((*last).to_string(), value);
            true
        }
        [first, rest @ ..] => match node.entry((*first).to_string()).or_insert_with(|| serde_json::Value::Object(Default::default())) {
            serde_json::Value::Object(m) => insert_path(m, rest, value),
            _ => false,
        },
    }
}

fn parts_ok(k: &str) -> bool {
    !k.is_empty() && k.len() <= 64
}

/// Why the sprocket light is not usable, for a [`negative::sprocket::SprocketLight`] status, in the
/// engine's words (its CLI gives the same reasons).
fn sprocket_reason(status: &str) -> &'static str {
    match status {
        "clipped" => "the sprocket holes are clipped: lower the scan exposure so the sprocket holes aren't blown out",
        "low-confidence" => "the sprocket holes could not be found reliably",
        "covered" => "sprocket holes found, but the film is brighter than them: they are covered (a holder or mask), so no bare light shows",
        _ => "no sprocket holes found",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn covered_holes_say_they_are_covered() {
        assert!(super::sprocket_reason("covered").contains("covered (a holder or mask)"));
        assert_eq!(super::sprocket_reason("none"), "no sprocket holes found");
        assert!(super::sprocket_reason("clipped").contains("lower the scan exposure"));
    }
    use super::*;
    use lightcraft_develop::NegType;

    /// A synthetic negative: an orange base with a gradient of exposures, plus colour patches.
    fn synthetic(w: usize, h: usize) -> Rgb32f {
        Rgb32f::from_fn(w, h, |x, y| {
            let base = [0.80f32, 0.45, 0.25];
            let e = 1.0 - 0.9 * (x as f32 / w as f32);
            let tint = [1.0, 0.8 + 0.2 * (y as f32 / h as f32), 1.0 - 0.3 * (y as f32 / h as f32)];
            [0, 1, 2].map(|c| base[c] * e * tint[c])
        })
    }

    /// The fork analyses the frame and renders the whole image (rebate included, any resolution):
    /// that is only the engine's conversion if its renderer is per-pixel. Checked against
    /// `invert_frame` on the frame itself.
    #[test]
    fn whole_image_render_equals_invert_frame_on_the_frame() {
        let img = synthetic(97, 61);
        let frame = img.crop(10, 8, 70, 45);
        for o in [
            ConvertOptions::default(),
            ConvertOptions { saturation: 1.3, contrast: 1.4, s_curve: 0.4, ..Default::default() },
            ConvertOptions { auto_gamma: true, pivot: 0.5, toe_shoulder_k: 14.0, ..Default::default() },
            ConvertOptions { mode: negative::Mode::Bw, ..Default::default() },
            ConvertOptions { wb: negative::WbMode::Base, clip_lo: 1.0, clip_hi: 2.0, border_buffer: 0.0, ..Default::default() },
            ConvertOptions { film_type: negative::FilmType::Positive, ..Default::default() },
        ] {
            for base in [None, Some([0.8, 0.45, 0.25])] {
                let (pos, _) = negative::invert_frame(&frame, base, &o);
                let info = negative::analyze(&frame, base, &o);
                let whole = negative::Renderer::new(&info, &o).render(&img);
                assert_eq!(whole.crop(10, 8, 70, 45).data, pos.data, "{o:?} {base:?}");
            }
        }
    }

    #[test]
    fn tone_maps_onto_convert_options_by_name() {
        // every slider field is an engine option; everything else rides in `extra`
        let theirs = serde_json::to_value(ConvertOptions::default()).unwrap();
        let theirs = theirs.as_object().unwrap();
        let mut typed = serde_json::to_value(lightcraft_develop::NegTone::default()).unwrap();
        let typed = typed.as_object_mut().unwrap();
        for k in typed.keys() {
            assert!(theirs.contains_key(k), "NegTone field `{k}` is not an engine option (renamed in the engine?)");
        }
        // a fresh conversion carries every engine option except the fork-owned ones, at the
        // engine's current defaults, and maps back onto exactly those defaults
        let fresh = fresh_settings();
        let stored = serde_json::to_value(&fresh.tone).unwrap();
        for k in theirs.keys().filter(|k| !FORK_OWNED.contains(&k.as_str())) {
            assert!(stored.get(k).is_some(), "engine option `{k}` is not stored with the photo");
        }
        let o = convert_options(&fresh).unwrap();
        assert_eq!(o, ConvertOptions { rotate: 0, ..ConvertOptions::default() });
        // the static (develop-crate) defaults are informational: report drift, don't fail on it
        for (k, v) in typed.iter() {
            if theirs.get(k) != Some(v) {
                eprintln!("note: NegTone::default().{k} = {v}, engine default = {:?} (conversions use the engine's)", theirs.get(k));
            }
        }
    }

    #[test]
    fn options_follow_the_settings_and_are_validated() {
        let mut n = fresh_settings();
        n.tone.tone_contrast = 15.0;
        n.tone.mode = lightcraft_develop::NegMode::Bw;
        n.tone.wb = "kodak".into();
        n.tone.extra.insert("tone_profile".into(), serde_json::json!("lab-soft"));
        n.kind = NegType::Positive;
        n.border_buffer = 12.0;
        let o = convert_options(&n).unwrap();
        assert_eq!((o.tone_contrast, o.mode, o.wb), (15.0, negative::Mode::Bw, negative::WbMode::Kodak));
        assert_eq!(o.tone_profile, negative::tone::ToneProfile::LabSoft);
        assert_eq!((o.film_type, o.border_buffer), (negative::FilmType::Positive, 12.0));
        n.tone.extra.insert("border_buffer".into(), serde_json::json!(40.0));
        assert_eq!(convert_options(&n).unwrap().border_buffer, 12.0, "fork-owned options can't be overridden through extra");
        n.tone.wb = "sepia".into();
        assert!(convert_options(&n).is_err(), "unknown names are refused");
        n.tone.wb = "neutral".into();
        n.tone.extra.insert("gamma".into(), serde_json::json!(-1.0));
        assert!(convert_options(&n).is_err(), "invalid values are refused, not clamped");
        assert!(choices()["wb"].as_array().is_some_and(|a| a.len() >= 2));
        // every listed option name is one the engine accepts
        let ch = choices();
        for key in OPTION_CHOICES.iter().chain(&["tone_profile", "color_model", "wb", "mode"]) {
            let names = ch[*key].as_array().unwrap_or_else(|| panic!("no choices for {key}"));
            assert!(names.len() >= 2, "{key}");
            for name in names {
                let mut n = fresh_settings();
                match *key {
                    "wb" => n.tone.wb = name.as_str().unwrap().into(),
                    "mode" => n.tone.mode = serde_json::from_value(name.clone()).unwrap(),
                    k => {
                        n.tone.extra.insert(k.into(), name.clone());
                    }
                }
                convert_options(&n).unwrap_or_else(|e| panic!("{key} = {name}: {e}"));
            }
        }
        for name in ch["roll_mode"].as_array().unwrap() {
            assert!(negative::roll::RollMode::parse(name.as_str().unwrap()).is_some(), "{name}");
        }
    }

    #[test]
    fn source_key_tracks_negative_settings() {
        let mut d = DevelopSettings::default();
        assert_eq!(source_key(&d), 0);
        d.negative = Some(NegativeSettings::default());
        let k = source_key(&d);
        assert_ne!(k, 0);
        d.negative.as_mut().unwrap().tone.tone_contrast = 13.0;
        assert_ne!(source_key(&d), k, "a slider change re-renders the source");
        d.negative.as_mut().unwrap().kind = NegType::EditOnly;
        assert_eq!(source_key(&d), 0, "edit-only keeps the ordinary source");
    }

    #[test]
    fn analysed_quad_follows_border_buffer_and_orientation() {
        let n = NegativeSettings {
            border_buffer: 10.0,
            analysis: Some(NegAnalysis { bounds: [0.1, 0.2, 0.9, 0.8], ..Default::default() }),
            ..Default::default()
        };
        let q = analysed_quad(&n, Orientation::Normal).unwrap();
        assert!((q[0].x - 0.18).abs() < 1e-9 && (q[0].y - 0.26).abs() < 1e-9, "{q:?}");
        assert!((q[2].x - 0.82).abs() < 1e-9 && (q[2].y - 0.74).abs() < 1e-9, "{q:?}");
        let r = analysed_quad(&n, Orientation::Rotate90).unwrap();
        let xs: Vec<f64> = r.iter().map(|p| p.x).collect();
        assert!(xs.iter().all(|x| (0.0..=1.0).contains(x)));
        assert!(analysed_quad(&NegativeSettings::default(), Orientation::Normal).is_none(), "nothing to show before analysis");
    }

    fn converted() -> NegativeSettings {
        NegativeSettings {
            kind: NegType::Negative,
            border_buffer: 7.0,
            tone: lightcraft_develop::NegTone {
                tone_contrast: 13.0,
                mode: lightcraft_develop::NegMode::Bw,
                extra: [("tone_profile".to_string(), serde_json::json!("lab-soft")), ("curve_points".to_string(), serde_json::json!(12))]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            analysis: Some(NegAnalysis {
                bounds: [0.05, 0.1, 0.95, 0.9],
                film_base: Some([0.51, 0.32, 0.18]),
                base_source: "rebate".into(),
                confidence: 0.8,
                full_bleed: true,
                detector: "holder".into(),
                level_deg: 0.0,
                analysed: Some([0.04, 0.08, 0.96, 0.92]),
            }),
            roll: Some(lightcraft_develop::NegRoll { name: "123".into(), frames: 36, film_base: [0.5, 0.3, 0.2] }),
            shared: Some(lightcraft_develop::NegShared {
                kind: "match".into(),
                name: "DSC_0001.NEF".into(),
                mode: String::new(),
                data: compact(
                    serde_json::to_value(InvertInfo {
                        base_source: "rebate".into(),
                        film_base_rgb: [0.8, 0.4, 0.2],
                        density_lo: [0.31, 0.42, 0.53],
                        density_hi: [1.3, 1.4, 1.5],
                        channel_points: Some(negative::invert::PointSet {
                            lo: [0.3; 3],
                            hi: [1.3; 3],
                            gray_world: [0.01, 0.0, -0.01],
                            median_t: 0.4,
                        }),
                        ..Default::default()
                    })
                    .unwrap(),
                ),
            }),
            auto_crop: true,
            ..Default::default()
        }
    }

    #[test]
    fn xmp_props_round_trip() {
        let n = converted();
        let props = xmp_props(&n);
        assert!(props.iter().any(|(k, v)| k == "tone.tone_contrast" && v == "13.0"), "{props:?}");
        assert!(props.iter().any(|(k, v)| k == "type" && v == "negative"));
        assert!(props.iter().any(|(k, v)| k == "roll.name" && v == "\"123\""), "a numeric-looking string stays a string");
        let map: std::collections::BTreeMap<String, Vec<String>> = props.into_iter().map(|(k, v)| (format!("neg:{k}"), vec![v])).collect();
        let back = from_xmp_props(&map);
        assert_eq!(back, Some(n.clone()));
        // the stored match analysis reads back as the engine's type, and is what the frame renders with
        let info = apply_shared(&n, InvertInfo::default());
        assert_eq!((info.density_lo, info.channel_points.map(|p| p.median_t)), ([0.31, 0.42, 0.53], Some(0.4)));
        let mut broken = n.clone();
        broken.shared.as_mut().unwrap().data = serde_json::json!({"density_lo": "wide"});
        assert_eq!(
            apply_shared(&broken, InvertInfo::default()),
            InvertInfo::default(),
            "unreadable shared data falls back to the frame's own analysis"
        );
        assert_eq!(from_xmp_props(&Default::default()), None);
        // film metadata alone does not make a photo a converted one
        let only_film: std::collections::BTreeMap<String, Vec<String>> =
            [("neg:film.film_stock".to_string(), vec!["Portra".to_string()])].into_iter().collect();
        assert_eq!(from_xmp_props(&only_film), None);
        // a partial / foreign packet: missing fields take defaults, junk is ignored
        let mut m = std::collections::BTreeMap::new();
        m.insert("neg:tone.tone_contrast".to_string(), vec!["15".to_string()]);
        m.insert("neg:tone.tone_contrast.deeper".to_string(), vec!["x".to_string()]);
        m.insert("lc:settings".to_string(), vec!["{}".to_string()]);
        let r = from_xmp_props(&m).unwrap();
        assert_eq!(r.tone.tone_contrast, 15.0);
        assert_eq!(r.kind, NegType::Negative);
    }

    #[test]
    fn display_positive_round_trips_through_working_space() {
        let img = Rgb32f::from_fn(4, 1, |x, _| [0.2 * x as f32, 0.5, 0.9]);
        let w = display_to_working(img.clone());
        let back = SRGB.to_space(&REC2020).inverse().unwrap().to_f32();
        for (a, b) in img.data.iter().zip(&w.data) {
            let l = [0, 1, 2].map(|r| back[r][0] * b[0] + back[r][1] * b[1] + back[r][2] * b[2]);
            for c in 0..3 {
                assert!((lightcraft_color::transfer::linear_to_srgb(l[c]) - a[c]).abs() < 1e-4, "{a:?} {l:?}");
            }
        }
    }
}
