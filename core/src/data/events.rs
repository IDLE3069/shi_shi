use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Arc;

use rusqlite::{params, Connection};
use serde_json::{json, Value};

use super::{tasks, Db};
use crate::events::{origin, Backfill, Filter, Item, Raw};
use crate::tasks::model::Task;
use crate::Result;

thread_local! { pub(super) static PENDING: Cell<i64> = const { Cell::new(0) }; }

pub(super) fn insert(
    conn: &Connection,
    at: i64,
    kind: &str,
    id: &str,
    version: i64,
    fields: &[&str],
    meta: &Value,
) -> Result<()> {
    let (actor, client) = origin();
    conn.prepare_cached(
        "INSERT INTO task_events(ts_ms,event_type,task_id,task_updated,actor,client_id,changed_fields_json,meta_json)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
    )?
    .execute(params![
        at,
        format!("task.{kind}"),
        id,
        version,
        actor,
        client,
        serde_json::to_string(fields)?,
        meta.to_string()
    ])?;
    PENDING.set(conn.last_insert_rowid());
    Ok(())
}

pub(super) fn record(conn: &Connection, old: Option<&Task>, t: &Task, at: i64) -> Result<()> {
    let empty = json!({});
    let created = old.is_none();
    let initial = Task::default();
    let old = old.unwrap_or(&initial);
    let mut fields = Vec::new();
    macro_rules! changed {
        ($($field:ident),+) => {$(
            if old.$field != t.$field { fields.push(stringify!($field)); }
        )+};
    }
    changed!(
        title,
        description,
        ai_precheck,
        summary,
        summary_fallback,
        status,
        blocker,
        waiting_for,
        due,
        follow_deadline,
        deadline_changed,
        deferred_until,
        resume_processing,
        generation,
        generation_error,
        manual,
        archived,
        archived_at,
        archive_note,
        merged_into,
        reason,
        schedule_id,
        scheduled_for,
        suggested_project_id,
        suggested_project_reason,
        decision_context,
        tags
    );
    let mut added = false;
    for (key, a, b) in [
        ("evidence.direct", &old.evidence.direct, &t.evidence.direct),
        ("evidence.background", &old.evidence.background, &t.evidence.background),
        ("evidence.completion", &old.evidence.completion, &t.evidence.completion),
    ] {
        if a != b {
            fields.push(key);
            let previous: HashSet<_> = a.iter().collect();
            added |= b.iter().any(|id| !previous.contains(id));
        }
    }
    if created {
        if !t.archived {
            insert(conn, at, "created", &t.id, t.updated, &fields, &empty)?;
        }
        return Ok(());
    }
    if fields.is_empty() {
        return Ok(());
    }
    let previous_at = if old.deferred_until > 0 && old.deferred_until <= at && t.deferred_until == 0 {
        old.deferred_until - 1
    } else {
        at
    };
    let (from, to) = (old.focus(previous_at), t.focus(at));
    let mut kinds = Vec::new();
    if added {
        kinds.push("evidence_added");
    }
    if old.description != t.description {
        kinds.push("description_changed");
    }
    if old.status != t.status {
        kinds.push("status_changed");
    }
    if old.archived != t.archived {
        kinds.push("archived");
    }
    if old.merged_into != t.merged_into && !t.merged_into.is_empty() {
        kinds.push("merged");
    }
    if from != to {
        if !(t.archived && !old.archived) {
            kinds.push("focus_changed");
        }
        if matches!(to, Some("待处理" | "处理中")) && !matches!(from, Some("待处理" | "处理中")) {
            kinds.push("reopened");
        }
    }
    if kinds.is_empty() {
        kinds.push("updated");
    }
    for kind in kinds {
        let meta = match kind {
            "merged" => json!({"target_id":t.merged_into}),
            "archived" => json!({"archived":t.archived}),
            "focus_changed" | "reopened" => json!({"old_focus":from,"new_focus":to}),
            _ => empty.clone(),
        };
        insert(conn, at, kind, &t.id, t.updated, &fields, &meta)?;
    }
    Ok(())
}

const MATCHES: &str = " FROM task_events e WHERE seq>?1 AND seq<=?2
    AND (?3='[]' OR event_type IN (SELECT value FROM json_each(?3)))
    AND client_id NOT IN (SELECT value FROM json_each(?4))
    AND actor NOT IN (SELECT value FROM json_each(?5))
    AND (?6='[]' OR actor IN (SELECT value FROM json_each(?6)))
    AND (?7='[]' OR EXISTS(SELECT 1 FROM tasks t WHERE t.id=e.task_id AND
        task_focus(archived,merged_into,status,deferred_until,blocker,waiting_for,?8) IN (SELECT value FROM json_each(?7))))
    AND (?9='[]' OR NOT EXISTS(SELECT 1 FROM tasks t WHERE t.id=e.task_id AND
        t.schedule_id IN (SELECT value FROM json_each(?9))))";

fn snapshot(task: &Task, at: i64) -> Value {
    let mut value = task.payload();
    value["focus"] = json!(task.focus(at));
    value
}

impl Db {
    pub(crate) async fn event_bounds(&self) -> Result<(i64, i64, i64)> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT coalesce(min(seq),1)-1 FROM task_events),
                    (SELECT coalesce(max(seq),0) FROM task_events),(SELECT coalesce(max(number),0) FROM tasks)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .await
    }

    pub(crate) async fn matching_events(
        &self,
        f: Arc<Filter>,
        after: i64,
        through: i64,
        probe: bool,
    ) -> Result<Vec<Raw>> {
        self.read(move |c| {
            let columns =
                "SELECT seq,task_id,ts_ms,event_type,actor,client_id,changed_fields_json,meta_json,task_updated";
            let sql = if probe {
                format!(
                    "{columns} FROM task_events WHERE seq IN
                    ((SELECT seq{MATCHES} ORDER BY seq LIMIT 1),(SELECT seq{MATCHES} ORDER BY seq DESC LIMIT 1))
                    ORDER BY seq"
                )
            } else {
                format!("{columns}{MATCHES} ORDER BY seq LIMIT 256")
            };
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map(
                params![
                    after,
                    through,
                    serde_json::to_string(&f.events)?,
                    serde_json::to_string(&f.ignore_client)?,
                    serde_json::to_string(&f.ignore_actor)?,
                    serde_json::to_string(&f.only_actor)?,
                    serde_json::to_string(&f.focus)?,
                    crate::time::now(),
                    serde_json::to_string(&f.ignore_schedule)?
                ],
                |r| {
                    Ok(Raw {
                        seq: r.get(0)?,
                        id: r.get(1)?,
                        at: r.get(2)?,
                        kind: r.get(3)?,
                        actor: r.get(4)?,
                        client: r.get(5)?,
                        fields: r.get(6)?,
                        meta: r.get(7)?,
                        updated: r.get(8)?,
                    })
                },
            )?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    pub(crate) async fn event_items(&self, f: Arc<Filter>, mut items: Vec<Item>) -> Result<Vec<Item>> {
        if f.no_task_snapshot && f.focus.is_empty() {
            return Ok(items);
        }
        self.read(move |c| {
            let at = crate::time::now();
            if !f.focus.is_empty() {
                let mut stmt = c.prepare_cached(
                    "SELECT value FROM json_each(?1) j
                    WHERE EXISTS(SELECT 1 FROM tasks WHERE id=j.value AND
                    task_focus(archived,merged_into,status,deferred_until,blocker,waiting_for,?2)
                    IN (SELECT value FROM json_each(?3)))",
                )?;
                let ids: Vec<_> = items.iter().map(|i| &i.task_id).collect();
                let rows = stmt
                    .query_map(params![serde_json::to_string(&ids)?, at, serde_json::to_string(&f.focus)?], |r| {
                        r.get::<_, String>(0)
                    })?;
                let matching = rows.collect::<rusqlite::Result<HashSet<_>>>()?;
                items.retain(|i| matching.contains(&i.task_id));
            }
            if !f.no_task_snapshot {
                for item in &mut items {
                    item.task = tasks::get(c, &item.task_id)?.map(|t| snapshot(&t, at));
                }
            }
            Ok(items)
        })
        .await
    }

    pub(crate) async fn existing_events(
        &self,
        f: Arc<Filter>,
        b: Backfill,
        seq: i64,
    ) -> Result<(Vec<Item>, Option<Backfill>)> {
        self.read(move |c| {
            let at = crate::time::now();
            let mut stmt = c.prepare_cached("SELECT id,number,updated FROM tasks WHERE number>?1 AND number<=?2
                AND archived=0 AND merged_into='' AND status IN ('待处理','处理中')
                AND NOT EXISTS (SELECT 1 FROM task_events e WHERE e.task_id=tasks.id AND e.event_type='task.created' AND e.seq>?6)
                AND (?3='[]' OR task_focus(archived,merged_into,status,deferred_until,blocker,waiting_for,?4)
                    IN (SELECT value FROM json_each(?3)))
                AND (?7='[]' OR schedule_id NOT IN (SELECT value FROM json_each(?7))) ORDER BY number LIMIT ?5")?;
            let mut rows = stmt.query(params![
                b.after_number,
                b.through_number,
                serde_json::to_string(&f.focus)?,
                at,
                f.limit as i64 + 1,
                seq,
                serde_json::to_string(&f.ignore_schedule)?
            ])?;
            let mut items = Vec::new();
            let mut last = b.after_number;
            while let Some(row) = rows.next()? {
                if items.len() == f.limit {
                    return Ok((items, Some(Backfill { after_number: last, ..b })));
                }
                last = row.get(1)?;
                let mut item = Item::new(row.get(0)?, seq);
                item.task_updated = row.get(2)?;
                item.ts_ms = item.task_updated;
                item.event_types.insert("task.existing".into());
                if !f.no_task_snapshot {
                    item.task = Some(snapshot(&tasks::get(c, &item.task_id)?.unwrap(), at));
                }
                items.push(item);
            }
            Ok((items, None))
        }).await
    }

    pub(crate) async fn event_window(
        &self,
        config: Arc<crate::config::Config>,
        at: i64,
    ) -> Result<(bool, Option<i64>)> {
        use crate::ai::work::{WorkSchedule, MAX_YEAR};
        use chrono::NaiveDate;
        self.read(move |c| {
            let schedule = WorkSchedule::of(&config)?;
            let day = schedule.business_date(at)?;
            let last: String = c.query_row(
                "SELECT max(d) FROM (SELECT ?1 AS d UNION ALL SELECT max(date) FROM calendar_overrides
                UNION ALL SELECT printf('%04d-12-31',max(year)) FROM holiday_years)",
                [day.to_string()],
                |r| r.get(0),
            )?;
            let until = last
                .parse::<NaiveDate>()
                .map_err(|_| crate::Error::new("工作日历日期无效"))?
                .min(NaiveDate::from_ymd_opt(MAX_YEAR, 12, 31).unwrap());
            let cal = super::ai::load_calendar(c, day, until)?;
            for d in day.iter_days().take_while(|d| *d <= until) {
                if !cal.classify(d, at).is_workday() {
                    continue;
                }
                let start = schedule.start_at(d)?;
                if start > at {
                    return Ok((false, Some(start)));
                }
                let end = schedule.end_at(d)?;
                if at < end {
                    return Ok((true, Some(end)));
                }
            }
            Ok((false, None))
        })
        .await
    }
}
