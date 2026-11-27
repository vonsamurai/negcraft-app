//! NegCraft fork: `film.*`, film metadata ([`crate::film`]): edit the fields, build a caption and
//! keywords from them; and `develop.negative.positiveCopy`, a rendered copy of a converted negative
//! that ordinary tools (and other programs) see as a positive.

use std::path::Path;

use lightcraft_catalog::{Op, PhotoId, Source};
use negative::metadata::CaptionOptions;
use serde_json::{Value, json};

use super::{CommandSpec, bad, bool_or, cmd, has_active, has_selection, str_param};
use crate::Session;
use crate::film::{self, FIELDS, Kind};

/// A parameter as text: strings as they are, numbers written out (`filmIso: 400`).
fn text_param(v: &Value) -> Option<String> {
    match v {
        Value::String(t) => Some(t.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Null => Some(String::new()),
        _ => None,
    }
}

impl Session {
    /// `app.export` with `positiveCopy` (the "Negative: Positive Copy (TIFF)" export preset, or the
    /// Export dialog's "Positive copy" box): the photos `ids` go through
    /// `develop.negative.positiveCopy` with the export's options (F50: format, depth, compression,
    /// quality, colour space, size, sharpening, watermark, metadata; what a copy can't have is
    /// refused, never changed) and subfolder, so the copies land next to their originals and in the
    /// library, as NLP's export preset does. Photos that are not converted negatives are reported,
    /// not exported. → `{files: [path], copies, errors}`; an error when no copy was made.
    pub fn export_positive_copies(&mut self, ids: &[PhotoId], o: &crate::export::ExportOptions, p: &Value) -> std::result::Result<Value, String> {
        use crate::export::Conflict;
        positive_copy_options(o)?;
        let mut q = json!({
            "ids": ids.iter().map(|i| i.0).collect::<Vec<_>>(),
            "export": o.to_json(),
            "overwrite": p.get("overwrite").and_then(Value::as_bool).unwrap_or(o.conflict == Conflict::Overwrite),
            "collections": p.get("collections").and_then(Value::as_bool).unwrap_or(false),
        });
        if !o.subfolder.trim().is_empty() {
            q["placement"] = json!("subfolder");
            q["subfolder"] = json!(o.subfolder.trim());
        }
        let r = self.execute("develop.negative.positiveCopy", &q).map_err(|e| e.to_string())?;
        let files: Vec<Value> = r["copies"].as_array().into_iter().flatten().map(|c| c["path"].clone()).collect();
        if files.is_empty() {
            let why = r["errors"][0]["error"].as_str().unwrap_or("nothing to copy");
            return Err(format!("no positive copy made: {why}"));
        }
        Ok(json!({"files": files, "copies": r["copies"], "errors": r["errors"]}))
    }
}

/// Export options a positive copy can be made with (F50), with the copy's file extension: a TIFF
/// (8 or 16 bits) or a JPEG, in sRGB, Adobe RGB or ProPhoto RGB. Anything else is an error, not a
/// silent change (a 32-bit float TIFF used to become a 16-bit one).
fn positive_copy_options(o: &crate::export::ExportOptions) -> std::result::Result<&'static str, String> {
    use crate::export::ExportFormat;
    let ext = match o.format {
        ExportFormat::Tiff => ".tif",
        ExportFormat::Jpeg => ".jpg",
        _ => return Err("a positive copy is a TIFF or a JPEG".into()),
    };
    if o.format == ExportFormat::Tiff
        && let Some(b) = o.bit_depth.filter(|b| ![8, 16].contains(b))
    {
        return Err(format!("a positive copy is an 8- or 16-bit TIFF: {b}-bit is not supported (choose 16-bit)"));
    }
    match o.color_space {
        lightcraft_pipeline::OutputSpace::Srgb | lightcraft_pipeline::OutputSpace::AdobeRgb | lightcraft_pipeline::OutputSpace::ProPhoto => Ok(ext),
        _ => Err("a positive copy is in sRGB, Adobe RGB or ProPhoto RGB".into()),
    }
}

/// The film metadata of a positive copy of `orig`: the original's, marked as a positive copy and
/// with its owner (F47).
fn copy_film(orig: &lightcraft_catalog::Photo) -> std::collections::BTreeMap<String, String> {
    let mut f = orig.meta.film.clone();
    f.insert(film::STATUS_KEY.into(), film::POSITIVE_COPY.into());
    f.insert(film::ORIGIN_KEY.into(), orig.id.0.to_string());
    f
}

/// Overwrite: the positive copy of photo `id` that a new render may replace (F47). A library
/// photo (not a virtual copy) marked as a positive copy whose stored owner is `id`, with a file in
/// `folder` ending in `ext`: the one at `target` (`<name>-positive`) when that is this photo's,
/// else its newest. A copy made before owners were stored has none, so it is never replaced.
fn own_copy(s: &Session, id: PhotoId, folder: &Path, ext: &str, target: &str) -> Option<(PhotoId, String)> {
    let owner = id.0.to_string();
    let mut mine: Vec<(PhotoId, String)> = s
        .catalog
        .photos()
        .filter(|q| q.copy_of.is_none())
        .filter(|q| q.meta.film.get(film::STATUS_KEY).map(String::as_str) == Some(film::POSITIVE_COPY))
        .filter(|q| q.meta.film.get(film::ORIGIN_KEY) == Some(&owner))
        .filter_map(|q| match &q.source {
            Source::File { path } if Path::new(path).parent() == Some(folder) && path.to_lowercase().ends_with(ext) => Some((q.id, path.clone())),
            _ => None,
        })
        .collect();
    mine.sort_by_key(|(q, path)| (path == target, q.0));
    mine.pop()
}

/// Overwrite: positive copy `copy`'s file at `path` now holds a new render of `orig`. Its
/// content facts (size, dimensions, hash) follow the file outside the undo history (F48), so no
/// undo makes the library describe bytes that are not on disk; its film metadata is the
/// original's again (F49) and its develop settings are plain (edits made on the old render would
/// apply twice on the new one), as one undo step.
fn refresh_copy(s: &mut Session, copy: PhotoId, orig: &lightcraft_catalog::Photo, path: &str) -> std::result::Result<(), String> {
    let info = crate::import::probe_paths(s, &[path.to_string()]).into_iter().next().ok_or("the file could not be read")??;
    let mut ids = vec![copy];
    ids.extend(s.catalog.photos().filter(|q| q.copy_of == Some(copy)).map(|q| q.id));
    for pid in &ids {
        let op = s.catalog.photo(*pid).and_then(|q| crate::cmd::convert::content_op(*pid, q, info.clone()));
        if let Some(op) = op {
            s.apply_file_content(*pid, op).map_err(|e| e.to_string())?;
        }
        s.media.forget(*pid);
    }
    let Some(cp) = s.catalog.photo(copy) else { return Err("the copy is no longer in the library".into()) };
    let mut ops = Vec::new();
    let plain = cp.camera_defaults();
    if *cp.develop != plain {
        ops.extend(s.develop_op(copy, plain, "Positive Copy"));
    }
    let mut m = cp.meta.clone();
    m.film = copy_film(orig);
    if m != cp.meta {
        ops.push(Op::SetMeta { id: copy, meta: Box::new(m) });
    }
    if !ops.is_empty() {
        s.commit("Positive Copy", Op::Batch { ops }).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `develop.negative.positiveCopy`'s own format parameters as export options.
fn copy_params(p: &Value) -> std::result::Result<crate::export::ExportOptions, String> {
    let format = match str_param(p, "format").unwrap_or("tiff") {
        "tiff" | "tif" => crate::export::ExportFormat::Tiff,
        "jpeg" | "jpg" => crate::export::ExportFormat::Jpeg,
        other => return Err(format!("format `{other}`: tiff or jpeg")),
    };
    let bit_depth = match (format, p.get("bitDepth").filter(|v| !v.is_null())) {
        (crate::export::ExportFormat::Tiff, None) => Some(16),
        (crate::export::ExportFormat::Tiff, Some(v)) => match v.as_u64() {
            Some(8) => Some(8),
            Some(16) => Some(16),
            _ => return Err("bitDepth: 8 or 16".into()),
        },
        _ => None,
    };
    let tiff_compression = match str_param(p, "compression").unwrap_or("zip") {
        "zip" | "deflate" => crate::export::TiffCompression::Deflate,
        "none" => crate::export::TiffCompression::None,
        other => return Err(format!("compression `{other}`: zip or none")),
    };
    let quality = match p.get("quality").filter(|v| !v.is_null()) {
        None => 92,
        Some(v) => v.as_u64().filter(|q| *q <= 100).ok_or("quality: 0..100")? as u8,
    };
    let color_space = match str_param(p, "colorSpace").unwrap_or("srgb") {
        "srgb" => lightcraft_pipeline::OutputSpace::Srgb,
        "adobeRgb" | "adobergb" => lightcraft_pipeline::OutputSpace::AdobeRgb,
        "proPhoto" | "prophoto" => lightcraft_pipeline::OutputSpace::ProPhoto,
        other => return Err(format!("colorSpace `{other}`: srgb, adobeRgb or proPhoto")),
    };
    Ok(crate::export::ExportOptions { format, bit_depth, tiff_compression, quality, color_space, ..Default::default() })
}

/// The engine's view of photo `id`'s film metadata.
fn engine_meta(s: &Session, id: PhotoId) -> Option<negative::metadata::FilmMetadata> {
    let p = s.catalog.photo(id)?;
    Some(film::to_engine(&p.meta, p.develop.negative.as_ref()))
}

fn caption_options(p: &Value) -> CaptionOptions {
    let d = CaptionOptions::default();
    CaptionOptions {
        equipment: bool_or(p, "equipment", d.equipment),
        shooting: bool_or(p, "shooting", d.shooting),
        digitization: bool_or(p, "digitization", d.digitization),
        development: bool_or(p, "development", d.development),
        settings: bool_or(p, "settings", d.settings),
        // a separator is short text; anything else keeps the default
        separator: str_param(p, "separator").filter(|t| !t.is_empty() && t.len() <= 16).map(str::to_string).unwrap_or(d.separator),
        append_to: None,
    }
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "film.set",
            "Edit Film Info",
            [],
            None,
            "{ids?, filmStock?, filmIso?, filmFormat?, cameraMake?, cameraModel?, lensMake?, lensModel?, gearNotes?, shotIso?, aperture?, shutterSpeed?, focalLength?, date?, shootingNotes?, scanMethod?, scanEquipment?, lightSource?, filmHolder?, digitizationNotes?, pushPull?: stops (+1 = pushed one stop), developedAt?, developer?, dilution?, devTimeTemp?, devMethod?, devNotes?} — film metadata of the targets: the film-side facts of a scan, kept apart from the scanning camera's EXIF. An empty value (or null) clears a field; numbers are checked (film.info lists the fields) → {changed}",
            has_selection,
            |s, p| {
                let c = "film.set";
                let mut edits: Vec<(&'static str, Option<String>)> = Vec::new();
                if let Some(o) = p.as_object() {
                    for (k, v) in o {
                        if k == "ids" || k == "id" {
                            continue;
                        }
                        let fd = film::field(k).ok_or_else(|| bad(c, format!("`{k}` is not a film field (film.info lists them)")))?;
                        let text = text_param(v).ok_or_else(|| bad(c, format!("`{k}` must be text or a number")))?;
                        edits.push((fd.key, film::clean(fd, &text).map_err(|e| bad(c, e))?));
                    }
                }
                if edits.is_empty() {
                    return Err(bad(c, "no film field given"));
                }
                let mut ops = Vec::new();
                for id in s.targets(p) {
                    let Some(ph) = s.catalog.photo(id) else { continue };
                    let mut m = ph.meta.clone();
                    for (key, val) in &edits {
                        match val {
                            Some(v) => m.film.insert((*key).to_string(), v.clone()),
                            None => m.film.remove(*key),
                        };
                    }
                    if m != ph.meta {
                        ops.push(Op::SetMeta { id, meta: Box::new(m) });
                    }
                }
                let n = ops.len();
                if n > 0 {
                    s.commit("Edit Film Info", Op::Batch { ops })?;
                }
                Ok(json!({"changed": n}))
            }
        ),
        cmd!(
            query "film.info",
            "Film Info",
            [],
            None,
            "{id?} — the active (or given) photo's film metadata → {film: {field: value}, conversion: {imageStatus, engineVersion, source, colorModel, preSaturation, toneProfile, whiteBalance, look, analysis} (a converted photo or a positive copy), caption (the default auto-caption), keywords, focalLength35mm, fields: [{key, param, section, label, kind: text|int|stops|number, suggestions}]}",
            has_active,
            |s, p| {
                let c = "film.info";
                let id = match p.get("id").and_then(Value::as_u64) {
                    Some(i) => PhotoId(i),
                    None => s.active().ok_or_else(|| bad(c, "no active photo"))?,
                };
                let ph = s.catalog.photo(id).ok_or_else(|| bad(c, "no such photo"))?;
                let e = film::to_engine(&ph.meta, ph.develop.negative.as_ref());
                let fields: Vec<Value> = FIELDS
                    .iter()
                    .map(|f| {
                        let kind = match f.kind {
                            Kind::Text => "text",
                            Kind::Int => "int",
                            Kind::Stops => "stops",
                            Kind::Number => "number",
                        };
                        json!({"key": f.key, "param": film::camel(f.key), "section": f.section, "label": f.label, "kind": kind, "suggestions": f.suggestions})
                    })
                    .collect();
                Ok(json!({
                    "film": ph.meta.film.iter().filter(|(k, _)| !film::is_marker(k)).collect::<std::collections::BTreeMap<_, _>>(),
                    "conversion": {
                        "imageStatus": e.image_status,
                        "engineVersion": e.engine_version,
                        "source": e.source,
                        "colorModel": e.color_model,
                        "preSaturation": e.pre_saturation,
                        "toneProfile": e.tone_profile,
                        "whiteBalance": e.white_balance,
                        "look": e.look,
                        "analysis": e.analysis,
                    },
                    "caption": e.caption(&CaptionOptions::default()),
                    "keywords": e.keywords(),
                    "focalLength35mm": e.focal_35mm(),
                    "fields": fields,
                }))
            }
        ),
        cmd!(
            "film.caption",
            "Caption from Film Info",
            ["Photo", "Negative"],
            None,
            "{ids?, equipment?: bool (default true: film stock with \"@ ISO\" when shot off box speed and \", +N dev\" when pushed or pulled, camera, lens, format), shooting?: bool (focal length, aperture, shutter), digitization?: bool, development?: bool (default true), settings?: bool (the conversion's colour model and tone profile), separator?: text (default \" | \"), append?: bool (default false: replace the caption), apply?: bool (default true; false only returns the captions)} — writes each target's caption from its film metadata; a photo without any is left alone → {captions: [{id, caption}], changed}",
            has_selection,
            |s, p| {
                let apply = bool_or(p, "apply", true);
                let append = bool_or(p, "append", false);
                let mut ops = Vec::new();
                let mut out = Vec::new();
                for id in s.targets(p) {
                    let (Some(ph), Some(e)) = (s.catalog.photo(id), engine_meta(s, id)) else { continue };
                    let mut o = caption_options(p);
                    let fresh = e.caption(&o);
                    if fresh.is_empty() {
                        continue;
                    }
                    // appending the same text twice would repeat it
                    let caption = if append && !ph.meta.caption.contains(&fresh) {
                        o.append_to = Some(ph.meta.caption.clone());
                        e.caption(&o)
                    } else if append {
                        ph.meta.caption.clone()
                    } else {
                        fresh
                    };
                    out.push(json!({"id": id.0, "caption": caption}));
                    if apply && caption != ph.meta.caption {
                        let mut m = ph.meta.clone();
                        m.caption = caption;
                        ops.push(Op::SetMeta { id, meta: Box::new(m) });
                    }
                }
                let n = ops.len();
                if n > 0 {
                    s.commit("Caption from Film Info", Op::Batch { ops })?;
                }
                Ok(json!({"captions": out, "changed": n}))
            }
        ),
        cmd!(
            "film.keywords",
            "Keywords from Film Info",
            ["Photo", "Negative"],
            None,
            "{ids?} — adds keywords from each target's film metadata (film stock, format, camera, lens, developer, and \"film\"); photos without film metadata are left alone → {changed}",
            has_selection,
            |s, p| {
                let mut ops = Vec::new();
                let mut added: Vec<String> = Vec::new();
                for id in s.targets(p) {
                    let (Some(ph), Some(e)) = (s.catalog.photo(id), engine_meta(s, id)) else { continue };
                    if ph.meta.film.keys().all(|k| film::is_marker(k)) {
                        continue;
                    }
                    let mut m = ph.meta.clone();
                    for k in e.keywords() {
                        if !m.keywords.iter().any(|x| x.eq_ignore_ascii_case(&k)) {
                            m.keywords.push(k.clone());
                            added.push(k);
                        }
                    }
                    if m != ph.meta {
                        ops.push(Op::SetMeta { id, meta: Box::new(m) });
                    }
                }
                let n = ops.len();
                if n > 0 {
                    s.commit("Keywords from Film Info", Op::Batch { ops })?;
                    crate::cmd::keywords::note_recent(s, &added);
                }
                Ok(json!({"changed": n}))
            }
        ),
        cmd!(
            "develop.negative.positiveCopy",
            "Make Positive Copy",
            ["Photo", "Negative"],
            None,
            "{format?: tiff (default) | jpeg, bitDepth?: 16 (default) | 8 (TIFF), compression?: zip (default) | none (TIFF), quality?: 0..100 (JPEG, default 92), colorSpace?: srgb (default) | adobeRgb | proPhoto, placement?: stack (default: next to the original, stacked on top of it) | subfolder, subfolder?: folder name (default positives), collections?: bool (default false: also add the copy to the albums the original is in), overwrite?: bool (default false: a taken name gets -2, -3; true: NLP's overwrite-old-copies, the photo's earlier positive copy `<name>-positive` is replaced in place and its library photo reloaded with plain settings; a file there that is not a positive copy in the library is never overwritten), export?: {app.export options} (used instead of format… colorSpace: size, sharpening, watermark and metadata too; a 32-bit TIFF or another format is refused), ids?} — renders each converted target with all its edits to a file `<name>-positive`, adds it to the library with the original's film metadata, marked Positive Copy → {copies: [{id, original, path}], errors: [{id, error}]}",
            has_selection,
            |s, p| {
                let c = "develop.negative.positiveCopy";
                let subfolder = match str_param(p, "placement").unwrap_or("stack") {
                    "stack" => String::new(),
                    "subfolder" => {
                        let name = str_param(p, "subfolder").unwrap_or("positives").trim();
                        // one folder name, not a path out of the original's folder
                        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
                            return Err(bad(c, "subfolder: one folder name"));
                        }
                        name.to_string()
                    }
                    other => return Err(bad(c, format!("placement `{other}`: stack or subfolder"))),
                };
                // the export's own options (app.export with the positive copy preset: size,
                // sharpening, watermark, metadata… F50), else this command's parameters
                let mut opts = match p.get("export").filter(|v| v.is_object()) {
                    Some(e) => crate::export::ExportOptions::from_json(e),
                    None => copy_params(p).map_err(|e| bad(c, e))?,
                };
                let ext = positive_copy_options(&opts).map_err(|e| bad(c, e))?;
                // where and under which name: always `<name>-positive` next to the original
                opts.naming = "{name}-positive".into();
                opts.start_number = 1;
                opts.subfolder = subfolder.clone();
                opts.conflict = crate::export::Conflict::Unique;
                opts.positive_copy = false;
                let overwrite = bool_or(p, "overwrite", false);
                // a name the library already has a photo for is taken even when its file is gone:
                // a new copy is always a new file and a new photo, never an old record adopted for
                // new bytes (stale hash, previews and edits)
                let known: std::collections::HashSet<String> = s
                    .catalog
                    .photos()
                    .filter_map(|q| match &q.source {
                        Source::File { path } => Some(path.clone()),
                        _ => None,
                    })
                    .collect();
                let mut copies = Vec::new();
                let mut errors = Vec::new();
                for id in s.targets(p) {
                    let Some(ph) = s.catalog.photo(id).cloned() else { continue };
                    if !ph.develop.negative.as_ref().is_some_and(|n| n.changes_source()) {
                        errors.push(json!({"id": id.0, "error": "not a converted negative"}));
                        continue;
                    }
                    let Source::File { path } = &ph.source else {
                        errors.push(json!({"id": id.0, "error": "a demo photo has no folder"}));
                        continue;
                    };
                    let dir = Path::new(path).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
                    let mut written = Vec::new();
                    let mut write = |path: &str, bytes: &[u8]| -> std::result::Result<(), String> {
                        // durable: the copy becomes a library photo
                        crate::export::write_file_durable(path, bytes)?;
                        written.push(path.to_string());
                        Ok(())
                    };
                    // overwrite: only a positive copy this photo made (F47: its owner is stored
                    // with it). scan.nef and scan.tif in one folder, or a photo and its virtual
                    // copies, share the name `scan-positive`: another photo's copy is never
                    // replaced, its conversion gets a new copy of its own under a free name
                    let replaced: Option<(PhotoId, String)> = if overwrite {
                        let folder = if subfolder.is_empty() { Path::new(&dir).to_path_buf() } else { Path::new(&dir).join(&subfolder) };
                        let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        let target = folder.join(format!("{stem}-positive{ext}")).to_string_lossy().to_string();
                        own_copy(s, id, &folder, ext, &target)
                    } else {
                        None
                    };
                    let to = crate::export::Destination { dir, exact: None };
                    if let Err(e) =
                        crate::export::export_batch(s, &[id], &opts, &to, &mut write, &|path| Path::new(path).exists() || known.contains(path))
                    {
                        errors.push(json!({"id": id.0, "error": e}));
                        continue;
                    }
                    let Some(mut out) = written.into_iter().find(|w| w.to_lowercase().ends_with(ext)) else {
                        errors.push(json!({"id": id.0, "error": "nothing was written"}));
                        continue;
                    };
                    // overwrite: the new render (written under a fresh name: the exporter never writes
                    // over a library original) takes the old copy's place in one rename
                    if let Some((old, target)) = &replaced {
                        if let Err(e) = std::fs::rename(&out, target) {
                            let _ = std::fs::remove_file(&out);
                            errors.push(json!({"id": id.0, "error": format!("{target} could not be replaced: {e}")}));
                            continue;
                        }
                        if let Err(e) = refresh_copy(s, *old, &ph, target) {
                            errors.push(
                                json!({"id": id.0, "error": format!("{target} was replaced, but its library photo could not be updated: {e}")}),
                            );
                            continue;
                        }
                        copies.push(json!({"id": old.0, "original": id.0, "path": target, "replaced": true}));
                        continue;
                    }
                    // a rendered copy starts unedited: the user's import preset for non-raw files is
                    // not applied to it (nor remembered as its import look, which Reset would bring back)
                    let preset = s.import_defaults.other_preset.take();
                    let report = s.execute("library.import", &json!({"paths": [out]}));
                    s.import_defaults.other_preset = preset;
                    let report = match report {
                        Ok(r) => r,
                        Err(e) => {
                            errors.push(json!({"id": id.0, "error": format!("{out} was written but could not be added to the library: {e}")}));
                            continue;
                        }
                    };
                    let new = match report["imported"].get(0).and_then(Value::as_u64) {
                        Some(n) => PhotoId(n),
                        None => {
                            let dup = report["duplicates"].get(0);
                            let existing = dup.and_then(|d| d["existing"].as_u64());
                            match (dup.and_then(|d| d["reason"].as_str()), existing) {
                                // the library has these exact bytes in a photo whose file is gone: the
                                // same copy made again. Identical bytes, so its record (hash, previews,
                                // edits) still describes them: the file goes back to that photo's path
                                (Some("content"), Some(e))
                                    if s.catalog
                                        .photo(PhotoId(e))
                                        .is_some_and(|q| matches!(&q.source, Source::File { path } if !Path::new(path).exists())) =>
                                {
                                    let back = match s.catalog.photo(PhotoId(e)).map(|q| &q.source) {
                                        Some(Source::File { path }) => path.clone(),
                                        _ => continue,
                                    };
                                    if let Err(err) = std::fs::rename(&out, &back) {
                                        let _ = std::fs::remove_file(&out);
                                        errors.push(json!({"id": id.0, "error": format!("{back} could not be restored: {err}")}));
                                        continue;
                                    }
                                    out = back;
                                    PhotoId(e)
                                }
                                // the library has these exact bytes: an unchanged photo copied twice.
                                // The file just written is that same copy again, so it is taken away
                                (Some("content"), Some(e)) => {
                                    let _ = std::fs::remove_file(&out);
                                    errors.push(json!({"id": id.0, "existing": e, "error": "an identical positive copy is already in the library: no new copy was made"}));
                                    continue;
                                }
                                _ => {
                                    errors.push(json!({"id": id.0, "error": format!("{out} was written but could not be added to the library")}));
                                    continue;
                                }
                            }
                        }
                    };
                    // the copy carries the original's film metadata, marked as a positive copy of it
                    if let Some(cp) = s.catalog.photo(new) {
                        let mut m = cp.meta.clone();
                        m.film = copy_film(&ph);
                        let _ = s.commit("Positive Copy", Op::SetMeta { id: new, meta: Box::new(m) });
                    }
                    if subfolder.is_empty() {
                        // stacked on top of the original, expanded so both show
                        let _ = s.execute("stack.group", &json!({"ids": [new.0, id.0], "top": new.0, "collapsed": false}));
                    }
                    if bool_or(p, "collections", false) {
                        for album in s.catalog.albums_of(id) {
                            // a smart album decides its own contents: adding is refused there
                            let _ = s.execute("album.addPhotos", &json!({"id": album.0, "ids": [new.0]}));
                        }
                    }
                    copies.push(json!({"id": new.0, "original": id.0, "path": out}));
                }
                if copies.is_empty() {
                    let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("no converted negative among the targets").to_string();
                    return Err(bad(c, why));
                }
                if let Some(last) = copies.last().and_then(|v| v["id"].as_u64()) {
                    s.selection = crate::Selection::single(PhotoId(last));
                }
                Ok(json!({"copies": copies, "errors": errors}))
            }
        ),
    ]
}
