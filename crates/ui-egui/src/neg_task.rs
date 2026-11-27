//! NegCraft fork (NC48, NC49): Batch Crop + WB (⌘⇧B, the menu, the
//! Negative panel) and Auto Orient (the panel's button, the menu) run in the background so the
//! window stays responsive: the engine's job ([`lightcraft_engine::negtask`]) decodes, converts and
//! orients the frames on a worker thread, a progress panel shows the count with a Cancel button,
//! and the result is applied here, on the app's thread, as one undo step. A photo edited while the
//! job ran is left as the user made it; a result is held while a slider is dragged and applied when
//! it is let go; Cancel, even after the worker's last frame, changes nothing; a result from another
//! library is dropped. On the web (no threads) the command runs synchronously as before. The
//! command run by id (control channel, MCP, CLI) stays synchronous: an agent gets the result in its
//! reply.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};

use egui::Align2;
use lightcraft_engine::negtask::{BATCH, BatchOutcome, CANCELLED, ORIENT, Progress};
use serde_json::{Value, json};

use crate::LightcraftApp;
use crate::theme::Tokens;

pub struct NegBatchTask {
    /// The command running ([`BATCH`] or [`ORIENT`]).
    pub command: &'static str,
    pub progress: Progress,
    rx: Receiver<Result<BatchOutcome, String>>,
    /// A finished result waiting for an interaction (a slider held) to end.
    ready: Option<BatchOutcome>,
    /// Set by the worker once its result is sent (tests wait on it instead of sleeping).
    pub sent: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl NegBatchTask {
    /// `{command, total, done, current, cancelled, waiting}` for `ui.inspect`.
    pub fn status(&self) -> Value {
        let (done, total, current) = self.progress.now();
        json!({"command": self.command, "total": total, "done": done, "current": current, "cancelled": self.progress.cancelled(), "waiting": self.ready.is_some()})
    }
}

fn title(command: &str) -> &'static str {
    if command == ORIENT { "Auto Orient" } else { "Batch Crop + WB" }
}

/// Start Batch Crop + WB with `params` in the background (`Ok(None)`), or run it here and return its
/// report where there are no threads (web).
pub fn start(app: &mut LightcraftApp, params: Value) -> Result<Option<Value>, String> {
    start_command(app, BATCH, params)
}

/// Start `command` ([`BATCH`] or [`ORIENT`]) with `params` in the background.
pub fn start_command(app: &mut LightcraftApp, command: &'static str, params: Value) -> Result<Option<Value>, String> {
    if let Some(t) = &app.neg_batch {
        return Err(format!("{} is already running", title(t.command)));
    }
    spawn(app, command, params)
}

#[cfg(target_arch = "wasm32")]
fn spawn(app: &mut LightcraftApp, command: &'static str, params: Value) -> Result<Option<Value>, String> {
    app.run(command, params).map(Some)
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(app: &mut LightcraftApp, command: &'static str, params: Value) -> Result<Option<Value>, String> {
    let progress = Progress::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let job = app.session.neg_job(command, &params, progress.clone()).map_err(|e| e.to_string())?;
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = sent.clone();
    if job.is_empty() {
        return Err("no photo selected".into());
    }
    std::thread::Builder::new()
        .name("negative-batch".into())
        .spawn(move || {
            // a panic in the batch is its error, never the app's
            let r = lightcraft_engine::guard::catch(title(command), || job.run()).unwrap_or_else(Err);
            let _ = tx.send(r);
            flag.store(true, Ordering::Release);
        })
        .map_err(|e| e.to_string())?;
    app.neg_batch = Some(NegBatchTask { command, progress, rx, ready: None, sent });
    Ok(None)
}

/// Per frame: draw the progress panel; when the job finishes, apply it (one undo step) and say what
/// it did.
pub fn poll(app: &mut LightcraftApp, ctx: &egui::Context) {
    let Some(task) = app.neg_batch.as_mut() else { return };
    let command = task.command;
    let received = match task.ready.take() {
        Some(out) => Some(Ok(out)),
        None => match task.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(String::new())),
        },
    };
    match received {
        // Cancel pressed after the worker's last check still wins
        Some(Ok(_)) | Some(Err(_)) if task.progress.cancelled() => {
            app.neg_batch = None;
            app.last_neg_batch = Some(json!({"cancelled": true}));
            app.toast(ctx, format!("{} cancelled: nothing changed", title(command)));
        }
        // not inside a slider drag; applied once it ends
        Some(Ok(out)) if !app.session.neg_job_ready() => {
            task.ready = Some(out);
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        Some(Ok(out)) => {
            app.neg_batch = None;
            match app.session.commit_neg_batch(out) {
                Ok(report) => {
                    app.last_neg_batch = Some(report.clone());
                    if command == ORIENT {
                        crate::panels::negative::orient_done(app, ctx, &report);
                    } else {
                        crate::panels::negative::batch_done(app, ctx, &report);
                    }
                }
                Err(e) => {
                    app.last_neg_batch = Some(json!({"error": e.to_string()}));
                    app.toast_error(ctx, e.to_string());
                }
            }
        }
        Some(Err(e)) => {
            app.neg_batch = None;
            if e == CANCELLED {
                app.last_neg_batch = Some(json!({"cancelled": true}));
                app.toast(ctx, format!("{} cancelled: nothing changed", title(command)));
            } else if e.is_empty() {
                app.toast(ctx, format!("{} stopped unexpectedly: nothing changed", title(command)));
            } else {
                app.last_neg_batch = Some(json!({"error": e}));
                app.toast_error(ctx, e);
            }
        }
        None => {
            let (done, total, current) = task.progress.now();
            let cancel = task.progress.cancel.clone();
            let t = Tokens::get(ctx);
            egui::Window::new(crate::i18n::tr(title(command)))
                .title_bar(false)
                .resizable(false)
                .anchor(Align2::LEFT_BOTTOM, [16.0, -128.0])
                .fixed_size([300.0, 64.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("{}: {} of {total}", title(command), done.min(total))).color(t.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let stopping = cancel.load(Ordering::Relaxed);
                            if crate::widgets::text_button(ui, "negBatchCancel", if stopping { "Stopping…" } else { "Cancel" }, false).clicked() {
                                cancel.store(true, Ordering::Relaxed);
                            }
                        });
                    });
                    ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).desired_width(280.0));
                    ui.label(egui::RichText::new(current).size(11.0).color(t.text_dim));
                });
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}
