//! NegCraft fork: Auto Orient (`develop.negative.autoOrient`, F59): the engine's auto rotate
//! (D58, upright faces) and auto flip (D59, edge-print handedness) mapped onto LightCraft's
//! orientation, so the result stays editable with Rotate Left / Right and Flip.
//!
//! - **Flip** is decided in the stored scan's terms: the edge print says whether the scan reads
//!   mirrored, and the photo is mirrored (an orientation flip) when its display does not already
//!   match. The engine's order of evidence (D82, D84, D85): the frame's edge print read as text,
//!   else its strong glyph votes, else words read in the picture, else its strip's decision (the
//!   nearest frames of the run that decide, in file order, agreeing and at most 6 frames apart:
//!   `edgeprint::strip_verdicts`), else its holder sitting's (`edgeprint::sitting_verdicts`), else
//!   its own weaker votes, else `flip_unknown`.
//! - **Rotate** is detected on a film scan (Negative or Positive) as the scan is stored, with the
//!   flip, cropped (LightCraft's render), and not on top of the camera's orientation tag, which is
//!   often wrong on a copy stand (F69). A confident turn is taken from there; an uncertain frame shows
//!   the scan as stored unless the user had turned it. Other photos are detected on their display
//!   after the flip and turned from there when confident. With `rollPrior` (off by default, as the
//!   engine's `roll_prior`) the run's majority (counted in the scan's terms, a mirror turning 90
//!   into 270) breaks the tie on an unconfident frame, only where its own faces allow it (F64). A
//!   frame without its own evidence is never turned; an uncertain frame is flagged
//!   `orientation_uncertain`.
//!
//! - **Read by the engine (NC46):** a Negative or Positive is read by the engine's own conversion
//!   (`negative::convert`, as its CLI does): the edge print and the rotation come from the engine's
//!   positive, the rotation on the frame as scanned (mirrored after, as the engine does), so the
//!   decisions are the engine's. Other photos are read on LightCraft's render.
//!
//! The crop turns with the photo (as Rotate does). One run is one undo step.

use lightcraft_catalog::{Op, PhotoId};
use lightcraft_develop::{DevelopSettings, NegType};
use lightcraft_geom::Orientation as Turn;
use negative::edgeprint::{self, EdgePrint};
use negative::orient::{self, Orientation};
use negative::{FilmType, warnings::Warning};
use serde_json::{Value, json};

use super::negative::scan_of;
use super::{CommandSpec, bad, bool_or, cmd, has_selection};
use crate::{Result, Session, negmode};

/// Long side of the render the rotation is detected on (the engine's detector works at ~960).
const DETECT_EDGE: usize = 960;

/// What one run found and did for one photo.
pub(super) struct Oriented {
    pub id: PhotoId,
    /// Degrees counter-clockwise added to the display (0 when left as it is).
    pub rotated: u32,
    /// Whether the photo was mirrored (or un-mirrored) by this run.
    pub flipped: bool,
    pub orientation: Option<Orientation>,
    pub edge_print: Option<EdgePrint>,
    /// What decided the flip: `text`, `glyphs`, `scene`, `strip`, `sitting` or `glyphs-weak` (`None`:
    /// undecided or not asked).
    pub flip_cue: Option<&'static str>,
    pub warnings: Vec<Warning>,
}

impl Oriented {
    pub fn report(&self) -> Value {
        json!({
            "id": self.id.0,
            "rotated": self.rotated,
            "flipped": self.flipped,
            "orientation": self.orientation,
            "edgePrint": self.edge_print,
            "flipCue": self.flip_cue,
            "warnings": self.warnings,
        })
    }
}

/// (mirror, clockwise quarter turns) of `b` applied after `a` (LightCraft's parts: a horizontal
/// flip first, then the turns).
fn compose(a: (bool, u8), b: (bool, u8)) -> (bool, u8) {
    // rot(tb)·F^fb·rot(ta)·F^fa, and F·rot(t) = rot(−t)·F
    if b.0 { (!a.0, (b.1 + 4 - a.1 % 4) % 4) } else { (a.0, (a.1 + b.1) % 4) }
}

/// How photo `d`'s display relates to the stored scan: the scan's own orientation, the photo's,
/// then the crop's flips (applied to the output).
pub(crate) fn display_parts(scan: Turn, d: &DevelopSettings) -> (bool, u8) {
    display_with(scan, d.orientation, d)
}

/// [`display_parts`] with the photo's orientation `user` in place of its own.
fn display_with(scan: Turn, user: Turn, d: &DevelopSettings) -> (bool, u8) {
    let mut t = compose(scan.to_parts(), user.to_parts());
    if d.crop.flip_h {
        t = compose(t, (true, 0));
    }
    if d.crop.flip_v {
        t = compose(t, (true, 2));
    }
    t
}

/// Whether Auto Orient decides photo `d`'s rotation against the scan as stored, not on top of the
/// file's orientation tag (F69): a film scan converted as a Negative or Positive. A camera on a copy
/// stand records whatever its tilt sensor says, so its tag is often wrong (the test roll: the stored
/// data upright on 109 of 151 frames, the tag right on 93). TIFF and JPEG scans are read upright
/// already (their tag is applied when read), so for them this changes nothing.
fn stored_reference(d: &DevelopSettings) -> bool {
    d.negative.as_ref().is_some_and(|n| matches!(n.kind, NegType::Negative | NegType::Positive))
}

/// `d` with the photo orientation that makes its display `want` (parts relative to the stored
/// scan); the crop follows, as with Rotate.
pub(crate) fn with_display(d: &DevelopSettings, scan: Turn, want: (bool, u8)) -> DevelopSettings {
    let want = (want.0, want.1 % 4);
    let mut out = d.clone();
    let all = [false, true].into_iter().flat_map(|f| (0..4u8).map(move |t| Turn::from_parts(f, t)));
    if let Some(o) = all.into_iter().find(|&o| display_with(scan, o, d) == want) {
        reorient(&mut out, o);
    }
    out
}

/// Counter-clockwise degrees from display `from` to display `to` (same mirror parity).
fn ccw_between(from: (bool, u8), to: (bool, u8)) -> u32 {
    let cw = (to.1 % 4 + 4 - from.1 % 4) % 4;
    ((4 - cw) % 4) as u32 * 90
}

/// Where a frame's rotation ends up (F69): `basis` is what the detector looked at (for a film scan
/// the stored scan, with the run's mirror), `decision` what it found. A decided turn is taken from
/// the basis. An undecided film scan shows the scan as stored, unless the user had turned the photo
/// (`user_turned`), which is kept. → the new settings, or `None` to leave `d` as it is.
pub(crate) fn settle(basis: &DevelopSettings, decision: &Decision, stored: bool, user_turned: bool) -> Option<DevelopSettings> {
    if decision.apply {
        let mut t = basis.clone();
        turn_display(&mut t, decision.orientation.rotate_ccw % 360);
        Some(t)
    } else if stored && !user_turned {
        Some(basis.clone())
    } else {
        None
    }
}

/// The history labels of the user's own orientation edits (Rotate Left / Right, Flip).
const HAND_LABELS: [&str; 2] = ["Rotate", "Flip"];

/// Whether photo `id`'s orientation was last set by hand (Rotate or Flip): the newest history step
/// that changed the orientation or the crop's mirrors is one of [`HAND_LABELS`]. Auto Orient keeps such a frame as it is;
/// an undo, Reset or a later Auto Orient makes it the run's again.
pub(crate) fn hand_oriented(s: &Session, id: PhotoId) -> bool {
    let Some(p) = s.catalog.photo(id) else { return false };
    hand_set(&p.history)
}

/// [`hand_oriented`] on a photo's history.
pub(crate) fn hand_set(h: &[lightcraft_catalog::HistoryStep]) -> bool {
    // the orientation and the crop's mirrors (Flip toggles those)
    let turn = |d: &DevelopSettings| (d.orientation, d.crop.flip_h, d.crop.flip_v);
    for (i, step) in h.iter().enumerate().rev() {
        let before = i.checked_sub(1).and_then(|j| h.get(j)).map_or((Turn::Normal, false, false), |b| turn(&b.settings));
        if before != turn(&step.settings) {
            return HAND_LABELS.contains(&step.label.as_str());
        }
    }
    false
}

/// A rotation's key for the run's majority: counter-clockwise degrees in the scan's terms, a
/// mirror turning 90 into 270 (the engine's mapping for flipped frames).
fn scan_ccw(t: (bool, u8)) -> u32 {
    let cw = if t.0 { (4 - t.1 % 4) % 4 } else { t.1 % 4 };
    ((4 - cw) % 4) as u32 * 90
}

/// Change the photo's orientation to `new`; the crop rect follows (as Rotate does) and a mirror
/// turns the crop's straightening the other way.
fn reorient(d: &mut DevelopSettings, new: Turn) {
    let old = d.orientation;
    d.orientation = new;
    let r = d.crop.geometry.rect;
    d.crop.geometry.rect = new.map_norm_rect(old.inverse().map_norm_rect(r));
    if negmode::mirrors(old) != negmode::mirrors(new) {
        d.crop.geometry.angle = -d.crop.geometry.angle;
    }
}

/// Turn the display `ccw` degrees counter-clockwise. The orientation turns before the crop's
/// flips, so with one of them on the orientation turns the other way.
pub(crate) fn turn_display(d: &mut DevelopSettings, ccw: u32) {
    let cw = d.crop.flip_h != d.crop.flip_v;
    let mut o = d.orientation;
    for _ in 0..(ccw / 90 % 4) {
        o = o.rotated(cw);
    }
    reorient(d, o);
}

/// The edge print of photo `id`'s scan: beside the sprocket holes, else in the rebate around the
/// photo (the engine's two readers, which also read it as text, D82), on the half-size scan in its
/// stored orientation; with the scan's orientation and the strip's axis (the holes' row, else the
/// photo's long side, horizontal in the stored scan).
fn edge_print(s: &Session, id: PhotoId, d: &DevelopSettings) -> std::result::Result<(EdgePrint, Turn, bool), String> {
    let n = d.negative.as_ref().ok_or("not a film scan (develop.negative.convert first)")?;
    let negative = n.kind == NegType::Negative;
    let mut read = n.clone();
    if !negative {
        read.kind = NegType::Positive;
    }
    let scan = scan_of(s, id, &read)?;
    let film = if negative { FilmType::Negative } else { FilmType::Positive };
    let (ep, axis) = match scan.sprocket(film).holes() {
        Some(g) => (edgeprint::read(&scan.half, g, negative), g.horizontal),
        None => {
            let a = n.analysis.clone().unwrap_or_else(|| scan.auto_analysis(!negative));
            let b = a.bounds;
            // the analysis is in the upright source's terms; the scan here is as stored
            let r = scan.orientation.inverse().map_norm_rect(lightcraft_geom::Rect { x0: b[0], y0: b[1], x1: b[2], y1: b[3] });
            let (w, h) = (scan.half.width as f64, scan.half.height as f64);
            let horizontal = (r.x1 - r.x0) * w >= (r.y1 - r.y0) * h;
            // the engine reads only where the rebate is the film base (engine round-2 #3): the
            // frame's measured base (rebate or sampled), else the base between the holes; none abstains
            let base = a.film_base.or(scan.sprocket(film).rebate_rgb);
            (edgeprint::read_rebate(&scan.half, [r.x0, r.y0, r.x1, r.y1], horizontal, negative, base), horizontal)
        }
    };
    Ok((ep, scan.orientation, axis))
}

/// What the engine's own conversion of a film scan found (NC46): its edge print, the strip's axis
/// (the holes' row, else the crop's long side, as the engine's CLI takes it) and its rotation
/// decision on the frame as scanned (unmirrored).
struct EngineRead {
    edge_print: Option<EdgePrint>,
    axis: bool,
    scanned: Option<Orientation>,
    /// What the holder-sitting vote needs (D85): no holes in view, the camera clock's time.
    holder: bool,
    taken: Option<i64>,
}

/// Orientation `r` read on the mirror image of its frame: a mirror turns 90 into 270 (as the
/// engine maps it).
fn mirrored(r: Orientation) -> Orientation {
    let s = r.scores;
    Orientation { rotate_ccw: (360 - r.rotate_ccw % 360) % 360, scores: [s[0], s[3], s[2], s[1]], ..r }
}

/// What a worker needs to read one film scan through the engine (owned: no session).
struct EngineJob {
    path: String,
    options: negative::ConvertOptions,
    /// The frame the user set (the photo's analysis, in the upright source's terms).
    user_frame: Option<lightcraft_develop::NegAnalysis>,
    /// Its estimated peak memory ([`negmode::peak_bytes`]), reserved in the batch gate.
    bytes: usize,
}

/// The engine job for photo `id`: its file, its engine options with `auto_rotate` (`rotate`) and
/// `flip: auto` (`flip`), no roll prior, and the frame the user set, if any.
fn engine_job(s: &Session, id: PhotoId, d: &DevelopSettings, rotate: bool, flip: bool) -> std::result::Result<EngineJob, String> {
    let n = d.negative.as_ref().ok_or("not a film scan (develop.negative.convert first)")?;
    let path = super::negative::scan_path(s, id)?;
    let mut o = negmode::convert_options(n)?;
    o.auto_rotate = rotate;
    o.roll_prior = false;
    o.rotate = 0;
    o.flip = if flip { negative::FlipMode::Auto } else { negative::FlipMode::Off };
    let bytes = s.catalog.photo(id).map_or(negmode::peak_bytes(0, 0), |p| negmode::peak_bytes(p.width, p.height));
    Ok(EngineJob { path, options: o, user_frame: n.analysis.clone().filter(|a| a.detector == "user"), bytes })
}

/// A film scan read by the engine's own conversion (`negative::convert_loaded` on the file loaded
/// as the engine's `negative::convert` loads it: the input the engine's CLI uses): the edge print
/// (`flip`) and the rotation (`rotate`) are found on the engine's positive, not on LightCraft's
/// render, so Auto Orient decides what the engine decides (NC46: on the fork's render a borderline
/// people cue turned DSC_0258, a person lying down, and missed DSC_0279). The engine finds the frame
/// itself unless the user set it, and reads the rotation on the frame as scanned (the cues need not
/// hold mirrored). One decode per frame; runs on a worker thread (NC48). → the read and the scan's
/// own orientation.
fn engine_read(job: EngineJob) -> std::result::Result<(EngineRead, Turn), String> {
    let EngineJob { path, options: o, user_frame, .. } = job;
    o.validate().map_err(|e| e.to_string())?;
    let (loaded, scan_turn) = negmode::engine_loaded(&path, &o)?;
    // a frame the user set: in the scan's stored terms (the analysis is in the upright source's)
    let back = scan_turn.inverse();
    let stored = |b: [f64; 4]| {
        let r = back.map_norm_rect(lightcraft_geom::Rect { x0: b[0], y0: b[1], x1: b[2], y1: b[3] });
        [r.x0, r.y0, r.x1, r.y1]
    };
    let frame = user_frame.map(|mut a| {
        a.bounds = stored(a.bounds);
        a.analysed = a.analysed.map(stored);
        negmode::frame_info_of(&path, &a)
    });
    let c = negative::convert::convert_loaded(std::path::Path::new(&path), loaded, &o, &negative::Job { frame, ..Default::default() })
        .map_err(|e| e.to_string())?;
    let (x0, y0, x1, y1) = c.crop_px;
    let axis = c.sprocket.holes().map_or(x1.saturating_sub(x0) >= y1.saturating_sub(y0), |g| g.horizontal);
    let scanned = c.orientation.map(|r| if c.flipped { mirrored(r) } else { r });
    Ok((EngineRead { holder: c.sprocket.holes().is_none(), taken: c.capture.taken, edge_print: c.edge_print, axis, scanned }, scan_turn))
}

/// The engine's rotation detector on photo `id` displayed with settings `d` (cropped).
fn detect(s: &mut Session, id: PhotoId, d: &DevelopSettings) -> std::result::Result<Orientation, String> {
    let job = s.preview_job(id, DETECT_EDGE, DETECT_EDGE, true, d).ok_or("no such photo")?;
    let img = job.run().rendered?.image;
    let positive = lightcraft_raster::Rgb32f {
        width: img.width,
        height: img.height,
        data: img.data.iter().map(|p| [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]).collect(),
    };
    Ok(orient::detect(&positive, orient::FaceModel::shared()))
}

/// Whether frame orientation `r` carries its own evidence for turning `ccw` degrees: faces found
/// at that rotation scoring at least half its best (F64). The engine's
/// `with_roll_prior` takes any cue's score; here only faces count, because the scene cue is too
/// weak to be applied (D58) and so is no evidence for a majority either.
pub(crate) fn faces_allow(r: &Orientation, ccw: u32) -> bool {
    let s = r.scores;
    let top = s.iter().copied().fold(0.0, f64::max);
    let mine = s[(ccw / 90 % 4) as usize];
    r.cue == "faces" && top > 0.0 && mine > 0.0 && mine >= 0.5 * top
}

/// One frame's rotation: what was decided (`rotate_ccw`, display terms; cue `roll` when the
/// selection's majority broke the tie) and whether to turn the photo.
#[derive(Clone, Debug)]
pub(crate) struct Decision {
    pub orientation: Orientation,
    pub apply: bool,
}

/// The rotation of each frame of a run (F59, F64): `frames` are each frame's detection (on its
/// display) and its display's parts relative to the stored scan. A confident frame turns by its
/// own detection. With `roll_prior` (off by default, like the engine's), the selection's majority
/// (counted in the scans' terms, a mirror turning 90 into 270) breaks the tie on an unconfident
/// frame only where its own faces allow that rotation ([`faces_allow`], checked here and by the
/// engine's `with_roll_prior`). A frame without its own evidence is never turned.
pub(crate) fn decide(frames: &[(Option<Orientation>, (bool, u8))], roll_prior: bool) -> Vec<Option<Decision>> {
    let majority = roll_prior
        .then(|| {
            let keyed: Vec<Orientation> = frames
                .iter()
                .filter_map(|(r, now)| {
                    let r = r.as_ref()?;
                    let t = compose(*now, (false, ((4 - r.rotate_ccw / 90 % 4) % 4) as u8));
                    Some(Orientation { rotate_ccw: scan_ccw(t), ..r.clone() })
                })
                .collect();
            orient::roll_majority(&keyed)
        })
        .flatten();
    frames
        .iter()
        .map(|(r, now)| {
            let r = r.as_ref()?;
            // the majority as this frame's display rotation, where the frame's faces allow it
            let prior = majority
                .and_then(|m| (0..4u32).map(|q| q * 90).find(|&ccw| scan_ccw(compose(*now, (false, ((4 - ccw / 90) % 4) as u8))) == m))
                .filter(|&ccw| faces_allow(r, ccw));
            let d = orient::with_roll_prior(r, prior);
            let evidence = d.confident() || (d.cue == "roll" && faces_allow(r, d.rotate_ccw));
            // a confident upright (0) applies too: it takes back a turn the user made by hand; only an
            // uncertain frame keeps the user's turn
            let apply = evidence;
            Some(Decision { orientation: d, apply })
        })
        .collect()
}

/// The run's decision for each frame whose own reading decides nothing, with its cue, as the
/// engine's CLI takes it (scan order is file order, the camera's or scanner's numbering):
/// - `strip` (D82, `edgeprint::continuous_strip_verdicts`, engine D88): the nearest frames before
///   and after it that decide (agreeing, at most six frames apart, every frame between them on the
///   same strip axis and shot at most 30 minutes after the one before; holes in view or not do not
///   matter);
/// - else `sitting` (D85, `edgeprint::sitting_verdicts`): frames scanned in a holder in one sitting
///   (consecutive, no holes, shot at most 30 minutes apart) share a mirror state when 2+ of them
///   decide and none disagrees; it fills the frames between them and up to six beyond.
fn strip_votes(
    s: &Session,
    frames: &[(Oriented, DevelopSettings, Turn)],
    axes: &[bool],
    sittings: &[Option<(bool, Option<i64>)>],
) -> Vec<Option<(bool, &'static str)>> {
    let paths: Vec<String> = frames.iter().map(|f| super::negative::scan_path(s, f.0.id).unwrap_or_default()).collect();
    let mut order: Vec<usize> = (0..frames.len()).collect();
    order.sort_by(|&a, &b| paths[a].cmp(&paths[b]));
    // the run as scanned: a frame of the folder that is not in the selection
    // (a missing number) is an unread frame between its neighbours, and where continuity is unknown
    // (another folder or name, no number) the run breaks, so frames that were not scanned together
    // never vote for each other
    let mut seq: Vec<Option<usize>> = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        if k > 0 {
            let gap = order.get(k - 1).map_or(BREAK, |&prev| frames_between(&paths[prev], &paths[i]));
            seq.extend(std::iter::repeat_n(None, gap));
        }
        seq.push(Some(i));
    }
    let reads: Vec<Option<FrameVote>> = (0..frames.len())
        .map(|i| {
            let own = frames.get(i)?.0.edge_print.as_ref()?.own_verdict();
            let sitting = sittings.get(i).copied().flatten();
            Some(FrameVote { horizontal: axes.get(i).copied().unwrap_or(true), own, holder: sitting.map(|s| s.0), taken: sitting.and_then(|s| s.1) })
        })
        .collect();
    run_votes(&seq, &reads)
}

/// What the run's votes need of one frame with an edge print: its strip axis, its own decision,
/// whether it was scanned in a holder (`None`: not known, an Edit Only frame) and when it was shot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameVote {
    pub horizontal: bool,
    pub own: Option<bool>,
    pub holder: Option<bool>,
    pub taken: Option<i64>,
}

/// The strip and sitting votes over the run as scanned (`seq`: frame indices into `reads` in scan
/// order, `None` an unread frame), as the engine's CLI takes them: a strip continues while the axis
/// holds and each frame was shot at most 30 minutes after the one before (engine D88: scans of
/// other days are other strips; a missing time ends it, as an unread frame does); holes coming into
/// or out of view do not end it (frames 0274-0279 of the test roll: one strip in a holder, holes clipped, none, in
/// view). → per frame index, the decision and its cue.
pub(crate) fn run_votes(seq: &[Option<usize>], reads: &[Option<FrameVote>]) -> Vec<Option<(bool, &'static str)>> {
    let read = |f: &Option<usize>| f.and_then(|i| reads.get(i).copied().flatten());
    let strips: Vec<Option<edgeprint::StripFrame>> =
        seq.iter().map(|f| read(f).map(|r| edgeprint::StripFrame { horizontal: r.horizontal, taken: r.taken, own: r.own })).collect();
    let sit: Vec<Option<edgeprint::Sitting>> =
        seq.iter().map(|f| read(f).and_then(|r| Some(edgeprint::Sitting { holder: r.holder?, taken: r.taken, own: r.own }))).collect();
    let mut out = vec![None; reads.len()];
    let strip = edgeprint::continuous_strip_verdicts(&strips);
    let sitting = edgeprint::sitting_verdicts(&sit);
    for ((f, a), b) in seq.iter().zip(strip).zip(sitting) {
        if let Some(slot) = f.and_then(|i| out.get_mut(i)) {
            *slot = a.map(|v| (v, "strip")).or(b.map(|v| (v, "sitting")));
        }
    }
    out
}

/// Unread frames that break a run whatever its span: more than a strip holds.
const BREAK: usize = edgeprint::STRIP_SPAN + 1;

/// The frames scanned between files `a` and `b` (in file order) that are not in the selection: the
/// numbers missing between them when both are in one folder and named alike with a trailing number
/// (DSC_0130.NEF, DSC_0131.NEF: none), else [`BREAK`] (continuity unknown).
fn frames_between(a: &str, b: &str) -> usize {
    fn parts(p: &str) -> Option<(&std::path::Path, String, u64, String)> {
        let path = std::path::Path::new(p);
        let stem = path.file_stem()?.to_str()?;
        let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (prefix, num) = stem.split_at(stem.len() - digits);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        Some((path.parent()?, prefix.to_string(), num.parse().ok()?, ext))
    }
    match (parts(a), parts(b)) {
        (Some((da, pa, na, ea)), Some((db, pb, nb, eb))) if da == db && pa == pb && ea == eb && nb > na => {
            usize::try_from(nb - na - 1).map_or(BREAK, |g| g.min(BREAK))
        }
        _ => BREAK,
    }
}

fn warning(code: &str, message: String) -> Warning {
    Warning { code: code.into(), file: None, message }
}

/// Auto Orient photos `ids` (`rotate`, `flip`, `roll_prior`): their new develop settings (only the changed ones)
/// and what was found, and per-photo errors. Nothing is committed.
pub(super) fn orient(
    s: &mut Session,
    ids: &[PhotoId],
    rotate: bool,
    flip: bool,
    roll_prior: bool,
    keep_manual: bool,
) -> (Vec<(PhotoId, DevelopSettings)>, Vec<Oriented>, Vec<Value>) {
    let mut errors = Vec::new();
    // 1: the edge print of every frame, and the scan's own orientation; a Negative or Positive is
    // read by the engine's own conversion (NC46), with its rotation as scanned
    let mut frames: Vec<(Oriented, DevelopSettings, Turn)> = Vec::new();
    let mut scanned: Vec<Option<Option<Orientation>>> = Vec::new();
    // what the holder-sitting vote needs of each frame (D85; frames read by the engine only)
    let mut sittings: Vec<Option<(bool, Option<i64>)>> = Vec::new();
    // whether the user had turned each frame (Rotate Left / Right, or an earlier Auto Orient)
    let mut user_turned: Vec<bool> = Vec::new();
    // whether the user last set each frame's orientation by hand (kept; still read for the votes)
    let mut kept: Vec<bool> = Vec::new();
    // each frame's strip axis (for the strip vote)
    let mut axes: Vec<bool> = Vec::new();
    // the frames, and the engine reads of the Negatives and Positives, made on worker threads
    // (NC48: each is a full-size decode and conversion, independent of the others)
    let mut wanted: Vec<(PhotoId, DevelopSettings)> = Vec::new();
    for &id in ids {
        let Some(d) = s.develop_of(id) else {
            errors.push(json!({"id": id.0, "error": "no such photo"}));
            continue;
        };
        let d = (*d).clone();
        if d.negative.is_none() {
            errors.push(json!({"id": id.0, "error": "not a film scan (develop.negative.convert first)"}));
            continue;
        }
        wanted.push((id, d));
    }
    let mut jobs = Vec::new();
    let mut job_of: Vec<Option<std::result::Result<usize, String>>> = Vec::new();
    for (id, d) in &wanted {
        job_of.push(stored_reference(d).then(|| {
            engine_job(s, *id, d, rotate, flip).map(|j| {
                jobs.push(j);
                jobs.len() - 1
            })
        }));
    }
    // a background run (NC48): one progress step per frame read, and Cancel stops the reads
    let progress = s.progress.clone();
    negmode::begin_batch();
    let read_one = |job: EngineJob| {
        if progress.as_ref().is_some_and(|pr| pr.cancelled()) {
            return Err(crate::negtask::CANCELLED.to_string());
        }
        let name = std::path::Path::new(&job.path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        // its memory first: the pool never holds more than the batch's budget
        let r = negmode::gated(negmode::batch_gate(), job.bytes, &name, || engine_read(job));
        if let Some(pr) = &progress {
            pr.step(&name);
        }
        r
    };
    let mut reads: Vec<Option<std::result::Result<(EngineRead, Turn), String>>> =
        negmode::par_map(jobs, negmode::batch_workers(), read_one).into_iter().map(Some).collect();
    for ((id, d), job) in wanted.into_iter().zip(job_of) {
        let mut o = Oriented { id, rotated: 0, flipped: false, orientation: None, edge_print: None, flip_cue: None, warnings: Vec::new() };
        let mut scan_turn = Turn::Normal;
        let mut axis = true;
        let mut by_engine = None;
        let mut sitting = None;
        if let Some(job) = job {
            let read = job.and_then(|i| reads.get_mut(i).and_then(Option::take).unwrap_or_else(|| Err("not read".into())));
            match read {
                Ok((e, t)) => {
                    scan_turn = t;
                    o.edge_print = e.edge_print;
                    axis = e.axis;
                    by_engine = Some(e.scanned);
                    sitting = Some((e.holder, e.taken));
                }
                Err(e) => {
                    errors.push(json!({"id": id.0, "error": e}));
                    continue;
                }
            }
        } else if flip {
            match edge_print(s, id, &d) {
                Ok((ep, t, a)) => {
                    o.edge_print = Some(ep);
                    scan_turn = t;
                    axis = a;
                }
                Err(e) => {
                    errors.push(json!({"id": id.0, "error": e}));
                    continue;
                }
            }
        } else if let Some(n) = d.negative.as_ref()
            && let Ok(scan) = scan_of(s, id, n)
        {
            scan_turn = scan.orientation;
        }
        user_turned.push(d.orientation.to_parts().1 % 4 != 0);
        let by_hand = keep_manual && hand_oriented(s, id);
        if by_hand {
            o.warnings.push(warning("orientation_kept", "orientation set by hand (Rotate or Flip): left as it is".into()));
        }
        kept.push(by_hand);
        axes.push(axis);
        scanned.push(by_engine);
        sittings.push(sitting);
        frames.push((o, d, scan_turn));
    }
    // 2: flip, by the engine's order of evidence (D82)
    if flip {
        let strips = strip_votes(s, &frames, &axes, &sittings);
        for (i, ((o, d, scan), strip)) in frames.iter_mut().zip(strips).enumerate() {
            if kept.get(i).copied().unwrap_or(false) {
                continue;
            }
            let own = o.edge_print.as_ref();
            let text = own.and_then(EdgePrint::text_verdict).map(|v| (v, "text"));
            let strong = own.and_then(|e| e.verdict(edgeprint::STRONG_VOTES)).map(|v| (v, "glyphs"));
            // words in the picture (D84), read by the engine when the edge print decided nothing
            let scene = own.and_then(EdgePrint::scene_verdict).map(|v| (v, "scene"));
            let weak = own.and_then(|e| e.verdict(edgeprint::MIN_VOTES)).map(|v| (v, "glyphs-weak"));
            match text.or(strong).or(scene).or(strip).or(weak) {
                Some((mirrored, cue)) => {
                    o.flip_cue = Some(cue);
                    if display_parts(*scan, d).0 != mirrored {
                        let f = d.orientation.flipped_h();
                        reorient(d, f);
                        o.flipped = true;
                    }
                }
                None => o.warnings.push(warning("flip_unknown", "no readable edge print: not flipped".into())),
            }
        }
    }
    // 3: rotate. A film scan is decided on the scan as stored (with the flip), not on top of the
    // camera's orientation tag (F69), by the engine's own reading (NC46); anything else is detected
    // on its display after the flip.
    if rotate {
        let mut found = Vec::new();
        let mut bases = Vec::new();
        for (i, (o, d, scan)) in frames.iter().enumerate() {
            let stored = stored_reference(d);
            let basis = if stored { with_display(d, *scan, (display_parts(*scan, d).0, 0)) } else { d.clone() };
            let parts = display_parts(*scan, &basis);
            // the engine's decision on the frame as scanned, mirrored when the basis is
            if let Some(Some(r)) = scanned.get(i) {
                found.push((r.clone().map(|r| if parts.0 { mirrored(r) } else { r }), parts));
                bases.push((basis, stored));
                continue;
            }
            match detect(s, o.id, &basis) {
                Ok(r) => found.push((Some(r), parts)),
                Err(e) => {
                    errors.push(json!({"id": o.id.0, "error": format!("auto rotate: {e}")}));
                    found.push((None, parts));
                }
            }
            bases.push((basis, stored));
        }
        let decided = decide(&found, roll_prior);
        for (i, ((o, d, scan), r)) in frames.iter_mut().zip(decided).enumerate() {
            let Some(decision) = r else { continue };
            let Some((basis, stored)) = bases.get(i) else { continue };
            if kept.get(i).copied().unwrap_or(false) {
                o.orientation = Some(decision.orientation);
                continue;
            }
            let before = display_parts(*scan, d);
            if let Some(t) = settle(basis, &decision, *stored, user_turned.get(i).copied().unwrap_or(false)) {
                *d = t;
            }
            o.rotated = ccw_between(before, display_parts(*scan, d));
            let r = decision.orientation;
            if !r.confident() {
                o.warnings.push(warning(
                    "orientation_uncertain",
                    if decision.apply {
                        format!(
                            "orientation uncertain: the selection's majority ({} degrees) used, where the frame's own faces allow it",
                            r.rotate_ccw
                        )
                    } else if o.rotated != 0 {
                        "orientation uncertain: shown as the scan is stored (a film scan's camera orientation tag is not used)".into()
                    } else {
                        "orientation uncertain: left as it is".into()
                    },
                ));
            }
            o.orientation = Some(r);
        }
    }
    let mut changed = Vec::new();
    let mut done = Vec::new();
    for (o, d, _) in frames {
        if o.rotated != 0 || o.flipped {
            changed.push((o.id, d));
        }
        done.push(o);
    }
    (changed, done, errors)
}

/// Auto Orient `ids` and commit the changes as one step labelled `label`; with `merge`, merged into
/// the step just before it (Convert, Batch Crop + WB). → the per-photo reports and errors.
pub(super) fn orient_and_commit(
    s: &mut Session,
    ids: &[PhotoId],
    rotate: bool,
    flip: bool,
    roll_prior: bool,
    keep_manual: bool,
    merge: Option<&str>,
) -> Result<(Vec<Oriented>, Vec<Value>)> {
    let (changed, done, errors) = orient(s, ids, rotate, flip, roll_prior, keep_manual);
    let mut ops = Vec::new();
    for (id, d) in changed {
        ops.extend(s.develop_op(id, d, "Auto Orient"));
    }
    if !ops.is_empty() {
        s.commit("Auto Orient", Op::Batch { ops })?;
        if let Some(label) = merge {
            s.merge_undo(2, label);
        }
    }
    Ok((done, errors))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "develop.negative.autoOrient",
        "Auto Orient",
        ["Photo", "Negative"],
        None,
        "{ids?, rotate?: bool (default true: turn each frame upright by its faces), rollPrior?: bool (default false: the selection's majority breaks the tie on an unconfident frame, only where the frame's own faces allow that rotation; a frame without its own evidence is never turned), flip?: bool (default true: mirror a frame whose edge print reads mirrored), keepManual?: bool (default true: a frame whose orientation was last set by hand is left as it is; false re-decides it)} — the engine's auto rotate (faces' landmarks and bodies' keypoints first, D83) and auto flip (edge print read as text, then glyphs, then words in the picture, then the frame's strip or holder sitting in file order, D82/D84/D85) on converted film scans, set as NegCraft's orientation (Rotate and Flip still edit it; the crop turns with the photo). A Negative or Positive is turned from the scan as stored, not from the camera's orientation tag; an uncertain one shows the scan as stored unless the user had turned it, other uncertain frames are left as they are; both are flagged (orientation_uncertain, flip_unknown). A frame whose orientation was last set by hand (Rotate or Flip) is kept as it is (orientation_kept) unless keepManual is false. One undo step → {done: [{id, rotated: degrees counter-clockwise, flipped, orientation: {rotate_ccw (from the stored scan for a Negative or Positive), confidence, cue, faces}, edgePrint: {glyphs, votes, mirrored, correct, text: [as drawn, turned, mirrored, mirrored-turned]}, flipCue: text | glyphs | scene (words in the picture) | strip | sitting (frames scanned in one holder sitting) | glyphs-weak | null, warnings}], errors: [{id, error}]}",
        has_selection,
        |s, p| {
            let c = "develop.negative.autoOrient";
            let rotate = bool_or(p, "rotate", true);
            let flip = bool_or(p, "flip", true);
            if !rotate && !flip {
                return Err(bad(c, "nothing to do: rotate and flip are both off"));
            }
            let ids = s.targets(p);
            // a background run (NC49): one progress step per frame read
            if let Some(pr) = &s.progress {
                pr.plan(ids.len());
            }
            let (done, errors) = orient_and_commit(s, &ids, rotate, flip, bool_or(p, "rollPrior", false), bool_or(p, "keepManual", true), None)?;
            if s.progress.as_ref().is_some_and(|pr| pr.cancelled()) {
                return Err(bad(c, crate::negtask::CANCELLED));
            }
            if done.is_empty() {
                let why = errors.first().and_then(|e| e["error"].as_str()).unwrap_or("no converted film scan").to_string();
                return Err(bad(c, why));
            }
            Ok(json!({"done": done.iter().map(Oriented::report).collect::<Vec<_>>(), "errors": errors}))
        }
    )]
}
