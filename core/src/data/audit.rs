//! Task history stores field changes. Readers reconstruct only the versions they request.

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::{time, Result};

pub(crate) fn list_delta(old: &[Value], new: &[Value]) -> Option<(Vec<Value>, Vec<Value>)> {
    let old_set: HashSet<_> = old.iter().collect();
    let new_set: HashSet<_> = new.iter().collect();
    let removed = old.iter().filter(|v| !new_set.contains(v)).cloned().collect();
    let added: Vec<_> = new.iter().filter(|v| !old_set.contains(v)).cloned().collect();
    old.iter().filter(|v| new_set.contains(v)).chain(&added).eq(new).then_some((removed, added))
}

fn flattened(task: &Value) -> Map<String, Value> {
    let mut fields = task.as_object().unwrap().clone();
    if let Some(Value::Object(evidence)) = fields.remove("evidence") {
        for (role, ids) in evidence {
            fields.insert(format!("evidence.{role}"), ids);
        }
    }
    fields
}

fn delta(field: &str, before: &Value, after: &Value) -> Option<Value> {
    if let (Some(a), Some(b)) = (before.as_array(), after.as_array()) {
        let (removed, added) = list_delta(a, b)?;
        return Some(json!({"remove":removed,"add":added}));
    }
    if field == "description" {
        let (a, b) = (before.as_str()?, after.as_str()?);
        let prefix = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
        let byte = a.char_indices().nth(prefix).map_or(a.len(), |(i, _)| i);
        let (a, b) = (&a[byte..], &b[byte..]);
        let suffix: usize =
            a.chars().rev().zip(b.chars().rev()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
        return Some(json!({"at":byte,"remove":a.len()-suffix,"add":&b[..b.len()-suffix]}));
    }
    None
}

fn apply(value: &mut Value, patch: &Value) {
    if let Some(list) = value.as_array_mut() {
        let remove: HashSet<_> = patch["remove"].as_array().unwrap().iter().collect();
        list.retain(|v| !remove.contains(v));
        list.extend(patch["add"].as_array().unwrap().iter().cloned());
    } else {
        let mut text = value.take().as_str().unwrap().to_owned();
        let at = patch["at"].as_u64().unwrap() as usize;
        text.replace_range(at..at + patch["remove"].as_u64().unwrap() as usize, patch["add"].as_str().unwrap());
        *value = json!(text);
    }
}

fn snapshot(conn: &Connection, version: i64) -> Result<Value> {
    let mut task = json!({});
    let mut stmt = conn.prepare_cached(
        "WITH bases AS (SELECT field,max(version) AS first FROM task_fields
         WHERE task_id=(SELECT task_id FROM task_versions WHERE version=?1) AND base=1 AND version<=?1 GROUP BY field)
         SELECT f.field,f.base,f.value FROM bases b JOIN task_fields f ON f.field=b.field
         AND f.task_id=(SELECT task_id FROM task_versions WHERE version=?1) AND f.version BETWEEN b.first AND ?1
         ORDER BY f.field,f.version",
    )?;
    let mut rows = stmt.query([version])?;
    while let Some(row) = rows.next()? {
        let field: String = row.get(0)?;
        let value: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let dest = if let Some(role) = field.strip_prefix("evidence.") {
            &mut task["evidence"][role]
        } else {
            &mut task[&field]
        };
        if row.get::<_, bool>(1)? {
            *dest = value;
        } else {
            apply(dest, &value);
        }
    }
    Ok(task)
}

pub(super) fn image_sql(ctx: &rusqlite::functions::Context) -> rusqlite::Result<Option<String>> {
    let raw: Option<String> = ctx.get(0)?;
    let Some(raw) = raw else { return Ok(None) };
    if !raw.starts_with("{\"$versions\":") {
        return Ok(Some(raw));
    }
    // The synchronous callback borrows the SQLite actor's connection only for these reads.
    let conn = unsafe { ctx.get_connection()? };
    let expand = || -> Result<String> {
        let marker: Value = serde_json::from_str(&raw)?;
        let refs = &marker["$versions"];
        let image = if let Some(versions) = refs.as_array() {
            Value::Array(versions.iter().map(|v| snapshot(&conn, v.as_i64().unwrap())).collect::<Result<_>>()?)
        } else {
            snapshot(&conn, refs.as_i64().unwrap())?
        };
        Ok(image.to_string())
    };
    expand().map(Some).map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
}

fn capture(conn: &Connection, task: &Value, previous: Option<&Value>, at: i64, seq: i64) -> Result<i64> {
    let id = task["id"].as_str().unwrap();
    let updated = task["updated"].as_i64().unwrap();
    let existing: Option<i64> = conn
        .query_row("SELECT version FROM task_versions WHERE task_id=?1 AND updated=?2", params![id, updated], |r| {
            r.get(0)
        })
        .optional()?;
    let version = if let Some(v) = existing {
        v
    } else {
        let last: Option<i64> = conn
            .query_row("SELECT updated FROM task_versions WHERE task_id=?1 ORDER BY version DESC LIMIT 1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let old =
            previous.filter(|v| last.is_some() && v["updated"].as_i64() == last).map(flattened).unwrap_or_default();
        conn.execute("INSERT INTO task_versions(task_id,updated,at) VALUES(?1,?2,?3)", params![id, updated, at])?;
        let v = conn.last_insert_rowid();
        for (field, value) in flattened(task) {
            if old.get(&field) == Some(&value) {
                continue;
            }
            let mut patch = old.get(&field).and_then(|b| delta(&field, b, &value));
            if patch.is_some() {
                let anchor: (bool, i64) = conn.query_row(
                    "SELECT
                    (SELECT base FROM task_fields WHERE task_id=?1 AND field=?2 ORDER BY version DESC LIMIT 1),
                    (SELECT at FROM task_versions WHERE version=(SELECT max(version) FROM task_fields
                     WHERE task_id=?1 AND field=?2 AND base=1))",
                    params![id, field],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                if (!anchor.0 && at - anchor.1 >= time::DAY)
                    || (field == "description" && patch.as_ref().unwrap().to_string().len() >= value.to_string().len())
                {
                    patch = None;
                }
            }
            conn.prepare_cached("INSERT INTO task_fields(task_id,field,version,base,value) VALUES(?1,?2,?3,?4,?5)")?
                .execute(params![id, field, v, patch.is_none(), patch.as_ref().unwrap_or(&value).to_string()])?;
        }
        v
    };
    conn.execute("INSERT OR IGNORE INTO audit_refs(seq,version) VALUES(?1,?2)", params![seq, version])?;
    Ok(version)
}

fn stored(conn: &Connection, task: &Value, previous: &Value, at: i64, seq: i64) -> Result<Option<String>> {
    let complete = |t: &Value| t["id"].is_string() && t["updated"].is_i64() && t["evidence"].is_object();
    let refs = if let Some(list) = task.as_array().filter(|v| !v.is_empty() && v.iter().all(complete)) {
        let mut versions = Vec::new();
        for item in list {
            let prev = previous.as_array().and_then(|p| p.iter().find(|v| v["id"] == item["id"]));
            versions.push(capture(conn, item, prev, at, seq)?);
        }
        json!(versions)
    } else if complete(task) {
        json!(capture(conn, task, Some(previous), at, seq)?)
    } else {
        return Ok((!task.is_null()).then(|| task.to_string()));
    };
    Ok(Some(json!({"$versions":refs,"updated":task["updated"]}).to_string()))
}

fn pack(conn: &Connection, seq: i64, at: i64, before: &Value, after: &Value) -> Result<()> {
    let b = stored(conn, before, &Value::Null, at, seq)?;
    let a = stored(conn, after, before, at, seq)?;
    conn.execute("UPDATE task_audit SET before=?2,after=?3 WHERE seq=?1", params![seq, b, a])?;
    Ok(())
}

pub fn write(conn: &Connection, kind: &str, task_id: &str, detail: &str, before: &Value, after: &Value) -> Result<i64> {
    let at = time::now();
    conn.execute(
        "INSERT INTO task_audit(token,time,kind,task_id,detail) VALUES(?1,?2,?3,?4,?5)",
        params![uuid::Uuid::new_v4().to_string(), at, kind, task_id, detail],
    )?;
    let seq = conn.last_insert_rowid();
    pack(conn, seq, at, before, after)?;
    Ok(seq)
}

pub(super) fn migrate(conn: &Connection) -> Result<()> {
    let mut cursor = 0;
    loop {
        let mut stmt = conn.prepare_cached(
            "SELECT seq,time,before,after FROM task_audit WHERE seq>?1 AND task_id<>'' ORDER BY seq LIMIT 64",
        )?;
        let page = stmt
            .query_map([cursor], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if page.is_empty() {
            break;
        }
        for (seq, at, b, a) in page {
            let parse = |v: Option<String>| -> Result<Value> {
                Ok(v.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or(Value::Null))
            };
            pack(conn, seq, at, &parse(b)?, &parse(a)?)?;
            cursor = seq;
        }
    }
    Ok(())
}

pub(super) fn compact(conn: &Connection, seq: i64) -> Result<()> {
    let (a, b): (Option<String>, Option<String>) =
        conn.query_row("SELECT before,after FROM audit_history WHERE seq=?1", [seq], |r| Ok((r.get(0)?, r.get(1)?)))?;
    fn short(v: &Value) -> Value {
        if let Some(a) = v.as_array() {
            return Value::Array(a.iter().map(short).collect());
        }
        if v.is_null() {
            return Value::Null;
        }
        let mut out = crate::archive::pick(
            v,
            &[
                "id",
                "number",
                "title",
                "status",
                "due",
                "archived",
                "archived_at",
                "merged_into",
                "generation",
                "created",
                "updated",
                "status_changed_at",
                "deferred_until",
            ],
        );
        out["detail_expired"] = json!(true);
        out
    }
    let parse = |s: Option<String>| -> Result<Value> {
        Ok(s.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or(Value::Null))
    };
    let (a, b) = (parse(a)?, parse(b)?);
    let mut added = 0;
    let mut removed = 0;
    for role in ["direct", "background", "completion"] {
        let ids = |v: &Value| {
            v["evidence"][role]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<HashSet<_>>()
        };
        let (old, new) = (ids(&a), ids(&b));
        added += new.difference(&old).count();
        removed += old.difference(&new).count();
    }
    let mut parts = Vec::new();
    if added + removed > 0 {
        parts.push(format!("关联消息新增{added}条、移除{removed}条"));
    }
    if a["description"] != b["description"] {
        parts.push("修改正文".into());
    }
    let brief = parts.join("，");
    conn.execute(
        "UPDATE task_audit SET before=?2,after=?3,change_summary=CASE WHEN ?4='' THEN change_summary
        ELSE trim(coalesce(change_summary,'') || ' ' || ?4) END WHERE seq=?1",
        params![
            seq,
            (!a.is_null()).then(|| short(&a).to_string()),
            (!b.is_null()).then(|| short(&b).to_string()),
            brief
        ],
    )?;
    conn.execute("DELETE FROM audit_refs WHERE seq=?1", [seq])?;
    Ok(())
}

pub(super) fn prune_versions(conn: &Connection) -> Result<()> {
    let heads:Vec<(String,i64)>=conn.prepare_cached("WITH marks AS (SELECT task_id,version,EXISTS(SELECT 1 FROM audit_refs r WHERE r.version=v.version) AS keep FROM task_versions v),
         edges AS (SELECT *,lag(keep,1,1) OVER(PARTITION BY task_id ORDER BY version) AS prev FROM marks)
         SELECT task_id,version FROM edges WHERE keep AND NOT prev")?
        .query_map([],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    for (id, head) in heads {
        for (field, value) in flattened(&snapshot(conn, head)?) {
            conn.execute(
                "INSERT INTO task_fields(task_id,field,version,base,value) VALUES(?1,?2,?3,1,?4)
             ON CONFLICT(task_id,field,version) DO UPDATE SET base=1,value=excluded.value",
                params![id, field, head, value.to_string()],
            )?;
        }
    }
    conn.execute(
        "DELETE FROM task_versions WHERE NOT EXISTS(SELECT 1 FROM audit_refs r WHERE r.version=task_versions.version)",
        [],
    )?;
    Ok(())
}
