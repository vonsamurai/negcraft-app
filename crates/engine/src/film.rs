//! NegCraft fork: film metadata, the film-side facts of a scan (film stock, the film camera and
//! lens, how it was shot, digitized and developed), kept apart from the scanning camera's EXIF.
//!
//! The catalog stores them as text by field name ([`lightcraft_catalog::Meta::film`]); the field set,
//! the auto-caption, the keywords and the 35 mm-equivalent focal length are the engine's
//! (`negative::metadata::FilmMetadata`). In a sidecar they are `neg:film.<field>` properties.

use std::collections::BTreeMap;

use lightcraft_catalog::Meta;
use lightcraft_develop::NegativeSettings;
use negative::metadata::FilmMetadata;
use serde_json::{Map, Value, json};

/// What a field holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// A whole number (ISO).
    Int,
    /// Whole stops, signed (push / pull).
    Stops,
    /// A decimal number (aperture, focal length).
    Number,
}

/// One user-editable field: the engine's field name, its section, a label, its kind and suggested
/// values (free text is always accepted).
pub struct Field {
    pub key: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub suggestions: &'static [&'static str],
}

const fn f(key: &'static str, section: &'static str, label: &'static str, kind: Kind, suggestions: &'static [&'static str]) -> Field {
    Field { key, section, label, kind, suggestions }
}

/// The editable fields, in panel order. The conversion fields of `FilmMetadata` (status, colour
/// model, …) are filled from the photo's conversion, not edited.
pub const FIELDS: &[Field] = &[
    f("film_stock", "Equipment", "Film Stock", Kind::Text, &[]),
    f("film_iso", "Equipment", "Film ISO", Kind::Int, &[]),
    f("film_format", "Equipment", "Film Format", Kind::Text, &["35mm", "Half frame", "645", "6x6", "6x7", "6x9", "4x5", "8x10", "110"]),
    f("camera_make", "Equipment", "Camera Make", Kind::Text, &[]),
    f("camera_model", "Equipment", "Camera Model", Kind::Text, &[]),
    f("lens_make", "Equipment", "Lens Make", Kind::Text, &[]),
    f("lens_model", "Equipment", "Lens Model", Kind::Text, &[]),
    f("gear_notes", "Equipment", "Gear Notes", Kind::Text, &[]),
    f("shot_iso", "Shooting", "Shot at ISO", Kind::Int, &[]),
    f("aperture", "Shooting", "Aperture", Kind::Number, &[]),
    f("shutter_speed", "Shooting", "Shutter Speed", Kind::Text, &[]),
    f("focal_length", "Shooting", "Focal Length", Kind::Number, &[]),
    f("date", "Shooting", "Date", Kind::Text, &[]),
    f("shooting_notes", "Shooting", "Shooting Notes", Kind::Text, &[]),
    f("scan_method", "Digitization", "Scan Method", Kind::Text, &["Camera scan", "Flatbed scanner", "Film scanner", "Drum scanner", "Lab scan"]),
    f("scan_equipment", "Digitization", "Scan Equipment", Kind::Text, &[]),
    f("light_source", "Digitization", "Light Source", Kind::Text, &[]),
    f("film_holder", "Digitization", "Film Holder", Kind::Text, &[]),
    f("digitization_notes", "Digitization", "Digitization Notes", Kind::Text, &[]),
    f("push_pull", "Development", "Push / Pull", Kind::Stops, &["-2", "-1", "0", "+1", "+2", "+3"]),
    f("developed_at", "Development", "Developed At", Kind::Text, &["Home", "Lab"]),
    f("developer", "Development", "Developer", Kind::Text, &[]),
    f("dilution", "Development", "Dilution", Kind::Text, &[]),
    f("dev_time_temp", "Development", "Dev Time / Temp", Kind::Text, &[]),
    f("dev_method", "Development", "Dev Method", Kind::Text, &[]),
    f("dev_notes", "Development", "Dev Notes", Kind::Text, &[]),
];

/// The marker a positive copy carries (`FilmMetadata::image_status`).
pub const STATUS_KEY: &str = "image_status";
pub const POSITIVE_COPY: &str = "Positive Copy";
/// A positive copy's originating photo (its library id, F47): only that photo's conversions
/// may replace the copy's file ("overwrite old copies"). Kept in the catalog only, never written
/// to a sidecar: an id means nothing in another library.
pub const ORIGIN_KEY: &str = lightcraft_catalog::FILM_ORIGIN_KEY;

/// Whether `key` is one of the markers kept with the film fields ([`STATUS_KEY`], [`ORIGIN_KEY`])
/// rather than film metadata the user entered.
pub fn is_marker(key: &str) -> bool {
    key == STATUS_KEY || key == ORIGIN_KEY
}

/// Longest value kept (a note, not a document).
const MAX_LEN: usize = 2000;

/// `film_stock` ↔ `filmStock` (command parameters are camelCase like the rest of the registry).
pub fn camel(key: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for ch in key.chars() {
        match ch {
            '_' => up = true,
            c if up => {
                out.extend(c.to_uppercase());
                up = false;
            }
            c => out.push(c),
        }
    }
    out
}

/// The field named `name` (engine name or camelCase).
pub fn field(name: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|f| f.key == name || camel(f.key) == name)
}

/// Check and tidy a value for `field`: trimmed; numbers must read as numbers (`+1` for a push).
/// `Ok(None)`: empty, the field is cleared.
pub fn clean(field: &Field, value: &str) -> Result<Option<String>, String> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(None);
    }
    if v.len() > MAX_LEN {
        return Err(format!("{}: longer than {MAX_LEN} characters", field.label));
    }
    match field.kind {
        Kind::Text => Ok(Some(v.to_string())),
        Kind::Int => v.parse::<u32>().map(|n| Some(n.to_string())).map_err(|_| format!("{}: `{v}` is not a whole number", field.label)),
        Kind::Stops => v
            .trim_start_matches('+')
            .parse::<i32>()
            .ok()
            .filter(|n| (-6..=6).contains(n))
            .map(|n| Some(n.to_string()))
            .ok_or_else(|| format!("{}: `{v}` is not a number of stops (-6..6)", field.label)),
        Kind::Number => {
            // "f/8", "50mm" and "50 mm" read as 8 and 50
            let t = v.trim_start_matches("f/").trim_end_matches("mm").trim();
            t.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.0)
                .map(|n| Some(n.to_string()))
                .ok_or_else(|| format!("{}: `{v}` is not a number", field.label))
        }
    }
}

/// The catalog's film fields as the engine's type, with the conversion fields filled from `n` (a
/// converted photo) or from a positive copy's stored status.
pub fn to_engine(meta: &Meta, n: Option<&NegativeSettings>) -> FilmMetadata {
    let mut m = Map::new();
    for fd in FIELDS {
        let Some(v) = meta.film.get(fd.key) else { continue };
        let val = match fd.kind {
            Kind::Text => Some(Value::String(v.clone())),
            Kind::Int => v.parse::<u32>().ok().map(|n| json!(n)),
            Kind::Stops => v.parse::<i32>().ok().map(|n| json!(n)),
            Kind::Number => v.parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| json!(n)),
        };
        if let Some(val) = val {
            m.insert(fd.key.to_string(), val);
        }
    }
    let mut out: FilmMetadata = serde_json::from_value(Value::Object(m)).unwrap_or_default();
    match n.filter(|n| n.changes_source()) {
        Some(n) => {
            if let Ok(o) = crate::negmode::convert_options(n) {
                let source = serde_json::to_value(n.source).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                out = out.with_conversion(&o, &source);
            }
            out.analysis = Some(crate::negmode::analysis_label(n));
        }
        None => out.image_status = meta.film.get(STATUS_KEY).cloned(),
    }
    out
}

/// `neg:film.<field>` sidecar properties (name without the prefix, value).
pub fn xmp_props(meta: &Meta) -> Vec<(String, String)> {
    meta.film.iter().filter(|(k, v)| known(k) && !v.trim().is_empty()).map(|(k, v)| (format!("film.{k}"), v.clone())).collect()
}

fn known(key: &str) -> bool {
    key == STATUS_KEY || FIELDS.iter().any(|f| f.key == key)
}

/// Read [`xmp_props`] back from a parsed packet's properties. `None`: the packet has no film metadata.
pub fn from_xmp_props(props: &BTreeMap<String, Vec<String>>) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (k, vals) in props.range("neg:film.".to_string()..).take_while(|(k, _)| k.starts_with("neg:film.")) {
        let Some(key) = k.strip_prefix("neg:film.") else { continue };
        let Some(v) = vals.first().map(|v| v.trim()).filter(|v| !v.is_empty() && v.len() <= MAX_LEN) else { continue };
        // values are checked like typed ones; an unreadable number is dropped, not kept as text
        let v = match FIELDS.iter().find(|f| f.key == key) {
            Some(fd) => match clean(fd, v) {
                Ok(Some(v)) => v,
                _ => continue,
            },
            None if key == STATUS_KEY => v.to_string(),
            None => continue,
        };
        out.insert(key.to_string(), v);
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_the_engines() {
        // every editable field is a field of the engine's FilmMetadata, with a value of the right kind
        for fd in FIELDS {
            let sample = match fd.kind {
                Kind::Text => "x".to_string(),
                Kind::Int => "400".to_string(),
                Kind::Stops => "1".to_string(),
                Kind::Number => "2.8".to_string(),
            };
            let meta = Meta { film: [(fd.key.to_string(), sample)].into_iter().collect(), ..Default::default() };
            let e = serde_json::to_value(to_engine(&meta, None)).unwrap();
            assert!(!e[fd.key].is_null(), "{} is not an engine field (renamed in the engine?)", fd.key);
            assert_eq!(field(&camel(fd.key)).map(|f| f.key), Some(fd.key));
        }
        assert_eq!(camel("dev_time_temp"), "devTimeTemp");
    }

    #[test]
    fn values_are_checked() {
        let fd = |k| field(k).unwrap();
        assert_eq!(clean(fd("filmIso"), " 400 "), Ok(Some("400".into())));
        assert!(clean(fd("filmIso"), "fast").is_err());
        assert_eq!(clean(fd("push_pull"), "+1"), Ok(Some("1".into())));
        assert!(clean(fd("push_pull"), "9").is_err());
        assert_eq!(clean(fd("aperture"), "f/8"), Ok(Some("8".into())));
        assert_eq!(clean(fd("focal_length"), "50 mm"), Ok(Some("50".into())));
        assert!(clean(fd("aperture"), "-1").is_err() && clean(fd("aperture"), "NaN").is_err());
        assert_eq!(clean(fd("film_stock"), "   "), Ok(None));
        assert!(clean(fd("dev_notes"), &"x".repeat(MAX_LEN + 1)).is_err());
    }

    #[test]
    fn caption_keywords_and_sidecar_properties() {
        let film: BTreeMap<String, String> = [
            ("film_stock", "Kodak Portra 400"),
            ("film_iso", "400"),
            ("shot_iso", "800"),
            ("push_pull", "1"),
            ("camera_model", "Pentax 67"),
            ("film_format", "6x7"),
            ("focal_length", "105"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let meta = Meta { film, ..Default::default() };
        let e = to_engine(&meta, None);
        let c = e.caption(&negative::metadata::CaptionOptions::default());
        assert!(c.starts_with("Kodak Portra 400 @ 800, +1 dev"), "{c}");
        assert!(e.keywords().contains(&"Kodak Portra 400".to_string()) && e.keywords().contains(&"film".to_string()));
        assert!((e.focal_35mm().unwrap() - 105.0 * 43.27 / (70f64 * 70.0 + 56.0 * 56.0).sqrt()).abs() < 1e-6);
        // sidecar properties round trip; junk and unknown names are dropped
        let mut props: BTreeMap<String, Vec<String>> = xmp_props(&meta).into_iter().map(|(k, v)| (format!("neg:{k}"), vec![v])).collect();
        assert_eq!(from_xmp_props(&props), Some(meta.film.clone()));
        props.insert("neg:film.film_iso".into(), vec!["fast".into()]);
        props.insert("neg:film.made_up".into(), vec!["x".into()]);
        props.insert("neg:tone.temp".into(), vec!["3".into()]);
        let back = from_xmp_props(&props).unwrap();
        assert!(!back.contains_key("film_iso") && !back.contains_key("made_up") && back.len() == meta.film.len() - 1);
        assert_eq!(from_xmp_props(&BTreeMap::new()), None);
    }
}
