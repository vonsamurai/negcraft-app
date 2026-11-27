//! NegCraft: the scope strip above the Edit panel (waveform, RGB parade, vectorscope, tone zones;
//! the histogram view stays in `edit.rs`) and the colour sampler list under it.
//!
//! The scopes are computed from the loupe's own render (`Renderer::main_image`), so they show
//! exactly what is on screen, after the negative conversion and every edit; only while they are
//! shown (or asked for), and only for the photo the loupe shows.

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use lightcraft_raster::scopes::{VEC_SIZE, WAVE_COLS, WAVE_ROWS};
use serde_json::json;

use crate::LightcraftApp;
use crate::state::SCOPES;
use crate::theme::Tokens;
use crate::widgets::{hex, register, text_button};

const STRIP_H: f32 = 132.0;

/// The scope view in `app.ui.scope`, if it is a known one (unknown values show the histogram).
pub fn scope_kind(app: &LightcraftApp) -> &'static str {
    SCOPES.iter().map(|(k, _)| *k).find(|k| *k == app.ui.scope).unwrap_or("histogram")
}

/// The scopes of the loupe's current render of the active photo, computed once per render.
pub fn current_scopes(app: &mut LightcraftApp) -> Option<(u64, std::sync::Arc<lightcraft_raster::Scopes>)> {
    let (key, img) = app.renderer.main_image_of(app.session.selection.active)?;
    if let Some((k, s)) = &app.renderer.main_scopes
        && *k == key
    {
        return Some((key, s.clone()));
    }
    let s = std::sync::Arc::new(lightcraft_raster::Scopes::of_srgb8(&img));
    app.renderer.main_scopes = Some((key, s.clone()));
    Some((key, s))
}

/// The scope view picker (one small button per view).
pub fn selector(app: &mut LightcraftApp, ui: &mut egui::Ui) {
    egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 4 }).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for (id, label) in SCOPES {
                let short = match id {
                    "histogram" => "Hist",
                    "waveform" => "Wave",
                    "parade" => "Parade",
                    "vectorscope" => "Vector",
                    _ => "Zones",
                };
                if text_button(ui, &format!("scope-{id}"), short, app.ui.scope == id).on_hover_text(crate::i18n::tr(label)).clicked() {
                    let _ = app.run("view.scope", json!({"kind": id}));
                }
            }
        });
    });
}

/// The non-histogram scope views.
pub fn show(app: &mut LightcraftApp, ui: &mut egui::Ui) {
    let t = Tokens::get(ui.ctx());
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, STRIP_H), Sense::hover());
    register(ui.ctx(), "scope", r);
    let p = ui.painter_at(r);
    p.rect_filled(r, 0.0, Color32::from_gray(14));
    let Some((key, s)) = current_scopes(app) else {
        p.text(r.center(), Align2::CENTER_CENTER, crate::i18n::tr("Rendering…"), t.font(12.0), t.text_dim);
        return;
    };
    let kind = scope_kind(app);
    if matches!(kind, "waveform" | "parade" | "vectorscope") && texture(app, key, kind).is_none() {
        ui.ctx().request_repaint(); // `prepare` builds it before the next frame
    }
    let plot = r.shrink2(vec2(8.0, 6.0));
    match kind {
        "zones" => zones(&p, plot, &s, &t),
        "vectorscope" => {
            let side = plot.height().min(plot.width());
            let sq = Rect::from_center_size(plot.center(), vec2(side, side));
            let zoom = s.vector_zoom();
            if let Some(tex) = texture(app, key, kind) {
                // zoomed in: the middle 1/zoom of the Cb/Cr plane fills the square
                let h = 0.5 / zoom;
                p.image(tex.id(), sq, Rect::from_min_max(pos2(0.5 - h, 0.5 - h), pos2(0.5 + h, 0.5 + h)), Color32::WHITE);
            }
            vector_graticule(&ui.painter_at(sq), sq, zoom);
            if zoom > 1.0 {
                p.text(sq.right_top() + vec2(6.0, 0.0), Align2::LEFT_TOP, format!("×{zoom:.0}"), t.font(11.0), t.text_dim);
            }
        }
        _ => {
            if let Some(tex) = texture(app, key, kind) {
                p.image(tex.id(), plot, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            // 0 / 25 / 50 / 75 / 100 % lines
            for i in 0..=4 {
                let y = plot.bottom() - plot.height() * i as f32 / 4.0;
                p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(28)));
            }
            if kind == "parade" {
                for i in 1..3 {
                    let x = plot.left() + plot.width() * i as f32 / 3.0;
                    p.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0, Color32::from_white_alpha(40)));
                }
            }
        }
    }
}

/// The scope texture for `kind` of render `key`, if [`prepare`] has built it.
fn texture(app: &LightcraftApp, key: u64, kind: &'static str) -> Option<egui::TextureHandle> {
    match &app.renderer.scope_tex {
        Some((k, v, tex, _)) if *k == key && *v == kind => Some(tex.clone()),
        _ => None,
    }
}

/// Build, once per render, the textures the scope strip and the clipping overlay draw. Runs on
/// the window's context before the UI pass: textures made while the UI runs could belong to the
/// headless screenshot context, whose ids mean other images in the window.
pub fn prepare(app: &mut LightcraftApp, ctx: &egui::Context) {
    let kind = scope_kind(app);
    if app.ui.histogram
        && matches!(kind, "waveform" | "parade" | "vectorscope")
        && let Some((key, s)) = current_scopes(app)
        && !matches!(&app.renderer.scope_tex, Some((k, v, ..)) if *k == key && *v == kind)
        && let Some(img) = scope_image(kind, &s)
    {
        let img = std::sync::Arc::new(img);
        let tex = ctx.load_texture(format!("scope-{kind}"), img.clone(), egui::TextureOptions::LINEAR);
        app.renderer.scope_tex = Some((key, kind, tex, img));
    }
    if app.ui.show_clipping
        && let Some((key, pix)) = app.renderer.main_image_of(app.session.selection.active)
        && !app.renderer.clip_overlay.as_ref().is_some_and(|(k, ..)| *k == key)
        && let Some(mask) = lightcraft_raster::scopes::clipping_mask(&pix, 1, 254)
    {
        let px: Vec<Color32> = mask
            .data
            .iter()
            .map(|m| match m {
                2 => Color32::from_rgba_unmultiplied(255, 40, 40, 220),
                1 => Color32::from_rgba_unmultiplied(40, 110, 255, 220),
                _ => Color32::TRANSPARENT,
            })
            .collect();
        let img = std::sync::Arc::new(egui::ColorImage::new([mask.width, mask.height], px));
        let tex = ctx.load_texture("clipping", img.clone(), egui::TextureOptions::NEAREST);
        app.renderer.clip_overlay = Some((key, tex, img));
    }
}

fn scope_image(kind: &str, s: &lightcraft_raster::Scopes) -> Option<egui::ColorImage> {
    let img = match kind {
        "waveform" => {
            let peak = lightcraft_raster::Scopes::peak(&s.wave_luma) as f32;
            let mut px = Vec::with_capacity(WAVE_COLS * WAVE_ROWS);
            for c in &s.wave_luma {
                let v = level(*c, peak);
                px.push(Color32::from_rgba_unmultiplied((v * 0.85 * 255.0) as u8, (v * 255.0) as u8, (v * 0.85 * 255.0) as u8, (v * 255.0) as u8));
            }
            egui::ColorImage::new([WAVE_COLS, WAVE_ROWS], px)
        }
        "parade" => {
            let mut px = vec![Color32::TRANSPARENT; WAVE_COLS * 3 * WAVE_ROWS];
            for (ch, grid) in s.wave_rgb.iter().enumerate() {
                let peak = lightcraft_raster::Scopes::peak(grid) as f32;
                for row in 0..WAVE_ROWS {
                    for col in 0..WAVE_COLS {
                        let v = level(grid.get(row * WAVE_COLS + col).copied().unwrap_or(0), peak);
                        let a = (v * 255.0) as u8;
                        let c = match ch {
                            0 => Color32::from_rgba_unmultiplied(255, 70, 70, a),
                            1 => Color32::from_rgba_unmultiplied(80, 230, 110, a),
                            _ => Color32::from_rgba_unmultiplied(90, 140, 255, a),
                        };
                        if let Some(slot) = px.get_mut(row * WAVE_COLS * 3 + ch * WAVE_COLS + col) {
                            *slot = c;
                        }
                    }
                }
            }
            egui::ColorImage::new([WAVE_COLS * 3, WAVE_ROWS], px)
        }
        "vectorscope" => {
            let peak = lightcraft_raster::Scopes::peak(&s.vector) as f32;
            let mut px = Vec::with_capacity(VEC_SIZE * VEC_SIZE);
            for row in 0..VEC_SIZE {
                for col in 0..VEC_SIZE {
                    let v = level(s.vector.get(row * VEC_SIZE + col).copied().unwrap_or(0), peak);
                    // the hue this Cb/Cr position stands for, at mid luma
                    let cb = (col as f32 + 0.5) / VEC_SIZE as f32 - 0.5;
                    let cr = 0.5 - (row as f32 + 0.5) / VEC_SIZE as f32;
                    let (y, rr, bb) = (0.6, 0.6 + 1.5748 * cr, 0.6 + 1.8556 * cb);
                    let gg = (y - 0.2126 * rr - 0.0722 * bb) / 0.7152;
                    let lift = |c: f32| ((0.55 + c.clamp(0.0, 1.0) * 0.45) * 255.0 * v) as u8;
                    px.push(Color32::from_rgba_unmultiplied(lift(rr), lift(gg), lift(bb), (v * 255.0) as u8));
                }
            }
            egui::ColorImage::new([VEC_SIZE, VEC_SIZE], px)
        }
        _ => return None,
    };
    Some(img)
}

/// Display level of a count: logarithmic, so one dense row (deep shadows in a film scan) doesn't
/// hide the sparse rest of the trace.
fn level(c: u32, peak: f32) -> f32 {
    if c == 0 { 0.0 } else { (0.22 + 0.78 * ((c as f32).ln_1p() / peak.ln_1p().max(1e-6))).min(1.0) }
}

fn vector_graticule(p: &egui::Painter, sq: Rect, zoom: f32) {
    let c = sq.center();
    let rad = sq.width() / 2.0;
    let k = zoom.max(1.0);
    let line = Stroke::new(1.0, Color32::from_white_alpha(36));
    // rings at chroma 0.375 and 0.1875 (the 75 % targets sit near the outer one at ×1)
    p.circle_stroke(c, rad * 0.75 * k, line);
    p.circle_stroke(c, rad * 0.375 * k, line);
    p.line_segment([pos2(sq.left(), c.y), pos2(sq.right(), c.y)], line);
    p.line_segment([pos2(c.x, sq.top()), pos2(c.x, sq.bottom())], line);
    // the six primary/secondary targets at 75 % amplitude (Rec. 709)
    let targets = [
        ("R", [0.75f32, 0.0, 0.0], hex("#df3939")),
        ("Y", [0.75, 0.75, 0.0], hex("#d8c43a")),
        ("G", [0.0, 0.75, 0.0], hex("#44b072")),
        ("C", [0.0, 0.75, 0.75], hex("#3ab8c8")),
        ("B", [0.0, 0.0, 0.75], hex("#3b6fe0")),
        ("M", [0.75, 0.0, 0.75], hex("#c64ac0")),
    ];
    let at = |rgb: [f32; 3]| {
        let y = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let cb = (rgb[2] - y) / 1.8556;
        let cr = (rgb[0] - y) / 1.5748;
        pos2(c.x + cb * sq.width() * k, c.y - cr * sq.height() * k)
    };
    for (name, rgb, col) in targets {
        let q = at(rgb);
        p.rect_stroke(Rect::from_center_size(q, vec2(7.0, 7.0)), 0.0, Stroke::new(1.0, col), StrokeKind::Middle);
        p.text(q + vec2(7.0, -7.0), Align2::LEFT_BOTTOM, name, egui::FontId::proportional(9.0), col);
    }
    // skin-tone line: the hue of a typical skin tone (about 123° in Cb/Cr), centre to edge
    let ang = 123f32.to_radians();
    p.line_segment([c, pos2(c.x + ang.cos() * rad, c.y - ang.sin() * rad)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(230, 180, 140, 90)));
}

/// Tone Zones: the average colour cast of the shadows, midtones and highlights, as an a\*b\* plot
/// and numbers. Useful for film: a neutral conversion puts all three dots near the centre.
fn zones(p: &egui::Painter, plot: Rect, s: &lightcraft_raster::Scopes, t: &Tokens) {
    let side = plot.height();
    let sq = Rect::from_min_size(plot.min, vec2(side, side));
    let c = sq.center();
    let line = Stroke::new(1.0, Color32::from_white_alpha(36));
    p.rect_stroke(sq, 2.0, line, StrokeKind::Inside);
    p.line_segment([pos2(sq.left(), c.y), pos2(sq.right(), c.y)], line);
    p.line_segment([pos2(c.x, sq.top()), pos2(c.x, sq.bottom())], line);
    p.circle_stroke(c, side * 0.25, line);
    // ±20 a*/b* across the plot: casts that matter in a photo are small
    let range = 20.0;
    let names = ["Shadows", "Midtones", "Highlights"];
    let fills = [Color32::from_gray(70), Color32::from_gray(150), Color32::from_gray(235)];
    for (i, z) in s.zones.iter().enumerate() {
        if z.share <= 0.0 {
            continue;
        }
        let q = pos2(c.x + (z.a / range).clamp(-1.0, 1.0) * side / 2.0, c.y - (z.b / range).clamp(-1.0, 1.0) * side / 2.0);
        p.circle(q, 5.0, fills[i], Stroke::new(1.0, Color32::BLACK));
        let y = plot.top() + 10.0 + i as f32 * 34.0;
        let x = sq.right() + 14.0;
        p.text(pos2(x, y), Align2::LEFT_CENTER, crate::i18n::tr(names[i]), t.semibold(11.5), t.text);
        p.text(
            pos2(x, y + 15.0),
            Align2::LEFT_CENTER,
            format!("L {:.0}  a {:+.1}  b {:+.1}  {:.0}%", z.l, z.a, z.b, z.share * 100.0),
            t.font(11.0),
            t.text_label,
        );
    }
    p.text(pos2(sq.left() + 3.0, sq.top() + 2.0), Align2::LEFT_TOP, "+b", egui::FontId::proportional(9.0), t.text_dim);
    p.text(pos2(sq.right() - 3.0, c.y + 2.0), Align2::RIGHT_TOP, "+a", egui::FontId::proportional(9.0), t.text_dim);
}

/// The colour sampler list: one row per sampler with its name, RGB % and L\*a\*b\* readout.
pub fn samples(app: &mut LightcraftApp, ui: &mut egui::Ui) {
    let t = Tokens::get(ui.ctx());
    let active = app.ui.tool == SAMPLER;
    egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 2, bottom: 6 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if text_button(ui, "sampler", "Sampler", active).on_hover_text(crate::i18n::tr("Click the photo to add a colour sampler")).clicked() {
                let _ = app.run("view.sampler", json!({}));
            }
            if !app.ui.samples.is_empty() && text_button(ui, "samplesClear", "Clear", false).clicked() {
                let _ = app.run("samples.clear", json!({}));
            }
        });
        let reads = read_all(app);
        let mut remove = None;
        for (i, (s, r)) in app.ui.samples.clone().iter().zip(reads).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let mut name = s.name.clone();
                let resp = ui.add(egui::TextEdit::singleline(&mut name).desired_width(42.0).font(t.font(11.5)));
                register(ui.ctx(), format!("sample:{i}:name"), resp.rect);
                if resp.changed() {
                    let _ = app.run("samples.rename", json!({"index": i, "name": name}));
                }
                let txt = match r {
                    Some(r) => format!(
                        "R{:>3.0} G{:>3.0} B{:>3.0}  L{:>3.0} a{:+.0} b{:+.0}",
                        r.rgb_pct[0], r.rgb_pct[1], r.rgb_pct[2], r.lab[0], r.lab[1], r.lab[2]
                    ),
                    None => "–".into(),
                };
                ui.label(egui::RichText::new(txt).font(egui::FontId::monospace(10.5)).color(t.text_label));
                if ui.small_button("×").on_hover_text(crate::i18n::tr("Remove sampler")).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            let _ = app.run("samples.remove", json!({"index": i}));
        }
    });
}

/// The on-canvas tool id of the colour sampler.
pub const SAMPLER: &str = "sampler";

/// Every sampler's readout against the loupe's current render.
pub fn read_all(app: &LightcraftApp) -> Vec<Option<lightcraft_raster::scopes::Readout>> {
    let img = app.renderer.main_image_of(app.session.selection.active).map(|(_, i)| i);
    app.ui.samples.iter().map(|s| img.as_ref().and_then(|i| lightcraft_raster::scopes::readout(i, s.x, s.y))).collect()
}

/// Sampler markers on the loupe (`map` turns normalised coordinates into screen points).
pub fn draw_markers(app: &LightcraftApp, p: &egui::Painter, img: Rect) {
    for (i, s) in app.ui.samples.iter().enumerate() {
        let q = pos2(img.left() + s.x * img.width(), img.top() + s.y * img.height());
        p.circle_stroke(q, 6.0, Stroke::new(2.0, Color32::BLACK));
        p.circle_stroke(q, 6.0, Stroke::new(1.0, Color32::WHITE));
        let label = if s.name.is_empty() { format!("{}", i + 1) } else { s.name.clone() };
        let at = q + vec2(9.0, -9.0);
        p.text(at + vec2(1.0, 1.0), Align2::LEFT_BOTTOM, &label, egui::FontId::proportional(11.0), Color32::BLACK);
        p.text(at, Align2::LEFT_BOTTOM, &label, egui::FontId::proportional(11.0), Color32::WHITE);
    }
}

/// The live clipping overlay: red where a channel is clipped white, blue where every channel is
/// crushed black, from the loupe's own render.
pub fn clipping_overlay(app: &LightcraftApp, p: &egui::Painter, img: Rect) {
    let Some((key, _)) = app.renderer.main_image_of(app.session.selection.active) else { return };
    if let Some((k, tex, _)) = &app.renderer.clip_overlay
        && *k == key
    {
        p.image(tex.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
}
