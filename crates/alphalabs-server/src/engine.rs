//! Simulation engine: the core loop that turns a queued lab task into a
//! real BRAIN simulation and back into a stored result.
//!
//! Flow per task: expand the expression (template `$variables` are resolved
//! first — a raw `$var` is never sent), `POST /simulations`, keep the id
//! from the `Location` header, poll `GET /simulations/{id}` honouring
//! `Retry-After` with backoff until COMPLETE/ERROR or a timeout cap, then
//! fetch the resulting alpha's metrics, persist simulation + result rows in
//! SQLite, and move the task to complete/failed/cancelled with timestamps.
//!
//! A bounded number of simulations run at once (configurable, default 3).
//! When BRAIN's quota headers say nothing is left, dispatch pauses and
//! tasks wait instead of failing. Every state change is broadcast on the
//! WebSocket topics the frontend already listens to (`simulations`,
//! `tasks`, `studies`, `sync`, `session`).

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, broadcast};

use crate::{AppState, brain::client::BrainHttpResponse, now_iso_utc, save_json_vec};

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Simulations allowed in flight at once.
    pub concurrency: usize,
    /// Hard cap on polling one simulation before it is failed as timed out.
    pub timeout: Duration,
    /// First poll delay when BRAIN sends no `Retry-After`.
    pub poll_interval: Duration,
    /// Ceiling for poll backoff.
    pub max_poll_interval: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            concurrency: 3,
            timeout: Duration::from_secs(30 * 60),
            poll_interval: Duration::from_secs(5),
            max_poll_interval: Duration::from_secs(60),
        }
    }
}

impl EngineConfig {
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Some(v) = std::env::var("ALPHALAB_SIM_CONCURRENCY")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
        {
            cfg.concurrency = v.clamp(1, 16);
        }
        if let Some(v) = std::env::var("ALPHALAB_SIM_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            cfg.timeout = Duration::from_secs(v.clamp(30, 6 * 3600));
        }
        if let Some(v) = std::env::var("ALPHALAB_SIM_POLL_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            cfg.poll_interval = Duration::from_secs(v.clamp(1, 120));
        }
        cfg
    }
}

#[derive(Debug, Clone)]
struct ActiveSim {
    record_id: i64,
    task_id: u64,
    lab: String,
    task_name: String,
    platform_id: Option<String>,
    expression: String,
    settings: Value,
    created_at: String,
    submitted_at: Option<String>,
    started_epoch: i64,
    progress: Option<f64>,
    platform_status: Option<String>,
    message: Option<String>,
    cancel: Arc<AtomicBool>,
}

enum RunOutcome {
    Complete { alpha_id: String, metrics: Value },
    Failed { message: String },
    Quota { secs: u64 },
    Cancelled,
}

pub struct Engine {
    config: EngineConfig,
    events: broadcast::Sender<Value>,
    slots: Arc<Semaphore>,
    active: Mutex<HashMap<i64, ActiveSim>>,
    /// Serializes dispatch scans so two callers cannot claim the same task.
    dispatch_lock: Mutex<()>,
    quota_pause: Mutex<Option<(tokio::time::Instant, String)>>,
    started_at: String,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            slots: Arc::new(Semaphore::new(config.concurrency.max(1))),
            config,
            events,
            active: Mutex::new(HashMap::new()),
            dispatch_lock: Mutex::new(()),
            quota_pause: Mutex::new(None),
            started_at: now_iso_utc(),
        }
    }

    pub fn from_env() -> Self {
        Self::new(EngineConfig::from_env())
    }

    pub fn concurrency(&self) -> usize {
        self.config.concurrency
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    /// Broadcast one `{topic, payload}` envelope to every WebSocket client.
    pub fn emit(&self, topic: &str, payload: Value) {
        let _ = self
            .events
            .send(json!({ "topic": topic, "payload": payload }));
    }

    // ------------------------------------------------------------------
    // Queue dispatch
    // ------------------------------------------------------------------

    /// Claim queued/waiting tasks up to the free slots and spawn a worker
    /// for each. Tasks that cannot run yet (no slot, quota exhausted, not
    /// signed in) stay queued/waiting with an honest message — nothing is
    /// marked running unless a worker actually owns it.
    pub fn dispatch<'a>(
        self: &'a Arc<Self>,
        state: &'a Arc<AppState>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let _guard = self.dispatch_lock.lock().await;
            let signed_in = *state.signed_in.read().await;
            let quota = state.brain.quota().await;
            let quota_remaining = quota.effective_remaining();
            let paused = self.quota_pause_remaining().await;

            let free = self.slots.available_permits();
            let (claim, waiting) = {
                let tasks = state.lab_tasks.read().await;
                plan_dispatch(&tasks, free, signed_in, quota_remaining, paused.is_some())
            };

            if !waiting.is_empty() {
                let reason = if !signed_in {
                    "Waiting: sign in to BRAIN to dispatch simulations".to_string()
                } else if let Some((secs, why)) = &paused {
                    format!("Waiting: {why} (retrying in about {secs}s)")
                } else if quota_remaining == Some(0) {
                    "Waiting: BRAIN simulation quota exhausted for today".to_string()
                } else {
                    "Waiting for a free simulation slot".to_string()
                };
                self.mark_waiting(state, &waiting, &reason).await;
                if signed_in && (paused.is_some() || quota_remaining == Some(0)) {
                    let delay = paused
                        .as_ref()
                        .map(|(secs, _)| *secs)
                        .or_else(|| quota.reset_secs.map(|s| s.clamp(30, 3600) as u64))
                        .unwrap_or(300);
                    self.schedule_redispatch(state, delay);
                }
            }

            for task_id in claim {
                let Ok(permit) = self.slots.clone().try_acquire_owned() else {
                    break;
                };
                if !self.claim_task(state, task_id).await {
                    drop(permit);
                    continue;
                }
                let engine = self.clone();
                let st = state.clone();
                tokio::spawn(async move {
                    engine.run_task(&st, task_id, None, permit).await;
                    engine.dispatch(&st).await;
                });
            }
            self.emit_state(state).await;
        })
    }

    fn schedule_redispatch(self: &Arc<Self>, state: &Arc<AppState>, delay_secs: u64) {
        let engine = self.clone();
        let st = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(delay_secs.clamp(5, 3600))).await;
            engine.dispatch(&st).await;
        });
    }

    async fn quota_pause_remaining(&self) -> Option<(u64, String)> {
        let guard = self.quota_pause.lock().await;
        guard.as_ref().and_then(|(until, why)| {
            let now = tokio::time::Instant::now();
            (*until > now).then(|| ((*until - now).as_secs().max(1), why.clone()))
        })
    }

    async fn set_quota_pause(&self, secs: u64, why: String) {
        *self.quota_pause.lock().await = Some((
            tokio::time::Instant::now() + Duration::from_secs(secs.clamp(5, 3600)),
            why,
        ));
    }

    async fn claim_task(&self, state: &Arc<AppState>, task_id: u64) -> bool {
        let mut tasks = state.lab_tasks.write().await;
        let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(task_id)) else {
            return false;
        };
        if !matches!(task["status"].as_str(), Some("queued" | "waiting")) {
            return false;
        }
        task["status"] = json!("running");
        task["running"] = json!(1);
        let total = task_runs(task).len() as u64;
        let done = task["simulated"].as_u64().unwrap_or(0) + task["failed"].as_u64().unwrap_or(0);
        task["queued"] = json!(total.saturating_sub(done).saturating_sub(1));
        task["startedAt"] = json!(now_iso_utc());
        task["finishedAt"] = Value::Null;
        task["error"] = Value::Null;
        task["message"] = json!("Submitting simulation to BRAIN");
        save_json_vec("lab_tasks.json", &tasks);
        true
    }

    async fn mark_waiting(&self, state: &Arc<AppState>, ids: &[u64], reason: &str) {
        let mut tasks = state.lab_tasks.write().await;
        let mut changed = false;
        for task in tasks.iter_mut() {
            if task["id"].as_u64().is_some_and(|id| ids.contains(&id))
                && matches!(task["status"].as_str(), Some("queued" | "waiting"))
                && (task["status"].as_str() != Some("waiting")
                    || task["message"].as_str() != Some(reason))
            {
                task["status"] = json!("waiting");
                task["message"] = json!(reason);
                changed = true;
            }
        }
        if changed {
            save_json_vec("lab_tasks.json", &tasks);
        }
    }

    // ------------------------------------------------------------------
    // Worker: submit -> poll -> fetch result -> persist
    // ------------------------------------------------------------------

    /// Run one claimed task: every generated run in its set, sequentially
    /// in this slot, honouring the task target. Progress counts
    /// (simulated/failed/queued, best-by-objective) update after each
    /// simulation, so a 50-simulation lab task is 50 real BRAIN sims.
    /// `resume` carries a BRAIN platform id from a previous process run:
    /// polling that run continues without resubmitting (and without
    /// spending quota twice); later runs submit normally.
    async fn run_task(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        task_id: u64,
        resume: Option<(i64, String)>,
        _permit: OwnedSemaphorePermit,
    ) {
        let Some(task) = self.task_snapshot(state, task_id).await else {
            return;
        };
        let runs = task_runs(&task);
        if runs.is_empty() {
            self.finish_task(
                state,
                task_id,
                "failed",
                "Task has no expression to simulate yet (this lab generated no runs)",
                None,
                None,
            )
            .await;
            return;
        }
        let target = task["target"]
            .as_u64()
            .map(|t| (t as usize).clamp(1, runs.len()))
            .unwrap_or(runs.len());
        let start_index = (task["runIndex"].as_u64().unwrap_or(0) as usize).min(target);
        let mut resume = resume.or_else(|| {
            match (
                task["simulationId"].as_i64(),
                task["platformSimulationId"].as_str(),
            ) {
                (Some(record_id), Some(platform_id)) if !platform_id.is_empty() => {
                    Some((record_id, platform_id.to_string()))
                }
                _ => None,
            }
        });
        let mut last_error: Option<String> = None;
        for (offset, run) in runs[start_index..target].iter().enumerate() {
            let index = start_index + offset;
            // Stop/pause between runs: never submit another simulation
            // for a task the user has settled.
            if let Some(current) = self.task_snapshot(state, task_id).await {
                match current["status"].as_str() {
                    Some("cancelled") => return,
                    Some("paused") => {
                        self.update_task(state, task_id, |t| {
                            t["running"] = json!(0);
                            t["runIndex"] = json!(index);
                        })
                        .await;
                        self.emit_state(state).await;
                        return;
                    }
                    _ => {}
                }
            }
            let run = run.clone();
            let outcome = self
                .run_one(state, task_id, &run, index, target, resume.take())
                .await;
            match outcome {
                RunOutcome::Complete { alpha_id, metrics } => {
                    let run_for_apply = run.clone();
                    self.update_task(state, task_id, |t| {
                        apply_run_result(t, &run_for_apply, Some(&alpha_id), Some(&metrics), None);
                        t["runIndex"] = json!(index + 1);
                        t["simulationId"] = Value::Null;
                        t["platformSimulationId"] = Value::Null;
                        t["message"] = json!(format!(
                            "Simulated {}/{} (latest alpha {alpha_id})",
                            t["simulated"].as_u64().unwrap_or(0)
                                + t["failed"].as_u64().unwrap_or(0),
                            target
                        ));
                    })
                    .await;
                }
                RunOutcome::Failed { message } => {
                    last_error = Some(message.clone());
                    let run_for_apply = run.clone();
                    self.update_task(state, task_id, |t| {
                        apply_run_result(t, &run_for_apply, None, None, Some(&message));
                        t["runIndex"] = json!(index + 1);
                        t["simulationId"] = Value::Null;
                        t["platformSimulationId"] = Value::Null;
                        t["message"] = json!(format!(
                            "Simulated {}/{} (last failure: {message})",
                            t["simulated"].as_u64().unwrap_or(0)
                                + t["failed"].as_u64().unwrap_or(0),
                            target
                        ));
                    })
                    .await;
                }
                RunOutcome::Quota { secs } => {
                    // Progress so far is kept; dispatch resumes this run.
                    self.update_task(state, task_id, |t| {
                        t["runIndex"] = json!(index);
                        t["simulationId"] = Value::Null;
                        t["platformSimulationId"] = Value::Null;
                    })
                    .await;
                    self.requeue_task(
                        state,
                        task_id,
                        &format!("Waiting: BRAIN quota exhausted, retrying in about {secs}s"),
                    )
                    .await;
                    self.schedule_redispatch(state, secs);
                    self.emit_state(state).await;
                    return;
                }
                RunOutcome::Cancelled => {
                    self.finish_task(state, task_id, "cancelled", "Cancelled", None, None)
                        .await;
                    return;
                }
            }
            self.emit_state(state).await;
        }
        let final_task = self.task_snapshot(state, task_id).await;
        let simulated = final_task
            .as_ref()
            .and_then(|t| t["simulated"].as_u64())
            .unwrap_or(0);
        let failed = final_task
            .as_ref()
            .and_then(|t| t["failed"].as_u64())
            .unwrap_or(0);
        if simulated > 0 {
            let best = final_task
                .as_ref()
                .and_then(|t| t["best"]["alphaId"].as_str().map(str::to_string));
            let note = format!(
                "Complete: {simulated} simulated, {failed} failed{}",
                best.map(|id| format!("; best alpha {id}"))
                    .unwrap_or_default()
            );
            self.finish_task(state, task_id, "complete", &note, None, None)
                .await;
        } else {
            let note =
                last_error.unwrap_or_else(|| "Every simulation in this task failed".to_string());
            self.finish_task(state, task_id, "failed", &note, None, None)
                .await;
        }
    }

    /// Submit + poll a single run of a task.
    async fn run_one(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        task_id: u64,
        run: &Value,
        index: usize,
        target: usize,
        resume: Option<(i64, String)>,
    ) -> RunOutcome {
        let Some(task) = self.task_snapshot(state, task_id).await else {
            return RunOutcome::Cancelled;
        };
        let settings = simulation_settings_for(&task, run);
        let (record_id, platform_id, expression) = match resume {
            Some((record_id, platform_id)) => {
                let expr = run["expression"].as_str().unwrap_or_default().to_string();
                (record_id, Some(platform_id), expr)
            }
            None => {
                let fields = state.brain_fields.read().await.clone();
                let expression = match resolve_run_expression(run, &task, &fields) {
                    Ok(expr) => expr,
                    Err(err) => return RunOutcome::Failed { message: err },
                };
                let record_id = match self
                    .insert_simulation(state, task_id, &expression, &settings)
                    .await
                {
                    Ok(id) => id,
                    Err(err) => {
                        return RunOutcome::Failed {
                            message: format!("Could not record simulation locally: {err}"),
                        };
                    }
                };
                self.update_task(state, task_id, |t| {
                    t["simulationId"] = json!(record_id);
                    t["expression"] = json!(expression);
                    t["message"] = json!(format!(
                        "Submitting simulation {}/{} to BRAIN",
                        index + 1,
                        target
                    ));
                })
                .await;
                (record_id, None, expression)
            }
        };

        let cancel = Arc::new(AtomicBool::new(false));
        self.active.lock().await.insert(
            record_id,
            ActiveSim {
                record_id,
                task_id,
                lab: task["lab"].as_str().unwrap_or_default().to_string(),
                task_name: task["name"].as_str().unwrap_or_default().to_string(),
                platform_id: platform_id.clone(),
                expression: expression.clone(),
                settings: settings.clone(),
                created_at: now_iso_utc(),
                submitted_at: platform_id.as_ref().map(|_| now_iso_utc()),
                started_epoch: epoch_secs(),
                progress: None,
                platform_status: None,
                message: Some(format!(
                    "Submitting simulation {}/{} to BRAIN",
                    index + 1,
                    target
                )),
                cancel: cancel.clone(),
            },
        );
        self.emit_state(state).await;

        let platform_id = match platform_id {
            Some(id) => id,
            None => {
                let payload = simulation_payload(run, &expression, &settings);
                match state.brain.submit_simulation(&payload).await {
                    Ok(resp) => match parse_submit_response(&resp) {
                        SubmitOutcome::Accepted {
                            platform_id,
                            retry_after_secs,
                        } => {
                            self.on_submitted(state, task_id, record_id, &platform_id)
                                .await;
                            if let Some(secs) = retry_after_secs {
                                self.sleep_cancellable(&cancel, Duration::from_secs(secs.min(300)))
                                    .await;
                            }
                            platform_id
                        }
                        SubmitOutcome::Quota { retry_after_secs } => {
                            let secs = retry_after_secs.unwrap_or(300);
                            self.set_quota_pause(secs, "BRAIN rate limit / quota pause".into())
                                .await;
                            self.update_simulation(
                                state,
                                record_id,
                                "waiting",
                                None,
                                None,
                                Some("BRAIN quota exhausted; will retry"),
                                None,
                            )
                            .await;
                            self.active.lock().await.remove(&record_id);
                            self.emit_state(state).await;
                            return RunOutcome::Quota { secs };
                        }
                        SubmitOutcome::Failed { message } => {
                            self.update_simulation(
                                state,
                                record_id,
                                "failed",
                                None,
                                None,
                                Some(&message),
                                Some(&message),
                            )
                            .await;
                            self.active.lock().await.remove(&record_id);
                            self.emit_state(state).await;
                            return RunOutcome::Failed { message };
                        }
                    },
                    Err(err) => {
                        let message = format!("Could not reach BRAIN to submit simulation: {err}");
                        self.update_simulation(
                            state,
                            record_id,
                            "failed",
                            None,
                            None,
                            Some(&message),
                            Some(&message),
                        )
                        .await;
                        self.active.lock().await.remove(&record_id);
                        self.emit_state(state).await;
                        return RunOutcome::Failed { message };
                    }
                }
            }
        };

        let outcome = self
            .poll_until_done(state, task_id, record_id, &platform_id, &cancel)
            .await;
        self.active.lock().await.remove(&record_id);
        self.emit_state(state).await;
        outcome
    }

    async fn poll_until_done(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        task_id: u64,
        record_id: i64,
        platform_id: &str,
        cancel: &Arc<AtomicBool>,
    ) -> RunOutcome {
        let deadline = tokio::time::Instant::now() + self.config.timeout;
        let mut delay = self.config.poll_interval;
        loop {
            if cancel.load(Ordering::Relaxed) {
                self.update_simulation(
                    state,
                    record_id,
                    "cancelled",
                    None,
                    None,
                    Some("Cancelled"),
                    None,
                )
                .await;
                return RunOutcome::Cancelled;
            }
            if tokio::time::Instant::now() >= deadline {
                let message = format!(
                    "Simulation {platform_id} did not finish within {}s; giving up polling (it may still exist on BRAIN)",
                    self.config.timeout.as_secs()
                );
                self.update_simulation(
                    state,
                    record_id,
                    "failed",
                    None,
                    None,
                    Some(&message),
                    Some(&message),
                )
                .await;
                return RunOutcome::Failed { message };
            }

            match state.brain.simulation_status(platform_id).await {
                Ok(resp) => match parse_poll_response(&resp, self.config.poll_interval) {
                    PollOutcome::Running {
                        progress,
                        platform_status,
                        message,
                        delay: next,
                    } => {
                        delay = next;
                        self.on_progress(
                            state,
                            task_id,
                            record_id,
                            progress,
                            platform_status.as_deref(),
                            message.as_deref(),
                        )
                        .await;
                    }
                    PollOutcome::Complete { alpha_id, message } => {
                        let metrics = self
                            .on_complete(state, task_id, record_id, &alpha_id, message)
                            .await;
                        return RunOutcome::Complete { alpha_id, metrics };
                    }
                    PollOutcome::Failed { message } => {
                        self.update_simulation(
                            state,
                            record_id,
                            "failed",
                            None,
                            None,
                            Some(&message),
                            Some(&message),
                        )
                        .await;
                        return RunOutcome::Failed { message };
                    }
                    PollOutcome::Retry {
                        message,
                        delay: next,
                    } => {
                        delay = next;
                        self.on_progress(state, task_id, record_id, None, None, Some(&message))
                            .await;
                    }
                },
                Err(err) => {
                    // Transient network trouble: back off and keep polling
                    // until the deadline rather than failing the task.
                    delay = (delay * 2).min(self.config.max_poll_interval);
                    self.on_progress(
                        state,
                        task_id,
                        record_id,
                        None,
                        None,
                        Some(&format!("Polling BRAIN failed ({err}); retrying")),
                    )
                    .await;
                }
            }
            self.sleep_cancellable(cancel, delay).await;
        }
    }

    async fn sleep_cancellable(&self, cancel: &Arc<AtomicBool>, total: Duration) {
        let mut left = total;
        while !left.is_zero() && !cancel.load(Ordering::Relaxed) {
            let step = left.min(Duration::from_millis(250));
            tokio::time::sleep(step).await;
            left -= step;
        }
    }

    async fn on_submitted(
        &self,
        state: &Arc<AppState>,
        task_id: u64,
        record_id: i64,
        platform_id: &str,
    ) {
        let now = now_iso_utc();
        let _ = sqlx::query(
            "UPDATE simulations SET platform_id = ?, status = 'running', submitted_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(platform_id)
        .bind(&now)
        .bind(&now)
        .bind(record_id)
        .execute(state.db.pool())
        .await;
        if let Some(sim) = self.active.lock().await.get_mut(&record_id) {
            sim.platform_id = Some(platform_id.to_string());
            sim.submitted_at = Some(now);
            sim.message = Some(format!("Simulation {platform_id} running on BRAIN"));
        }
        self.update_task(state, task_id, |t| {
            t["platformSimulationId"] = json!(platform_id);
            t["message"] = json!(format!("Simulation {platform_id} running on BRAIN"));
        })
        .await;
        *state.sims_used_today.write().await += 1;
        self.emit_state(state).await;
    }

    async fn on_progress(
        &self,
        state: &Arc<AppState>,
        task_id: u64,
        record_id: i64,
        progress: Option<f64>,
        platform_status: Option<&str>,
        message: Option<&str>,
    ) {
        if let Some(sim) = self.active.lock().await.get_mut(&record_id) {
            if progress.is_some() {
                sim.progress = progress;
            }
            if let Some(s) = platform_status {
                sim.platform_status = Some(s.to_string());
            }
            if let Some(m) = message {
                sim.message = Some(m.to_string());
            }
        }
        let _ = sqlx::query(
            "UPDATE simulations SET progress = COALESCE(?, progress), message = COALESCE(?, message), updated_at = ? WHERE id = ?",
        )
        .bind(progress)
        .bind(message)
        .bind(now_iso_utc())
        .bind(record_id)
        .execute(state.db.pool())
        .await;
        if let Some(m) = message {
            let m = m.to_string();
            self.update_task(state, task_id, |t| {
                t["message"] = json!(m);
                if let Some(p) = progress {
                    t["progress"] = json!(p);
                }
            })
            .await;
        }
        self.emit_state(state).await;
    }

    async fn on_complete(
        &self,
        state: &Arc<AppState>,
        _task_id: u64,
        record_id: i64,
        alpha_id: &str,
        message: Option<String>,
    ) -> Value {
        // Fetch the alpha for real metrics; completion stands even if this
        // fetch fails, but then no metrics are invented to fill the gap.
        let alpha = state
            .brain
            .get_json::<Value>(&format!("/alphas/{alpha_id}"))
            .await
            .ok();
        let metrics = alpha.as_ref().map(extract_metrics).unwrap_or_else(|| {
            json!({ "alphaId": alpha_id, "sharpe": null, "fitness": null, "turnover": null,
                    "returns": null, "drawdown": null, "margin": null })
        });
        let now = now_iso_utc();
        let _ = sqlx::query(
            "INSERT INTO simulation_results (simulation_id, alpha_id, sharpe, fitness, turnover, returns, drawdown, margin, metrics_json, fetched_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(simulation_id) DO UPDATE SET alpha_id = excluded.alpha_id, sharpe = excluded.sharpe,
               fitness = excluded.fitness, turnover = excluded.turnover, returns = excluded.returns,
               drawdown = excluded.drawdown, margin = excluded.margin, metrics_json = excluded.metrics_json,
               fetched_at = excluded.fetched_at",
        )
        .bind(record_id)
        .bind(alpha_id)
        .bind(metrics["sharpe"].as_f64())
        .bind(metrics["fitness"].as_f64())
        .bind(metrics["turnover"].as_f64())
        .bind(metrics["returns"].as_f64())
        .bind(metrics["drawdown"].as_f64())
        .bind(metrics["margin"].as_f64())
        .bind(metrics.to_string())
        .bind(&now)
        .execute(state.db.pool())
        .await;
        self.update_simulation(
            state,
            record_id,
            "complete",
            Some(alpha_id),
            Some(1.0),
            message.as_deref(),
            None,
        )
        .await;
        if let Some(raw) = alpha {
            let mapped = crate::map_brain_alpha(&raw);
            let mut alphas = state.brain_alphas.write().await;
            if let Some(existing) = alphas
                .iter_mut()
                .find(|a| a["alphaId"].as_str() == Some(alpha_id))
            {
                *existing = mapped;
            } else {
                alphas.insert(0, mapped);
            }
        }
        let _ = message;
        metrics
    }

    async fn finish_cancelled(&self, state: &Arc<AppState>, task_id: u64, record_id: i64) {
        self.update_simulation(
            state,
            record_id,
            "cancelled",
            None,
            None,
            Some("Cancelled"),
            None,
        )
        .await;
        self.finish_task(state, task_id, "cancelled", "Cancelled", None, None)
            .await;
    }

    // ------------------------------------------------------------------
    // Cancellation / queue dropping
    // ------------------------------------------------------------------

    /// Cancel one simulation by local record id (the Matrix screen's route).
    /// Returns `(acknowledged_by_brain, row)`. Without `force`, a cancel
    /// BRAIN does not acknowledge leaves the simulation running; with
    /// `force` the local slot is freed regardless.
    pub async fn cancel_simulation(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        record_id: i64,
        force: bool,
    ) -> (bool, Option<Value>) {
        let active = self.active.lock().await.get(&record_id).cloned();
        let Some(sim) = active else {
            // Not in flight here: settle the stored row/task if it claims
            // to be running, so nothing is stuck.
            let row: Option<(i64, Option<i64>, String)> =
                sqlx::query_as("SELECT id, task_id, status FROM simulations WHERE id = ?")
                    .bind(record_id)
                    .fetch_optional(state.db.pool())
                    .await
                    .ok()
                    .flatten();
            return match row {
                Some((id, task_id, status))
                    if matches!(status.as_str(), "queued" | "waiting" | "running") =>
                {
                    self.update_simulation(
                        state,
                        id,
                        "cancelled",
                        None,
                        None,
                        Some("Cancelled"),
                        None,
                    )
                    .await;
                    if let Some(task_id) = task_id {
                        self.finish_task(
                            state,
                            task_id as u64,
                            "cancelled",
                            "Cancelled",
                            None,
                            None,
                        )
                        .await;
                    }
                    self.emit_state(state).await;
                    (false, Some(json!({ "id": id, "status": "CANCELLED" })))
                }
                Some((id, _, status)) => (
                    false,
                    Some(json!({ "id": id, "status": status.to_uppercase() })),
                ),
                None => (false, None),
            };
        };

        let mut acknowledged = false;
        if let Some(platform_id) = &sim.platform_id
            && *state.signed_in.read().await
        {
            match state.brain.cancel_simulation(platform_id).await {
                Ok(resp) if (200..300).contains(&resp.status) || resp.status == 404 => {
                    acknowledged = true;
                }
                _ => {}
            }
        }
        if acknowledged || force || sim.platform_id.is_none() {
            sim.cancel.store(true, Ordering::Relaxed);
            // Give the worker a moment to settle the task/row itself.
            for _ in 0..20 {
                if !self.active.lock().await.contains_key(&record_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if self.active.lock().await.contains_key(&record_id) {
                // Worker is mid-request; settle locally, it will see the
                // cancel flag at its next checkpoint.
                self.finish_cancelled(state, sim.task_id, record_id).await;
            }
        }
        self.emit_state(state).await;
        let row = self
            .active_rows()
            .await
            .into_iter()
            .find(|r| r["id"].as_i64() == Some(record_id));
        (
            acknowledged,
            row.or_else(|| Some(json!({ "id": record_id, "status": "CANCELLED" }))),
        )
    }

    /// Cancel a task's in-flight simulation, if any (task stop button).
    pub async fn cancel_task_simulation(self: &Arc<Self>, state: &Arc<AppState>, task_id: u64) {
        let record_id = self
            .active
            .lock()
            .await
            .values()
            .find(|s| s.task_id == task_id)
            .map(|s| s.record_id);
        if let Some(record_id) = record_id {
            self.cancel_simulation(state, record_id, true).await;
        }
    }

    /// Drop queued/waiting tasks (optionally only one lab/name match).
    pub async fn drop_queue(&self, state: &Arc<AppState>, task_filter: Option<&str>) -> usize {
        let mut tasks = state.lab_tasks.write().await;
        let mut dropped = 0;
        for task in tasks.iter_mut() {
            let matches_filter = task_filter.is_none_or(|f| {
                task["lab"].as_str() == Some(f) || task["name"].as_str() == Some(f)
            });
            if matches_filter
                && matches!(
                    task["status"].as_str(),
                    Some("queued" | "waiting" | "paused")
                )
            {
                task["status"] = json!("cancelled");
                task["message"] = json!("Dropped from queue");
                task["finishedAt"] = json!(now_iso_utc());
                task["queued"] = json!(0);
                task["running"] = json!(0);
                dropped += 1;
            }
        }
        if dropped > 0 {
            save_json_vec("lab_tasks.json", &tasks);
        }
        drop(tasks);
        self.emit_state(state).await;
        dropped
    }

    // ------------------------------------------------------------------
    // Boot reconciliation: no task may stay "running" forever
    // ------------------------------------------------------------------

    pub async fn reconcile_on_boot(self: &Arc<Self>, state: &Arc<AppState>) {
        let signed_in = *state.signed_in.read().await;
        let running: Vec<Value> = state
            .lab_tasks
            .read()
            .await
            .iter()
            .filter(|t| t["status"].as_str() == Some("running"))
            .cloned()
            .collect();
        let mut resumed: Vec<i64> = Vec::new();
        for task in running {
            let Some(task_id) = task["id"].as_u64() else {
                continue;
            };
            let platform_id = task["platformSimulationId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            match (signed_in, platform_id) {
                (true, Some(platform_id)) => {
                    // Resume polling the simulation BRAIN already has.
                    let record_id = match task["simulationId"].as_i64() {
                        Some(id) => id,
                        None => {
                            let expr = task["expression"].as_str().unwrap_or_default();
                            match self
                                .insert_simulation(
                                    state,
                                    task_id,
                                    expr,
                                    &simulation_settings(&task),
                                )
                                .await
                            {
                                Ok(id) => id,
                                Err(_) => continue,
                            }
                        }
                    };
                    let _ = sqlx::query(
                        "UPDATE simulations SET platform_id = ?, status = 'running', updated_at = ? WHERE id = ?",
                    )
                    .bind(&platform_id)
                    .bind(now_iso_utc())
                    .bind(record_id)
                    .execute(state.db.pool())
                    .await;
                    resumed.push(record_id);
                    self.update_task(state, task_id, |t| {
                        t["simulationId"] = json!(record_id);
                        t["message"] = json!(format!("Resumed polling simulation {platform_id}"));
                    })
                    .await;
                    let Ok(permit) = self.slots.clone().try_acquire_owned() else {
                        // No slot right now: requeue; dispatch will resubmit
                        // only if the platform id is cleared, so keep it and
                        // mark waiting with the resume note instead.
                        self.requeue_task(
                            state,
                            task_id,
                            "Waiting for a free slot to resume polling",
                        )
                        .await;
                        continue;
                    };
                    let engine = self.clone();
                    let st = state.clone();
                    tokio::spawn(async move {
                        engine
                            .run_task(&st, task_id, Some((record_id, platform_id)), permit)
                            .await;
                        engine.dispatch(&st).await;
                    });
                }
                (_, Some(platform_id)) => {
                    let message = format!(
                        "Interrupted by restart and BRAIN session was not restored; simulation {platform_id} may still exist on BRAIN"
                    );
                    if let Some(record_id) = task["simulationId"].as_i64() {
                        self.update_simulation(
                            state,
                            record_id,
                            "failed",
                            None,
                            None,
                            Some(&message),
                            Some(&message),
                        )
                        .await;
                    }
                    self.finish_task(state, task_id, "failed", &message, None, None)
                        .await;
                }
                _ => {
                    let message =
                        "Interrupted by restart before a simulation was submitted to BRAIN";
                    if let Some(record_id) = task["simulationId"].as_i64() {
                        self.update_simulation(
                            state,
                            record_id,
                            "failed",
                            None,
                            None,
                            Some(message),
                            Some(message),
                        )
                        .await;
                    }
                    self.finish_task(state, task_id, "failed", message, None, None)
                        .await;
                }
            }
        }
        // Any other stored simulation still claiming to run is stale.
        let now = now_iso_utc();
        if resumed.is_empty() {
            let _ = sqlx::query(
                "UPDATE simulations SET status = 'failed', error = 'Interrupted by restart', message = 'Interrupted by restart', finished_at = ?, updated_at = ? WHERE status IN ('queued','waiting','running')",
            )
            .bind(&now)
            .bind(&now)
            .execute(state.db.pool())
            .await;
        } else {
            let placeholders = resumed.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!(
                "UPDATE simulations SET status = 'failed', error = 'Interrupted by restart', message = 'Interrupted by restart', finished_at = ?, updated_at = ? WHERE status IN ('queued','waiting','running') AND id NOT IN ({placeholders})"
            );
            let mut query = sqlx::query(&sql).bind(&now).bind(&now);
            for id in &resumed {
                query = query.bind(id);
            }
            let _ = query.execute(state.db.pool()).await;
        }
        self.emit_state(state).await;
    }

    // ------------------------------------------------------------------
    // Status / rows for the Matrix screen
    // ------------------------------------------------------------------

    pub async fn status_json(&self, state: &AppState) -> Value {
        let tasks = state.lab_tasks.read().await;
        let mut queued: BTreeMap<String, usize> = BTreeMap::new();
        let mut queued_total = 0usize;
        for task in tasks.iter() {
            if matches!(task["status"].as_str(), Some("queued" | "waiting")) {
                *queued
                    .entry(task["lab"].as_str().unwrap_or("task").to_string())
                    .or_insert(0) += 1;
                queued_total += 1;
            }
        }
        drop(tasks);
        let active = self.active.lock().await;
        let mut in_flight: BTreeMap<String, usize> = BTreeMap::new();
        for sim in active.values() {
            *in_flight.entry(sim.lab.clone()).or_insert(0) += 1;
        }
        let slots_used = active.len();
        drop(active);
        let signed_in = *state.signed_in.read().await;
        let quota = state.brain.quota().await;
        let paused = self.quota_pause_remaining().await;
        let daily_limit_hit = quota.effective_remaining() == Some(0);
        json!({
            "slots": self.config.concurrency,
            "maxBatch": 1,
            "slotsUsed": slots_used,
            "slotsFree": self.config.concurrency.saturating_sub(slots_used),
            "queued": queued,
            "queuedTotal": queued_total,
            "inFlight": in_flight,
            "quotas": match quota.effective_remaining() {
                Some(remaining) => json!({ "remaining": remaining }),
                None => json!({}),
            },
            "dailyLimitHit": daily_limit_hit,
            "sessionLost": !signed_in,
            "connection": {
                "state": if signed_in { "CONNECTED" } else { "DISCONNECTED" },
                "since": self.started_at,
                "detail": if signed_in { Value::Null } else { json!("Not signed in to BRAIN") },
                "verificationUrl": state.verification_url.read().await.clone(),
                "inquiry": null
            },
            "busyElsewhere": false,
            "busyUntil": null,
            "awake": if slots_used > 0 { "held" } else { "idle" },
            "quickAllowed": signed_in && !daily_limit_hit && paused.is_none(),
            "lastPause": paused.map(|(secs, why)| json!({
                "reason": why,
                "retryInSeconds": secs,
            })),
            "minutesLeft": null
        })
    }

    pub async fn active_rows(&self) -> Vec<Value> {
        let active = self.active.lock().await;
        let mut sims: Vec<&ActiveSim> = active.values().collect();
        sims.sort_by_key(|s| s.record_id);
        sims.iter().map(|sim| sim_row(sim)).collect()
    }

    /// Push the current simulations/tasks state to WebSocket clients.
    pub async fn emit_state(&self, state: &AppState) {
        self.emit("simulations", json!(self.active_rows().await));
        let tasks = state.lab_tasks.read().await.clone();
        let running = tasks
            .iter()
            .filter(|t| t["status"].as_str() == Some("running"))
            .count();
        let failed = tasks
            .iter()
            .filter(|t| t["status"].as_str() == Some("failed"))
            .count();
        self.emit("tasks", crate::jobs_summary(state).await);
        self.emit("studies", json!({ "running": running, "failed": failed }));
    }

    // ------------------------------------------------------------------
    // Persistence helpers
    // ------------------------------------------------------------------

    async fn task_snapshot(&self, state: &AppState, task_id: u64) -> Option<Value> {
        state
            .lab_tasks
            .read()
            .await
            .iter()
            .find(|t| t["id"].as_u64() == Some(task_id))
            .cloned()
    }

    async fn update_task<F: FnOnce(&mut Value)>(&self, state: &AppState, task_id: u64, f: F) {
        let mut tasks = state.lab_tasks.write().await;
        if let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(task_id)) {
            f(task);
            save_json_vec("lab_tasks.json", &tasks);
        }
    }

    async fn requeue_task(&self, state: &AppState, task_id: u64, message: &str) {
        let message = message.to_string();
        self.update_task(state, task_id, |t| {
            t["status"] = json!("waiting");
            t["running"] = json!(0);
            t["message"] = json!(message);
        })
        .await;
    }

    async fn finish_task(
        &self,
        state: &AppState,
        task_id: u64,
        status: &str,
        message: &str,
        alpha_id: Option<&str>,
        metrics: Option<Value>,
    ) {
        let status = status.to_string();
        let message = message.to_string();
        let alpha_id = alpha_id.map(str::to_string);
        self.update_task(state, task_id, |t| {
            t["status"] = json!(status);
            t["message"] = json!(message);
            t["running"] = json!(0);
            t["queued"] = json!(0);
            t["finishedAt"] = json!(now_iso_utc());
            t["stopping"] = json!(status == "cancelled");
            if status == "complete" {
                t["fullRuns"] = json!(t["simulated"].as_u64().unwrap_or(0));
                t["error"] = Value::Null;
                if let Some(alpha_id) = &alpha_id {
                    t["alphaId"] = json!(alpha_id);
                }
                if let Some(metrics) = &metrics {
                    t["best"] = metrics.clone();
                    t["result"] = metrics.clone();
                } else if t["best"].is_object() {
                    t["result"] = t["best"].clone();
                    if t["alphaId"].is_null() {
                        t["alphaId"] = t["best"]["alphaId"].clone();
                    }
                }
            } else if status == "failed" {
                t["error"] = json!(message);
                if let Some(failures) = t["failures"].as_array_mut() {
                    failures.push(json!({ "message": message, "at": now_iso_utc() }));
                }
            }
        })
        .await;
        self.emit_state(state).await;
    }

    async fn insert_simulation(
        &self,
        state: &AppState,
        task_id: u64,
        expression: &str,
        settings: &Value,
    ) -> Result<i64, sqlx::Error> {
        let now = now_iso_utc();
        let row: (i64,) = sqlx::query_as(
            "INSERT INTO simulations (task_id, expression, settings_json, status, created_at, updated_at)
             VALUES (?, ?, ?, 'queued', ?, ?) RETURNING id",
        )
        .bind(task_id as i64)
        .bind(expression)
        .bind(settings.to_string())
        .bind(&now)
        .bind(&now)
        .fetch_one(state.db.pool())
        .await?;
        Ok(row.0)
    }

    #[allow(clippy::too_many_arguments)]
    async fn update_simulation(
        &self,
        state: &AppState,
        record_id: i64,
        status: &str,
        alpha_id: Option<&str>,
        progress: Option<f64>,
        message: Option<&str>,
        error: Option<&str>,
    ) {
        let now = now_iso_utc();
        let finished = matches!(status, "complete" | "failed" | "cancelled");
        let _ = sqlx::query(
            "UPDATE simulations SET status = ?, alpha_id = COALESCE(?, alpha_id),
               progress = COALESCE(?, progress), message = COALESCE(?, message),
               error = COALESCE(?, error),
               finished_at = CASE WHEN ? THEN ? ELSE finished_at END,
               updated_at = ? WHERE id = ?",
        )
        .bind(status)
        .bind(alpha_id)
        .bind(progress)
        .bind(message)
        .bind(error)
        .bind(finished)
        .bind(&now)
        .bind(&now)
        .bind(record_id)
        .execute(state.db.pool())
        .await;
    }
}

fn epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn sim_row(sim: &ActiveSim) -> Value {
    json!({
        "id": sim.record_id,
        "alphaId": null,
        "childIds": [],
        "createdAt": sim.created_at,
        "delay": sim.settings["delay"].as_i64().unwrap_or(1),
        "elapsedSeconds": (epoch_secs() - sim.started_epoch).max(0),
        "expression": sim.expression,
        "finishedAt": null,
        "instrumentType": "EQUITY",
        "isBatch": false,
        "language": "FASTEXPR",
        "message": sim.message,
        "parentId": null,
        "platformId": sim.platform_id,
        "platformStatus": sim.platform_status,
        "progress": sim.progress,
        "region": sim.settings["region"].as_str().unwrap_or("USA"),
        "settings": sim.settings,
        "simType": "REGULAR",
        "status": "RUNNING",
        "submittedAt": sim.submitted_at,
        "task": sim.task_name,
        "taskId": sim.task_id,
        "universe": sim.settings["universe"].as_str().unwrap_or("TOP3000"),
    })
}

/// BRAIN simulation settings from the task's stored choices.
pub fn simulation_settings(task: &Value) -> Value {
    simulation_settings_for(task, &json!({}))
}

/// Settings for one run: the run's generated settings override the
/// task-level choices, BRAIN defaults fill the rest.
pub fn simulation_settings_for(task: &Value, run: &Value) -> Value {
    let run_settings = &run["settings"];
    let pick_str = |key: &str, fallback: &str| -> String {
        run_settings[key]
            .as_str()
            .or_else(|| task[key].as_str())
            .unwrap_or(fallback)
            .to_string()
    };
    let mut settings = json!({
        "instrumentType": "EQUITY",
        "region": pick_str("region", "USA"),
        "universe": pick_str("universe", "TOP3000"),
        "delay": run_settings["delay"].as_i64().or_else(|| task["delay"].as_i64()).unwrap_or(1),
        "decay": run_settings["decay"].as_i64().or_else(|| task["decay"].as_i64()).unwrap_or(6),
        "neutralization": pick_str("neutralization", "SUBINDUSTRY"),
        "truncation": run_settings["truncation"].as_f64().or_else(|| task["truncation"].as_f64()).unwrap_or(0.08),
        "pasteurization": pick_str("pasteurization", "ON"),
        "unitHandling": "VERIFY",
        "nanHandling": pick_str("nanHandling", "OFF"),
        "language": "FASTEXPR",
        "visualization": task["visualization"].as_bool().unwrap_or(false),
    });
    for key in [
        "maxTrade",
        "maxPosition",
        "testPeriod",
        "selectionHandling",
        "componentActivation",
        "simulationMode",
    ] {
        if let Some(value) = run_settings[key].as_str().or_else(|| task[key].as_str()) {
            settings[key] = json!(value);
        }
    }
    if let Some(limit) = run_settings["selectionLimit"].as_i64() {
        settings["selectionLimit"] = json!(limit);
    }
    settings
}

/// The generated run set a task will execute. Legacy tasks without a
/// stored set run their single stored expression/template once.
pub fn task_runs(task: &Value) -> Vec<Value> {
    if let Some(runs) = task["runs"].as_array().filter(|r| !r.is_empty()) {
        return runs.clone();
    }
    let expression = task["expression"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| task["template"].as_str().filter(|s| !s.trim().is_empty()));
    match expression {
        Some(expression) => vec![json!({
            "expression": expression,
            "simType": "REGULAR",
            "settings": {},
        })],
        None => vec![],
    }
}

/// BRAIN `POST /simulations` payload for one run (REGULAR or SUPER).
pub fn simulation_payload(run: &Value, expression: &str, settings: &Value) -> Value {
    if run["simType"].as_str() == Some("SUPER") {
        json!({
            "type": "SUPER",
            "settings": settings,
            "selection": run["selection"].as_str().unwrap_or(""),
            "combo": run["combo"].as_str().unwrap_or(""),
        })
    } else {
        json!({
            "type": "REGULAR",
            "settings": settings,
            "regular": expression,
        })
    }
}

/// Record one finished run on its task: counts, result row, and the
/// best-by-objective alpha so far. Pure, so multi-sim progress is
/// unit-testable with mock engine results.
pub fn apply_run_result(
    task: &mut Value,
    run: &Value,
    alpha_id: Option<&str>,
    metrics: Option<&Value>,
    error: Option<&str>,
) {
    let target = task["target"].as_u64().unwrap_or(1).max(1);
    if error.is_none() {
        task["simulated"] = json!(task["simulated"].as_u64().unwrap_or(0) + 1);
    } else {
        task["failed"] = json!(task["failed"].as_u64().unwrap_or(0) + 1);
        if let Some(failures) = task["failures"].as_array_mut() {
            failures.push(json!({ "message": error, "at": now_iso_utc() }));
        } else {
            task["failures"] = json!([{ "message": error, "at": now_iso_utc() }]);
        }
    }
    let done = task["simulated"].as_u64().unwrap_or(0) + task["failed"].as_u64().unwrap_or(0);
    task["queued"] = json!(target.saturating_sub(done));
    task["progress"] = json!(done as f64 / target as f64);
    let mut result = json!({
        "expression": run["expression"],
        "settings": run["settings"],
        "alphaId": alpha_id,
        "error": error,
        "at": now_iso_utc(),
    });
    if let Some(metrics) = metrics {
        for key in [
            "sharpe",
            "fitness",
            "turnover",
            "returns",
            "drawdown",
            "margin",
            "longCount",
            "shortCount",
            "checks",
        ] {
            result[key] = metrics[key].clone();
        }
        let score = crate::labs::objective(metrics);
        result["objective"] = json!((score * 1000.0).round() / 1000.0);
        let best_score = task["best"]["objective"].as_f64().unwrap_or(f64::MIN);
        if score >= best_score {
            let mut best = metrics.clone();
            best["objective"] = result["objective"].clone();
            best["expression"] = run["expression"].clone();
            task["best"] = best;
            task["alphaId"] = json!(alpha_id);
        }
    }
    if !task["results"].is_array() {
        task["results"] = json!([]);
    }
    if let Some(results) = task["results"].as_array_mut() {
        results.push(result);
    }
}

/// Task status as the frontend's `StudyStatus` enum spells it. Internal
/// storage stays lowercase; every API/WebSocket surface goes through here
/// so the two never drift apart again.
pub fn public_status(status: &str) -> &'static str {
    match status {
        "queued" | "waiting" => "QUEUED",
        "running" => "RUNNING",
        "paused" => "PAUSED",
        "complete" => "COMPLETE",
        "failed" | "cancelled" => "FAILED",
        _ => "IDLE",
    }
}

pub fn public_task(task: &Value) -> Value {
    let mut out = task.clone();
    out["status"] = json!(public_status(task["status"].as_str().unwrap_or("idle")));
    if out["fields"].is_null() {
        let count = task["expression"]
            .as_str()
            .map(|e| crate::labs::expression_fields(e).len())
            .unwrap_or(0);
        out["fields"] = json!(count);
    }
    for (key, fallback) in [
        ("cached", json!(0)),
        ("fullRuns", json!(0)),
        ("seeds", json!(0)),
        ("stopping", json!(false)),
        ("truncationAgent", json!(false)),
        ("visualization", json!(false)),
        ("failures", json!([])),
    ] {
        if out[key].is_null() {
            out[key] = fallback;
        }
    }
    out
}

pub fn public_tasks(tasks: &[Value]) -> Vec<Value> {
    tasks.iter().map(public_task).collect()
}

/// Decide which queued/waiting tasks may start now. Pure, so the queue and
/// quota rules are unit-testable without BRAIN.
pub fn plan_dispatch(
    tasks: &[Value],
    free_slots: usize,
    signed_in: bool,
    quota_remaining: Option<i64>,
    quota_paused: bool,
) -> (Vec<u64>, Vec<u64>) {
    let mut claim = Vec::new();
    let mut waiting = Vec::new();
    let blocked = !signed_in || quota_paused || quota_remaining == Some(0);
    // Oldest first: tasks are stored newest-first.
    for task in tasks.iter().rev() {
        if !matches!(task["status"].as_str(), Some("queued" | "waiting")) {
            continue;
        }
        let Some(id) = task["id"].as_u64() else {
            continue;
        };
        if !blocked && claim.len() < free_slots {
            claim.push(id);
        } else {
            waiting.push(id);
        }
    }
    (claim, waiting)
}

// ----------------------------------------------------------------------
// BRAIN response parsing (pure; mock fixtures in tests)
// ----------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub enum SubmitOutcome {
    Accepted {
        platform_id: String,
        retry_after_secs: Option<u64>,
    },
    Quota {
        retry_after_secs: Option<u64>,
    },
    Failed {
        message: String,
    },
}

pub fn parse_submit_response(resp: &BrainHttpResponse) -> SubmitOutcome {
    if resp.status == 429 {
        return SubmitOutcome::Quota {
            retry_after_secs: resp.retry_after_secs,
        };
    }
    if (200..300).contains(&resp.status) {
        let from_location = resp.location.as_deref().and_then(platform_id_from_location);
        let from_body = resp.body["id"].as_str().map(str::to_string);
        return match from_location.or(from_body) {
            Some(platform_id) => SubmitOutcome::Accepted {
                platform_id,
                retry_after_secs: resp.retry_after_secs,
            },
            None => SubmitOutcome::Failed {
                message: "BRAIN accepted the simulation but returned no simulation id (no Location header), so it cannot be tracked".into(),
            },
        };
    }
    SubmitOutcome::Failed {
        message: format!(
            "BRAIN rejected the simulation (HTTP {}): {}",
            resp.status,
            brain_error_detail(&resp.body)
        ),
    }
}

pub fn platform_id_from_location(location: &str) -> Option<String> {
    let trimmed = location.trim().trim_end_matches('/');
    let last = trimmed.rsplit('/').next()?.split('?').next()?;
    (!last.is_empty() && last != "simulations").then(|| last.to_string())
}

#[derive(Debug, PartialEq)]
pub enum PollOutcome {
    Running {
        progress: Option<f64>,
        platform_status: Option<String>,
        message: Option<String>,
        delay: Duration,
    },
    Complete {
        alpha_id: String,
        message: Option<String>,
    },
    Failed {
        message: String,
    },
    Retry {
        message: String,
        delay: Duration,
    },
}

pub fn parse_poll_response(resp: &BrainHttpResponse, base_delay: Duration) -> PollOutcome {
    let delay = resp
        .retry_after_secs
        .map(|secs| Duration::from_secs(secs.clamp(1, 300)))
        .unwrap_or(base_delay);
    if resp.status == 429 || resp.status >= 500 {
        return PollOutcome::Retry {
            message: format!(
                "BRAIN asked to slow down (HTTP {}); polling again shortly",
                resp.status
            ),
            delay,
        };
    }
    if resp.status == 401 || resp.status == 403 {
        return PollOutcome::Failed {
            message: "BRAIN session expired while the simulation was running; sign in again and re-run the task".into(),
        };
    }
    if resp.status == 404 {
        return PollOutcome::Failed {
            message: "BRAIN no longer knows this simulation (HTTP 404)".into(),
        };
    }
    if !(200..300).contains(&resp.status) {
        return PollOutcome::Failed {
            message: format!(
                "Polling the simulation failed (HTTP {}): {}",
                resp.status,
                brain_error_detail(&resp.body)
            ),
        };
    }
    let body = &resp.body;
    let status = body["status"].as_str().map(|s| s.to_uppercase());
    let alpha_id = body["alpha"].as_str().filter(|s| !s.is_empty());
    let message = body["message"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    match status.as_deref() {
        Some("ERROR" | "FAILED" | "CANCELLED" | "TIMEOUT") => PollOutcome::Failed {
            message: message.unwrap_or_else(|| {
                format!(
                    "Simulation ended on BRAIN with status {}",
                    status.as_deref().unwrap_or("ERROR")
                )
            }),
        },
        Some("COMPLETE") => match alpha_id {
            Some(alpha_id) => PollOutcome::Complete {
                alpha_id: alpha_id.to_string(),
                message,
            },
            None => match message {
                Some(message) => PollOutcome::Failed { message },
                None => PollOutcome::Retry {
                    message:
                        "BRAIN reports COMPLETE but has not named the alpha yet; polling again"
                            .into(),
                    delay,
                },
            },
        },
        _ => {
            if let Some(alpha_id) = alpha_id {
                return PollOutcome::Complete {
                    alpha_id: alpha_id.to_string(),
                    message,
                };
            }
            let progress = body["progress"].as_f64().map(|p| {
                if p > 1.0 {
                    (p / 100.0).clamp(0.0, 1.0)
                } else {
                    p.clamp(0.0, 1.0)
                }
            });
            PollOutcome::Running {
                progress,
                platform_status: status,
                message,
                delay,
            }
        }
    }
}

fn brain_error_detail(body: &Value) -> String {
    for key in ["detail", "message", "error"] {
        if let Some(text) = body[key].as_str().filter(|s| !s.is_empty()) {
            return text.chars().take(300).collect();
        }
    }
    if let Some(obj) = body.as_object() {
        let parts: Vec<String> = obj
            .iter()
            .filter_map(|(k, v)| {
                v.as_str().map(|s| format!("{k}: {s}")).or_else(|| {
                    v.as_array().and_then(|arr| {
                        arr.first()
                            .and_then(|x| x.as_str())
                            .map(|s| format!("{k}: {s}"))
                    })
                })
            })
            .collect();
        if !parts.is_empty() {
            return parts.join("; ").chars().take(300).collect();
        }
    }
    "no detail returned".into()
}

/// Metrics from a BRAIN alpha payload (`GET /alphas/{id}`), nulls where
/// BRAIN did not report a figure.
pub fn extract_metrics(alpha: &Value) -> Value {
    let is = &alpha["is"];
    json!({
        "alphaId": alpha["id"],
        "sharpe": is["sharpe"],
        "fitness": is["fitness"],
        "turnover": is["turnover"],
        "returns": is["returns"],
        "drawdown": is["drawdown"],
        "margin": is["margin"],
        "longCount": is["longCount"],
        "shortCount": is["shortCount"],
        "checks": is.get("checks").cloned().unwrap_or_else(|| json!([])),
    })
}

// ----------------------------------------------------------------------
// Template expansion
// ----------------------------------------------------------------------

/// The expression a task will actually simulate: its stored expression with
/// every `$variable` expanded from the task's variable definitions (and the
/// synced catalog for field variables). Errors are task-failing and clear;
/// a raw `$var` is never returned.
pub fn resolve_run_expression(
    run: &Value,
    task: &Value,
    fields: &[Value],
) -> Result<String, String> {
    let raw = run["expression"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Generated run has no expression".to_string())?;
    if raw.contains('$') {
        expand_template(raw, task.get("variables"), fields)
    } else {
        Ok(raw.trim().to_string())
    }
}

/// Test-only guard: generated runs must never carry raw $variables.
#[cfg(test)]
pub fn resolve_expression(task: &Value, fields: &[Value]) -> Result<String, String> {
    let raw = task["expression"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| task["template"].as_str().filter(|s| !s.trim().is_empty()))
        .ok_or_else(|| {
            "Task has no expression to simulate yet (this lab does not generate expressions yet)"
                .to_string()
        })?;
    if raw.contains('$') {
        expand_template(raw, task.get("variables"), fields)
    } else {
        Ok(raw.trim().to_string())
    }
}

/// Expand `$name` placeholders. Each variable takes its first candidate
/// value, so one task run simulates one concrete combination.
pub fn expand_template(
    template: &str,
    variables: Option<&Value>,
    fields: &[Value],
) -> Result<String, String> {
    let names = template_variables(template);
    let mut chosen: HashMap<String, String> = HashMap::new();
    for name in &names {
        let def = variables.and_then(|v| v.get(name.as_str()));
        let Some(def) = def else {
            return Err(format!(
                "Template variable ${name} has no definition, so the expression cannot be expanded"
            ));
        };
        let candidates = variable_candidates(name, def, fields)?;
        let Some(first) = candidates.into_iter().next() else {
            return Err(format!(
                "Template variable ${name} has no candidate values to expand"
            ));
        };
        chosen.insert(name.clone(), first);
    }
    let mut out = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let name = &template[start..end];
            match chosen.get(name) {
                Some(value) => out.push_str(value),
                None => {
                    return Err(format!("Template variable ${name} could not be expanded"));
                }
            }
            i = end;
        } else {
            // Copy one UTF-8 char.
            let ch_len = template[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&template[i..i + ch_len]);
            i += ch_len;
        }
    }
    if out.contains('$') {
        return Err("Template still contains an unexpanded $variable".into());
    }
    Ok(out.trim().to_string())
}

pub fn template_variables(template: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let name = template[start..end].to_string();
            if !names.contains(&name) {
                names.push(name);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    names
}

fn variable_candidates(name: &str, def: &Value, fields: &[Value]) -> Result<Vec<String>, String> {
    match def {
        Value::String(text) => Ok(split_values(text)),
        Value::Number(n) => Ok(vec![n.to_string()]),
        Value::Array(items) => Ok(items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect()),
        Value::Object(_) => match def["kind"].as_str() {
            Some("fields") => {
                let dataset_ids: Vec<&str> = def["dataset_ids"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();
                let mut out: Vec<String> = Vec::new();
                for field in fields {
                    let field_id = field["field_id"]
                        .as_str()
                        .or_else(|| field["id"].as_str())
                        .or_else(|| field["fieldId"].as_str());
                    let dataset_id = field["dataset_id"]
                        .as_str()
                        .or_else(|| field["dataset"]["id"].as_str())
                        .or_else(|| field["datasetId"].as_str());
                    let in_scope = dataset_ids.is_empty()
                        || dataset_id.is_some_and(|d| dataset_ids.contains(&d));
                    if in_scope
                        && let Some(field_id) = field_id
                        && !out.iter().any(|x| x == field_id)
                    {
                        out.push(field_id.to_string());
                    }
                }
                if out.is_empty() {
                    return Err(format!(
                        "Template variable ${name} needs fields from dataset(s) [{}], but none are synced locally; sync the catalog first",
                        dataset_ids.join(", ")
                    ));
                }
                Ok(out)
            }
            _ => {
                if let Some(text) = def["values"].as_str() {
                    Ok(split_values(text))
                } else if def["values"].is_array() {
                    variable_candidates(name, &def["values"], fields)
                } else if let Some(text) = def["value"].as_str() {
                    Ok(vec![text.to_string()])
                } else if let Some(n) = def["value"].as_f64() {
                    Ok(vec![n.to_string()])
                } else {
                    Err(format!(
                        "Template variable ${name} has a definition this engine cannot expand"
                    ))
                }
            }
        },
        _ => Err(format!(
            "Template variable ${name} has a definition this engine cannot expand"
        )),
    }
}

fn split_values(text: &str) -> Vec<String> {
    text.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(
        status: u16,
        location: Option<&str>,
        retry: Option<u64>,
        body: Value,
    ) -> BrainHttpResponse {
        BrainHttpResponse {
            status,
            location: location.map(str::to_string),
            retry_after_secs: retry,
            body,
        }
    }

    fn task(id: u64, status: &str) -> Value {
        json!({ "id": id, "lab": "template", "status": status })
    }

    #[test]
    fn submit_reads_platform_id_from_location() {
        let outcome = parse_submit_response(&resp(
            201,
            Some("https://api.worldquantbrain.com/simulations/abc123XYZ"),
            Some(7),
            Value::Null,
        ));
        assert_eq!(
            outcome,
            SubmitOutcome::Accepted {
                platform_id: "abc123XYZ".into(),
                retry_after_secs: Some(7),
            }
        );
        assert_eq!(
            platform_id_from_location("/simulations/xyz/").as_deref(),
            Some("xyz")
        );
        assert_eq!(platform_id_from_location("/simulations"), None);
    }

    #[test]
    fn submit_quota_and_rejection_are_distinct() {
        assert_eq!(
            parse_submit_response(&resp(429, None, Some(120), json!({}))),
            SubmitOutcome::Quota {
                retry_after_secs: Some(120)
            }
        );
        match parse_submit_response(&resp(
            400,
            None,
            None,
            json!({ "regular": ["Invalid operator"] }),
        )) {
            SubmitOutcome::Failed { message } => {
                assert!(message.contains("400"), "{message}");
                assert!(message.contains("Invalid operator"), "{message}");
            }
            other => panic!("expected failure, got {other:?}"),
        }
        // Accepted but untrackable: no Location, no id.
        assert!(matches!(
            parse_submit_response(&resp(201, None, None, json!({}))),
            SubmitOutcome::Failed { .. }
        ));
    }

    #[test]
    fn poll_parses_running_complete_and_error_fixtures() {
        let base = Duration::from_secs(5);
        // Running with progress + Retry-After.
        match parse_poll_response(
            &resp(
                200,
                None,
                Some(9),
                json!({ "status": "RUNNING", "progress": 0.4 }),
            ),
            base,
        ) {
            PollOutcome::Running {
                progress,
                platform_status,
                delay,
                ..
            } => {
                assert_eq!(progress, Some(0.4));
                assert_eq!(platform_status.as_deref(), Some("RUNNING"));
                assert_eq!(delay, Duration::from_secs(9));
            }
            other => panic!("expected running, got {other:?}"),
        }
        // Percent-style progress is normalised.
        match parse_poll_response(
            &resp(
                200,
                None,
                None,
                json!({ "status": "PENDING", "progress": 55 }),
            ),
            base,
        ) {
            PollOutcome::Running {
                progress, delay, ..
            } => {
                assert_eq!(progress, Some(0.55));
                assert_eq!(delay, base);
            }
            other => panic!("expected running, got {other:?}"),
        }
        // Complete with alpha id.
        assert_eq!(
            parse_poll_response(
                &resp(
                    200,
                    None,
                    None,
                    json!({ "status": "COMPLETE", "alpha": "aBc123" })
                ),
                base,
            ),
            PollOutcome::Complete {
                alpha_id: "aBc123".into(),
                message: None,
            }
        );
        // Complete with only an error message is a failure, not a success.
        assert!(matches!(
            parse_poll_response(
                &resp(
                    200,
                    None,
                    None,
                    json!({ "status": "COMPLETE", "alpha": null, "message": "Operator not found" })
                ),
                base,
            ),
            PollOutcome::Failed { .. }
        ));
        // ERROR status surfaces BRAIN's message.
        match parse_poll_response(
            &resp(
                200,
                None,
                None,
                json!({ "status": "ERROR", "message": "Division by zero" }),
            ),
            base,
        ) {
            PollOutcome::Failed { message } => assert_eq!(message, "Division by zero"),
            other => panic!("expected failure, got {other:?}"),
        }
        // 429 / 5xx are retries honouring Retry-After; 401 is terminal.
        assert!(matches!(
            parse_poll_response(&resp(429, None, Some(30), json!({})), base),
            PollOutcome::Retry { delay, .. } if delay == Duration::from_secs(30)
        ));
        assert!(matches!(
            parse_poll_response(&resp(503, None, None, json!({})), base),
            PollOutcome::Retry { .. }
        ));
        assert!(matches!(
            parse_poll_response(&resp(401, None, None, json!({})), base),
            PollOutcome::Failed { .. }
        ));
    }

    #[test]
    fn template_expansion_values_fields_and_failures() {
        let variables = json!({
            "lookback": { "kind": "values", "values": "21, 63, 126" },
            "field": { "kind": "fields", "dataset_ids": ["pv1"] },
            "op": "ts_rank, ts_zscore"
        });
        let fields = vec![
            json!({ "field_id": "close", "dataset_id": "pv1" }),
            json!({ "field_id": "earnings", "dataset_id": "fundamental6" }),
        ];
        let expanded = expand_template("rank($op($field, $lookback))", Some(&variables), &fields)
            .expect("expand");
        assert_eq!(expanded, "rank(ts_rank(close, 21))");
        assert!(!expanded.contains('$'));

        // Repeated variable expands consistently.
        let expanded = expand_template("$lookback + $lookback", Some(&variables), &fields)
            .expect("expand repeated");
        assert_eq!(expanded, "21 + 21");

        // Missing definition fails clearly instead of sending a raw $var.
        let err =
            expand_template("rank($missing)", Some(&variables), &fields).expect_err("missing var");
        assert!(err.contains("$missing"), "{err}");

        // Field variable with nothing synced for its dataset fails clearly.
        let err = expand_template(
            "rank($field)",
            Some(&json!({ "field": { "kind": "fields", "dataset_ids": ["nope"] } })),
            &fields,
        )
        .expect_err("no fields");
        assert!(err.contains("sync the catalog"), "{err}");
    }

    #[test]
    fn resolve_expression_never_returns_raw_variables() {
        let task = json!({
            "expression": "rank($field)",
            "variables": { "field": { "kind": "values", "values": "close" } }
        });
        assert_eq!(resolve_expression(&task, &[]).unwrap(), "rank(close)");
        let no_expr = json!({ "expression": null, "template": null });
        assert!(resolve_expression(&no_expr, &[]).is_err());
        let plain = json!({ "expression": " rank(close) " });
        assert_eq!(resolve_expression(&plain, &[]).unwrap(), "rank(close)");
    }

    #[test]
    fn dispatch_respects_slots_quota_and_sign_in() {
        // Stored newest-first; oldest (id 1) claims first.
        let tasks = vec![task(3, "queued"), task(2, "waiting"), task(1, "queued")];
        let (claim, waiting) = plan_dispatch(&tasks, 2, true, Some(100), false);
        assert_eq!(claim, vec![1, 2]);
        assert_eq!(waiting, vec![3]);

        // No free slots: everything waits.
        let (claim, waiting) = plan_dispatch(&tasks, 0, true, Some(100), false);
        assert!(claim.is_empty());
        assert_eq!(waiting.len(), 3);

        // Quota exhausted: pause dispatch, tasks wait (not fail).
        let (claim, waiting) = plan_dispatch(&tasks, 3, true, Some(0), false);
        assert!(claim.is_empty());
        assert_eq!(waiting.len(), 3);

        // Quota pause window and signed-out also block dispatch.
        assert!(plan_dispatch(&tasks, 3, true, None, true).0.is_empty());
        assert!(plan_dispatch(&tasks, 3, false, None, false).0.is_empty());

        // Running/paused/complete tasks are never claimed.
        let tasks = vec![task(1, "running"), task(2, "paused"), task(3, "complete")];
        let (claim, waiting) = plan_dispatch(&tasks, 3, true, Some(10), false);
        assert!(claim.is_empty() && waiting.is_empty());
    }

    #[test]
    fn metrics_come_from_alpha_payload_or_null() {
        let alpha = json!({
            "id": "aBc123",
            "is": { "sharpe": 1.9, "fitness": 1.2, "turnover": 0.3,
                    "returns": 0.15, "drawdown": 0.04, "margin": 0.002,
                    "checks": [{ "name": "LOW_SHARPE", "result": "PASS" }] }
        });
        let metrics = extract_metrics(&alpha);
        assert_eq!(metrics["alphaId"], "aBc123");
        assert_eq!(metrics["sharpe"], 1.9);
        let empty = extract_metrics(&json!({ "id": "x" }));
        assert!(empty["sharpe"].is_null());
    }

    #[test]
    fn multi_sim_task_progress_counts_and_best() {
        let mut task = json!({
            "id": 1, "status": "running", "target": 3,
            "simulated": 0, "failed": 0, "queued": 3, "failures": [],
            "runs": [
                { "expression": "rank(close)", "settings": {} },
                { "expression": "rank(open)", "settings": {} },
                { "expression": "rank(volume)", "settings": {} },
            ],
        });
        assert_eq!(task_runs(&task).len(), 3);
        let runs = task_runs(&task);
        apply_run_result(
            &mut task,
            &runs[0],
            Some("a1"),
            Some(&json!({ "alphaId": "a1", "sharpe": 1.0, "fitness": 0.8, "turnover": 0.2 })),
            None,
        );
        assert_eq!(task["simulated"], 1);
        assert_eq!(task["queued"], 2);
        apply_run_result(&mut task, &runs[1], None, None, Some("BRAIN rejected"));
        assert_eq!(task["failed"], 1);
        assert_eq!(task["failures"].as_array().unwrap().len(), 1);
        apply_run_result(
            &mut task,
            &runs[2],
            Some("a3"),
            Some(&json!({ "alphaId": "a3", "sharpe": 2.5, "fitness": 1.8, "turnover": 0.15 })),
            None,
        );
        assert_eq!(task["simulated"], 2);
        assert_eq!(task["queued"], 0);
        assert_eq!(task["best"]["alphaId"], "a3");
        assert_eq!(task["results"].as_array().unwrap().len(), 3);
        assert_eq!(task["progress"], 1.0);
    }

    #[test]
    fn public_status_matches_frontend_enum() {
        assert_eq!(public_status("queued"), "QUEUED");
        assert_eq!(public_status("waiting"), "QUEUED");
        assert_eq!(public_status("running"), "RUNNING");
        assert_eq!(public_status("paused"), "PAUSED");
        assert_eq!(public_status("complete"), "COMPLETE");
        assert_eq!(public_status("failed"), "FAILED");
        assert_eq!(public_status("cancelled"), "FAILED");
        let task =
            public_task(&json!({ "id": 1, "status": "waiting", "expression": "rank(close)" }));
        assert_eq!(task["status"], "QUEUED");
        assert_eq!(task["fields"], 1);
    }

    #[test]
    fn super_payload_carries_selection_and_combo() {
        let run = json!({ "simType": "SUPER", "selection": "1 - prod_correlation", "combo": "1", "settings": {} });
        let payload = simulation_payload(&run, "label", &json!({ "region": "USA" }));
        assert_eq!(payload["type"], "SUPER");
        assert_eq!(payload["selection"], "1 - prod_correlation");
        assert!(payload.get("regular").is_none());
        let regular = simulation_payload(&json!({ "settings": {} }), "rank(close)", &json!({}));
        assert_eq!(regular["regular"], "rank(close)");
    }

    #[test]
    fn engine_config_defaults_are_bounded() {
        let cfg = EngineConfig::default();
        assert_eq!(cfg.concurrency, 3);
        assert!(cfg.timeout >= Duration::from_secs(60));
    }
}
