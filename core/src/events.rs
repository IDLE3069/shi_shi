//! Durable task notifications for external consumers of the local API.
#[cfg(test)]
mod tests;
use crate::{time, Ctx, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::sync::{watch, Semaphore};
use tokio::time::{Duration, Instant};

pub const METHODS: &[&str] = &["events_query", "events_wait"];
pub(crate) const FOCUS: &[&str] = &["待处理", "处理中", "被阻塞", "延后处理"];
const TYPES: &[&str] = &[
    "created",
    "updated",
    "evidence_added",
    "description_changed",
    "focus_changed",
    "reopened",
    "status_changed",
    "merged",
    "archived",
];
const ACTORS: &[&str] = &["gui", "cli", "scan", "ai_job", "schedule", "system"];
pub(crate) type Origin = (&'static str, String);
tokio::task_local! {pub(crate) static ORIGIN: Origin;}
pub(crate) fn origin() -> Origin {
    ORIGIN.try_with(Clone::clone).unwrap_or_else(|_| ("system", String::new()))
}
pub(crate) fn with_actor<T>(actor: &'static str, f: impl FnOnce() -> T) -> T {
    ORIGIN.sync_scope((actor, origin().1), f)
}
pub fn valid_client(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub struct Waits {
    slots: Semaphore,
    pub(crate) stopping: watch::Sender<bool>,
}
impl Default for Waits {
    fn default() -> Self {
        Self { slots: Semaphore::new(32), stopping: watch::channel(false).0 }
    }
}
impl Waits {
    pub fn stop(&self) {
        self.stopping.send_replace(true);
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Backfill {
    pub after_number: i64,
    pub through_number: i64,
}
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Filter {
    after: Option<i64>,
    initialize: bool,
    include_existing: bool,
    backfill: Option<Backfill>,
    through: Option<i64>,
    pub limit: usize,
    pub events: Vec<String>,
    pub focus: Vec<String>,
    pub ignore_client: Vec<String>,
    pub ignore_actor: Vec<String>,
    pub only_actor: Vec<String>,
    pub ignore_schedule: Vec<String>,
    pub no_task_snapshot: bool,
    work_hours_only: bool,
    stop_outside_work_hours: bool,
    timeout_sec: u32,
    debounce_ms: u32,
    max_debounce_ms: u32,
}
impl Default for Filter {
    fn default() -> Self {
        Self {
            after: None,
            initialize: false,
            include_existing: false,
            backfill: None,
            through: None,
            limit: 50,
            events: vec![],
            focus: vec![],
            ignore_client: vec![],
            ignore_actor: vec![],
            only_actor: vec![],
            ignore_schedule: vec![],
            no_task_snapshot: false,
            work_hours_only: false,
            stop_outside_work_hours: false,
            timeout_sec: 30,
            debounce_ms: 4000,
            max_debounce_ms: 15000,
        }
    }
}
impl Filter {
    fn parse(v: Value) -> Result<Self> {
        let mut f: Self = serde_json::from_value(v)?;
        if !(1..=100).contains(&f.limit)
            || f.after.is_some_and(|n| n < 0)
            || f.through.is_some_and(|n| n < f.after.unwrap_or(0))
            || f.backfill.is_some_and(|b| b.after_number < 0 || b.through_number < b.after_number)
        {
            crate::bail!("事件分页参数无效");
        }
        for kind in &mut f.events {
            let name = kind.strip_prefix("task.").unwrap_or(kind);
            if !TYPES.contains(&name) {
                crate::bail!("未知事项事件：{kind}");
            }
            *kind = format!("task.{name}");
        }
        if f.focus.iter().any(|s| !FOCUS.contains(&s.as_str()))
            || f.only_actor.iter().chain(&f.ignore_actor).any(|s| !ACTORS.contains(&s.as_str()))
            || f.ignore_client.iter().chain(&f.ignore_schedule).any(|s| !valid_client(s))
        {
            crate::bail!("事项关注区或来源筛选无效");
        }
        if f.stop_outside_work_hours {
            f.work_hours_only = true;
        }
        Ok(f)
    }
}

pub(crate) struct Raw {
    pub seq: i64,
    pub id: String,
    pub at: i64,
    pub kind: String,
    pub actor: String,
    pub client: String,
    pub fields: String,
    pub meta: String,
    pub updated: i64,
}
#[derive(Default, Serialize)]
pub(crate) struct Item {
    pub task_id: String,
    pub first_seq: i64,
    pub last_seq: i64,
    pub ts_ms: i64,
    pub task_updated: i64,
    pub event_types: BTreeSet<String>,
    changed_fields: BTreeSet<String>,
    actors: BTreeSet<String>,
    client_ids: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    meta: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<Value>,
}
impl Item {
    pub(crate) fn new(task_id: String, seq: i64) -> Self {
        Self { task_id, first_seq: seq, last_seq: seq, ..Default::default() }
    }
    fn add(&mut self, row: Raw) -> Result<()> {
        self.last_seq = row.seq;
        self.ts_ms = row.at;
        self.task_updated = row.updated;
        self.changed_fields.extend(serde_json::from_str::<Vec<String>>(&row.fields)?);
        if row.meta != "{}" {
            self.meta.insert(row.kind.clone(), serde_json::from_str(&row.meta)?);
        }
        self.event_types.insert(row.kind);
        self.actors.insert(row.actor);
        if !row.client.is_empty() {
            self.client_ids.insert(row.client);
        }
        Ok(())
    }
}

async fn batch(ctx: &Ctx, f: &Arc<Filter>, mut scan: i64, head: i64) -> Result<(Vec<Item>, i64, bool)> {
    let mut by_id = BTreeMap::new();
    let mut items = Vec::<Item>::new();
    while scan < head {
        let rows = ctx.db.matching_events(f.clone(), scan, head, false).await?;
        let len = rows.len();
        for row in rows {
            let index = if let Some(i) = by_id.get(&row.id) {
                *i
            } else {
                if items.len() == f.limit {
                    return Ok((ctx.db.event_items(f.clone(), items).await?, row.seq - 1, true));
                }
                let i = items.len();
                by_id.insert(row.id.clone(), i);
                items.push(Item::new(row.id.clone(), row.seq));
                i
            };
            scan = row.seq;
            items[index].add(row)?;
        }
        if len < 256 {
            break;
        }
    }
    Ok((ctx.db.event_items(f.clone(), items).await?, head, false))
}

fn response(previous: i64, cursor: i64, trimmed: bool) -> Value {
    json!({"previous_cursor":previous,"cursor":cursor,"cursor_trimmed":trimmed,"events":[],
        "has_more":false,"timed_out":false,"outside_work_hours":false,"backend_stopping":false})
}

pub(crate) async fn handle(ctx: &Arc<Ctx>, method: &str, params: Value) -> Result<Value> {
    let f = Arc::new(Filter::parse(params)?);
    let waiting = method == "events_wait";
    let _slot =
        if waiting { Some(ctx.events.slots.try_acquire().map_err(|_| Error::new("events_wait_busy"))?) } else { None };
    let mut seq = ctx.db.event_seq.subscribe();
    let mut shutdown = ctx.events.stopping.subscribe();
    let mut hours = ctx.db.work_changed.subscribe();
    let (floor, latest, number) = ctx.db.event_bounds().await?;
    let previous = f.after.unwrap_or(latest);
    let mut trimmed = previous < floor;
    let backfill = f.backfill.or_else(|| {
        (f.include_existing && f.after.is_none()).then_some(Backfill { after_number: 0, through_number: number })
    });
    let mut pending = response(previous, previous, trimmed);
    if let Some(b) = backfill {
        pending["backfill"] = json!(b);
    }
    if let Some(through) = f.through {
        pending["through"] = through.into();
    }
    if f.initialize {
        return Ok(pending);
    }
    let timeout = (waiting && f.timeout_sec != 0).then(|| Instant::now() + Duration::from_secs(f.timeout_sec.into()));
    let mut window = (true, None);
    let mut recalc = f.work_hours_only;
    let mut scan = previous.max(floor);
    let mut observed = scan;
    let mut first = None;
    let mut quiet = None;
    loop {
        if *shutdown.borrow() {
            pending["backend_stopping"] = true.into();
            return Ok(pending);
        }
        if recalc {
            hours.borrow_and_update();
            let was_closed = !window.0;
            window = ctx.db.event_window(ctx.config.get(), time::now()).await?;
            if was_closed && window.0 {
                trimmed |= previous < ctx.db.event_bounds().await?.0;
                pending["cursor_trimmed"] = trimmed.into();
            }
            recalc = false;
        }
        let now = Instant::now();
        let expired = timeout.is_some_and(|t| now >= t);
        let latest = *seq.borrow_and_update();
        let head = f.through.map_or(latest, |n| n.min(latest));
        if !window.0 {
            if !waiting || expired || f.stop_outside_work_hours {
                pending["timed_out"] = expired.into();
                pending["outside_work_hours"] = true.into();
                let tz = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
                pending["next_work_at"] = json!(window
                    .1
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|t| t.with_timezone(&tz).to_rfc3339()));
                return Ok(pending);
            }
            first = None;
            quiet = None;
            scan = previous.max(floor);
            observed = scan;
        } else {
            let window_changed = || {
                f.work_hours_only
                    && (hours.has_changed().unwrap_or(false) || window.1.is_some_and(|t| time::now() >= t))
            };
            if let Some(b) = backfill {
                let (items, next) = ctx.db.existing_events(f.clone(), b, previous).await?;
                if *shutdown.borrow() {
                    continue;
                }
                if window_changed() {
                    recalc = true;
                    continue;
                }
                let mut v = response(previous, previous, trimmed);
                v["events"] = json!(items);
                v["backfill"] = json!(next);
                v["has_more"] = next.is_some().into();
                return Ok(v);
            }
            if waiting && head > observed {
                let hits = ctx.db.matching_events(f.clone(), observed, head, true).await?;
                if let (Some(oldest), Some(newest)) = (hits.first(), hits.last()) {
                    let deadline = |delay: u32, row: &Raw| {
                        let age = time::now().saturating_sub(row.at).max(0) as u64;
                        now + Duration::from_millis(u64::from(delay).saturating_sub(age))
                    };
                    first.get_or_insert_with(|| deadline(f.max_debounce_ms, oldest));
                    quiet = Some(deadline(f.debounce_ms, newest));
                } else if first.is_none() {
                    scan = head;
                }
                observed = head;
            }
            let settled = quiet.is_some_and(|t| now >= t) || first.is_some_and(|t| now >= t);
            if expired && first.is_some() && !settled && f.through.is_none() && !trimmed {
                if window_changed() {
                    recalc = true;
                    continue;
                }
                let mut v = response(previous, scan, false);
                v["timed_out"] = true.into();
                return Ok(v);
            }
            if !waiting || expired || settled || f.through.is_some() || trimmed {
                let (items, cursor, more) = batch(ctx, &f, scan, head.max(scan)).await?;
                if *shutdown.borrow() {
                    continue;
                }
                if window_changed() {
                    recalc = true;
                    continue;
                }
                if waiting
                    && !expired
                    && !trimmed
                    && f.through.is_none()
                    && first.is_some_and(|t| Instant::now() < t)
                    && *seq.borrow() > head
                {
                    continue;
                }
                if !items.is_empty() || !waiting || expired || trimmed || more || f.through.is_some() {
                    let mut v = response(previous, cursor, trimmed);
                    v["timed_out"] = (waiting && expired && items.is_empty()).into();
                    v["events"] = json!(items);
                    v["has_more"] = more.into();
                    if more {
                        v["through"] = head.into();
                    }
                    return Ok(v);
                }
                scan = cursor;
                first = None;
                quiet = None;
            }
        }
        let boundary = window.1.map(|at| Instant::now() + Duration::from_millis((at - time::now()).max(0) as u64));
        let wake = [timeout, first, quiet, boundary].into_iter().flatten().min();
        tokio::select! {
            _ = shutdown.changed() => {}
            _ = seq.changed(), if window.0 => {}
            _ = hours.changed(), if f.work_hours_only => recalc = true,
            _ = async {
                match wake {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            } => { recalc = boundary.is_some_and(|t| Instant::now() >= t); }
        }
    }
}
