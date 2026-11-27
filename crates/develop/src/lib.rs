//! The non-destructive edit model of LightCraft.
//!
//! [`DevelopSettings`] is the complete description of a photo's look: pure, serializable data.
//! The pipeline evaluates it; the catalog stores it; presets, copy/paste, sync, versions and history
//! are operations on it. Numeric sliders are addressed by id through [`controls`].
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod controls;
pub mod presets;
pub mod segmask;
pub mod settings;

pub use controls::{CONTROLS, ControlSpec, Section, Track};
pub use presets::{Preset, SettingsGroup, apply_partial, extract_groups};
pub use segmask::SegMask;
pub use settings::*;

use serde_json::Value;

impl DevelopSettings {
    /// Settings for a freshly imported raw file (Lightroom applies capture sharpening and colour
    /// noise reduction by default to raw files).
    pub fn for_raw(as_shot_temp: f64, as_shot_tint: f64) -> DevelopSettings {
        let mut s = DevelopSettings::default();
        s.wb.temp = as_shot_temp;
        s.wb.tint = as_shot_tint;
        s.detail.sharpen_amount = 40.0;
        s.detail.nr_color = 25.0;
        s
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn from_json(v: &Value) -> Result<DevelopSettings, serde_json::Error> {
        serde_json::from_value(v.clone())
    }

    /// Merge a partial JSON object into these settings (fields not mentioned are kept).
    pub fn merged(&self, partial: &Value) -> Result<DevelopSettings, serde_json::Error> {
        let mut v = self.to_json();
        presets::deep_merge(&mut v, partial);
        DevelopSettings::from_json(&v)
    }

    /// Stable 64-bit hash of the settings (FNV-1a over canonical JSON), for preview cache keys.
    pub fn hash64(&self) -> u64 {
        let s = serde_json::to_string(self).unwrap_or_default();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    /// True if nothing differs from a fresh default (ignoring white balance "as shot" values).
    pub fn is_unedited(&self) -> bool {
        let mut a = self.clone();
        let d = DevelopSettings::default();
        a.wb = d.wb;
        a == d
    }

    pub fn section_enabled(&self, section: &str) -> bool {
        !self.disabled_sections.iter().any(|s| s == section)
    }

    pub fn set_section_enabled(&mut self, section: &str, on: bool) {
        self.disabled_sections.retain(|s| s != section);
        if !on {
            self.disabled_sections.push(section.to_string());
        }
    }

    /// Reset every control in `section` to its default.
    pub fn reset_section(&mut self, section: Section) {
        for c in controls::in_section(section) {
            controls::set(self, c.id, c.default);
        }
        match section {
            Section::Curve => {
                let d = ToneCurve::default();
                self.curve = d;
            }
            Section::Color => self.wb.mode = WbMode::AsShot,
            _ => {}
        }
    }

    /// Next free mask id.
    pub fn next_mask_id(&self) -> u32 {
        self.masks.iter().map(|m| m.id).max().map_or(1, |m| m + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// NegCraft fork: the conversion round-trips through JSON; an unconverted photo's JSON is
    /// exactly upstream's (no `negative` key), and upstream JSON loads as unconverted.
    #[test]
    fn negative_settings_round_trip() {
        let plain = DevelopSettings::default();
        assert!(plain.to_json().get("negative").is_none(), "None is not serialized");
        assert!(plain.is_unedited());
        let s = DevelopSettings {
            negative: Some(NegativeSettings {
                kind: NegType::Positive,
                source: NegSource::Camera,
                border_buffer: 8.0,
                tone: NegTone {
                    tone_contrast: 14.0,
                    mode: NegMode::Bw,
                    wb: "kodak".into(),
                    pre_saturation: 2.0,
                    extra: [("tone_profile".to_string(), json!("lab-soft"))].into_iter().collect(),
                    ..Default::default()
                },
                analysis: Some(NegAnalysis {
                    bounds: [0.1, 0.1, 0.9, 0.9],
                    film_base: Some([0.6, 0.4, 0.2]),
                    base_source: "sampled".into(),
                    confidence: 0.7,
                    full_bleed: false,
                    ..Default::default()
                }),
                roll: Some(NegRoll { name: "Roll 1 (36 frames)".into(), frames: 36, film_base: [0.6, 0.4, 0.2] }),
                shared: Some(NegShared { kind: "roll".into(), name: "user/Roll 1".into(), mode: "pro".into(), data: json!({"luma_lo": 0.4}) }),
                auto_crop: true,
                preset: Some("user/Mine".into()),
                source_gain: Some([2.0, 1.0, 1.5]),
                crop_to: "sprockets".into(),
                preset_base: Some(json!({"engine": {"mode": "auto"}, "host": {"grain": {"amount": 0.0}}})),
            }),
            ..Default::default()
        };
        let j = s.to_json();
        assert_eq!(j["negative"]["type"], "positive");
        assert_eq!(j["negative"]["tone"]["mode"], "bw");
        assert_eq!(j["negative"]["tone"]["tone_profile"], "lab-soft", "engine options without a slider are flattened in");
        assert_eq!(DevelopSettings::from_json(&j).unwrap(), s);
        assert!(!s.is_unedited());
        assert_ne!(s.hash64(), plain.hash64());
        // partial merge (develop.merge / presets): only what is named changes
        let m = s.merged(&json!({"negative": {"tone": {"tone_contrast": 11.0}}})).unwrap();
        assert_eq!(m.negative.as_ref().unwrap().tone.tone_contrast, 11.0);
        assert_eq!(m.negative.as_ref().unwrap().tone.mode, NegMode::Bw);
        // missing fields take defaults; unknown ones are ignored
        let n: NegativeSettings = serde_json::from_value(json!({"type": "negative", "future_field": 1})).unwrap();
        assert_eq!(n, NegativeSettings::default());
        // sync / copy keeps each photo's own analysis
        let part = extract_groups(&s, &[SettingsGroup::Negative]);
        assert!(part["negative"].get("analysis").is_none() && part["negative"]["tone"]["tone_contrast"] == 14.0);
        assert!(part["negative"].get("roll").is_none() && part["negative"].get("shared").is_none(), "the roll / match choice is per photo too");
        // the preset name travels with the settings; settings without one clear the target's
        assert_eq!(part["negative"]["preset"], "user/Mine");
        let mut custom = s.clone();
        custom.negative.as_mut().unwrap().preset = None;
        let m = s.merged(&extract_groups(&custom, &[SettingsGroup::Negative])).unwrap();
        assert_eq!(m.negative.as_ref().unwrap().preset, None);
        assert!(m.negative.as_ref().unwrap().analysis.is_some());
        assert_eq!(inset_bounds([0.0, 0.0, 1.0, 1.0], 5.0), [0.05, 0.05, 0.95, 0.95]);
        assert_eq!(inset_bounds([f64::NAN, 0.0, 1.0, 1.0], 500.0), [0.45, 0.45, 0.55, 0.55]);
    }

    #[test]
    fn serde_roundtrip_default_and_edited() {
        let mut s = DevelopSettings::default();
        controls::set(&mut s, "light.exposure", 1.25);
        s.masks.push(Mask {
            id: 1,
            components: vec![MaskComponent {
                name: None,
                op: MaskOp::Add,
                invert: false,
                shape: MaskShape::Radial {
                    center: lightcraft_geom::Point::new(0.5, 0.5),
                    rx: 0.2,
                    ry: 0.1,
                    angle: 10.0,
                    feather: 50.0,
                    invert: false,
                },
            }],
            ..Default::default()
        });
        let v = s.to_json();
        let back = DevelopSettings::from_json(&v).unwrap();
        assert_eq!(back, s);
        assert_ne!(back.hash64(), DevelopSettings::default().hash64());
    }

    #[test]
    fn missing_fields_take_defaults_and_unknown_ignored() {
        let s = DevelopSettings::from_json(&json!({"light": {"exposure": 0.5}, "futureThing": 3})).unwrap();
        assert_eq!(s.light.exposure, 0.5);
        assert_eq!(s.grading.blending, 50.0);
    }

    #[test]
    fn merge_partial() {
        let s = DevelopSettings::default();
        let m = s.merged(&json!({"light": {"contrast": 20}, "effects": {"clarity": 10}})).unwrap();
        assert_eq!(m.light.contrast, 20.0);
        assert_eq!(m.effects.clarity, 10.0);
        assert_eq!(m.light.exposure, 0.0);
    }

    #[test]
    fn unedited_and_reset() {
        let mut s = DevelopSettings::default();
        s.wb.temp = 5000.0;
        assert!(s.is_unedited());
        s.light.exposure = 1.0;
        s.light.shadows = 30.0;
        assert!(!s.is_unedited());
        s.reset_section(Section::Light);
        assert!(s.is_unedited());
    }

    #[test]
    fn section_toggles() {
        let mut s = DevelopSettings::default();
        assert!(s.section_enabled("effects"));
        s.set_section_enabled("effects", false);
        s.set_section_enabled("effects", false);
        assert!(!s.section_enabled("effects"));
        assert_eq!(s.disabled_sections.len(), 1);
        s.set_section_enabled("effects", true);
        assert!(s.section_enabled("effects"));
    }
}
