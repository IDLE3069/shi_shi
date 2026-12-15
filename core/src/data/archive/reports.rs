//! Reports: their bodies with deduplicated display items, the catalogue,
//! the latest outcome and the first transaction of a report.

use rusqlite::{params, Connection, OptionalExtension, Params};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::audits;
use crate::archive::{new_id, pick, ReportJob};
use crate::data::{kv, rows};
use crate::{time, Error, Result};

pub(crate) const SECTIONS: [&str; 4] = ["tasks", "delta", "suggestions", "batch_summaries"];
const REPORTS_REVISION: &str = "reports_revision";

/// The fields a report keeps of one section row.
pub(crate) fn display_row(section: &str, row: &Value) -> Value {
    pick(
        row,
        match section {
            "tasks" => &[
                "id",
                "updated",
                "title",
                "status",
                "archived",
                "merged_into",
                "generation",
                "blocker",
                "waiting_for",
                "deferred_until",
                "archive_note",
                "tags",
                "tag_catalog",
                "tag_snapshot",
                "effective_tags",
                "priority",
                "category",
                "environment",
            ],
            "delta" => &["time", "kind", "task_id", "detail", "change_summary"],
            "suggestions" => &["id", "title", "rule", "active"],
            _ => &["summary", "completed", "attention", "next_steps"],
        },
    )
}

pub(crate) fn item_key(section: &str, row: &Value) -> String {
    format!("{section}:{:x}", Sha256::digest(row.to_string().as_bytes()))
}

/// The item key a row is stored under, if it is one.
fn key_of<'a>(section: &str, v: &'a Value) -> Option<&'a str> {
    v.as_str().filter(|k| k.starts_with(&format!("{section}:")) && k.len() == section.len() + 65)
}

/// Report bodies selected by `tail`.
pub(super) fn bodies(conn: &Connection, tail: &str, p: impl Params) -> Result<Vec<Value>> {
    let texts: Vec<String> = rows::column(conn, &format!("SELECT body FROM reports {tail}"), p)?;
    texts.iter().map(|b| Ok(serde_json::from_str(b)?)).collect()
}

/// Reports newest first.
#[cfg(test)]
pub(crate) fn reports(conn: &Connection) -> Result<Vec<Value>> {
    bodies(conn, "ORDER BY seq DESC", [])
}

#[cfg(test)]
pub(crate) fn first_report(conn: &Connection) -> Result<Option<Value>> {
    Ok(bodies(conn, "ORDER BY seq DESC LIMIT 1", [])?.pop())
}

/// Store a report: replace the row with the same id in place, or insert it
/// as the newest, with its section rows as item keys. Changes the catalogue
/// revision. Returns the stored body.
pub(crate) fn put_report(conn: &Connection, report: &Value) -> Result<Value> {
    let mut body = report.clone();
    for section in SECTIONS {
        for row in body.get_mut(section).and_then(Value::as_array_mut).into_iter().flatten() {
            if key_of(section, row).is_none() {
                let value = display_row(section, row);
                let key = item_key(section, &value);
                conn.execute(
                    "INSERT OR IGNORE INTO report_items(key, row) VALUES (?1, ?2)",
                    params![key, value.to_string()],
                )?;
                *row = json!(key);
            }
        }
    }
    body["storage_version"] = json!(1);
    let (id, time, text) = (body["id"].as_str().unwrap_or(""), body["time"].as_i64().unwrap_or(0), body.to_string());
    if conn.execute("UPDATE reports SET time = ?2, body = ?3 WHERE id = ?1", params![id, time, text])? == 0 {
        conn.execute("INSERT INTO reports(id, time, body) VALUES (?1, ?2, ?3)", params![id, time, text])?;
    }
    kv::set(conn, REPORTS_REVISION, &new_id())?;
    Ok(body)
}

pub(crate) fn truncate(conn: &Connection, cutoff: i64) -> Result<()> {
    if conn.execute(
        "DELETE FROM reports WHERE time<?1 AND coalesce(body ->> '$.summary_status','')<>'pending'",
        [cutoff],
    )? == 0
    {
        return Ok(());
    }
    after_report_removal(conn)
}

pub(super) fn after_report_removal(conn: &Connection) -> Result<()> {
    kv::set(conn, REPORTS_REVISION, &new_id())?;
    conn.execute(
        "DELETE FROM report_items WHERE key NOT IN (
        SELECT item FROM report_rows UNION SELECT j.value FROM reports r,json_each(r.body,'$.tasks') j
        UNION SELECT j.value FROM reports r,json_each(r.body,'$.delta') j
        UNION SELECT j.value FROM reports r,json_each(r.body,'$.suggestions') j
        UNION SELECT j.value FROM reports r,json_each(r.body,'$.batch_summaries') j)",
        [],
    )?;
    Ok(())
}

/// Display rows `[start, end)` of a section; a missing item reads as
/// `{unavailable:true}`.
pub(super) fn section_rows(
    conn: &Connection,
    report: &Value,
    section: &str,
    start: usize,
    end: usize,
) -> Result<Vec<Value>> {
    if report.get("since").is_some() {
        let sql="SELECT coalesce(i.row,'{\"unavailable\":true}') FROM report_rows r LEFT JOIN report_items i ON i.key=r.item
            WHERE r.report_id=?1 AND r.section=?2 ORDER BY position LIMIT ?3 OFFSET ?4";
        return rows::column::<String>(
            conn,
            sql,
            params![report["id"].as_str(), section, (end - start) as i64, start as i64],
        )?
        .iter()
        .map(|s| Ok(serde_json::from_str(s)?))
        .collect();
    }
    let mut out = Vec::new();
    for row in report[section].as_array().into_iter().flatten().take(end).skip(start) {
        out.push(match key_of(section, row) {
            None => display_row(section, row),
            Some(key) => {
                let text: Option<String> =
                    conn.query_row("SELECT row FROM report_items WHERE key = ?1", [key], |r| r.get(0)).optional()?;
                text.map_or(Ok(json!({"unavailable": true})), |t| serde_json::from_str(&t))?
            }
        });
    }
    Ok(out)
}

pub(crate) fn reports_revision(conn: &Connection) -> Result<String> {
    Ok(kv::get::<String>(conn, REPORTS_REVISION)?.unwrap_or_default())
}

pub(super) fn require_report(conn: &Connection, id: &str) -> Result<()> {
    if !conn.prepare_cached("SELECT 1 FROM reports WHERE id=?1")?.exists([id])? {
        crate::bail!("报表已删除");
    }
    Ok(())
}

/// The most recent finished archive, manual report or scheduled report.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Outcome {
    pub kind: &'static str,
    pub id: String,
    pub label: String,
    pub status: String,
    pub finished: i64,
    pub error: String,
}

/// Later `finished` wins; at the same time a success wins.
pub(crate) fn outcome(conn: &Connection) -> Result<Option<Outcome>> {
    let sql = "SELECT kind,id,label,status,finished,error FROM (
        SELECT 0 AS kind,id,'归档' AS label,status,max(finished,started,created) AS finished,error,seq
        FROM archive_attempts WHERE status IN ('succeeded','failed')
        UNION ALL SELECT 1,id,coalesce(body ->> '$.label','报表'),
            CASE WHEN body ->> '$.summary_status' IN ('failed','interrupted') THEN 'failed' ELSE 'succeeded' END,
            CASE WHEN body ->> '$.finished'>0 THEN body ->> '$.finished' ELSE time END,
            coalesce(body ->> '$.summary_error',''),seq FROM reports WHERE archive=0
            AND body ->> '$.summary_status' IN ('done','reused','fallback','failed','interrupted')
            AND coalesce(body ->> '$.remaining_events',0)=0 AND coalesce(body ->> '$.archive_complete',1)<>0
        UNION ALL SELECT 2,id,label,status,CASE WHEN finished>0 THEN finished
            ELSE coalesce(unixepoch(business_day,'-8 hours')*1000,0) END,error,seq
            FROM report_jobs WHERE status IN ('succeeded','failed')
        ) ORDER BY finished DESC,(status='succeeded') DESC,kind DESC,seq DESC LIMIT 1";
    Ok(conn
        .query_row(sql, [], |r| {
            Ok(Outcome {
                kind: ["archive", "report", "scheduled_report"][r.get::<_, i64>(0)? as usize],
                id: r.get(1)?,
                label: r.get(2)?,
                status: r.get(3)?,
                finished: r.get(4)?,
                error: r.get(5)?,
            })
        })
        .optional()?)
}

/// A completion time that sorts after the current outcome, so a new result
/// always replaces the old one even within a millisecond or after a clock
/// step back.
pub(crate) fn next_finished(conn: &Connection, at: i64) -> Result<i64> {
    Ok(outcome(conn)?.map_or(at, |o| at.max(o.finished.saturating_add(1))))
}

/// The catalogue uses the attempt ID so each stored batch remains accessible by its original report ID.
fn catalogue_report(conn: &Connection, id: &str, batch: Option<i64>) -> Result<Value> {
    if let Some(report) = bodies(conn, "WHERE id=?1", [id])?.pop() {
        return Ok(report);
    }
    let total: i64 = conn.query_row("SELECT count(*) FROM reports WHERE nightly_attempt=?1", [id], |r| r.get(0))?;
    let index = batch.unwrap_or(total - 1).max(0);
    let mut report = bodies(conn, "WHERE nightly_attempt=?1 ORDER BY seq LIMIT 1 OFFSET ?2", params![id, index])?
        .pop()
        .ok_or("报表已不在当前历史中")?;
    report["batch_index"] = index.into();
    report["archive_batches"] = total.into();
    Ok(report)
}

fn summary(id: &str, report: &Value) -> Value {
    let mut out = pick(
        report,
        &[
            "label",
            "date",
            "since",
            "until",
            "source_id",
            "history_since",
            "detail_since",
            "attempt_id",
            "batch_index",
            "archive_batches",
            "time",
            "ai_summary",
            "summary_status",
            "summary_error",
            "archived_tasks",
            "skipped_tasks",
            "remaining_events",
            "delta_omitted",
            "data_until",
            "pending_analysis",
        ],
    );
    out["id"] = id.into();
    for (field, count) in [
        ("tasks", "task_count"),
        ("delta", "delta_count"),
        ("suggestions", "suggestion_count"),
        ("batch_summaries", "batch_count"),
    ] {
        out[count] = report.get(count).cloned().unwrap_or_else(|| json!(report[field].as_array().map_or(0, Vec::len)));
    }
    out["status_counts"] = report["status_counts"].clone();
    out["previous_report"] = pick(&report["previous_report"], &["time"]);
    out["learning"] = pick(&report["learning"], &["message", "skipped"]);
    out
}

/// `report_detail {id, revision, section, offset, limit}`.
pub(super) fn detail(conn: &Connection, p: &Value) -> Result<Value> {
    let revision = reports_revision(conn)?;
    if p["revision"].as_str() != Some(revision.as_str()) {
        crate::bail!("报表已更新，请刷新后展开");
    }
    let id = p["id"].as_str().ok_or("缺少报表编号")?;
    let report = catalogue_report(conn, id, p["batch"].as_i64())?;
    let section = p["section"].as_str().unwrap_or("summary");
    if section == "summary" {
        return Ok(json!({"revision": revision, "report": summary(id, &report)}));
    }
    if !SECTIONS.contains(&section) {
        crate::bail!("未知报表明细");
    }
    let len = if report.get("since").is_some() {
        conn.query_row(
            "SELECT count(*) FROM report_rows WHERE report_id=?1 AND section=?2",
            params![report["id"].as_str(), section],
            |r| r.get::<_, i64>(0),
        )? as usize
    } else {
        report[section].as_array().map_or(0, Vec::len)
    };
    // The first batch summary repeats `ai_summary`.
    let total = if section == "batch_summaries" { len.saturating_sub(1) } else { len };
    let offset = p["offset"].as_u64().unwrap_or(0).min(total as u64) as usize;
    let end = offset.saturating_add(p["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize).min(total);
    let rows =
        section_rows(conn, &report, section, offset, end).map_err(|e| Error(format!("报表明细读取失败：{e}")))?;
    Ok(json!({"revision": revision, "rows": rows, "total": total, "offset": offset, "next_offset": end}))
}

fn freeze_row(conn: &Connection, id: &str, section: &str, position: i64, shown: &Value, input: &Value) -> Result<()> {
    let value = display_row(section, shown);
    let key = item_key(section, &value);
    conn.prepare_cached("INSERT OR IGNORE INTO report_items(key,row) VALUES(?1,?2)")?
        .execute(params![key, value.to_string()])?;
    conn.prepare_cached("INSERT INTO report_rows(report_id,section,position,item,input) VALUES(?1,?2,?3,?4,?5)")?
        .execute(params![id, section, position, key, input.to_string()])?;
    Ok(())
}

pub(crate) fn prepare(conn: &Connection, job: &ReportJob, at: i64, details: u32, results: u32) -> Result<Value> {
    let (since, until) = (job.since, job.until);
    let id = new_id();
    let mut r = json!({"id":id,"time":at,"date":time::date_from(at),"label":job.label,"source_id":job.source_id,
        "since":since,"until":until,"summary_status":"pending","detail_since":at-i64::from(details)*time::DAY,
        "history_since":crate::data::retention::load(conn)?["records"]["last"].as_i64().map_or(0,|last|last+1).max(at-i64::from(results)*time::DAY),
        "task_count":0,"delta_count":0,"status_counts":{}});
    put_report(conn, &r)?;
    let mut number = 0;
    let mut pos = 0;
    let mut counts = Map::new();
    loop {
        let page = crate::data::tasks::select(
            conn,
            "created<?1 AND number>?2 AND (archived=0 OR archived_at>=?3 OR updated>=?3) ORDER BY number LIMIT 64",
            params![until, number, since],
        )?;
        if page.is_empty() {
            break;
        }
        for task in page {
            number = task.number;
            let value = if task.updated < until {
                task.payload()
            } else {
                let history = |column: &str, order: &str, when: &str| -> Result<Option<String>> {
                    let sql = format!(
                        "SELECT {column} FROM audit_history WHERE time{when}?2 AND {column} IS NOT NULL AND
                        (task_id=?1 OR (kind IN ('merge','undo') AND EXISTS (
                         SELECT 1 FROM json_each(CASE WHEN json_type({column})='array' THEN {column} ELSE '[]' END)
                         WHERE value ->> '$.id'=?1))) ORDER BY time {order},seq {order} LIMIT 1"
                    );
                    Ok(conn.prepare_cached(&sql)?.query_row(params![task.id, until], |r| r.get(0)).optional()?)
                };
                let old = match history("after", "DESC", "<")? {
                    Some(v) => Some(v),
                    None => history("before", "ASC", ">=")?,
                };
                let Some(old) = old else { continue };
                let v: Value = serde_json::from_str(&old)?;
                let v = v.as_array().and_then(|a| a.iter().find(|t| t["id"] == task.id)).unwrap_or(&v);
                if v["id"] != task.id || v["created"].as_i64().is_some_and(|t| t >= until) {
                    continue;
                }
                v.clone()
            };
            if value["merged_into"].as_str().is_some_and(|s| !s.is_empty())
                || value["generation"].as_str().is_some_and(|s| !s.is_empty())
                || (value["archived"] == true && value["archived_at"].as_i64().is_some_and(|v| v < since))
            {
                continue;
            }
            let status = value["status"].as_str().unwrap_or("");
            counts.insert(status.to_owned(), json!(counts.get(status).and_then(Value::as_i64).unwrap_or(0) + 1));
            freeze_row(conn, &id, "tasks", pos, &value, &crate::archive::task_brief(&value))?;
            pos += 1;
        }
    }
    r["task_count"] = json!(pos);
    let mut cursor = 0;
    loop {
        let page = audits(
            conn,
            &format!("task_id<>'' AND seq>{cursor} AND time>={since} AND time<{until} ORDER BY seq LIMIT 64"),
        )?;
        if page.is_empty() {
            break;
        }
        for a in page {
            cursor = a.seq;
            let change = a.change();
            let mut event = crate::archive::event(&change);
            if let Some(title) = a.after.get("title").or_else(|| a.before.get("title")) {
                event["task_title"] = title.clone();
            }
            freeze_row(conn, &id, "delta", pos, &change, &event)?;
            pos += 1;
        }
    }
    r["delta_count"] = json!(pos - r["task_count"].as_i64().unwrap());
    r["status_counts"] = json!(counts);
    put_report(conn, &r)?;
    Ok(r)
}

pub(crate) fn query(conn: &Connection, p: &Value) -> Result<Value> {
    let archive = p["archive"] == true;
    let since = p["from"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| time::day_start(s).ok_or("起始日期无效"))
        .transpose()?
        .unwrap_or(0);
    let until = p["to"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| time::day_start(s).map(|t| t + time::DAY).ok_or("结束日期无效"))
        .transpose()?
        .unwrap_or(i64::MAX);
    if since >= until {
        crate::bail!("起始日期不能晚于结束日期");
    }
    let source = p["source"].as_str();
    let needle = p["query"].as_str().unwrap_or("").trim().to_lowercase();
    let offset = p["offset"].as_i64().unwrap_or(0).max(0);
    let sql = "WITH matched AS NOT MATERIALIZED (
         SELECT * FROM reports WHERE archive=?1 AND time>=?2 AND time<?3 AND (?4 IS NULL OR source_id=?4)
         AND (?5='' OR has_text(body ->> '$.label',?5) OR EXISTS (
             SELECT 1 FROM json_tree(body,'$.ai_summary') WHERE type='text' AND has_text(atom,?5))))
         SELECT coalesce(nightly_attempt,id) AS id,time,body ->> '$.date' AS date,body ->> '$.label' AS label,
            CASE WHEN nightly_attempt IS NOT NULL THEN (SELECT count(*) FROM reports b WHERE b.nightly_attempt=r.nightly_attempt AND b.seq<r.seq) END AS batch_index,
            CASE WHEN nightly_attempt IS NOT NULL THEN (SELECT count(*) FROM reports b WHERE b.nightly_attempt=r.nightly_attempt) END AS archive_batches
         FROM matched r WHERE nightly_attempt IS NULL OR NOT EXISTS (
             SELECT 1 FROM reports b WHERE b.nightly_attempt=r.nightly_attempt AND b.seq>r.seq
             AND EXISTS (SELECT 1 FROM matched m WHERE m.seq=b.seq))
         ORDER BY time DESC,seq DESC LIMIT 31 OFFSET ?6";
    let mut result = rows::objects(conn, sql, params![archive, since, until, source, needle, offset], &json!({}))?;
    let more = result.len() > 30;
    result.truncate(30);
    if let Some(first) = result.first_mut() {
        let id = first["id"].as_str().unwrap();
        *first = summary(id, &catalogue_report(conn, id, first["batch_index"].as_i64())?);
    }
    for row in result.iter_mut().skip(1) {
        if row["batch_index"].is_null() {
            let fields = row.as_object_mut().unwrap();
            fields.remove("batch_index");
            fields.remove("archive_batches");
        }
    }
    let sources = rows::objects(
        conn,
        "SELECT id,title AS label FROM schedules WHERE report_period<>''
        UNION ALL SELECT source_id,body ->> '$.label' FROM reports WHERE archive=0 AND source_id<>''
        AND source_id NOT IN (SELECT id FROM schedules WHERE report_period<>'') GROUP BY source_id HAVING max(seq)
        ORDER BY label,id",
        [],
        &json!({}),
    )?;
    Ok(json!({"rows":result,"more":more,"sources":sources,"revision":reports_revision(conn)?}))
}
