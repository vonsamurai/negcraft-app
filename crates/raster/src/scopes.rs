//! Video-style scopes of a display-encoded (sRGB) image, for the Scopes panel: waveform, RGB
//! parade, vectorscope and per-tone-zone colour casts, plus CIE L\*a\*b\* readouts for colour
//! samplers.
//!
//! All maths here is textbook: Rec. 709 luma and Cb/Cr for the waveform and vectorscope, and the
//! CIE 1976 L\*a\*b\* formulas (D65 white, sRGB primaries, IEC 61966-2-1 transfer curve) for the
//! readouts. Everything is computed from a subsample of at most [`MAX_SAMPLES`] pixels, so one
//! scope pass stays well under a millisecond per megapixel of preview.

use serde::Serialize;

use crate::Rgba8;

/// Most pixels a scope pass reads (a regular grid over the image).
pub const MAX_SAMPLES: usize = 250_000;
/// Waveform columns (image width is binned into this many).
pub const WAVE_COLS: usize = 256;
/// Waveform rows (signal level 0..=255 binned into this many).
pub const WAVE_ROWS: usize = 128;
/// Vectorscope grid size (Cb and Cr each binned into this many).
pub const VEC_SIZE: usize = 256;

/// One tone zone's average colour, in CIE L\*a\*b\*.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct ZoneCast {
    /// Mean L\* (0..100) of the pixels in the zone.
    pub l: f32,
    /// Mean a\* (green − / magenta +).
    pub a: f32,
    /// Mean b\* (blue − / yellow +).
    pub b: f32,
    /// Fraction of the sampled pixels in this zone (0..1).
    pub share: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Scopes {
    /// Luma waveform: `WAVE_ROWS × WAVE_COLS` counts, row 0 = level 255 (top), column = x.
    pub wave_luma: Vec<u32>,
    /// Per-channel waveforms (for the RGB parade and the overlaid RGB waveform), same layout.
    pub wave_rgb: [Vec<u32>; 3],
    /// Vectorscope: `VEC_SIZE × VEC_SIZE` counts, row 0 = Cr +0.5 (top), column 0 = Cb −0.5.
    pub vector: Vec<u32>,
    /// Shadows (L\* < 33), midtones, highlights (L\* > 67).
    pub zones: [ZoneCast; 3],
    /// 99th percentile of the chroma radius `√(Cb² + Cr²)` (0..~0.6): how far out the
    /// vectorscope trace reaches (its display zooms in on low-saturation images such as film).
    pub chroma_p99: f32,
    /// Pixels read.
    pub samples: u32,
}

/// IEC 61966-2-1 sRGB decode of an 8-bit value to linear light.
#[inline]
pub fn srgb_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// CIE 1976 L\*a\*b\* (D65 reference white) of a linear sRGB triple.
pub fn linear_srgb_to_lab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    // sRGB (D65) → XYZ, normalised to the white point
    let x = (0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b) / 0.950_47;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175 * b;
    let z = (0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b) / 1.088_83;
    let f = |t: f32| {
        const D: f32 = 6.0 / 29.0;
        if t > D * D * D { t.cbrt() } else { t / (3.0 * D * D) + 4.0 / 29.0 }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// L\*a\*b\* of an 8-bit sRGB pixel.
pub fn srgb8_to_lab(p: [u8; 3]) -> [f32; 3] {
    linear_srgb_to_lab([srgb_to_linear(p[0]), srgb_to_linear(p[1]), srgb_to_linear(p[2])])
}

/// The mean of a `(2r+1)²` box around `(x, y)` (clamped to the image), as 8-bit-scale floats.
/// `None` for an empty image.
pub fn mean_around(img: &Rgba8, x: usize, y: usize, r: usize) -> Option<[f32; 3]> {
    if img.width == 0 || img.height == 0 {
        return None;
    }
    let x = x.min(img.width - 1);
    let y = y.min(img.height - 1);
    if img.width.checked_mul(img.height) != Some(img.data.len()) {
        return None;
    }
    let (x0, x1) = (x.saturating_sub(r), x.saturating_add(r).min(img.width - 1));
    let (y0, y1) = (y.saturating_sub(r), y.saturating_add(r).min(img.height - 1));
    let mut acc = [0f64; 3];
    let mut n = 0usize;
    for yy in y0..=y1 {
        for xx in x0..=x1 {
            if let Some(p) = img.data.get(yy * img.width + xx) {
                acc[0] += p[0] as f64;
                acc[1] += p[1] as f64;
                acc[2] += p[2] as f64;
                n += 1;
            }
        }
    }
    if n == 0 {
        return None;
    }
    let n = n as f64;
    Some([(acc[0] / n) as f32, (acc[1] / n) as f32, (acc[2] / n) as f32])
}

/// A colour sampler's readout.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Readout {
    /// R, G, B in percent (0..100) of the display-encoded value.
    pub rgb_pct: [f32; 3],
    /// CIE L\*a\*b\* (D65).
    pub lab: [f32; 3],
}

/// The readout at normalised image coordinates `(nx, ny)` (0..1), averaged over a 5×5 box.
pub fn readout(img: &Rgba8, nx: f32, ny: f32) -> Option<Readout> {
    if !(nx.is_finite() && ny.is_finite()) || img.width == 0 || img.height == 0 {
        return None;
    }
    let x = (nx.clamp(0.0, 1.0) * (img.width - 1) as f32).round() as usize;
    let y = (ny.clamp(0.0, 1.0) * (img.height - 1) as f32).round() as usize;
    let m = mean_around(img, x, y, 2)?;
    let lin = m.map(|c| {
        let c = c / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    });
    Some(Readout { rgb_pct: m.map(|c| c / 2.55), lab: linear_srgb_to_lab(lin) })
}

impl Scopes {
    pub fn of_srgb8(img: &Rgba8) -> Scopes {
        let mut s = Scopes {
            wave_luma: vec![0; WAVE_ROWS * WAVE_COLS],
            wave_rgb: [vec![0; WAVE_ROWS * WAVE_COLS], vec![0; WAVE_ROWS * WAVE_COLS], vec![0; WAVE_ROWS * WAVE_COLS]],
            vector: vec![0; VEC_SIZE * VEC_SIZE],
            zones: [ZoneCast::default(); 3],
            chroma_p99: 0.0,
            samples: 0,
        };
        let mut chroma_hist = [0u32; 128]; // radius 0..0.64 in steps of 0.005
        if img.width == 0 || img.height == 0 || img.width.checked_mul(img.height) != Some(img.data.len()) {
            return s;
        }
        // a grid of at most MAX_SAMPLES points whatever the aspect ratio: columns first (as square
        // a grid as the budget allows), then the rows the rest of the budget buys
        let (w, h) = (img.width, img.height);
        let cols = ((MAX_SAMPLES as f64 * w as f64 / h as f64).sqrt().ceil() as usize).clamp(1, w.min(MAX_SAMPLES));
        let rows = (MAX_SAMPLES / cols).clamp(1, h);
        let (step_x, step_y) = (w.div_ceil(cols).max(1), h.div_ceil(rows).max(1));
        let mut zone_acc = [[0f64; 4]; 3]; // L, a, b, count
        // a small LUT: 8-bit → linear
        let lin: Vec<f32> = (0..=255u8).map(srgb_to_linear).collect();
        let row_of = |v: f32| -> usize { WAVE_ROWS - 1 - ((v.clamp(0.0, 255.0) / 255.0) * (WAVE_ROWS - 1) as f32).round() as usize };
        for y in (0..img.height).step_by(step_y) {
            for x in (0..img.width).step_by(step_x) {
                let Some(p) = img.data.get(y * img.width + x) else { continue };
                let col = ((x as u64 * WAVE_COLS as u64 / img.width as u64) as usize).min(WAVE_COLS - 1);
                let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
                // Rec. 709 luma of the encoded values (what a waveform monitor shows)
                let yv = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                if let Some(c) = s.wave_luma.get_mut(row_of(yv) * WAVE_COLS + col) {
                    *c += 1;
                }
                for (ch, v) in [r, g, b].into_iter().enumerate() {
                    if let Some(c) = s.wave_rgb[ch].get_mut(row_of(v) * WAVE_COLS + col) {
                        *c += 1;
                    }
                }
                // Rec. 709 Cb/Cr in −0.5..0.5
                let (yn, rn, bn) = (yv / 255.0, r / 255.0, b / 255.0);
                let cb = (bn - yn) / 1.8556;
                let cr = (rn - yn) / 1.5748;
                let vx = (((cb + 0.5) * VEC_SIZE as f32) as isize).clamp(0, VEC_SIZE as isize - 1) as usize;
                let vy = (((0.5 - cr) * VEC_SIZE as f32) as isize).clamp(0, VEC_SIZE as isize - 1) as usize;
                if let Some(c) = s.vector.get_mut(vy * VEC_SIZE + vx) {
                    *c += 1;
                }
                let rad = (cb * cb + cr * cr).sqrt();
                if let Some(c) = chroma_hist.get_mut(((rad / 0.005) as usize).min(127)) {
                    *c += 1;
                }
                let lab = linear_srgb_to_lab([
                    lin.get(p[0] as usize).copied().unwrap_or(0.0),
                    lin.get(p[1] as usize).copied().unwrap_or(0.0),
                    lin.get(p[2] as usize).copied().unwrap_or(0.0),
                ]);
                let z = if lab[0] < 33.0 {
                    0
                } else if lab[0] > 67.0 {
                    2
                } else {
                    1
                };
                let acc = &mut zone_acc[z];
                acc[0] += lab[0] as f64;
                acc[1] += lab[1] as f64;
                acc[2] += lab[2] as f64;
                acc[3] += 1.0;
                s.samples += 1;
            }
        }
        let want = (s.samples as f64 * 0.99).ceil() as u64;
        let mut acc = 0u64;
        for (i, c) in chroma_hist.iter().enumerate() {
            acc += *c as u64;
            if acc >= want {
                s.chroma_p99 = (i + 1) as f32 * 0.005;
                break;
            }
        }
        let total = s.samples.max(1) as f64;
        for (z, acc) in zone_acc.iter().enumerate() {
            if acc[3] > 0.0 {
                s.zones[z] = ZoneCast {
                    l: (acc[0] / acc[3]) as f32,
                    a: (acc[1] / acc[3]) as f32,
                    b: (acc[2] / acc[3]) as f32,
                    share: (acc[3] / total) as f32,
                };
            }
        }
        s
    }

    /// Vectorscope magnification that makes the trace fill most of the plot: 1, 2 or 4 (×1 shows
    /// the full ±0.5 Cb/Cr range, the 75 % colour targets inside it).
    pub fn vector_zoom(&self) -> f32 {
        if self.chroma_p99 <= 0.0 || self.chroma_p99 > 0.2 {
            1.0
        } else if self.chroma_p99 > 0.1 {
            2.0
        } else {
            4.0
        }
    }

    /// The highest count in a scope grid (for normalising its display), at least 1.
    pub fn peak(grid: &[u32]) -> u32 {
        grid.iter().copied().max().unwrap_or(0).max(1)
    }
}

/// Where a pixel is clipped, for the live clipping overlay: 1 = shadows (every channel ≤ `lo`),
/// 2 = highlights (any channel ≥ `hi`), 0 = neither. Returns a `width × height` mask at the image's
/// own size, or `None` for an empty image.
pub fn clipping_mask(img: &Rgba8, lo: u8, hi: u8) -> Option<crate::Image<u8>> {
    if img.width == 0 || img.height == 0 {
        return None;
    }
    let data = img
        .data
        .iter()
        .map(|p| {
            if p[0] >= hi || p[1] >= hi || p[2] >= hi {
                2
            } else if p[0] <= lo && p[1] <= lo && p[2] <= lo {
                1
            } else {
                0
            }
        })
        .collect();
    Some(crate::Image { width: img.width, height: img.height, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: usize, h: usize, p: [u8; 4]) -> Rgba8 {
        Rgba8::filled(w, h, p)
    }

    #[test]
    fn lab_of_white_black_and_grey() {
        let w = srgb8_to_lab([255, 255, 255]);
        assert!((w[0] - 100.0).abs() < 0.05 && w[1].abs() < 0.05 && w[2].abs() < 0.05, "{w:?}");
        let k = srgb8_to_lab([0, 0, 0]);
        assert!(k[0].abs() < 1e-3, "{k:?}");
        // sRGB 119 is L* ≈ 50 (the usual mid-grey check)
        let g = srgb8_to_lab([119, 119, 119]);
        assert!((g[0] - 50.0).abs() < 0.5 && g[1].abs() < 0.05 && g[2].abs() < 0.05, "{g:?}");
    }

    #[test]
    fn lab_of_srgb_red_matches_the_reference() {
        // published value for sRGB (255, 0, 0), D65: L* 53.24, a* 80.09, b* 67.20
        let r = srgb8_to_lab([255, 0, 0]);
        assert!((r[0] - 53.24).abs() < 0.1 && (r[1] - 80.09).abs() < 0.2 && (r[2] - 67.20).abs() < 0.2, "{r:?}");
    }

    #[test]
    fn grey_lands_in_the_vectorscope_centre_and_one_waveform_row() {
        let s = Scopes::of_srgb8(&flat(64, 32, [128, 128, 128, 255]));
        assert_eq!(s.samples, 64 * 32);
        let c = VEC_SIZE / 2;
        let near: u32 = (c - 1..=c).flat_map(|y| (c - 1..=c).map(move |x| (x, y))).map(|(x, y)| s.vector[y * VEC_SIZE + x]).sum();
        assert_eq!(near, s.samples);
        let rows: Vec<usize> = (0..WAVE_ROWS).filter(|r| s.wave_luma[r * WAVE_COLS..(r + 1) * WAVE_COLS].iter().any(|c| *c > 0)).collect();
        assert_eq!(rows.len(), 1);
        assert!(s.zones[1].share > 0.99 && s.zones[1].a.abs() < 0.1);
        // no chroma: the vectorscope zooms all the way in
        assert_eq!(s.vector_zoom(), 4.0);
    }

    #[test]
    fn the_sample_budget_holds_for_any_aspect_ratio() {
        for (w, h) in [(1_000_000, 1), (1, 1_000_000), (3000, 2000), (700, 700), (5, 3)] {
            let img = Rgba8::filled(w, h, [128, 128, 128, 255]);
            let s = Scopes::of_srgb8(&img);
            assert!(s.samples as usize <= MAX_SAMPLES, "{w}×{h}: {}", s.samples);
            assert!(s.samples as usize >= (w * h).min(MAX_SAMPLES) / 3, "{w}×{h}: only {}", s.samples);
        }
    }

    #[test]
    fn a_huge_sampler_box_or_position_neither_overflows_nor_panics() {
        let img = Rgba8::from_fn(2, 1, |x, _| if x == 0 { [0, 0, 0, 255] } else { [200, 200, 200, 255] });
        assert_eq!(mean_around(&img, 1, 0, usize::MAX), Some([100.0, 100.0, 100.0]));
        assert_eq!(mean_around(&img, usize::MAX, usize::MAX, 0), Some([200.0, 200.0, 200.0]));
    }

    #[test]
    fn saturated_images_keep_the_vectorscope_at_full_range() {
        let img = Rgba8::from_fn(64, 64, |x, _| if x < 32 { [255, 0, 0, 255] } else { [0, 0, 255, 255] });
        let s = Scopes::of_srgb8(&img);
        assert!(s.chroma_p99 > 0.3, "{}", s.chroma_p99);
        assert_eq!(s.vector_zoom(), 1.0);
        let pale = Scopes::of_srgb8(&Rgba8::filled(8, 8, [150, 130, 120, 255]));
        assert!(pale.vector_zoom() > 1.0);
    }

    #[test]
    fn a_warm_cast_shows_in_the_zones() {
        let s = Scopes::of_srgb8(&flat(16, 16, [200, 170, 140, 255]));
        let hi = s.zones[2];
        assert!(hi.share > 0.99 && hi.b > 10.0 && hi.a > 0.0, "{hi:?}");
    }

    #[test]
    fn readout_and_clipping_on_tiny_and_empty_images() {
        let empty = Rgba8::new(0, 0);
        assert!(readout(&empty, 0.5, 0.5).is_none());
        assert!(clipping_mask(&empty, 1, 254).is_none());
        let one = flat(1, 1, [255, 0, 0, 255]);
        let r = readout(&one, f32::NAN, 0.5);
        assert!(r.is_none());
        let r = readout(&one, 2.0, -1.0).expect("clamped coordinates read the only pixel");
        assert!((r.rgb_pct[0] - 100.0).abs() < 1e-3 && r.rgb_pct[1].abs() < 1e-3);
        let m = clipping_mask(&one, 1, 254).expect("mask");
        assert_eq!(m.data, vec![2]);
        let s = Scopes::of_srgb8(&empty);
        assert_eq!(s.samples, 0);
    }

    #[test]
    fn waveform_columns_follow_x() {
        // left half black, right half white
        let img = Rgba8::from_fn(256, 8, |x, _| if x < 128 { [0, 0, 0, 255] } else { [255, 255, 255, 255] });
        let s = Scopes::of_srgb8(&img);
        let bottom = WAVE_ROWS - 1;
        assert!(s.wave_luma[bottom * WAVE_COLS + 10] > 0 && s.wave_luma[10] == 0);
        assert!(s.wave_luma[200] > 0 && s.wave_luma[bottom * WAVE_COLS + 200] == 0);
    }
}
