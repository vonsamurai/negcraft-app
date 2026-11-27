//! NegCraft fork (NC48): Batch Crop + WB off the app's thread. The command
//! decodes and converts every frame (minutes on a roll), so the app runs it as a background task:
//! [`Session::neg_batch_job`] takes what the batch reads (the catalog, the selection, the engine's
//! folder) on the app's thread; [`BatchJob::run`] runs the command on a session of its own on a
//! worker thread (frames in parallel, as the command does), reporting progress and stopping when
//! cancelled; [`Session::commit_neg_batch`] applies its result on the app's thread as one undo step.
//! The command itself (CLI, MCP, the control channel) is unchanged and synchronous.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use lightcraft_catalog::{Catalog, HistoryStep, Op, PhotoId};
use lightcraft_develop::DevelopSettings;
use serde_json::{Value, json};

use crate::{EngineError, Result, Selection, Session};

/// Batch Crop + WB, the main command a [`BatchJob`] runs.
pub const BATCH: &str = "develop.negative.batchCropWb";
/// Auto Orient, run on its own.
pub const ORIENT: &str = "develop.negative.autoOrient";

/// The commands that run as background jobs, with their undo step's label.
fn label_of(command: &str) -> Option<&'static str> {
    match command {
        BATCH => Some("Batch Crop + WB"),
        ORIENT => Some("Auto Orient"),
        _ => None,
    }
}

/// A new library generation (process-wide, so two libraries never share one): a session takes one
/// each time it loads a catalog, whose photo ids start again from 1.
pub(crate) fn next_library_gen() -> u64 {
    static GEN: AtomicU64 = AtomicU64::new(1);
    GEN.fetch_add(1, Ordering::Relaxed)
}

/// Progress of a background batch, shared by the worker and the app: steps done of the total, the
/// file in progress, and the Cancel button.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub done: Arc<AtomicUsize>,
    pub total: Arc<AtomicUsize>,
    pub current: Arc<Mutex<String>>,
    pub cancel: Arc<AtomicBool>,
}

impl Progress {
    /// Whether Cancel was pressed.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// One step done, on `name`.
    pub fn step(&self, name: &str) {
        self.done.fetch_add(1, Ordering::Relaxed);
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = name.to_string();
    }

    /// Add `n` steps to the total.
    pub fn plan(&self, n: usize) {
        self.total.fetch_add(n, Ordering::Relaxed);
    }

    /// `(done, total, current)`.
    pub fn now(&self) -> (usize, usize, String) {
        let cur = self.current.lock().unwrap_or_else(PoisonError::into_inner).clone();
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed), cur)
    }
}

/// The error of a cancelled batch.
pub const CANCELLED: &str = "cancelled";

/// The error of a commit while a slider (or another interaction) is held: try again once it ends.
pub const BUSY: &str = "an edit is in progress: the batch is applied when it ends";

/// What a background batch needs, owned (no session): built on the app's thread.
pub struct BatchJob {
    command: &'static str,
    catalog: Catalog,
    selection: Selection,
    negative_home: Option<std::path::PathBuf>,
    params: Value,
    targets: Vec<PhotoId>,
    progress: Progress,
    library: LibraryKey,
}

/// Which library a job's photo ids belong to: the session's library generation and the library's
/// folder (ids start again from 1 in every catalog).
#[derive(Clone, Debug, PartialEq, Eq)]
struct LibraryKey(u64, Option<std::path::PathBuf>);

/// One photo the batch changed: its settings when the batch started and after it, and the
/// history steps the batch added.
pub struct BatchPhoto {
    pub id: PhotoId,
    pub before: Arc<DevelopSettings>,
    pub after: Arc<DevelopSettings>,
    pub steps: Vec<HistoryStep>,
}

/// A finished batch: the command's report and the photos it changed.
pub struct BatchOutcome {
    command: &'static str,
    library: LibraryKey,
    pub result: Value,
    pub photos: Vec<BatchPhoto>,
}

impl Session {
    fn library_key(&self) -> LibraryKey {
        LibraryKey(self.library_gen, self.library.as_ref().map(|l| l.dir.clone()))
    }

    /// The batch `params` would run now, for [`BatchJob::run`] on another thread; `progress` is
    /// the app's handle on it.
    pub fn neg_batch_job(&self, params: &Value, progress: Progress) -> Result<BatchJob> {
        self.neg_job(BATCH, params, progress)
    }

    /// Command `command` ([`BATCH`] or [`ORIENT`]) with `params` as a background job.
    pub fn neg_job(&self, command: &str, params: &Value, progress: Progress) -> Result<BatchJob> {
        let command = match command {
            BATCH => BATCH,
            ORIENT => ORIENT,
            other => return Err(EngineError::Other(format!("`{other}` does not run as a background job"))),
        };
        let spec = crate::cmd::find_command(command).ok_or_else(|| EngineError::UnknownCommand(command.into()))?;
        (spec.enabled)(self).map_err(|why| EngineError::Disabled(command.into(), why))?;
        let targets = self.targets(params);
        let mut params = if params.is_object() { params.clone() } else { json!({}) };
        params["ids"] = json!(targets.iter().map(|i| i.0).collect::<Vec<_>>());
        Ok(BatchJob {
            command,
            catalog: self.catalog.clone(),
            selection: self.selection.clone(),
            negative_home: self.negative_home.clone(),
            params,
            targets,
            progress,
            library: self.library_key(),
        })
    }

    /// Whether a finished job can be applied now: no slider or other interaction is held (a commit inside one would be taken back by its end and its undo step).
    pub fn neg_job_ready(&self) -> bool {
        self.interaction.is_none()
    }

    /// Apply a finished job as one undo step (its command's label), with the history steps it
    /// made. Refused ([`BUSY`]) while an interaction is held, and when the library changed since
    /// the job started (another catalog's photo ids are not these). A photo whose settings changed
    /// while the job ran (an edit meanwhile) is left as it is and listed in `skipped`. → the
    /// command's report with `skipped: [id]`.
    pub fn commit_neg_batch(&mut self, out: BatchOutcome) -> Result<Value> {
        if !self.neg_job_ready() {
            return Err(EngineError::Other(BUSY.into()));
        }
        let BatchOutcome { command, library, mut result, photos } = out;
        if library != self.library_key() {
            return Err(EngineError::Other("the library changed while the batch ran: its results were dropped".into()));
        }
        let label = label_of(command).unwrap_or("Batch Crop + WB");
        let mut skipped = Vec::new();
        let edited = (self.clock)();
        let mut ops = Vec::new();
        for p in photos {
            let Some(now) = self.develop_of(p.id) else {
                skipped.push(p.id.0);
                continue;
            };
            if *now != *p.before {
                skipped.push(p.id.0);
                continue;
            }
            ops.push(Op::SetDevelop { id: p.id, settings: p.after, label: label.into(), edited: Some(edited.clone()) });
            ops.extend(p.steps.into_iter().map(|step| Op::PushHistory { id: p.id, step }));
        }
        if !ops.is_empty() {
            self.execute_fn(command, |s| s.commit(label, Op::Batch { ops }).map(|_| Value::Null))?;
        }
        result["skipped"] = json!(skipped);
        Ok(result)
    }
}

impl BatchJob {
    /// The frames the batch will do.
    pub fn len(&self) -> usize {
        self.targets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    /// Run the job's command on a session of its own (call on a worker thread). Nothing is written
    /// to the library or to sidecars here; [`Session::commit_neg_batch`] does that on the app's
    /// thread. The photos' history is kept (a preset switch reads it); the steps the
    /// command adds are returned.
    pub fn run(self) -> std::result::Result<BatchOutcome, String> {
        let BatchJob { command, catalog, selection, negative_home, params, targets, progress, library } = self;
        let mut s = Session::new().with_fs();
        s.catalog = catalog;
        s.selection = selection;
        s.negative_home = negative_home;
        let before: Vec<(PhotoId, Arc<DevelopSettings>, Option<Arc<DevelopSettings>>, usize)> = targets
            .iter()
            .filter_map(|&id| {
                let p = s.catalog.photo(id)?;
                Some((id, p.develop.clone(), p.history.last().map(|h| h.settings.clone()), p.history.len()))
            })
            .collect();
        s.progress = Some(progress.clone());
        let result = s.execute(command, &params).map_err(|e| e.to_string());
        if progress.cancelled() {
            return Err(CANCELLED.into());
        }
        let result = result?;
        let photos = before
            .into_iter()
            .filter_map(|(id, before, last, len)| {
                let p = s.catalog.photo(id)?;
                (p.develop != before).then(|| BatchPhoto { id, before, after: p.develop.clone(), steps: new_steps(&p.history, last.as_ref(), len) })
            })
            .collect();
        Ok(BatchOutcome { command, library, result, photos })
    }
}

/// The steps of `history` after the one that was last (`last`, by identity) when the job started
/// (`len` steps then): the history is capped, so its oldest steps may have gone.
fn new_steps(history: &[HistoryStep], last: Option<&Arc<DevelopSettings>>, len: usize) -> Vec<HistoryStep> {
    match last {
        None => history.to_vec(),
        Some(l) => match history.iter().rposition(|h| Arc::ptr_eq(&h.settings, l)) {
            Some(i) => history.get(i + 1..).unwrap_or_default().to_vec(),
            None => history.get(len..).unwrap_or_default().to_vec(),
        },
    }
}
