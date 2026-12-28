//! Handling runs and their client sessions for a task.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use super::{kv, Db};
use crate::ai::Mode;
use crate::handling::{head, Run};
use crate::params::Params;
use crate::state::Scope;
use crate::tasks::model::Task;
use crate::{Config, Error, Result};

fn query(conn: &Connection, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Run>> {
    let mut stmt = conn.prepare(&format!("SELECT data FROM handling_runs WHERE {filter} ORDER BY created, rowid"))?;
    let rows = stmt.query_map(args, |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.iter().map(|s| serde_json::from_str(s)).collect::<serde_json::Result<_>>()?)
}

pub(crate) fn get(conn: &Connection, id: &str) -> Result<Option<Run>> {
    Ok(query(conn, "id = ?1", &[&id])?.pop())
}

pub(crate) fn save(conn: &Connection, run: &Run) -> Result<()> {
    conn.execute(
        "INSERT INTO handling_runs(id, task_id, status, created, data) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET status = excluded.status, data = excluded.data",
        params![run.id, run.task_id, run.status, run.created, serde_json::to_string(run)?],
    )?;
    Ok(())
}

/// Snapshot key `handling`: the latest run of each task the page shows.
/// Live first turns are laid over by [`crate::handling::part`].
pub(crate) fn part(conn: &Connection, scope: &Scope, out: &mut Map<String, Value>) -> Result<()> {
    if scope.page == "tasks" {
        let daily: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM kv WHERE key='precheck' AND value ->> '$.daily')", [], |r| r.get(0))?;
        out.insert("precheck_daily".into(), daily.into());
    }
    if scope.page == "tasks" || !scope.task.is_empty() || !scope.selected.is_empty() {
        let latest = "id IN (SELECT id FROM handling_runs h WHERE created =
            (SELECT max(created) FROM handling_runs WHERE task_id = h.task_id))";
        let rows = query(conn, latest, &[])?
            .iter()
            .filter(|r| scope.page == "tasks" || scope.refers(&r.task_id))
            .map(head)
            .collect::<Vec<_>>();
        out.insert("handling".into(), rows.into());
    }
    Ok(())
}

fn picks(conn: &Connection, key: &str) -> Result<Vec<Value>> {
    Ok(kv::get(conn, key)?.unwrap_or_default())
}

/// The most recent project is also the direct launch choice.
fn remember(conn: &Connection, key: &str, pick: Value) -> Result<()> {
    let mut saved = picks(conn, key)?;
    if saved.first() == Some(&pick) {
        return Ok(());
    }
    saved.retain(|p| p["connection_id"] != pick["connection_id"] || p["cwd"] != pick["cwd"]);
    saved.insert(0, pick);
    kv::set(conn, key, &saved)
}

impl Db {
    pub(crate) async fn precheck(&self) -> Result<Value> {
        self.read(|c| Ok(kv::get(c, "precheck")?.unwrap_or(Value::Null))).await
    }

    pub(crate) async fn precheck_heartbeat(&self) -> Result<Option<Value>> {
        self.read(|c| kv::get(c, "precheck_heartbeat")).await
    }

    /// A listener heartbeat must not wake business jobs.
    pub(crate) async fn save_precheck_heartbeat(&self, beat: Value) -> Result<()> {
        Self::finish(
            self.transaction(move |tx| {
                if beat.is_null() {
                    tx.execute("DELETE FROM kv WHERE key = 'precheck_heartbeat'", [])?;
                    Ok(())
                } else {
                    kv::set(tx, "precheck_heartbeat", &beat)
                }
            })
            .await,
        )?;
        Ok(())
    }

    pub(crate) async fn save_precheck(&self, plan: Value) -> Result<()> {
        self.write(move |tx| {
            let o = &plan["options"];
            if !o.is_null() {
                remember(tx, "precheck_picks", json!({"connection_id":o["connection_id"],
                    "cwd":o["project"]["cwd"],"model":o.str_of("model"),"effort":o.str_of("effort")}))?;
            }
            kv::set(tx, "precheck", &plan)
        }).await
    }

    pub(crate) async fn precheck_choices(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        self.read(|c| {
            let schedules = super::schedules::list(c)?.into_iter()
                .filter(|s| s.report_period.is_empty())
                .map(|s| json!({"id":s.id, "title":s.title})).collect();
            Ok((schedules, picks(c, "precheck_picks")?))
        }).await
    }

    pub(crate) async fn begin_handling_run(&self, run: Run) -> Result<()> {
        self.write(move |tx| {
            remember(tx, "handling_picks", json!({"connection_id":run.connection.id,
                "cwd":run.cwd,"model":run.model,"effort":run.effort}))?;
            save(tx, &run)
        }).await
    }

    pub async fn handling_run(&self, id: String) -> Result<Option<Run>> {
        self.read(move |c| get(c, &id)).await
    }

    /// First turns a previous process left running were cut off with it.
    pub async fn interrupt_handling_runs(&self) -> Result<()> {
        self.write(|tx| {
            for mut run in query(tx, "status = 'running'", &[])? {
                run.status = "interrupted".into();
                save(tx, &run)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn save_handling_run(&self, run: Run) -> Result<()> {
        self.write(move |tx| save(tx, &run)).await
    }

    /// A finished first turn: the run, its usage and its activity log.
    pub async fn finish_handling_run(&self, run: Run, usage: Value, log: Value) -> Result<()> {
        self.write(move |tx| {
            save(tx, &run)?;
            super::ai::record_usage(tx, "handling", &usage)?;
            super::activity::log(tx, "handling_round", &log).map(drop)
        })
        .await
    }

    /// Count one manual call against the daily limit.
    pub async fn reserve_handling_call(&self, config: std::sync::Arc<Config>) -> Result<()> {
        self.write(move |tx| super::ai::reserve_call(tx, &config, "handling", Mode::Manual, true)).await
    }

    /// The task, its runs and the effective policy a new run starts from.
    pub async fn handling_start(&self, task: String) -> Result<(Task, Vec<Run>, String)> {
        self.read(move |c| {
            let task = super::tasks::get(c, &task)?.ok_or_else(|| Error::new("事项不存在"))?;
            let runs = query(c, "task_id = ?1", &[&task.id])?;
            Ok((task, runs, super::prompts::effective(c, "handling")?))
        })
        .await
    }

    /// The task, effective policy and latest work folder when the dialog opens.
    pub async fn handling_prepare(&self, task: String) -> Result<(Task, String, Option<Value>, Vec<Value>)> {
        self.read(move |c| {
            let task = super::tasks::get(c, &task)?.ok_or_else(|| Error::new("事项不存在"))?;
            let folder = c.query_row(
                "SELECT json_extract(data, '$.cwd'), json_extract(data, '$.project_name')
                 FROM handling_runs WHERE task_id=?1 ORDER BY created DESC, rowid DESC LIMIT 1", [&task.id],
                |r| {
                    let cwd: String = r.get(0)?;
                    Ok(json!({"id":cwd,"cwd":cwd,"name":r.get::<_, String>(1)?}))
                },
            ).optional()?;
            Ok((task, super::prompts::effective(c, "handling")?, folder, picks(c, "handling_picks")?))
        })
        .await
    }
}
