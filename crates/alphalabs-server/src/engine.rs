//! Simulation engine: turns queued lab-task runs into real BRAIN
//! simulations and back into stored results.
//!
//! BRAIN runs eight simulations at once, and each of those may be a
//! multi-simulation of 2–10 children that share type, instrument type,
//! region, delay and language. Dispatch therefore works at run level,
//! not task level: pending runs from every queued task are packed by
//! that 5-tuple plus simulation mode (a Quick child must not hold Full
//! siblings, or the other way round) into batches, and each batch holds
//! slot-cost units against the concurrency budget —
//!
//! - an ordinary batch or single simulation costs 1 slot;
//! - a GLB batch costs 2 slots (BRAIN meters that region at double
//!   rate, so at most four GLB batches run at once);
//! - a region-agnostic (ALL) simulation costs 3 slots, is never packed
//!   into a multi-simulation (BRAIN accepts the array, then fails the
//!   parent and cancels every child), and counts as four simulations
//!   against the daily quota, one per region it is translated into;
//! - SUPER simulations are never packed either, and one task may hold
//!   at most three SUPER slots at once.
//!
//! A batch belongs to the task that opened it, which is charged the
//! slot cost against its `cores`; empty seats go to other tasks' runs
//! sharing the key, oldest first, and each result is still scored on
//! its own task. Singletons are submitted as a plain object, batches
//! as an array. The parent row is written before the POST and given
//! the platform id from `Location` the instant BRAIN answers, because
//! that id is the only handle that can cancel the batch. Children are
//! matched back to runs by expression and settings, not by position,
//! with submission order only as a flagged fallback.
//!
//! Quota is honoured before dispatch (a batch is shrunk rather than
//! sent past the remaining allowance), a 429 or concurrent-limit
//! refusal pauses dispatch and requeues instead of failing runs, and
//! every state change is broadcast on the WebSocket topics the
//! frontend already listens to (`simulations`, `tasks`, `studies`).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, broadcast};

use crate::{AppState, brain::client::BrainHttpResponse, now_iso_utc, save_json_vec};

/// Concurrent simulations BRAIN allows; the slot-cost budget.
pub const SIMULATION_SLOTS: usize = 8;
/// Children one multi-simulation may carry.
pub const MULTI_SIMULATION_SIZE: usize = 10;
/// Slots one GLB simulation occupies.
pub const GLB_SLOTS: usize = 2;
/// Slots one region-agnostic simulation occupies.
pub const RA_SLOTS: usize = 3;
/// Daily-quota simulations one region-agnostic run counts as.
pub const RA_QUOTA_COST: i64 = 4;
/// SUPER slots one task may hold at once.
pub const SUPER_ALPHA_SLOTS: usize = 3;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Slot-cost units allowed in flight at once (BRAIN's eight).
    pub concurrency: usize,
    /// Hard cap on polling one simulation/batch before it times out.
    pub timeout: Duration,
    /// First poll delay when BRAIN sends no `Retry-After`.
    pub poll_interval: Duration,
    /// Ceiling for poll backoff.
    pub max_poll_interval: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            concurrency: SIMULATION_SLOTS,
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
            // More than BRAIN's eight slots only earns concurrent-limit
            // refusals, so the budget is capped there.
            cfg.concurrency = v.clamp(1, SIMULATION_SLOTS);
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

// ----------------------------------------------------------------------
// Batch key and packing (pure; fixture tests below)
// ----------------------------------------------------------------------

/// The fields every child of one multi-simulation must share: BRAIN's
/// five, plus mode. `individual` keeps a task's runs out of batches
/// after BRAIN blamed a batch for using too many resources.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BatchKey {
    pub sim_type: String,
    pub instrument_type: String,
    pub region: String,
    pub delay: i64,
    pub language: String,
    pub mode: String,
    pub individual: bool,
}

impl BatchKey {
    pub fn region_agnostic(&self) -> bool {
        self.sim_type == "REGION_AGNOSTIC"
    }

    /// Slot-cost units one batch/single with this key holds. Children
    /// do not multiply it: a batch is one simulation to BRAIN.
    pub fn slot_cost(&self) -> usize {
        if self.region_agnostic() {
            RA_SLOTS
        } else if self.region == "GLB" {
            GLB_SLOTS
        } else {
            1
        }
    }

    /// How many of these one multi-simulation may carry.
    pub fn max_batch(&self) -> usize {
        if self.individual || self.region_agnostic() || self.sim_type == "SUPER" {
            1
        } else {
            MULTI_SIMULATION_SIZE
        }
    }

    /// Daily-quota simulations one child with this key counts as.
    pub fn quota_cost(&self) -> i64 {
        if self.region_agnostic() {
            RA_QUOTA_COST
        } else {
            1
        }
    }

    pub fn describe(&self) -> String {
        format!(
            "{} {} {} delay {} {}{}",
            self.sim_type,
            self.instrument_type,
            self.region,
            self.delay,
            self.language,
            if self.mode != "FULL" {
                format!(" {}", self.mode.to_lowercase())
            } else {
                String::new()
            }
        )
    }
}

/// Simulation type for one run. Region ALL is BRAIN's region-agnostic
/// request type, whatever the lab called it.
pub fn sim_type_for(run: &Value, settings: &Value) -> String {
    match run["simType"].as_str() {
        Some("SUPER") => "SUPER".to_string(),
        Some("REGION_AGNOSTIC" | "RA_PARENT") => "REGION_AGNOSTIC".to_string(),
        _ if settings["region"].as_str() == Some("ALL") => "REGION_AGNOSTIC".to_string(),
        _ => "REGULAR".to_string(),
    }
}

pub fn batch_key_for(run: &Value, settings: &Value, individual: bool) -> BatchKey {
    BatchKey {
        sim_type: sim_type_for(run, settings),
        instrument_type: settings["instrumentType"]
            .as_str()
            .unwrap_or("EQUITY")
            .to_string(),
        region: settings["region"].as_str().unwrap_or("USA").to_string(),
        delay: settings["delay"].as_i64().unwrap_or(1),
        language: settings["language"]
            .as_str()
            .unwrap_or("FASTEXPR")
            .to_string(),
        mode: settings["simulationMode"]
            .as_str()
            .unwrap_or("FULL")
            .to_string(),
        individual,
    }
}

/// One pending run that dispatch may pack.
#[derive(Debug, Clone)]
pub struct WorkItem {
    pub task_id: u64,
    pub run_index: usize,
    pub key: BatchKey,
    pub lab: String,
    pub task_name: String,
    pub run: Value,
    pub expression: String,
    pub settings: Value,
    pub payload: Value,
}

/// A set of runs that may legally be submitted together. `owner_task`
/// opened the batch and is charged its slot cost; riders from other
/// tasks keep their own task for scoring.
#[derive(Debug, Clone)]
pub struct PackedBatch {
    pub key: BatchKey,
    pub owner_task: u64,
    pub items: Vec<WorkItem>,
}

impl PackedBatch {
    pub fn slot_cost(&self) -> usize {
        self.key.slot_cost()
    }
    pub fn quota_cost(&self) -> i64 {
        self.key.quota_cost() * self.items.len() as i64
    }
}

/// Choose what to submit next.
///
/// Items arrive oldest task first. They are grouped by (task, key),
/// chunked to the batch size, and opened fullest first so a round
/// moves the most simulations it can, within three budgets: free
/// slot-cost units, the remaining daily quota (counted per child, RA
/// counting four; a chunk is shrunk to fit rather than dropped), and
/// each task's remaining core capacity (`capacity`, charged only to
/// the task that opens a batch; a task absent from the map is
/// unconstrained). SUPER batches also respect the per-task SUPER
/// ceiling given `super_in_flight` slot cost already held. A task in
/// `first_batch_free` (it holds nothing yet) may open one batch even
/// when that batch costs more than its cores — a one-core GLB task
/// must still run — but no second batch beyond its capacity. Seats
/// left in an opened batch then go to unplaced runs sharing its key.
pub fn pack_batches(
    items: &[WorkItem],
    free_slots: usize,
    max_batch: usize,
    quota_remaining: Option<i64>,
    capacity: &HashMap<u64, usize>,
    super_in_flight: &HashMap<u64, usize>,
    first_batch_free: &HashSet<u64>,
) -> Vec<PackedBatch> {
    if free_slots == 0 || items.is_empty() || quota_remaining == Some(0) {
        return Vec::new();
    }
    let mut groups: Vec<((u64, BatchKey), Vec<WorkItem>)> = Vec::new();
    for item in items {
        match groups
            .iter_mut()
            .find(|((task, key), _)| *task == item.task_id && *key == item.key)
        {
            Some((_, members)) => members.push(item.clone()),
            None => groups.push(((item.task_id, item.key.clone()), vec![item.clone()])),
        }
    }
    let mut chunks: Vec<(u64, BatchKey, Vec<WorkItem>)> = Vec::new();
    for ((task, key), members) in groups {
        let size = max_batch.min(key.max_batch()).max(1);
        for chunk in members.chunks(size) {
            chunks.push((task, key.clone(), chunk.to_vec()));
        }
    }
    // Fullest first; ties keep the oldest run first.
    chunks.sort_by(|a, b| {
        b.2.len().cmp(&a.2.len()).then_with(|| {
            (a.2[0].task_id, a.2[0].run_index).cmp(&(b.2[0].task_id, b.2[0].run_index))
        })
    });

    let mut opened: Vec<PackedBatch> = Vec::new();
    let mut taken_slots = 0usize;
    let mut taken_quota = 0i64;
    let mut remaining_capacity = capacity.clone();
    let mut super_held = super_in_flight.clone();
    let mut opened_by: HashSet<u64> = HashSet::new();

    let seat = |opened: &mut Vec<PackedBatch>,
                taken_quota: &mut i64,
                key: &BatchKey,
                mut members: Vec<WorkItem>|
     -> Vec<WorkItem> {
        for batch in opened.iter_mut() {
            if batch.key != *key || members.is_empty() {
                continue;
            }
            let room = max_batch
                .min(key.max_batch())
                .saturating_sub(batch.items.len());
            let mut seated = 0;
            while seated < room && seated < members.len() {
                if quota_remaining.is_some_and(|q| *taken_quota + key.quota_cost() > q) {
                    break;
                }
                *taken_quota += key.quota_cost();
                seated += 1;
            }
            batch.items.extend(members.drain(..seated));
        }
        members
    };

    for (task, key, chunk) in chunks {
        let mut members = seat(&mut opened, &mut taken_quota, &key, chunk);
        if members.is_empty() {
            continue;
        }
        if taken_slots + key.slot_cost() > free_slots {
            continue;
        }
        if let Some(cap) = remaining_capacity.get(&task)
            && *cap < key.slot_cost()
            && !(first_batch_free.contains(&task) && !opened_by.contains(&task))
        {
            continue;
        }
        if key.sim_type == "SUPER"
            && super_held.get(&task).copied().unwrap_or(0) + key.slot_cost() > SUPER_ALPHA_SLOTS
        {
            continue;
        }
        // Shrink to the quota left rather than sending past it.
        if let Some(quota) = quota_remaining {
            let fits = ((quota - taken_quota) / key.quota_cost()).max(0) as usize;
            if fits == 0 {
                continue;
            }
            members.truncate(fits);
        }
        taken_slots += key.slot_cost();
        taken_quota += key.quota_cost() * members.len() as i64;
        if let Some(cap) = remaining_capacity.get_mut(&task) {
            *cap = cap.saturating_sub(key.slot_cost());
        }
        opened_by.insert(task);
        if key.sim_type == "SUPER" {
            *super_held.entry(task).or_insert(0) += key.slot_cost();
        }
        opened.push(PackedBatch {
            key,
            owner_task: task,
            items: members,
        });
    }

    // Fill seats still empty in opened batches with unplaced runs.
    let placed: HashSet<(u64, usize)> = opened
        .iter()
        .flat_map(|b| b.items.iter().map(|i| (i.task_id, i.run_index)))
        .collect();
    let keys: Vec<BatchKey> = opened.iter().map(|b| b.key.clone()).collect();
    for key in keys {
        let leftovers: Vec<WorkItem> = items
            .iter()
            .filter(|i| i.key == key && !placed.contains(&(i.task_id, i.run_index)))
            .cloned()
            .collect();
        seat(&mut opened, &mut taken_quota, &key, leftovers);
    }
    opened
}

/// Match children BRAIN returned to the runs that asked for them.
///
/// A child is attributed by the fields that may vary inside a batch —
/// expression (whitespace-insensitive, BRAIN rewraps stored code) and
/// every setting both sides carry — because those identify which
/// request produced which alpha. Only when no signature matches does
/// submission order decide, and that match is flagged positional so a
/// wrong attribution stays visible. Returns item position ->
/// (child platform id, positional?).
pub fn match_children(
    payloads: &[Value],
    children: &[(String, Value)],
) -> HashMap<usize, (String, bool)> {
    let mut resolved: HashMap<usize, (String, bool)> = HashMap::new();
    let mut unmatched: Vec<&(String, Value)> = Vec::new();
    for child in children {
        let (child_id, body) = child;
        let echoed: HashSet<&str> = body["settings"]
            .as_object()
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let best = (0..payloads.len())
            .filter(|i| !resolved.contains_key(i) && asked_for(&payloads[*i], body))
            .max_by_key(|i| {
                payloads[*i]["settings"]
                    .as_object()
                    .map(|o| o.keys().filter(|k| echoed.contains(k.as_str())).count())
                    .unwrap_or(0)
            });
        match best {
            Some(i) => {
                resolved.insert(i, (child_id.clone(), false));
            }
            None => unmatched.push(child),
        }
    }
    let leftovers: Vec<usize> = (0..payloads.len())
        .filter(|i| !resolved.contains_key(i))
        .collect();
    for (i, (child_id, _)) in leftovers.into_iter().zip(unmatched) {
        resolved.insert(i, (child_id.clone(), true));
    }
    resolved
}

fn squash(code: Option<&str>) -> String {
    code.unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn asked_for(payload: &Value, body: &Value) -> bool {
    let code = |v: &Value| {
        squash(
            v["regular"]
                .as_str()
                .or_else(|| v["regular"]["code"].as_str())
                .or_else(|| v["combo"].as_str())
                .or_else(|| v["selection"].as_str()),
        )
    };
    if code(payload) != code(body) {
        return false;
    }
    let theirs = &body["settings"];
    match payload["settings"].as_object() {
        Some(settings) => settings.iter().all(|(k, v)| {
            theirs
                .get(k)
                .is_none_or(|other| same_setting_value(v, other))
        }),
        None => true,
    }
}

fn same_setting_value(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b,
    }
}

// ----------------------------------------------------------------------
// Engine state
// ----------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ActiveSim {
    record_id: i64,
    parent_id: Option<i64>,
    is_batch: bool,
    task_id: u64,
    lab: String,
    task_name: String,
    platform_id: Option<String>,
    child_platform_ids: Vec<String>,
    expression: String,
    settings: Value,
    sim_type: String,
    /// Slot-cost units held; zero for batch children, which ride in
    /// their parent's slot.
    slot_cost: usize,
    created_at: String,
    submitted_at: Option<String>,
    started_epoch: i64,
    progress: Option<f64>,
    platform_status: Option<String>,
    message: Option<String>,
    cancel: Arc<AtomicBool>,
}

/// One claimed run inside a batch/single being submitted or polled.
#[derive(Debug, Clone)]
struct ClaimedItem {
    record_id: i64,
    task_id: u64,
    run_index: usize,
    lab: String,
    task_name: String,
    run: Value,
    expression: String,
    settings: Value,
    payload: Value,
    /// Child platform id when resuming after the batch fanned out.
    platform_id: Option<String>,
}

struct BatchWork {
    holder_id: i64,
    key: BatchKey,
    items: Vec<ClaimedItem>,
    cancel: Arc<AtomicBool>,
    /// Parent/single platform id when resuming a submitted simulation.
    resume_platform_id: Option<String>,
}

enum ItemOutcome {
    Complete { alpha_id: String, metrics: Value },
    Failed { message: String },
    Cancelled,
}

pub struct Engine {
    config: EngineConfig,
    events: broadcast::Sender<Value>,
    slots: Arc<Semaphore>,
    active: Mutex<HashMap<i64, ActiveSim>>,
    /// (task, run index) pairs a worker currently owns.
    in_flight: Mutex<HashSet<(u64, usize)>>,
    /// Tasks whose runs go one at a time after a resource-limit batch.
    individual_tasks: Mutex<HashSet<u64>>,
    /// Children per multi-simulation the account may use right now:
    /// 10 with the MULTI_SIMULATION permission, else 1.
    max_batch: AtomicUsize,
    /// BRAIN refused a batch with 403; stays latched across re-logins
    /// for this process so refused batches are not retried as arrays.
    batch_refused: AtomicBool,
    quick_allowed: AtomicBool,
    /// Serializes dispatch scans so two callers cannot claim one run.
    dispatch_lock: Mutex<()>,
    quota_pause: Mutex<Option<(tokio::time::Instant, String)>>,
    busy_until: Mutex<Option<tokio::time::Instant>>,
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
            in_flight: Mutex::new(HashSet::new()),
            individual_tasks: Mutex::new(HashSet::new()),
            // Until permissions are known, singles only: an array sent
            // without MULTI_SIMULATION is refused and wastes the round.
            max_batch: AtomicUsize::new(1),
            batch_refused: AtomicBool::new(false),
            quick_allowed: AtomicBool::new(false),
            dispatch_lock: Mutex::new(()),
            quota_pause: Mutex::new(None),
            busy_until: Mutex::new(None),
            started_at: now_iso_utc(),
        }
    }

    pub fn from_env() -> Self {
        Self::new(EngineConfig::from_env())
    }

    pub fn concurrency(&self) -> usize {
        self.config.concurrency
    }

    pub fn max_batch(&self) -> usize {
        self.max_batch.load(Ordering::Relaxed)
    }

    /// Batching needs MULTI_SIMULATION and Quick mode QUICK_MODE;
    /// without the first every batch is a single run. A 403 refusal
    /// outranks the permission list until the process restarts.
    pub fn configure_from_permissions(&self, permissions: &[String]) {
        let allowed = permissions.iter().any(|p| p == "MULTI_SIMULATION")
            && !self.batch_refused.load(Ordering::Relaxed);
        self.max_batch.store(
            if allowed { MULTI_SIMULATION_SIZE } else { 1 },
            Ordering::Relaxed,
        );
        self.quick_allowed.store(
            permissions.iter().any(|p| p == "QUICK_MODE"),
            Ordering::Relaxed,
        );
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

    /// Pack pending runs into batches up to the free slot budget and
    /// spawn a worker per batch. Runs that cannot start yet (no slot,
    /// quota exhausted, not signed in) stay queued/waiting with an
    /// honest message — nothing is marked running unless a worker
    /// actually owns it.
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
            let blocked = !signed_in || paused.is_some() || quota_remaining == Some(0);

            let in_flight = self.in_flight.lock().await.clone();
            let (holder_cost, super_cost) = self.holder_costs().await;
            let tasks = state.lab_tasks.read().await.clone();

            // Candidate runs, oldest task first (stored newest-first).
            let fields = state.brain_fields.read().await.clone();
            let individual = self.individual_tasks.lock().await.clone();
            let mut items: Vec<WorkItem> = Vec::new();
            let mut capacity: HashMap<u64, usize> = HashMap::new();
            let mut first_batch_free: HashSet<u64> = HashSet::new();
            let mut waiting: Vec<u64> = Vec::new();
            let mut settle_now: Vec<(u64, usize, Value, String)> = Vec::new();
            let mut finish_now: Vec<u64> = Vec::new();
            for task in tasks.iter().rev() {
                if !matches!(
                    task["status"].as_str(),
                    Some("queued" | "waiting" | "running")
                ) {
                    continue;
                }
                let Some(task_id) = task["id"].as_u64() else {
                    continue;
                };
                let runs = task_runs(task);
                let target = task_target(task, runs.len());
                if runs.is_empty() || target == 0 {
                    if task["status"].as_str() != Some("running") {
                        finish_now.push(task_id);
                    }
                    continue;
                }
                let settled = settled_indices(task);
                if settled.len() >= target {
                    finish_now.push(task_id);
                    continue;
                }
                let task_in_flight = in_flight.iter().filter(|(t, _)| *t == task_id).count();
                let cores =
                    (task["cores"].as_u64().unwrap_or(4) as usize).clamp(1, SIMULATION_SLOTS);
                let held = holder_cost.get(&task_id).copied().unwrap_or(0);
                capacity.insert(task_id, cores.saturating_sub(held));
                if held == 0 {
                    first_batch_free.insert(task_id);
                }
                let window = cores * self.max_batch() + self.max_batch();
                let mut taken = 0usize;
                for (index, run) in runs.iter().enumerate().take(target) {
                    if taken >= window || items.len() >= 400 {
                        break;
                    }
                    if settled.contains(&index) || in_flight.contains(&(task_id, index)) {
                        continue;
                    }
                    taken += 1;
                    let settings = simulation_settings_for(task, run);
                    match resolve_run_expression(run, task, &fields) {
                        Ok(expression) => {
                            let payload = simulation_payload(run, &expression, &settings);
                            items.push(WorkItem {
                                task_id,
                                run_index: index,
                                key: batch_key_for(run, &settings, individual.contains(&task_id)),
                                lab: task["lab"].as_str().unwrap_or_default().to_string(),
                                task_name: task["name"].as_str().unwrap_or_default().to_string(),
                                run: run.clone(),
                                expression,
                                settings,
                                payload,
                            });
                        }
                        Err(err) => {
                            // A run that can never be expanded fails on
                            // its own; it must not block its siblings.
                            if !blocked {
                                settle_now.push((task_id, index, run.clone(), err));
                            }
                        }
                    }
                }
                if task_in_flight == 0 {
                    waiting.push(task_id);
                }
            }

            for task_id in finish_now {
                self.finish_settled_task(state, task_id).await;
            }
            for (task_id, index, run, err) in settle_now {
                self.apply_outcome(
                    state,
                    task_id,
                    index,
                    &run,
                    ItemOutcome::Failed { message: err },
                )
                .await;
            }

            let mut claimed_tasks: HashSet<u64> = HashSet::new();
            if !blocked && !items.is_empty() {
                let free = self.slots.available_permits();
                let lend = state.preferences.read().await["lendIdleCores"]
                    .as_bool()
                    .unwrap_or(false);
                let mut batches = pack_batches(
                    &items,
                    free,
                    self.max_batch(),
                    quota_remaining,
                    &capacity,
                    &super_cost,
                    &first_batch_free,
                );
                if lend {
                    // Second pass ignoring per-task cores: idle slots go
                    // to whoever still has work, once every task had
                    // its own share in the first pass.
                    let used: usize = batches.iter().map(PackedBatch::slot_cost).sum();
                    let placed: HashSet<(u64, usize)> = batches
                        .iter()
                        .flat_map(|b| b.items.iter().map(|i| (i.task_id, i.run_index)))
                        .collect();
                    let rest: Vec<WorkItem> = items
                        .iter()
                        .filter(|i| !placed.contains(&(i.task_id, i.run_index)))
                        .cloned()
                        .collect();
                    let quota_left = quota_remaining
                        .map(|q| q - batches.iter().map(PackedBatch::quota_cost).sum::<i64>());
                    let mut super_after = super_cost.clone();
                    for batch in &batches {
                        if batch.key.sim_type == "SUPER" {
                            *super_after.entry(batch.owner_task).or_insert(0) += batch.slot_cost();
                        }
                    }
                    batches.extend(pack_batches(
                        &rest,
                        free.saturating_sub(used),
                        self.max_batch(),
                        quota_left,
                        &HashMap::new(),
                        &super_after,
                        &HashSet::new(),
                    ));
                }
                for batch in batches {
                    if let Some(owner) = self.claim_and_spawn(state, batch).await {
                        claimed_tasks.insert(owner);
                    }
                }
            }

            // Tasks still holding nothing and with runs left wait, with
            // the reason. Running tasks keep their progress message.
            let in_flight_now = self.in_flight.lock().await.clone();
            let still_waiting: Vec<u64> = waiting
                .into_iter()
                .filter(|id| !claimed_tasks.contains(id))
                .filter(|id| !in_flight_now.iter().any(|(t, _)| t == id))
                .collect();
            if !still_waiting.is_empty() {
                let reason = if !signed_in {
                    "Waiting: sign in to BRAIN to dispatch simulations".to_string()
                } else if let Some((secs, why)) = &paused {
                    format!("Waiting: {why} (retrying in about {secs}s)")
                } else if quota_remaining == Some(0) {
                    "Waiting: BRAIN simulation quota exhausted for today".to_string()
                } else {
                    "Waiting for a free simulation slot".to_string()
                };
                self.mark_waiting(state, &still_waiting, &reason).await;
                if signed_in && (paused.is_some() || quota_remaining == Some(0)) {
                    let delay = paused
                        .as_ref()
                        .map(|(secs, _)| *secs)
                        .or_else(|| quota.reset_secs.map(|s| s.clamp(30, 3600) as u64))
                        .unwrap_or(300);
                    self.schedule_redispatch(state, delay);
                }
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

    /// Slot cost held per owner task, and SUPER cost per owner task.
    async fn holder_costs(&self) -> (HashMap<u64, usize>, HashMap<u64, usize>) {
        let active = self.active.lock().await;
        let mut held: HashMap<u64, usize> = HashMap::new();
        let mut super_held: HashMap<u64, usize> = HashMap::new();
        for sim in active.values() {
            if sim.slot_cost > 0 {
                *held.entry(sim.task_id).or_insert(0) += sim.slot_cost;
                if sim.sim_type == "SUPER" {
                    *super_held.entry(sim.task_id).or_insert(0) += sim.slot_cost;
                }
            }
        }
        (held, super_held)
    }

    /// Validate a packed batch against current task states, persist
    /// parent/child rows, register active rows, and spawn its worker.
    /// Returns the owner task when a worker started.
    async fn claim_and_spawn(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        batch: PackedBatch,
    ) -> Option<u64> {
        // A task stopped/paused/deleted since the scan loses its runs;
        // the rest of the batch still goes.
        let live_items: Vec<WorkItem> = {
            let tasks = state.lab_tasks.read().await;
            batch
                .items
                .iter()
                .filter(|item| {
                    tasks.iter().any(|t| {
                        t["id"].as_u64() == Some(item.task_id)
                            && matches!(
                                t["status"].as_str(),
                                Some("queued" | "waiting" | "running")
                            )
                    })
                })
                .cloned()
                .collect()
        };
        if live_items.is_empty() {
            return None;
        }
        let cost = batch.slot_cost();
        let permit = self
            .slots
            .clone()
            .try_acquire_many_owned(cost as u32)
            .ok()?;
        let owner_task = live_items[0].task_id;
        let is_batch = live_items.len() > 1;
        let cancel = Arc::new(AtomicBool::new(false));

        // Rows first: the parent id must exist before the POST so the
        // platform id can be recorded the instant BRAIN answers.
        let holder_id = if is_batch {
            let first = &live_items[0];
            match self
                .insert_simulation_row(
                    state,
                    Some(owner_task),
                    None,
                    None,
                    &batch.key.sim_type,
                    true,
                    &format!("{} simulations", live_items.len()),
                    &first.settings,
                    &json!(
                        live_items
                            .iter()
                            .map(|i| i.payload.clone())
                            .collect::<Vec<_>>()
                    ),
                )
                .await
            {
                Ok(id) => id,
                Err(_) => return None,
            }
        } else {
            0 // replaced by the single row below
        };
        let mut claimed: Vec<ClaimedItem> = Vec::new();
        for item in &live_items {
            match self
                .insert_simulation_row(
                    state,
                    Some(item.task_id),
                    is_batch.then_some(holder_id),
                    Some(item.run_index),
                    &batch.key.sim_type,
                    false,
                    &item.expression,
                    &item.settings,
                    &item.payload,
                )
                .await
            {
                Ok(record_id) => claimed.push(ClaimedItem {
                    record_id,
                    task_id: item.task_id,
                    run_index: item.run_index,
                    lab: item.lab.clone(),
                    task_name: item.task_name.clone(),
                    run: item.run.clone(),
                    expression: item.expression.clone(),
                    settings: item.settings.clone(),
                    payload: item.payload.clone(),
                    platform_id: None,
                }),
                Err(err) => {
                    self.apply_outcome(
                        state,
                        item.task_id,
                        item.run_index,
                        &item.run,
                        ItemOutcome::Failed {
                            message: format!("Could not record simulation locally: {err}"),
                        },
                    )
                    .await;
                }
            }
        }
        if claimed.is_empty() {
            if is_batch {
                self.update_simulation(
                    state,
                    holder_id,
                    "failed",
                    None,
                    None,
                    Some("No child could be recorded"),
                    None,
                )
                .await;
            }
            return None;
        }
        // A batch that lost children to local recording errors may be
        // down to one: submit it as a single under its child row and
        // retire the parent row.
        let is_batch = claimed.len() > 1;
        let holder_id = if is_batch {
            holder_id
        } else {
            if holder_id != 0 {
                let _ = sqlx::query("DELETE FROM simulations WHERE id = ?")
                    .bind(holder_id)
                    .execute(state.db.pool())
                    .await;
                let _ = sqlx::query("UPDATE simulations SET parent_id = NULL WHERE id = ?")
                    .bind(claimed[0].record_id)
                    .execute(state.db.pool())
                    .await;
            }
            claimed[0].record_id
        };

        {
            let mut active = self.active.lock().await;
            let mut in_flight = self.in_flight.lock().await;
            if is_batch {
                let first = &claimed[0];
                active.insert(
                    holder_id,
                    ActiveSim {
                        record_id: holder_id,
                        parent_id: None,
                        is_batch: true,
                        task_id: owner_task,
                        lab: first.lab.clone(),
                        task_name: first.task_name.clone(),
                        platform_id: None,
                        child_platform_ids: Vec::new(),
                        expression: format!("{} simulations", claimed.len()),
                        settings: first.settings.clone(),
                        sim_type: batch.key.sim_type.clone(),
                        slot_cost: cost,
                        created_at: now_iso_utc(),
                        submitted_at: None,
                        started_epoch: epoch_secs(),
                        progress: None,
                        platform_status: None,
                        message: Some(format!(
                            "Submitting batch of {} to BRAIN ({})",
                            claimed.len(),
                            batch.key.describe()
                        )),
                        cancel: cancel.clone(),
                    },
                );
            }
            for item in &claimed {
                in_flight.insert((item.task_id, item.run_index));
                active.insert(
                    item.record_id,
                    ActiveSim {
                        record_id: item.record_id,
                        parent_id: is_batch.then_some(holder_id),
                        is_batch: false,
                        task_id: item.task_id,
                        lab: item.lab.clone(),
                        task_name: item.task_name.clone(),
                        platform_id: None,
                        child_platform_ids: Vec::new(),
                        expression: item.expression.clone(),
                        settings: item.settings.clone(),
                        sim_type: batch.key.sim_type.clone(),
                        slot_cost: if is_batch { 0 } else { cost },
                        created_at: now_iso_utc(),
                        submitted_at: None,
                        started_epoch: epoch_secs(),
                        progress: None,
                        platform_status: None,
                        message: Some(if is_batch {
                            format!("In batch of {} ({})", claimed.len(), batch.key.describe())
                        } else {
                            "Submitting simulation to BRAIN".to_string()
                        }),
                        cancel: cancel.clone(),
                    },
                );
            }
        }
        // Mark owning tasks running with honest counts.
        let task_ids: HashSet<u64> = claimed.iter().map(|i| i.task_id).collect();
        for task_id in task_ids {
            self.refresh_task_counts(state, task_id, None).await;
        }

        let work = BatchWork {
            holder_id,
            key: batch.key.clone(),
            items: claimed,
            cancel,
            resume_platform_id: None,
        };
        let engine = self.clone();
        let st = state.clone();
        tokio::spawn(async move {
            engine.run_batch(&st, work, permit).await;
            engine.dispatch(&st).await;
        });
        Some(owner_task)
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
    // Worker: submit -> poll parent -> read children -> persist
    // ------------------------------------------------------------------

    async fn run_batch(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        work: BatchWork,
        _permit: OwnedSemaphorePermit,
    ) {
        let deadline = tokio::time::Instant::now() + self.config.timeout;
        let platform_id = match &work.resume_platform_id {
            Some(id) => id.clone(),
            None => match self.submit_batch(state, &work).await {
                SubmitStep::Submitted(id) => id,
                SubmitStep::Settled => return,
            },
        };
        // Children already listed before a restart are read directly.
        if work.items.iter().all(|i| i.platform_id.is_some()) && work.items.len() > 1 {
            let children: Vec<(String, Value)> = work
                .items
                .iter()
                .map(|i| (i.platform_id.clone().unwrap_or_default(), i.payload.clone()))
                .collect();
            self.read_children(state, &work, &children, deadline).await;
            self.finish_holder(state, &work, "complete", None).await;
            return;
        }
        if work.items.len() == 1 {
            let item = &work.items[0];
            let outcome = self
                .poll_item(state, item, &platform_id, &work.cancel, deadline)
                .await;
            self.settle_item(state, item, outcome).await;
            self.active.lock().await.remove(&work.holder_id);
            self.emit_state(state).await;
            return;
        }
        self.poll_parent(state, &work, &platform_id, deadline).await;
    }

    /// POST the batch/single and record the platform id immediately.
    /// Every non-accepted outcome is settled here (requeue, per-child
    /// rejection, or failure) and reported as `Settled`.
    async fn submit_batch(self: &Arc<Self>, state: &Arc<AppState>, work: &BatchWork) -> SubmitStep {
        let is_batch = work.items.len() > 1;
        self.set_rows_status(state, work, "submitting").await;
        let payload = if is_batch {
            json!(
                work.items
                    .iter()
                    .map(|i| i.payload.clone())
                    .collect::<Vec<_>>()
            )
        } else {
            work.items[0].payload.clone()
        };
        let resp = match state.brain.submit_simulation(&payload).await {
            Ok(resp) => resp,
            Err(err) => {
                // The request may or may not have reached BRAIN; the
                // runs go back in the queue behind a pause rather than
                // failing for a network problem. If BRAIN did start
                // it, that simulation is untracked — quota headers on
                // the next answer keep the accounting honest.
                let secs = 60;
                self.set_quota_pause(secs, "BRAIN unreachable; dispatch paused".into())
                    .await;
                self.requeue_batch(
                    state,
                    work,
                    &format!("Waiting: could not reach BRAIN ({err}); retrying in about {secs}s"),
                )
                .await;
                self.schedule_redispatch(state, secs);
                return SubmitStep::Settled;
            }
        };
        match parse_submit_response(&resp) {
            SubmitOutcome::Accepted {
                platform_id,
                retry_after_secs,
            } => {
                self.on_submitted(state, work, &platform_id).await;
                if let Some(secs) = retry_after_secs {
                    self.sleep_cancellable(&work.cancel, Duration::from_secs(secs.min(300)))
                        .await;
                }
                SubmitStep::Submitted(platform_id)
            }
            SubmitOutcome::Quota { retry_after_secs } => {
                let secs = retry_after_secs.unwrap_or(300);
                let concurrent = resp
                    .body
                    .to_string()
                    .contains("CONCURRENT_SIMULATION_LIMIT");
                let why = if concurrent {
                    *self.busy_until.lock().await = Some(
                        tokio::time::Instant::now() + Duration::from_secs(secs.clamp(5, 3600)),
                    );
                    "BRAIN is busy with simulations started elsewhere".to_string()
                } else {
                    "BRAIN rate limit / quota pause".to_string()
                };
                self.set_quota_pause(secs, why.clone()).await;
                self.requeue_batch(
                    state,
                    work,
                    &format!("Waiting: {why}; retrying in about {secs}s"),
                )
                .await;
                self.schedule_redispatch(state, secs);
                SubmitStep::Settled
            }
            SubmitOutcome::Forbidden { .. } if is_batch => {
                // The account cannot use multi-simulations after all:
                // latch batching off and resend as singles.
                self.batch_refused.store(true, Ordering::Relaxed);
                self.max_batch.store(1, Ordering::Relaxed);
                self.requeue_batch(
                    state,
                    work,
                    "Waiting: BRAIN refused the batch; resending as single simulations",
                )
                .await;
                SubmitStep::Settled
            }
            SubmitOutcome::Rejected { message, per_child } => {
                match per_child {
                    Some(reasons) if is_batch && reasons.len() == work.items.len() => {
                        // Only the children BRAIN objected to fail; the
                        // rest go back in the queue untouched.
                        let mut requeue_items: Vec<ClaimedItem> = Vec::new();
                        for (item, reason) in work.items.iter().zip(reasons.iter()) {
                            match reason {
                                Some(reason) => {
                                    self.settle_item(
                                        state,
                                        item,
                                        ItemOutcome::Failed {
                                            message: reason.clone(),
                                        },
                                    )
                                    .await;
                                }
                                None => requeue_items.push(item.clone()),
                            }
                        }
                        self.finish_holder(state, work, "failed", Some(&message))
                            .await;
                        if !requeue_items.is_empty() {
                            let partial = BatchWork {
                                holder_id: work.holder_id,
                                key: work.key.clone(),
                                items: requeue_items,
                                cancel: work.cancel.clone(),
                                resume_platform_id: None,
                            };
                            self.release_items(
                                state,
                                &partial,
                                "Waiting: resubmitting after BRAIN rejected part of the batch",
                            )
                            .await;
                        }
                    }
                    _ => {
                        for item in &work.items {
                            self.settle_item(
                                state,
                                item,
                                ItemOutcome::Failed {
                                    message: message.clone(),
                                },
                            )
                            .await;
                        }
                        if is_batch {
                            self.finish_holder(state, work, "failed", Some(&message))
                                .await;
                        }
                    }
                }
                SubmitStep::Settled
            }
            SubmitOutcome::Unauthorized { message } => {
                let secs = 120;
                self.set_quota_pause(secs, "BRAIN session expired; sign in again".into())
                    .await;
                self.requeue_batch(state, work, &format!("Waiting: {message}"))
                    .await;
                self.schedule_redispatch(state, secs);
                SubmitStep::Settled
            }
            SubmitOutcome::Failed { message } | SubmitOutcome::Forbidden { message } => {
                for item in &work.items {
                    self.settle_item(
                        state,
                        item,
                        ItemOutcome::Failed {
                            message: message.clone(),
                        },
                    )
                    .await;
                }
                if is_batch {
                    self.finish_holder(state, work, "failed", Some(&message))
                        .await;
                }
                SubmitStep::Settled
            }
        }
    }

    async fn on_submitted(&self, state: &Arc<AppState>, work: &BatchWork, platform_id: &str) {
        let now = now_iso_utc();
        let _ = sqlx::query(
            "UPDATE simulations SET platform_id = ?, status = 'running', submitted_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(platform_id)
        .bind(&now)
        .bind(&now)
        .bind(work.holder_id)
        .execute(state.db.pool())
        .await;
        if work.items.len() > 1 {
            // Children are running under the parent; their own platform
            // ids arrive when the parent lists them.
            let _ = sqlx::query(
                "UPDATE simulations SET status = 'running', submitted_at = ?, updated_at = ? WHERE parent_id = ?",
            )
            .bind(&now)
            .bind(&now)
            .bind(work.holder_id)
            .execute(state.db.pool())
            .await;
        }
        {
            let mut active = self.active.lock().await;
            if let Some(sim) = active.get_mut(&work.holder_id) {
                sim.platform_id = Some(platform_id.to_string());
                sim.submitted_at = Some(now.clone());
                sim.message = Some(if work.items.len() > 1 {
                    format!(
                        "Batch of {} running on BRAIN ({})",
                        work.items.len(),
                        work.key.describe()
                    )
                } else {
                    format!("Simulation {platform_id} running on BRAIN")
                });
            }
        }
        *state.sims_used_today.write().await += work.key.quota_cost() * work.items.len() as i64;
        let task_ids: HashSet<u64> = work.items.iter().map(|i| i.task_id).collect();
        for task_id in task_ids {
            self.refresh_task_counts(
                state,
                task_id,
                Some(if work.items.len() > 1 {
                    format!("Batch of {} running on BRAIN", work.items.len())
                } else {
                    format!("Simulation {platform_id} running on BRAIN")
                }),
            )
            .await;
        }
        self.emit_state(state).await;
    }

    /// Poll a batch parent until it lists its children or ends.
    async fn poll_parent(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        work: &BatchWork,
        platform_id: &str,
        deadline: tokio::time::Instant,
    ) {
        let mut delay = self.config.poll_interval;
        loop {
            if work.cancel.load(Ordering::Relaxed) {
                // The cancel may have landed while the POST was out,
                // before there was an id to delete; do it now.
                let _ = state.brain.cancel_simulation(platform_id).await;
                self.settle_batch_cancelled(state, work).await;
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                let message = format!(
                    "Batch {platform_id} did not finish within {}s; giving up polling (it may still exist on BRAIN)",
                    self.config.timeout.as_secs()
                );
                for item in &work.items {
                    self.settle_item(
                        state,
                        item,
                        ItemOutcome::Failed {
                            message: message.clone(),
                        },
                    )
                    .await;
                }
                self.finish_holder(state, work, "failed", Some(&message))
                    .await;
                return;
            }
            match state.brain.simulation_status(platform_id).await {
                Ok(resp) => match parse_poll_response(&resp, self.config.poll_interval) {
                    PollOutcome::Fanout {
                        children,
                        platform_status,
                        message,
                    } => {
                        self.on_fanout(
                            state,
                            work,
                            &children,
                            platform_status.as_deref(),
                            message.as_deref(),
                        )
                        .await;
                        // Read each child body once for matching; the
                        // per-child poll then reads it to completion.
                        let mut bodies: Vec<(String, Value)> = Vec::new();
                        for child_id in &children {
                            let body = state
                                .brain
                                .simulation_status(child_id)
                                .await
                                .map(|r| r.body)
                                .unwrap_or(Value::Null);
                            bodies.push((child_id.clone(), body));
                        }
                        self.read_children(state, work, &bodies, deadline).await;
                        self.finish_holder(state, work, "complete", message.as_deref())
                            .await;
                        return;
                    }
                    PollOutcome::Running {
                        progress,
                        platform_status,
                        message,
                        delay: next,
                    } => {
                        delay = next;
                        self.on_holder_progress(
                            state,
                            work,
                            progress,
                            platform_status.as_deref(),
                            message.as_deref(),
                        )
                        .await;
                    }
                    PollOutcome::Complete { message, .. } => {
                        // A batch parent completing without listing
                        // children gives no per-run results to record.
                        let message = message.unwrap_or_else(|| {
                            "The batch finished but BRAIN listed no child simulations".to_string()
                        });
                        for item in &work.items {
                            self.settle_item(
                                state,
                                item,
                                ItemOutcome::Failed {
                                    message: message.clone(),
                                },
                            )
                            .await;
                        }
                        self.finish_holder(state, work, "failed", Some(&message))
                            .await;
                        return;
                    }
                    PollOutcome::Failed { message } => {
                        if resource_failure(&message) {
                            // Keep these tasks out of shared batches:
                            // one heavy child must not cancel siblings.
                            let mut individual = self.individual_tasks.lock().await;
                            for item in &work.items {
                                individual.insert(item.task_id);
                            }
                        }
                        for item in &work.items {
                            self.settle_item(
                                state,
                                item,
                                ItemOutcome::Failed {
                                    message: message.clone(),
                                },
                            )
                            .await;
                        }
                        self.finish_holder(state, work, "failed", Some(&message))
                            .await;
                        return;
                    }
                    PollOutcome::Retry {
                        message,
                        delay: next,
                    } => {
                        delay = next;
                        self.on_holder_progress(state, work, None, None, Some(&message))
                            .await;
                    }
                },
                Err(err) => {
                    delay = (delay * 2).min(self.config.max_poll_interval);
                    self.on_holder_progress(
                        state,
                        work,
                        None,
                        None,
                        Some(&format!("Polling BRAIN failed ({err}); retrying")),
                    )
                    .await;
                }
            }
            self.sleep_cancellable(&work.cancel, delay).await;
        }
    }

    async fn on_fanout(
        &self,
        state: &Arc<AppState>,
        work: &BatchWork,
        children: &[String],
        platform_status: Option<&str>,
        message: Option<&str>,
    ) {
        let now = now_iso_utc();
        let _ = sqlx::query(
            "UPDATE simulations SET child_ids_json = ?, progress = 1.0, message = COALESCE(?, message), updated_at = ? WHERE id = ?",
        )
        .bind(json!(children).to_string())
        .bind(message)
        .bind(&now)
        .bind(work.holder_id)
        .execute(state.db.pool())
        .await;
        if let Some(sim) = self.active.lock().await.get_mut(&work.holder_id) {
            sim.child_platform_ids = children.to_vec();
            sim.progress = Some(1.0);
            if let Some(s) = platform_status {
                sim.platform_status = Some(s.to_string());
            }
            sim.message = Some(format!(
                "Batch dispatched {} child simulations; reading results",
                children.len()
            ));
        }
        self.emit_state(state).await;
    }

    /// Attribute listed children to items and read each to completion.
    /// Items BRAIN did not list fail honestly instead of being matched
    /// to somebody else's alpha.
    async fn read_children(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        work: &BatchWork,
        children: &[(String, Value)],
        deadline: tokio::time::Instant,
    ) {
        let payloads: Vec<Value> = work.items.iter().map(|i| i.payload.clone()).collect();
        let matched = match_children(&payloads, children);
        for (index, item) in work.items.iter().enumerate() {
            if work.cancel.load(Ordering::Relaxed) {
                self.settle_item(state, item, ItemOutcome::Cancelled).await;
                continue;
            }
            match matched.get(&index) {
                Some((child_id, positional)) => {
                    // Record the child id before reading it, so a
                    // restart resumes this child, not the whole batch.
                    let now = now_iso_utc();
                    let _ = sqlx::query(
                        "UPDATE simulations SET platform_id = ?, status = 'running', updated_at = ? WHERE id = ?",
                    )
                    .bind(child_id)
                    .bind(&now)
                    .bind(item.record_id)
                    .execute(state.db.pool())
                    .await;
                    if let Some(sim) = self.active.lock().await.get_mut(&item.record_id) {
                        sim.platform_id = Some(child_id.clone());
                        sim.message = Some("Reading child result from BRAIN".to_string());
                    }
                    let mut outcome = self
                        .poll_item(state, item, child_id, &work.cancel, deadline)
                        .await;
                    if *positional && let ItemOutcome::Failed { message } = &mut outcome {
                        *message = format!("{message} (matched to this run by submission order)");
                    }
                    self.settle_item(state, item, outcome).await;
                }
                None => {
                    self.settle_item(
                        state,
                        item,
                        ItemOutcome::Failed {
                            message: "BRAIN did not report a result for this simulation"
                                .to_string(),
                        },
                    )
                    .await;
                }
            }
        }
    }

    /// Poll one simulation (single or batch child) to completion.
    async fn poll_item(
        &self,
        state: &Arc<AppState>,
        item: &ClaimedItem,
        platform_id: &str,
        cancel: &Arc<AtomicBool>,
        deadline: tokio::time::Instant,
    ) -> ItemOutcome {
        let mut delay = self.config.poll_interval;
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = state.brain.cancel_simulation(platform_id).await;
                return ItemOutcome::Cancelled;
            }
            if tokio::time::Instant::now() >= deadline {
                return ItemOutcome::Failed {
                    message: format!(
                        "Simulation {platform_id} did not finish within {}s; giving up polling (it may still exist on BRAIN)",
                        self.config.timeout.as_secs()
                    ),
                };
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
                        self.on_item_progress(
                            state,
                            item,
                            progress,
                            platform_status.as_deref(),
                            message.as_deref(),
                        )
                        .await;
                    }
                    PollOutcome::Complete { alpha_id, message } => {
                        let metrics = self
                            .on_complete(state, item.record_id, &alpha_id, message)
                            .await;
                        return ItemOutcome::Complete { alpha_id, metrics };
                    }
                    PollOutcome::Fanout { .. } => {
                        return ItemOutcome::Failed {
                            message: "BRAIN reported child simulations under a single simulation"
                                .to_string(),
                        };
                    }
                    PollOutcome::Failed { message } => {
                        if resource_failure(&message) {
                            self.individual_tasks.lock().await.insert(item.task_id);
                        }
                        return ItemOutcome::Failed { message };
                    }
                    PollOutcome::Retry {
                        message,
                        delay: next,
                    } => {
                        delay = next;
                        self.on_item_progress(state, item, None, None, Some(&message))
                            .await;
                    }
                },
                Err(err) => {
                    delay = (delay * 2).min(self.config.max_poll_interval);
                    self.on_item_progress(
                        state,
                        item,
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

    async fn on_holder_progress(
        &self,
        state: &Arc<AppState>,
        work: &BatchWork,
        progress: Option<f64>,
        platform_status: Option<&str>,
        message: Option<&str>,
    ) {
        if let Some(sim) = self.active.lock().await.get_mut(&work.holder_id) {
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
        .bind(work.holder_id)
        .execute(state.db.pool())
        .await;
        self.emit_state(state).await;
    }

    async fn on_item_progress(
        &self,
        state: &Arc<AppState>,
        item: &ClaimedItem,
        progress: Option<f64>,
        platform_status: Option<&str>,
        message: Option<&str>,
    ) {
        if let Some(sim) = self.active.lock().await.get_mut(&item.record_id) {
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
        .bind(item.record_id)
        .execute(state.db.pool())
        .await;
        if let Some(m) = message {
            self.refresh_task_counts(state, item.task_id, Some(m.to_string()))
                .await;
        }
        self.emit_state(state).await;
    }

    /// Fetch the finished alpha's metrics and checks, persist the
    /// result row, and add the alpha to the local pool. Completion
    /// stands even if the fetch fails; no figure is invented.
    async fn on_complete(
        &self,
        state: &Arc<AppState>,
        record_id: i64,
        alpha_id: &str,
        message: Option<String>,
    ) -> Value {
        let alpha = state
            .brain
            .get_json::<Value>(&format!("/alphas/{alpha_id}"))
            .await
            .ok();
        let metrics = alpha.as_ref().map(extract_metrics).unwrap_or_else(|| {
            json!({ "alphaId": alpha_id, "sharpe": null, "fitness": null, "turnover": null,
                    "returns": null, "drawdown": null, "margin": null, "checks": [] })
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
        metrics
    }

    /// Checks often arrive PENDING (correlation checks especially).
    /// Refresh them once from BRAIN's check endpoint in the background
    /// and store the settled answer on the result row, the task result
    /// and the pooled alpha. Nothing is estimated locally.
    fn spawn_checks_refresh(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        record_id: i64,
        task_id: u64,
        alpha_id: String,
        current_checks: Value,
    ) {
        if !checks_need_refresh(&current_checks) {
            return;
        }
        let engine = self.clone();
        let st = state.clone();
        tokio::spawn(async move {
            let Ok(body) = st
                .brain
                .poll_json(&format!("/alphas/{alpha_id}/check"))
                .await
            else {
                return;
            };
            let fresh = body["is"]["checks"].clone();
            let Some(merged) = merge_checks(&current_checks, &fresh) else {
                return;
            };
            let summary = checks_summary(&merged);
            let row: Option<(String,)> = sqlx::query_as(
                "SELECT metrics_json FROM simulation_results WHERE simulation_id = ?",
            )
            .bind(record_id)
            .fetch_optional(st.db.pool())
            .await
            .ok()
            .flatten();
            if let Some((raw,)) = row
                && let Ok(mut metrics) = serde_json::from_str::<Value>(&raw)
            {
                apply_checks_summary(&mut metrics, &merged, &summary);
                let _ = sqlx::query(
                    "UPDATE simulation_results SET metrics_json = ?, fetched_at = ? WHERE simulation_id = ?",
                )
                .bind(metrics.to_string())
                .bind(now_iso_utc())
                .bind(record_id)
                .execute(st.db.pool())
                .await;
            }
            {
                let mut tasks = st.lab_tasks.write().await;
                let mut changed = false;
                for task in tasks.iter_mut() {
                    if task["id"].as_u64() != Some(task_id) {
                        continue;
                    }
                    if let Some(results) = task["results"].as_array_mut() {
                        for result in results.iter_mut() {
                            if result["alphaId"].as_str() == Some(alpha_id.as_str()) {
                                apply_checks_summary(result, &merged, &summary);
                                changed = true;
                            }
                        }
                    }
                    if task["best"]["alphaId"].as_str() == Some(alpha_id.as_str()) {
                        let mut best = task["best"].clone();
                        apply_checks_summary(&mut best, &merged, &summary);
                        task["best"] = best;
                        changed = true;
                    }
                }
                if changed {
                    save_json_vec("lab_tasks.json", &tasks);
                }
            }
            {
                let mut alphas = st.brain_alphas.write().await;
                if let Some(alpha) = alphas
                    .iter_mut()
                    .find(|a| a["alphaId"].as_str() == Some(alpha_id.as_str()))
                {
                    alpha["checks"] = merged.clone();
                    alpha["failedChecks"] = summary["failedChecks"].clone();
                    alpha["pending"] = summary["pendingChecks"].clone();
                    alpha["submittable"] = summary["submittable"].clone();
                    for key in ["prodCorrelation", "selfCorrelation", "powerPoolCorrelation"] {
                        if summary[key].is_number() {
                            alpha[key] = summary[key].clone();
                        }
                    }
                }
            }
            engine.emit_state(&st).await;
        });
    }

    // ------------------------------------------------------------------
    // Settling runs onto their tasks
    // ------------------------------------------------------------------

    /// End one claimed run: persist its row, drop it from the active
    /// set, and score it on its task. Cancelled runs count as failed
    /// (with the reason kept) so the task still reaches its target;
    /// a task the user already stopped keeps its frozen counts.
    async fn settle_item(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        item: &ClaimedItem,
        outcome: ItemOutcome,
    ) {
        self.in_flight
            .lock()
            .await
            .remove(&(item.task_id, item.run_index));
        self.active.lock().await.remove(&item.record_id);
        match &outcome {
            ItemOutcome::Complete { alpha_id, metrics } => {
                self.update_simulation(
                    state,
                    item.record_id,
                    "complete",
                    Some(alpha_id),
                    Some(1.0),
                    None,
                    None,
                )
                .await;
                self.spawn_checks_refresh(
                    state,
                    item.record_id,
                    item.task_id,
                    alpha_id.clone(),
                    metrics["checks"].clone(),
                );
            }
            ItemOutcome::Failed { message } => {
                self.update_simulation(
                    state,
                    item.record_id,
                    "failed",
                    None,
                    None,
                    Some(message),
                    Some(message),
                )
                .await;
            }
            ItemOutcome::Cancelled => {
                self.update_simulation(
                    state,
                    item.record_id,
                    "cancelled",
                    None,
                    None,
                    Some("Cancelled"),
                    None,
                )
                .await;
            }
        }
        self.apply_outcome(state, item.task_id, item.run_index, &item.run, outcome)
            .await;
        self.emit_state(state).await;
    }

    async fn settle_batch_cancelled(self: &Arc<Self>, state: &Arc<AppState>, work: &BatchWork) {
        for item in &work.items {
            self.settle_item(state, item, ItemOutcome::Cancelled).await;
        }
        if work.items.len() > 1 {
            self.finish_holder(state, work, "cancelled", Some("Cancelled"))
                .await;
        }
    }

    /// Score one settled run on its task and finish the task when its
    /// target is reached.
    async fn apply_outcome(
        &self,
        state: &Arc<AppState>,
        task_id: u64,
        run_index: usize,
        run: &Value,
        outcome: ItemOutcome,
    ) {
        let in_flight_count = self
            .in_flight
            .lock()
            .await
            .iter()
            .filter(|(t, _)| *t == task_id)
            .count();
        let mut tasks = state.lab_tasks.write().await;
        let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(task_id)) else {
            return;
        };
        if matches!(
            task["status"].as_str(),
            Some("cancelled" | "complete" | "failed")
        ) {
            return;
        }
        // The same index settling twice (a resumed child racing a
        // requeue) must not double-count.
        if settled_indices(task).contains(&run_index) {
            return;
        }
        match &outcome {
            ItemOutcome::Complete { alpha_id, metrics } => {
                apply_run_result(task, run, run_index, Some(alpha_id), Some(metrics), None);
            }
            ItemOutcome::Failed { message } => {
                apply_run_result(task, run, run_index, None, None, Some(message));
            }
            ItemOutcome::Cancelled => {
                apply_run_result(task, run, run_index, None, None, Some("Cancelled"));
            }
        }
        finish_or_refresh_task(task, in_flight_count, None);
        save_json_vec("lab_tasks.json", &tasks);
    }

    /// Update a task's running/queued counts and message without
    /// settling a run (claim, progress, requeue).
    async fn refresh_task_counts(
        &self,
        state: &Arc<AppState>,
        task_id: u64,
        message: Option<String>,
    ) {
        let in_flight_count = self
            .in_flight
            .lock()
            .await
            .iter()
            .filter(|(t, _)| *t == task_id)
            .count();
        let mut tasks = state.lab_tasks.write().await;
        let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(task_id)) else {
            return;
        };
        if matches!(
            task["status"].as_str(),
            Some("cancelled" | "complete" | "failed" | "paused")
        ) {
            return;
        }
        finish_or_refresh_task(task, in_flight_count, message.as_deref());
        save_json_vec("lab_tasks.json", &tasks);
    }

    /// Finish a task whose runs have all settled (or which has none).
    async fn finish_settled_task(&self, state: &Arc<AppState>, task_id: u64) {
        let mut tasks = state.lab_tasks.write().await;
        let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(task_id)) else {
            return;
        };
        if matches!(
            task["status"].as_str(),
            Some("cancelled" | "complete" | "failed")
        ) {
            return;
        }
        if task_runs(task).is_empty() {
            task["status"] = json!("failed");
            task["error"] =
                json!("Task has no expression to simulate yet (this lab generated no runs)");
            task["message"] = task["error"].clone();
            task["running"] = json!(0);
            task["queued"] = json!(0);
            task["finishedAt"] = json!(now_iso_utc());
        } else {
            finish_or_refresh_task(task, 0, None);
        }
        save_json_vec("lab_tasks.json", &tasks);
    }

    /// Put a batch's runs back in the queue: rows and active entries
    /// are dropped, indices freed, tasks wait with the reason. Used
    /// when BRAIN never accepted the submission (quota, busy, refused
    /// batch, unreachable), so no run is failed for it.
    async fn requeue_batch(&self, state: &Arc<AppState>, work: &BatchWork, reason: &str) {
        self.release_items(state, work, reason).await;
        if work.items.len() > 1 {
            self.active.lock().await.remove(&work.holder_id);
            let _ = sqlx::query("DELETE FROM simulations WHERE id = ?")
                .bind(work.holder_id)
                .execute(state.db.pool())
                .await;
        }
        self.emit_state(state).await;
    }

    async fn release_items(&self, state: &Arc<AppState>, work: &BatchWork, reason: &str) {
        {
            let mut in_flight = self.in_flight.lock().await;
            let mut active = self.active.lock().await;
            for item in &work.items {
                in_flight.remove(&(item.task_id, item.run_index));
                active.remove(&item.record_id);
            }
        }
        for item in &work.items {
            let _ = sqlx::query("DELETE FROM simulations WHERE id = ?")
                .bind(item.record_id)
                .execute(state.db.pool())
                .await;
        }
        let task_ids: HashSet<u64> = work.items.iter().map(|i| i.task_id).collect();
        for task_id in task_ids {
            self.refresh_task_counts(state, task_id, Some(reason.to_string()))
                .await;
        }
    }

    async fn finish_holder(
        &self,
        state: &Arc<AppState>,
        work: &BatchWork,
        status: &str,
        message: Option<&str>,
    ) {
        self.active.lock().await.remove(&work.holder_id);
        self.update_simulation(
            state,
            work.holder_id,
            status,
            None,
            Some(1.0),
            message,
            None,
        )
        .await;
        self.emit_state(state).await;
    }

    async fn set_rows_status(&self, state: &Arc<AppState>, work: &BatchWork, status: &str) {
        let now = now_iso_utc();
        let _ = sqlx::query(
            "UPDATE simulations SET status = ?, updated_at = ? WHERE id = ? OR parent_id = ?",
        )
        .bind(status)
        .bind(&now)
        .bind(work.holder_id)
        .bind(work.holder_id)
        .execute(state.db.pool())
        .await;
    }

    // ------------------------------------------------------------------
    // Cancellation / queue dropping
    // ------------------------------------------------------------------

    /// Cancel one simulation by local record id (the Matrix screen's
    /// route). A batch parent cancels the whole batch; a batch child
    /// cannot be cancelled alone and is left running. Without
    /// `force`, a cancel BRAIN does not acknowledge leaves the
    /// simulation running; with `force` the local slot is freed
    /// regardless and its runs settle as cancelled.
    pub async fn cancel_simulation(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        record_id: i64,
        force: bool,
    ) -> (bool, Option<Value>) {
        let active = self.active.lock().await.get(&record_id).cloned();
        let Some(sim) = active else {
            // Not in flight here: settle the stored row if it claims
            // to be running, so nothing is stuck. Its run is scored
            // cancelled on the task.
            type StoredRow = (i64, Option<i64>, Option<i64>, Option<i64>, String);
            let row: Option<StoredRow> = sqlx::query_as(
                "SELECT id, task_id, parent_id, run_index, status FROM simulations WHERE id = ?",
            )
            .bind(record_id)
            .fetch_optional(state.db.pool())
            .await
            .ok()
            .flatten();
            return match row {
                Some((id, task_id, parent_id, run_index, status))
                    if matches!(
                        status.as_str(),
                        "queued" | "waiting" | "submitting" | "running"
                    ) =>
                {
                    if parent_id.is_some() {
                        return (false, Some(json!({ "id": id, "status": "RUNNING" })));
                    }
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
                    if let (Some(task_id), Some(run_index)) = (task_id, run_index) {
                        let run = self
                            .task_snapshot(state, task_id as u64)
                            .await
                            .and_then(|t| task_runs(&t).get(run_index as usize).cloned())
                            .unwrap_or_else(|| json!({}));
                        self.apply_outcome(
                            state,
                            task_id as u64,
                            run_index as usize,
                            &run,
                            ItemOutcome::Cancelled,
                        )
                        .await;
                    }
                    self.emit_state(state).await;
                    (false, Some(json!({ "id": id, "status": "CANCELLED" })))
                }
                Some((id, _, _, _, status)) => (
                    false,
                    Some(json!({ "id": id, "status": status.to_uppercase() })),
                ),
                None => (false, None),
            };
        };
        if sim.parent_id.is_some() {
            // A child rides in its parent's slot; only the batch can
            // be cancelled.
            return (false, Some(sim_row(&sim)));
        }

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
            // Give the worker a moment to settle rows/tasks itself.
            for _ in 0..30 {
                if !self.active.lock().await.contains_key(&record_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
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

    /// Cancel a task's in-flight simulations, if any (task stop
    /// button). A batch shared with other tasks is left to finish —
    /// cancelling it would take their runs with it — and this task's
    /// results are discarded when it lands because the task is
    /// already settled cancelled by the caller.
    pub async fn cancel_task_simulation(self: &Arc<Self>, state: &Arc<AppState>, task_id: u64) {
        let holders: Vec<i64> = {
            let active = self.active.lock().await;
            let mut holders: Vec<i64> = Vec::new();
            for sim in active.values() {
                if sim.task_id != task_id || sim.parent_id.is_some() {
                    continue;
                }
                if sim.is_batch {
                    let shared = active
                        .values()
                        .any(|c| c.parent_id == Some(sim.record_id) && c.task_id != task_id);
                    if shared {
                        continue;
                    }
                }
                holders.push(sim.record_id);
            }
            holders
        };
        for record_id in holders {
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
    // Boot reconciliation: no run may stay "running" forever, and no
    // submitted simulation is resubmitted (quota is spent once).
    // ------------------------------------------------------------------

    pub async fn reconcile_on_boot(self: &Arc<Self>, state: &Arc<AppState>) {
        let signed_in = *state.signed_in.read().await;
        #[derive(sqlx::FromRow)]
        struct Row {
            id: i64,
            task_id: Option<i64>,
            parent_id: Option<i64>,
            run_index: Option<i64>,
            is_batch: i64,
            platform_id: Option<String>,
            expression: String,
            settings_json: String,
            payload_json: Option<String>,
            status: String,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, task_id, parent_id, run_index, is_batch, platform_id,
                    expression, settings_json, payload_json, status
             FROM simulations
             WHERE status IN ('queued','waiting','submitting','running')
             ORDER BY id",
        )
        .fetch_all(state.db.pool())
        .await
        .unwrap_or_default();

        let tasks_snapshot = state.lab_tasks.read().await.clone();
        let item_from_row = |row: &Row| -> Option<ClaimedItem> {
            let task_id = row.task_id? as u64;
            let run_index = row.run_index? as usize;
            let task = tasks_snapshot
                .iter()
                .find(|t| t["id"].as_u64() == Some(task_id))?;
            let run = task_runs(task)
                .get(run_index)
                .cloned()
                .unwrap_or_else(|| json!({}));
            let settings: Value =
                serde_json::from_str(&row.settings_json).unwrap_or_else(|_| json!({}));
            let payload: Value = row
                .payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| simulation_payload(&run, &row.expression, &settings));
            Some(ClaimedItem {
                record_id: row.id,
                task_id,
                run_index,
                lab: task["lab"].as_str().unwrap_or_default().to_string(),
                task_name: task["name"].as_str().unwrap_or_default().to_string(),
                run,
                expression: row.expression.clone(),
                settings,
                payload,
                platform_id: row.platform_id.clone(),
            })
        };

        let mut handled: HashSet<i64> = HashSet::new();
        let mut resumed_tasks: HashSet<u64> = HashSet::new();

        // Batch parents and standalone simulations (holders).
        let holders: Vec<&Row> = rows
            .iter()
            .filter(|r| r.is_batch != 0 || r.parent_id.is_none())
            .collect();
        for holder in holders {
            let children: Vec<&Row> = if holder.is_batch != 0 {
                rows.iter()
                    .filter(|r| r.parent_id == Some(holder.id))
                    .collect()
            } else {
                vec![holder]
            };
            handled.insert(holder.id);
            for child in &children {
                handled.insert(child.id);
            }
            let items: Vec<ClaimedItem> =
                children.iter().filter_map(|r| item_from_row(r)).collect();
            if items.is_empty() {
                self.update_simulation(
                    state,
                    holder.id,
                    "failed",
                    None,
                    None,
                    Some("Interrupted by restart"),
                    Some("Interrupted by restart"),
                )
                .await;
                continue;
            }
            match (&holder.platform_id, signed_in) {
                (Some(platform_id), true) => {
                    let key = batch_key_for(&items[0].run, &items[0].settings, false);
                    for item in &items {
                        resumed_tasks.insert(item.task_id);
                    }
                    self.resume_work(
                        state,
                        BatchWork {
                            holder_id: holder.id,
                            key,
                            items,
                            cancel: Arc::new(AtomicBool::new(false)),
                            resume_platform_id: Some(platform_id.clone()),
                        },
                        holder.is_batch != 0,
                    )
                    .await;
                }
                (Some(platform_id), false) => {
                    let message = format!(
                        "Interrupted by restart and BRAIN session was not restored; simulation {platform_id} may still exist on BRAIN"
                    );
                    for item in &items {
                        self.settle_item(
                            state,
                            item,
                            ItemOutcome::Failed {
                                message: message.clone(),
                            },
                        )
                        .await;
                    }
                    if holder.is_batch != 0 {
                        self.update_simulation(
                            state,
                            holder.id,
                            "failed",
                            None,
                            None,
                            Some(&message),
                            Some(&message),
                        )
                        .await;
                    }
                }
                (None, _) if holder.status == "queued" || holder.status == "waiting" => {
                    // Never submitted: free the runs for dispatch.
                    for child in &children {
                        let _ = sqlx::query("DELETE FROM simulations WHERE id = ?")
                            .bind(child.id)
                            .execute(state.db.pool())
                            .await;
                    }
                    if holder.is_batch != 0 {
                        let _ = sqlx::query("DELETE FROM simulations WHERE id = ?")
                            .bind(holder.id)
                            .execute(state.db.pool())
                            .await;
                    }
                }
                (None, _) => {
                    // Crash while submitting: BRAIN may have it, but
                    // its id is lost. Fail honestly, never resubmit.
                    let message = "Interrupted by restart while submitting to BRAIN; the simulation may exist on BRAIN but cannot be tracked from here";
                    for item in &items {
                        self.settle_item(
                            state,
                            item,
                            ItemOutcome::Failed {
                                message: message.to_string(),
                            },
                        )
                        .await;
                    }
                    if holder.is_batch != 0 {
                        self.update_simulation(
                            state,
                            holder.id,
                            "failed",
                            None,
                            None,
                            Some(message),
                            Some(message),
                        )
                        .await;
                    }
                }
            }
        }

        // Children whose parent already ended: resume each directly.
        let orphan_rows: Vec<&Row> = rows.iter().filter(|r| !handled.contains(&r.id)).collect();
        for row in orphan_rows {
            handled.insert(row.id);
            let Some(item) = item_from_row(row) else {
                continue;
            };
            match (&row.platform_id, signed_in) {
                (Some(platform_id), true) => {
                    resumed_tasks.insert(item.task_id);
                    let key = batch_key_for(&item.run, &item.settings, false);
                    self.resume_work(
                        state,
                        BatchWork {
                            holder_id: row.id,
                            key,
                            items: vec![item],
                            cancel: Arc::new(AtomicBool::new(false)),
                            resume_platform_id: Some(platform_id.clone()),
                        },
                        false,
                    )
                    .await;
                }
                _ => {
                    self.settle_item(
                        state,
                        &item,
                        ItemOutcome::Failed {
                            message: "Interrupted by restart before this simulation could be read back from BRAIN".to_string(),
                        },
                    )
                    .await;
                }
            }
        }

        // Legacy tasks (pre-batch engine) still claiming to run.
        let tasks_now = state.lab_tasks.read().await.clone();
        for task in tasks_now
            .iter()
            .filter(|t| t["status"].as_str() == Some("running"))
        {
            let Some(task_id) = task["id"].as_u64() else {
                continue;
            };
            if resumed_tasks.contains(&task_id)
                || self
                    .in_flight
                    .lock()
                    .await
                    .iter()
                    .any(|(t, _)| *t == task_id)
            {
                continue;
            }
            let platform_id = task["platformSimulationId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            match (signed_in, platform_id) {
                (true, Some(platform_id)) => {
                    let runs = task_runs(task);
                    let index = (task["runIndex"].as_u64().unwrap_or(0) as usize)
                        .min(runs.len().saturating_sub(1));
                    let Some(run) = runs.get(index).cloned() else {
                        continue;
                    };
                    let settings = simulation_settings_for(task, &run);
                    let expression = run["expression"].as_str().unwrap_or_default().to_string();
                    let payload = simulation_payload(&run, &expression, &settings);
                    let key = batch_key_for(&run, &settings, false);
                    if let Ok(record_id) = self
                        .insert_simulation_row(
                            state,
                            Some(task_id),
                            None,
                            Some(index),
                            &key.sim_type,
                            false,
                            &expression,
                            &settings,
                            &payload,
                        )
                        .await
                    {
                        let _ = sqlx::query(
                            "UPDATE simulations SET platform_id = ?, status = 'running', updated_at = ? WHERE id = ?",
                        )
                        .bind(&platform_id)
                        .bind(now_iso_utc())
                        .bind(record_id)
                        .execute(state.db.pool())
                        .await;
                        self.resume_work(
                            state,
                            BatchWork {
                                holder_id: record_id,
                                key,
                                items: vec![ClaimedItem {
                                    record_id,
                                    task_id,
                                    run_index: index,
                                    lab: task["lab"].as_str().unwrap_or_default().to_string(),
                                    task_name: task["name"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_string(),
                                    run,
                                    expression,
                                    settings,
                                    payload,
                                    platform_id: Some(platform_id.clone()),
                                }],
                                cancel: Arc::new(AtomicBool::new(false)),
                                resume_platform_id: Some(platform_id),
                            },
                            false,
                        )
                        .await;
                    }
                }
                (false, Some(platform_id)) => {
                    let message = format!(
                        "Interrupted by restart and BRAIN session was not restored; simulation {platform_id} may still exist on BRAIN"
                    );
                    let index = task["runIndex"].as_u64().unwrap_or(0) as usize;
                    let run = task_runs(task)
                        .get(index)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    self.apply_outcome(
                        state,
                        task_id,
                        index,
                        &run,
                        ItemOutcome::Failed { message },
                    )
                    .await;
                }
                _ if task_runs(task).is_empty() => {
                    // Running with nothing to simulate and nothing on
                    // BRAIN: settle it instead of leaving it running.
                    self.finish_settled_task(state, task_id).await;
                }
                _ => {
                    // Nothing was submitted for the remaining runs;
                    // dispatch picks them up again.
                    self.refresh_task_counts(
                        state,
                        task_id,
                        Some("Waiting: resumed after restart".to_string()),
                    )
                    .await;
                }
            }
        }
        self.emit_state(state).await;
    }

    /// Register a resumed batch/single as active and spawn its worker.
    /// The worker waits for its slot-cost permits if the budget is
    /// currently full; its runs are already marked in flight, so
    /// dispatch cannot claim them twice meanwhile.
    async fn resume_work(self: &Arc<Self>, state: &Arc<AppState>, work: BatchWork, is_batch: bool) {
        let cost = if is_batch || work.items.len() > 1 {
            work.key.slot_cost()
        } else {
            // A lone resumed child holds one slot locally even if its
            // batch cost more; BRAIN still meters the original batch.
            1
        };
        {
            let mut active = self.active.lock().await;
            let mut in_flight = self.in_flight.lock().await;
            if is_batch {
                let first = &work.items[0];
                active.insert(
                    work.holder_id,
                    ActiveSim {
                        record_id: work.holder_id,
                        parent_id: None,
                        is_batch: true,
                        task_id: first.task_id,
                        lab: first.lab.clone(),
                        task_name: first.task_name.clone(),
                        platform_id: work.resume_platform_id.clone(),
                        child_platform_ids: work
                            .items
                            .iter()
                            .filter_map(|i| i.platform_id.clone())
                            .collect(),
                        expression: format!("{} simulations", work.items.len()),
                        settings: first.settings.clone(),
                        sim_type: work.key.sim_type.clone(),
                        slot_cost: cost,
                        created_at: now_iso_utc(),
                        submitted_at: Some(now_iso_utc()),
                        started_epoch: epoch_secs(),
                        progress: None,
                        platform_status: None,
                        message: Some("Resumed polling batch on BRAIN".to_string()),
                        cancel: work.cancel.clone(),
                    },
                );
            }
            for item in &work.items {
                in_flight.insert((item.task_id, item.run_index));
                active.insert(
                    item.record_id,
                    ActiveSim {
                        record_id: item.record_id,
                        parent_id: is_batch.then_some(work.holder_id),
                        is_batch: false,
                        task_id: item.task_id,
                        lab: item.lab.clone(),
                        task_name: item.task_name.clone(),
                        platform_id: item.platform_id.clone().or_else(|| {
                            if is_batch {
                                None
                            } else {
                                work.resume_platform_id.clone()
                            }
                        }),
                        child_platform_ids: Vec::new(),
                        expression: item.expression.clone(),
                        settings: item.settings.clone(),
                        sim_type: work.key.sim_type.clone(),
                        slot_cost: if is_batch { 0 } else { cost },
                        created_at: now_iso_utc(),
                        submitted_at: Some(now_iso_utc()),
                        started_epoch: epoch_secs(),
                        progress: None,
                        platform_status: None,
                        message: Some("Resumed polling simulation on BRAIN".to_string()),
                        cancel: work.cancel.clone(),
                    },
                );
            }
        }
        let task_ids: HashSet<u64> = work.items.iter().map(|i| i.task_id).collect();
        for task_id in task_ids {
            self.refresh_task_counts(state, task_id, Some("Resumed polling on BRAIN".to_string()))
                .await;
        }
        let engine = self.clone();
        let st = state.clone();
        tokio::spawn(async move {
            let Ok(permit) = engine.slots.clone().acquire_many_owned(cost as u32).await else {
                return;
            };
            engine.run_batch(&st, work, permit).await;
            engine.dispatch(&st).await;
        });
    }

    // ------------------------------------------------------------------
    // Status / rows for the Matrix screen
    // ------------------------------------------------------------------

    /// Whether any simulation is in flight right now. Self-update waits
    /// for this to clear so a restart never cuts a run short.
    pub async fn has_active_work(&self) -> bool {
        !self.active.lock().await.is_empty()
    }

    pub async fn status_json(&self, state: &AppState) -> Value {
        let in_flight = self.in_flight.lock().await.clone();
        let tasks = state.lab_tasks.read().await;
        let mut queued: BTreeMap<String, usize> = BTreeMap::new();
        let mut queued_total = 0usize;
        for task in tasks.iter() {
            if !matches!(
                task["status"].as_str(),
                Some("queued" | "waiting" | "running")
            ) {
                continue;
            }
            let Some(task_id) = task["id"].as_u64() else {
                continue;
            };
            let runs = task_runs(task);
            let target = task_target(task, runs.len());
            let settled = settled_indices(task).len().min(target);
            let flying = in_flight.iter().filter(|(t, _)| *t == task_id).count();
            let waiting = target.saturating_sub(settled).saturating_sub(flying);
            if waiting > 0 {
                *queued
                    .entry(task["lab"].as_str().unwrap_or("task").to_string())
                    .or_insert(0) += waiting;
                queued_total += waiting;
            }
        }
        drop(tasks);
        let active = self.active.lock().await;
        let mut in_flight_by_lab: BTreeMap<String, usize> = BTreeMap::new();
        let mut slots_used = 0usize;
        for sim in active.values() {
            if sim.slot_cost > 0 {
                *in_flight_by_lab.entry(sim.lab.clone()).or_insert(0) += sim.slot_cost;
                slots_used += sim.slot_cost;
            }
        }
        drop(active);
        let signed_in = *state.signed_in.read().await;
        let quota = state.brain.quota().await;
        let paused = self.quota_pause_remaining().await;
        let daily_limit_hit = quota.effective_remaining() == Some(0);
        let busy = {
            let guard = self.busy_until.lock().await;
            guard.is_some_and(|until| until > tokio::time::Instant::now())
        };
        json!({
            "slots": self.config.concurrency,
            "maxBatch": self.max_batch(),
            "slotsUsed": slots_used,
            "slotsFree": self.config.concurrency.saturating_sub(slots_used),
            "queued": queued,
            "queuedTotal": queued_total,
            "inFlight": in_flight_by_lab,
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
            "busyElsewhere": busy,
            "busyUntil": null,
            "awake": if slots_used > 0 { "held" } else { "idle" },
            "quickAllowed": self.quick_allowed.load(Ordering::Relaxed),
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

    #[allow(clippy::too_many_arguments)]
    async fn insert_simulation_row(
        &self,
        state: &AppState,
        task_id: Option<u64>,
        parent_id: Option<i64>,
        run_index: Option<usize>,
        sim_type: &str,
        is_batch: bool,
        expression: &str,
        settings: &Value,
        payload: &Value,
    ) -> Result<i64, sqlx::Error> {
        let now = now_iso_utc();
        let row: (i64,) = sqlx::query_as(
            "INSERT INTO simulations (task_id, parent_id, run_index, sim_type, is_batch, expression, settings_json, payload_json, status, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'queued', ?, ?) RETURNING id",
        )
        .bind(task_id.map(|id| id as i64))
        .bind(parent_id)
        .bind(run_index.map(|i| i as i64))
        .bind(sim_type)
        .bind(is_batch as i64)
        .bind(expression)
        .bind(settings.to_string())
        .bind(payload.to_string())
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

enum SubmitStep {
    Submitted(String),
    Settled,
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
        "childIds": sim.child_platform_ids,
        "createdAt": sim.created_at,
        "delay": sim.settings["delay"].as_i64().unwrap_or(1),
        "elapsedSeconds": (epoch_secs() - sim.started_epoch).max(0),
        "expression": sim.expression,
        "finishedAt": null,
        "instrumentType": sim.settings["instrumentType"].as_str().unwrap_or("EQUITY"),
        "isBatch": sim.is_batch,
        "language": sim.settings["language"].as_str().unwrap_or("FASTEXPR"),
        "message": sim.message,
        "parentId": sim.parent_id,
        "platformId": sim.platform_id,
        "platformStatus": sim.platform_status,
        "progress": sim.progress,
        "region": sim.settings["region"].as_str().unwrap_or("USA"),
        "settings": sim.settings,
        "simType": sim.sim_type,
        "status": if sim.platform_id.is_some() || sim.parent_id.is_some() { "RUNNING" } else { "PENDING" },
        "submittedAt": sim.submitted_at,
        "task": sim.task_name,
        "taskId": sim.task_id,
        "universe": sim.settings["universe"].as_str().unwrap_or("TOP3000"),
    })
}

/// Runs a task will execute: its target, bounded by the generated set.
pub fn task_target(task: &Value, runs_len: usize) -> usize {
    if runs_len == 0 {
        return 0;
    }
    task["target"]
        .as_u64()
        .map(|t| (t as usize).clamp(1, runs_len))
        .unwrap_or(runs_len)
}

/// Run indices already scored on a task. New results carry their
/// index; legacy results (sequential engine) are the prefix in order.
pub fn settled_indices(task: &Value) -> HashSet<usize> {
    let mut settled = HashSet::new();
    let mut legacy = 0usize;
    if let Some(results) = task["results"].as_array() {
        for result in results {
            match result["runIndex"].as_u64() {
                Some(index) => {
                    settled.insert(index as usize);
                }
                None => legacy += 1,
            }
        }
    }
    settled.extend(0..legacy);
    settled
}

/// Recompute a task's counts/status after a claim, progress note or
/// settled run. Finishes the task when every target run has settled.
fn finish_or_refresh_task(task: &mut Value, in_flight_count: usize, message: Option<&str>) {
    let runs_len = task_runs(task).len();
    let target = task_target(task, runs_len);
    let simulated = task["simulated"].as_u64().unwrap_or(0) as usize;
    let failed = task["failed"].as_u64().unwrap_or(0) as usize;
    let settled = settled_indices(task)
        .len()
        .max(simulated + failed)
        .min(target.max(1));
    task["running"] = json!(in_flight_count);
    task["queued"] = json!(
        target
            .saturating_sub(settled)
            .saturating_sub(in_flight_count)
    );
    if target > 0 {
        task["progress"] = json!(settled as f64 / target as f64);
    }
    let settled_set = settled_indices(task);
    let first_unsettled = (0..target)
        .find(|i| !settled_set.contains(i))
        .unwrap_or(target);
    task["runIndex"] = json!(first_unsettled);
    task["simulationId"] = Value::Null;
    task["platformSimulationId"] = Value::Null;

    if target > 0 && settled >= target && in_flight_count == 0 {
        task["running"] = json!(0);
        task["queued"] = json!(0);
        task["finishedAt"] = json!(now_iso_utc());
        task["stopping"] = json!(false);
        if simulated > 0 {
            task["status"] = json!("complete");
            task["fullRuns"] = json!(simulated);
            task["error"] = Value::Null;
            if task["best"].is_object() {
                task["result"] = task["best"].clone();
                if task["alphaId"].is_null() {
                    task["alphaId"] = task["best"]["alphaId"].clone();
                }
            }
            let best = task["best"]["alphaId"].as_str().map(str::to_string);
            task["message"] = json!(format!(
                "Complete: {simulated} simulated, {failed} failed{}",
                best.map(|id| format!("; best alpha {id}"))
                    .unwrap_or_default()
            ));
        } else {
            task["status"] = json!("failed");
            let note = task["failures"]
                .as_array()
                .and_then(|f| f.last())
                .and_then(|f| f["message"].as_str())
                .map(str::to_string)
                .unwrap_or_else(|| "Every simulation in this task failed".to_string());
            task["error"] = json!(note);
            task["message"] = json!(note);
        }
        return;
    }

    if task["status"].as_str() == Some("paused") {
        if let Some(message) = message {
            task["message"] = json!(message);
        }
        return;
    }
    if in_flight_count > 0 {
        if task["status"].as_str() != Some("running") {
            task["startedAt"] = json!(now_iso_utc());
        }
        task["status"] = json!("running");
        task["finishedAt"] = Value::Null;
        task["error"] = Value::Null;
    } else if task["status"].as_str() == Some("running") {
        task["status"] = json!("waiting");
    }
    match message {
        Some(message) => task["message"] = json!(message),
        None if in_flight_count > 0 => {
            task["message"] = json!(format!("Simulated {settled}/{target}"));
        }
        None => {}
    }
}

fn resource_failure(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("too many resources") || lower.contains("too much resources")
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
        "instrumentType": pick_str("instrumentType", "EQUITY"),
        "region": pick_str("region", "USA"),
        "universe": pick_str("universe", "TOP3000"),
        "delay": run_settings["delay"].as_i64().or_else(|| task["delay"].as_i64()).unwrap_or(1),
        "decay": run_settings["decay"].as_i64().or_else(|| task["decay"].as_i64()).unwrap_or(6),
        "neutralization": pick_str("neutralization", "SUBINDUSTRY"),
        "truncation": run_settings["truncation"].as_f64().or_else(|| task["truncation"].as_f64()).unwrap_or(0.08),
        "pasteurization": pick_str("pasteurization", "ON"),
        "unitHandling": pick_str("unitHandling", "VERIFY"),
        "nanHandling": pick_str("nanHandling", "OFF"),
        "language": pick_str("language", "FASTEXPR"),
        "visualization": run_settings["visualization"].as_bool().or_else(|| task["visualization"].as_bool()).unwrap_or(false),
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

/// BRAIN `POST /simulations` payload for one run.
pub fn simulation_payload(run: &Value, expression: &str, settings: &Value) -> Value {
    let sim_type = sim_type_for(run, settings);
    if sim_type == "SUPER" {
        json!({
            "type": "SUPER",
            "settings": settings,
            "selection": run["selection"].as_str().unwrap_or(""),
            "combo": run["combo"].as_str().unwrap_or(""),
        })
    } else {
        json!({
            "type": sim_type,
            "settings": settings,
            "regular": expression,
        })
    }
}

/// Record one finished run on its task: counts, result row (with its
/// run index, so out-of-order batch results settle exactly once), and
/// the best-by-objective alpha so far.
pub fn apply_run_result(
    task: &mut Value,
    run: &Value,
    run_index: usize,
    alpha_id: Option<&str>,
    metrics: Option<&Value>,
    error: Option<&str>,
) {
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
    let mut result = json!({
        "runIndex": run_index,
        "expression": run["expression"],
        "settings": run["settings"],
        "alphaId": alpha_id,
        "error": error,
        "at": now_iso_utc(),
    });
    if let Some(metrics) = metrics {
        for key in [
            "sharpe",
            "afterCostSharpe",
            "fitness",
            "turnover",
            "returns",
            "drawdown",
            "margin",
            "testSharpe",
            "testFitness",
            "longCount",
            "shortCount",
            "checks",
            "failedChecks",
            "pendingChecks",
            "submittable",
            "prodCorrelation",
            "selfCorrelation",
            "powerPoolCorrelation",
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

// ----------------------------------------------------------------------
// BRAIN response parsing (pure; mock fixtures in tests)
// ----------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub enum SubmitOutcome {
    Accepted {
        platform_id: String,
        retry_after_secs: Option<u64>,
    },
    /// 429: daily quota or concurrent-slot limit. Requeue, never fail.
    Quota {
        retry_after_secs: Option<u64>,
    },
    /// 401: session gone. Requeue behind a pause.
    Unauthorized {
        message: String,
    },
    /// 403: this account may not do that (e.g. multi-simulations).
    Forbidden {
        message: String,
    },
    /// Validation rejection. For a batch, BRAIN answers an array
    /// aligned with the request: empty where that child was fine,
    /// field errors where it was not. `per_child` carries that split
    /// so only the objected-to runs fail.
    Rejected {
        message: String,
        per_child: Option<Vec<Option<String>>>,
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
    if resp.status == 401 {
        return SubmitOutcome::Unauthorized {
            message: "BRAIN session expired; sign in again to resume simulations".into(),
        };
    }
    if resp.status == 403 {
        return SubmitOutcome::Forbidden {
            message: format!(
                "BRAIN refused the simulation (HTTP 403): {}",
                brain_error_detail(&resp.body)
            ),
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
    if resp.status == 400 || resp.status == 422 {
        let per_child = resp.body.as_array().and_then(|entries| {
            let reasons: Vec<Option<String>> = entries
                .iter()
                .map(|entry| {
                    let empty = entry.is_null()
                        || entry.as_object().is_some_and(|o| o.is_empty())
                        || entry.as_array().is_some_and(|a| a.is_empty());
                    (!empty).then(|| {
                        format!(
                            "BRAIN rejected the simulation (HTTP {}): {}",
                            resp.status,
                            brain_error_detail(entry)
                        )
                    })
                })
                .collect();
            reasons.iter().any(Option::is_some).then_some(reasons)
        });
        return SubmitOutcome::Rejected {
            message: format!(
                "BRAIN rejected the simulation (HTTP {}): {}",
                resp.status,
                brain_error_detail(&resp.body)
            ),
            per_child,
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
    /// A multi-simulation listed its child simulation ids.
    Fanout {
        children: Vec<String>,
        platform_status: Option<String>,
        message: Option<String>,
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
    // A batch parent lists its children instead of (or as well as) a
    // status; that list is the hand-off to reading each child, even
    // when the parent itself already ended.
    if let Some(children) = body["children"].as_array() {
        let children: Vec<String> = children
            .iter()
            .filter_map(|c| c.as_str().map(str::to_string))
            .collect();
        if !children.is_empty() {
            return PollOutcome::Fanout {
                children,
                platform_status: status,
                message,
            };
        }
    }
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
    if let Some(entries) = body.as_array() {
        let parts: Vec<String> = entries
            .iter()
            .filter(|e| !e.is_null() && !e.as_object().is_some_and(|o| o.is_empty()))
            .map(brain_error_detail)
            .collect();
        if !parts.is_empty() {
            return parts.join("; ").chars().take(300).collect();
        }
        return "no detail returned".into();
    }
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

// ----------------------------------------------------------------------
// Checks and correlation figures BRAIN returns
// ----------------------------------------------------------------------

/// Pass/fail summary of a BRAIN checks array, including the measured
/// correlation values carried by the correlation checks. Figures are
/// copied from BRAIN's checks only; absent checks stay null.
pub fn checks_summary(checks: &Value) -> Value {
    let empty = Vec::new();
    let entries = checks.as_array().unwrap_or(&empty);
    let failed: Vec<Value> = entries
        .iter()
        .filter(|c| matches!(c["result"].as_str(), Some("FAIL" | "ERROR")))
        .filter_map(|c| c["name"].as_str().map(|n| json!(n)))
        .collect();
    let pending = entries
        .iter()
        .any(|c| c["result"].as_str() == Some("PENDING"));
    let correlation = |name: &str| -> Value {
        entries
            .iter()
            .find(|c| c["name"].as_str() == Some(name))
            .and_then(|c| c["value"].as_f64())
            .map(|v| json!(v))
            .unwrap_or(Value::Null)
    };
    json!({
        "failedChecks": failed,
        "pendingChecks": pending,
        "submittable": !entries.is_empty() && failed.is_empty() && !pending,
        "prodCorrelation": correlation("PROD_CORRELATION"),
        "selfCorrelation": correlation("SELF_CORRELATION"),
        "powerPoolCorrelation": correlation("POWER_POOL_CORRELATION"),
    })
}

fn apply_checks_summary(target: &mut Value, checks: &Value, summary: &Value) {
    target["checks"] = checks.clone();
    for key in [
        "failedChecks",
        "pendingChecks",
        "submittable",
        "prodCorrelation",
        "selfCorrelation",
        "powerPoolCorrelation",
    ] {
        target[key] = summary[key].clone();
    }
}

/// Whether stored checks are worth one refresh from BRAIN: none yet,
/// or some still pending.
pub fn checks_need_refresh(checks: &Value) -> bool {
    match checks.as_array() {
        Some(entries) => {
            entries.is_empty()
                || entries
                    .iter()
                    .any(|c| c["result"].as_str() == Some("PENDING"))
        }
        None => true,
    }
}

/// The more settled of two checks arrays: fewer pending wins, the
/// fresh answer wins ties. `None` when nothing improves.
pub fn merge_checks(current: &Value, fresh: &Value) -> Option<Value> {
    let fresh_entries = fresh.as_array().filter(|e| !e.is_empty())?;
    let pending = |entries: &[Value]| {
        entries
            .iter()
            .filter(|c| c["result"].as_str() == Some("PENDING"))
            .count()
    };
    let current_entries = current.as_array().cloned().unwrap_or_default();
    if pending(fresh_entries) <= pending(&current_entries) && fresh != current {
        Some(fresh.clone())
    } else {
        None
    }
}

/// Metrics from a BRAIN alpha payload (`GET /alphas/{id}`), nulls where
/// BRAIN did not report a figure, plus the checks summary.
pub fn extract_metrics(alpha: &Value) -> Value {
    let is = &alpha["is"];
    let test = &alpha["test"];
    let checks = is.get("checks").cloned().unwrap_or_else(|| json!([]));
    let after_cost_sharpe = is["afterCost"]["sharpe"]
        .as_f64()
        .or_else(|| is["afterCostSharpe"].as_f64())
        .or_else(|| {
            let sharpe = is["sharpe"].as_f64()?;
            let turnover = is["turnover"].as_f64()?;
            let returns = is["returns"].as_f64()?;
            let annual_cost_drag = (5.0 / 10_000.0) * turnover * 252.0;
            let cost_scale = if returns.abs() > 1e-6 {
                ((returns - annual_cost_drag) / returns).clamp(0.35, 1.0)
            } else {
                (1.0 - annual_cost_drag).clamp(0.35, 1.0)
            };
            Some((sharpe * cost_scale * 100.0).round() / 100.0)
        });
    let mut metrics = json!({
        "alphaId": alpha["id"],
        "sharpe": is["sharpe"],
        "afterCostSharpe": after_cost_sharpe,
        "fitness": is["fitness"],
        "turnover": is["turnover"],
        "returns": is["returns"],
        "drawdown": is["drawdown"],
        "margin": is["margin"],
        "testSharpe": test["sharpe"],
        "testFitness": test["fitness"],
        "longCount": is["longCount"],
        "shortCount": is["shortCount"],
        "checks": checks,
    });
    let summary = checks_summary(&checks);
    apply_checks_summary(&mut metrics, &checks, &summary);
    metrics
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

    fn key(region: &str, delay: i64) -> BatchKey {
        BatchKey {
            sim_type: "REGULAR".into(),
            instrument_type: "EQUITY".into(),
            region: region.into(),
            delay,
            language: "FASTEXPR".into(),
            mode: "FULL".into(),
            individual: false,
        }
    }

    fn item(task_id: u64, run_index: usize, key: BatchKey) -> WorkItem {
        let expression = format!("rank(field{task_id}_{run_index})");
        let settings = json!({
            "instrumentType": key.instrument_type, "region": key.region,
            "delay": key.delay, "language": key.language, "universe": "TOP3000",
        });
        WorkItem {
            task_id,
            run_index,
            payload: json!({ "type": key.sim_type, "settings": settings, "regular": expression }),
            key,
            lab: "template".into(),
            task_name: format!("task {task_id}"),
            run: json!({ "expression": expression, "settings": {} }),
            expression,
            settings,
        }
    }

    fn items(task_id: u64, n: usize, key: BatchKey) -> Vec<WorkItem> {
        (0..n).map(|i| item(task_id, i, key.clone())).collect()
    }

    #[test]
    fn pack_groups_by_five_tuple_and_mode() {
        let mut all = items(1, 12, key("USA", 1));
        all.extend(items(2, 3, key("USA", 0))); // delay differs
        all.extend(items(3, 2, key("EUR", 1))); // region differs
        let mut quick = key("USA", 1);
        quick.mode = "QUICK".into();
        all.extend(items(4, 2, quick)); // mode differs
        let batches = pack_batches(
            &all,
            8,
            10,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        let sizes: Vec<usize> = batches.iter().map(|b| b.items.len()).collect();
        assert_eq!(sizes, vec![10, 3, 2, 2, 2]);
        for batch in &batches {
            assert!(batch.items.iter().all(|i| i.key == batch.key));
        }
        assert_eq!(batches.iter().map(|b| b.items.len()).sum::<usize>(), 19);
    }

    #[test]
    fn pack_singletons_stay_single_and_slots_bound_batches() {
        let all = items(1, 25, key("USA", 1));
        let batches = pack_batches(
            &all,
            2,
            10,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 2);
        assert!(batches.iter().all(|b| b.items.len() == 10));
        // max_batch 1 (no MULTI_SIMULATION permission): singles only.
        let batches = pack_batches(
            &all,
            3,
            1,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 3);
        assert!(batches.iter().all(|b| b.items.len() == 1));
        assert!(
            pack_batches(
                &all,
                0,
                10,
                None,
                &HashMap::new(),
                &HashMap::new(),
                &HashSet::new()
            )
            .is_empty()
        );
    }

    #[test]
    fn glb_batches_cost_two_slots_and_ra_costs_three_never_packed() {
        let glb = items(1, 60, key("GLB", 1));
        // Eight slots hold four GLB batches, not eight.
        let batches = pack_batches(
            &glb,
            8,
            10,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 4);
        assert!(batches.iter().all(|b| b.slot_cost() == GLB_SLOTS));
        assert_eq!(batches.iter().map(PackedBatch::slot_cost).sum::<usize>(), 8);

        let mut ra_key = key("ALL", 1);
        ra_key.sim_type = "REGION_AGNOSTIC".into();
        assert_eq!(ra_key.slot_cost(), RA_SLOTS);
        assert_eq!(ra_key.max_batch(), 1);
        assert_eq!(ra_key.quota_cost(), RA_QUOTA_COST);
        let ra = items(1, 5, ra_key);
        // Two RA singles fit in eight slots (3 + 3); a third needs 9.
        let batches = pack_batches(
            &ra,
            8,
            10,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 2);
        assert!(batches.iter().all(|b| b.items.len() == 1));
    }

    #[test]
    fn super_never_packs_and_respects_task_ceiling() {
        let mut super_key = key("USA", 1);
        super_key.sim_type = "SUPER".into();
        assert_eq!(super_key.max_batch(), 1);
        let all = items(1, 6, super_key);
        let batches = pack_batches(
            &all,
            8,
            10,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), SUPER_ALPHA_SLOTS);
        assert!(batches.iter().all(|b| b.items.len() == 1));
        let in_flight = HashMap::from([(1u64, 1usize)]);
        let batches = pack_batches(
            &all,
            8,
            10,
            None,
            &HashMap::new(),
            &in_flight,
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 2);
    }

    #[test]
    fn pack_respects_task_cores_and_riders_ride_free() {
        let mut all = items(1, 4, key("USA", 1));
        all.extend(items(2, 10, key("USA", 1)));
        let capacity = HashMap::from([(1u64, 1usize), (2u64, 0usize)]);
        let batches = pack_batches(
            &all,
            8,
            10,
            None,
            &capacity,
            &HashMap::new(),
            &HashSet::new(),
        );
        // Task 2's full chunk cannot open at capacity 0, so task 1
        // opens with four and task 2 rides in the empty seats.
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].owner_task, 1);
        assert_eq!(batches[0].items.len(), 10);
        assert_eq!(
            batches[0].items.iter().filter(|i| i.task_id == 2).count(),
            6
        );
    }

    #[test]
    fn one_core_task_opens_one_glb_batch_not_three_singles() {
        // Capacity 1, holding nothing: one GLB batch (cost 2) may
        // open, but a second may not.
        let glb = items(1, 30, key("GLB", 1));
        let capacity = HashMap::from([(1u64, 1usize)]);
        let free = HashSet::from([1u64]);
        let batches = pack_batches(&glb, 8, 10, None, &capacity, &HashMap::new(), &free);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].items.len(), 10);
        // Ordinary batches at capacity 1: exactly one opens.
        let usa = items(1, 30, key("USA", 1));
        let batches = pack_batches(&usa, 8, 10, None, &capacity, &HashMap::new(), &free);
        assert_eq!(batches.len(), 1);
        // Without the first-batch allowance, GLB cannot open at all.
        let batches = pack_batches(
            &glb,
            8,
            10,
            None,
            &capacity,
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(batches.is_empty());
    }

    #[test]
    fn pack_shrinks_to_remaining_quota() {
        let all = items(1, 10, key("USA", 1));
        let batches = pack_batches(
            &all,
            8,
            10,
            Some(3),
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].items.len(), 3);
        assert!(
            pack_batches(
                &all,
                8,
                10,
                Some(0),
                &HashMap::new(),
                &HashMap::new(),
                &HashSet::new()
            )
            .is_empty()
        );
        // An RA run needs four quota; three left is not enough.
        let mut ra_key = key("ALL", 1);
        ra_key.sim_type = "REGION_AGNOSTIC".into();
        let ra = items(1, 2, ra_key);
        assert!(
            pack_batches(
                &ra,
                8,
                10,
                Some(3),
                &HashMap::new(),
                &HashMap::new(),
                &HashSet::new()
            )
            .is_empty()
        );
        let batches = pack_batches(
            &ra,
            8,
            10,
            Some(4),
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 1);
    }

    #[test]
    fn individual_tasks_go_one_at_a_time() {
        let mut solo = key("USA", 1);
        solo.individual = true;
        let all = items(1, 4, solo);
        let batches = pack_batches(
            &all,
            8,
            10,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(batches.len(), 4);
        assert!(batches.iter().all(|b| b.items.len() == 1));
    }

    #[test]
    fn children_match_by_signature_not_position() {
        let payloads = vec![
            json!({ "type": "REGULAR", "regular": "rank(close)", "settings": { "region": "USA", "decay": 6 } }),
            json!({ "type": "REGULAR", "regular": "rank(close)", "settings": { "region": "USA", "decay": 12 } }),
            json!({ "type": "REGULAR", "regular": "rank(open)", "settings": { "region": "USA", "decay": 6 } }),
        ];
        let children = vec![
            (
                "c3".to_string(),
                json!({ "regular": "rank( open )", "settings": { "region": "USA", "decay": 6 } }),
            ),
            (
                "c2".to_string(),
                json!({ "regular": "rank(close)", "settings": { "region": "USA", "decay": 12 } }),
            ),
            (
                "c1".to_string(),
                json!({ "regular": "rank(close)", "settings": { "region": "USA", "decay": 6 } }),
            ),
        ];
        let matched = match_children(&payloads, &children);
        assert_eq!(matched[&0], ("c1".to_string(), false));
        assert_eq!(matched[&1], ("c2".to_string(), false));
        // rank( open ) does not signature-match rank(open), so this
        // one falls back to submission order and is flagged.
        assert_eq!(matched[&2].0, "c3");
        assert!(matched[&2].1);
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
    fn submit_quota_forbidden_and_rejection_are_distinct() {
        assert_eq!(
            parse_submit_response(&resp(429, None, Some(120), json!({}))),
            SubmitOutcome::Quota {
                retry_after_secs: Some(120)
            }
        );
        assert!(matches!(
            parse_submit_response(&resp(403, None, None, json!({ "detail": "no" }))),
            SubmitOutcome::Forbidden { .. }
        ));
        assert!(matches!(
            parse_submit_response(&resp(401, None, None, json!({}))),
            SubmitOutcome::Unauthorized { .. }
        ));
        match parse_submit_response(&resp(
            400,
            None,
            None,
            json!({ "regular": ["Invalid operator"] }),
        )) {
            SubmitOutcome::Rejected { message, per_child } => {
                assert!(message.contains("Invalid operator"), "{message}");
                assert!(per_child.is_none());
            }
            other => panic!("expected rejection, got {other:?}"),
        }
        assert!(matches!(
            parse_submit_response(&resp(201, None, None, json!({}))),
            SubmitOutcome::Failed { .. }
        ));
    }

    #[test]
    fn batch_rejection_splits_per_child() {
        let body = json!([{}, { "regular": ["Invalid operator"] }, null]);
        match parse_submit_response(&resp(400, None, None, body)) {
            SubmitOutcome::Rejected { per_child, .. } => {
                let per_child = per_child.expect("per-child split");
                assert_eq!(per_child.len(), 3);
                assert!(per_child[0].is_none());
                assert!(
                    per_child[1]
                        .as_deref()
                        .unwrap()
                        .contains("Invalid operator")
                );
                assert!(per_child[2].is_none());
            }
            other => panic!("expected rejection, got {other:?}"),
        }
    }

    #[test]
    fn poll_parses_running_fanout_complete_and_error_fixtures() {
        let base = Duration::from_secs(5);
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
        assert_eq!(
            parse_poll_response(
                &resp(200, None, None, json!({ "children": ["a1", "b2"] })),
                base,
            ),
            PollOutcome::Fanout {
                children: vec!["a1".into(), "b2".into()],
                platform_status: None,
                message: None,
            }
        );
        assert!(matches!(
            parse_poll_response(
                &resp(
                    200,
                    None,
                    None,
                    json!({ "status": "COMPLETE", "children": ["a1"] })
                ),
                base,
            ),
            PollOutcome::Fanout { .. }
        ));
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
        let expanded = expand_template("$lookback + $lookback", Some(&variables), &fields)
            .expect("expand repeated");
        assert_eq!(expanded, "21 + 21");
        let err =
            expand_template("rank($missing)", Some(&variables), &fields).expect_err("missing var");
        assert!(err.contains("$missing"), "{err}");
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
    fn metrics_and_checks_come_from_alpha_payload_or_null() {
        let alpha = json!({
            "id": "aBc123",
            "is": { "sharpe": 1.9, "fitness": 1.2, "turnover": 0.3,
                    "returns": 0.15, "drawdown": 0.04, "margin": 0.002,
                    "checks": [
                        { "name": "LOW_SHARPE", "result": "PASS", "value": 1.9 },
                        { "name": "PROD_CORRELATION", "result": "FAIL", "value": 0.83 },
                        { "name": "SELF_CORRELATION", "result": "PENDING" }
                    ] }
        });
        let metrics = extract_metrics(&alpha);
        assert_eq!(metrics["alphaId"], "aBc123");
        assert_eq!(metrics["sharpe"], 1.9);
        assert_eq!(metrics["failedChecks"], json!(["PROD_CORRELATION"]));
        assert_eq!(metrics["pendingChecks"], true);
        assert_eq!(metrics["submittable"], false);
        assert_eq!(metrics["prodCorrelation"], 0.83);
        assert!(metrics["selfCorrelation"].is_null());
        assert!(metrics["powerPoolCorrelation"].is_null());

        let empty = extract_metrics(&json!({ "id": "x" }));
        assert!(empty["sharpe"].is_null());
        assert_eq!(empty["submittable"], false);
        assert!(checks_need_refresh(&empty["checks"]));
    }

    #[test]
    fn checks_merge_prefers_settled_answer() {
        let pending = json!([
            { "name": "PROD_CORRELATION", "result": "PENDING" },
            { "name": "LOW_SHARPE", "result": "PASS" }
        ]);
        let settled = json!([
            { "name": "PROD_CORRELATION", "result": "PASS", "value": 0.42 },
            { "name": "LOW_SHARPE", "result": "PASS" }
        ]);
        assert!(checks_need_refresh(&pending));
        assert!(!checks_need_refresh(&settled));
        assert_eq!(merge_checks(&pending, &settled), Some(settled.clone()));
        assert_eq!(merge_checks(&settled, &pending), None);
        assert_eq!(merge_checks(&settled, &settled), None);
        assert_eq!(merge_checks(&pending, &json!([])), None);
        let summary = checks_summary(&settled);
        assert_eq!(summary["submittable"], true);
        assert_eq!(summary["prodCorrelation"], 0.42);
    }

    #[test]
    fn multi_sim_task_progress_counts_best_and_out_of_order() {
        let mut task = json!({
            "id": 1, "status": "running", "target": 3,
            "simulated": 0, "failed": 0, "queued": 3, "failures": [], "results": [],
            "runs": [
                { "expression": "rank(close)", "settings": {} },
                { "expression": "rank(open)", "settings": {} },
                { "expression": "rank(volume)", "settings": {} },
            ],
        });
        let runs = task_runs(&task);
        apply_run_result(
            &mut task,
            &runs[2],
            2,
            Some("a3"),
            Some(
                &json!({ "alphaId": "a3", "sharpe": 2.5, "fitness": 1.8, "turnover": 0.15, "checks": [] }),
            ),
            None,
        );
        assert_eq!(settled_indices(&task), HashSet::from([2]));
        apply_run_result(&mut task, &runs[1], 1, None, None, Some("BRAIN rejected"));
        apply_run_result(
            &mut task,
            &runs[0],
            0,
            Some("a1"),
            Some(
                &json!({ "alphaId": "a1", "sharpe": 1.0, "fitness": 0.8, "turnover": 0.2, "checks": [] }),
            ),
            None,
        );
        assert_eq!(task["simulated"], 2);
        assert_eq!(task["failed"], 1);
        assert_eq!(task["best"]["alphaId"], "a3");
        finish_or_refresh_task(&mut task, 0, None);
        assert_eq!(task["status"], "complete");
        assert_eq!(task["queued"], 0);
        assert_eq!(task["progress"], 1.0);
    }

    #[test]
    fn settled_indices_cover_legacy_results() {
        let task = json!({
            "simulated": 2, "failed": 1,
            "results": [
                { "alphaId": "a1" },
                { "alphaId": null, "error": "x" },
                { "alphaId": "a3", "runIndex": 5 },
            ]
        });
        assert_eq!(settled_indices(&task), HashSet::from([0, 1, 5]));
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
    fn payload_types_super_region_agnostic_and_regular() {
        let run = json!({ "simType": "SUPER", "selection": "1 - prod_correlation", "combo": "1", "settings": {} });
        let payload = simulation_payload(&run, "label", &json!({ "region": "USA" }));
        assert_eq!(payload["type"], "SUPER");
        assert_eq!(payload["selection"], "1 - prod_correlation");
        assert!(payload.get("regular").is_none());

        let regular = simulation_payload(
            &json!({ "settings": {} }),
            "rank(close)",
            &json!({ "region": "USA" }),
        );
        assert_eq!(regular["type"], "REGULAR");
        assert_eq!(regular["regular"], "rank(close)");

        let settings = json!({ "region": "ALL", "delay": 1, "instrumentType": "EQUITY", "language": "FASTEXPR" });
        let ra = simulation_payload(&json!({ "settings": {} }), "rank(close)", &settings);
        assert_eq!(ra["type"], "REGION_AGNOSTIC");
        let ra_key = batch_key_for(&json!({ "settings": {} }), &settings, false);
        assert_eq!(ra_key.slot_cost(), RA_SLOTS);
        assert_eq!(ra_key.max_batch(), 1);
    }

    #[test]
    fn engine_config_defaults_match_brain_slots() {
        let cfg = EngineConfig::default();
        assert_eq!(cfg.concurrency, SIMULATION_SLOTS);
        assert!(cfg.timeout >= Duration::from_secs(60));
        let engine = Engine::new(cfg);
        assert_eq!(engine.max_batch(), 1);
        engine.configure_from_permissions(&["MULTI_SIMULATION".into(), "QUICK_MODE".into()]);
        assert_eq!(engine.max_batch(), MULTI_SIMULATION_SIZE);
        engine.configure_from_permissions(&[]);
        assert_eq!(engine.max_batch(), 1);
    }
}
