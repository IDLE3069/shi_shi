//! Manual and scheduled reports use the same time-window and batching logic.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{Mode, Model, Prepared, ReportJob};
use crate::ai::prompt::require_purpose;
use crate::analysis::batch::fit_prefix;
use crate::{exec, time, Ctx, Error, Result};

/// Only tasks and changes can be split between report calls.
pub(crate) fn row_count(payload: &Value) -> usize {
    ["report_tasks", "delta"].into_iter().filter_map(|key| payload[key].as_array()).map(Vec::len).sum()
}

impl ReportJob {
    pub fn manual(p: &Value, at: i64) -> Result<Self> {
        let label = p["label"].as_str().unwrap_or("手动报表").trim();
        if label.is_empty() || label.chars().count() > 200 {
            crate::bail!("报表名称需要1–200字");
        }
        let (since, until) = if p.get("from").is_some() || p.get("to").is_some() {
            let from = p["from"].as_str().and_then(time::day_start).ok_or("请选择开始日期")?;
            let to = p["to"].as_str().and_then(time::day_start).ok_or("请选择结束日期")?;
            (from, (to + time::DAY).min(at + 1))
        } else {
            crate::tasks::schedule::report_range(p["period"].as_str().unwrap_or("1:day"), at)?
        };
        if since >= until {
            crate::bail!("统计日期范围无效");
        }
        Ok(Self { label: label.into(), since, until, ..Default::default() })
    }
}

fn request(r: &Value, mode: Mode, parts: &[(String, Value)], previous: &Value) -> Prepared {
    let mut payload = json!({"report_tasks":[],"delta":[],"label":r["label"],"time":time::stamp(r["time"].as_i64().unwrap()),
        "since":time::stamp(r["since"].as_i64().unwrap()),"until":time::stamp(r["until"].as_i64().unwrap()-1),
        "_trigger":if mode==Mode::Manual {"manual_report"}else{"scheduled_report"}});
    for field in ["history_since", "detail_since"] {
        let boundary = r[field].as_i64().unwrap();
        if r["since"].as_i64().unwrap() < boundary {
            payload["coverage"][field] = json!(time::stamp(boundary));
        }
    }
    if !previous.is_null() {
        payload["previous_summary"] = previous.clone();
    }
    for (section, row) in parts {
        payload[if section == "tasks" { "report_tasks" } else { "delta" }].as_array_mut().unwrap().push(row.clone());
    }
    Prepared { purpose: "report", payload }
}

/// Map the model result onto the report.
pub fn apply(r: &mut Value, result: Result<Value>) {
    match result {
        Ok(v) => {
            r["ai_summary"] = v;
            r["summary_status"] = json!("done");
            r.as_object_mut().map(|o| o.remove("summary_error"));
        }
        Err(e) if e.0 == exec::CANCELLED => {
            r["summary_status"] = json!("interrupted");
            r["summary_error"] = json!(e.0);
        }
        Err(e) => {
            r["summary_status"] = json!("failed");
            r["summary_error"] = json!(e.0);
        }
    }
}

pub async fn report_result(ctx: &Ctx, model: &dyn Model, job: ReportJob, mode: Mode) -> Result<Value> {
    require_purpose(&ctx.config.get(), "report")?;
    let slot = &ctx.archive.summary_slot;
    let _release = if mode == Mode::Automatic {
        slot.acquire().await.expect("report slot stays open")
    } else {
        slot.try_acquire().map_err(|_| Error::new("已有报表正在生成"))?
    };
    let config = ctx.config.get();
    let mut r =
        ctx.db.prepare_report(job, time::now(), config.message_retention_days, config.result_retention_days).await?;
    let id = r["id"].as_str().unwrap();
    let mut left = (r["task_count"].as_u64().unwrap() + r["delta_count"].as_u64().unwrap()) as usize;
    let result = async {
        super::archive_blocks(ctx).await?;
        let started = Instant::now();
        let timeout = Duration::from_secs(config.ai_timeout_seconds.max(1));
        let mut previous = Value::Null;
        let mut buffer = Vec::new();
        let mut offset = 0;
        loop {
            let measure = |rows: &[(String, Value)]| model.measure(request(&r, mode, rows, &previous));
            let mut limit = if buffer.is_empty() { left.min(64) } else { 0 };
            let all = loop {
                let more = ctx.db.report_input(id.to_owned(), offset, limit).await?;
                offset += more.len();
                buffer.extend(more);
                let all = measure(&buffer)?;
                if all.total > config.max_input_chars || buffer.len() == left {
                    break all;
                }
                limit = 64;
            };
            let (n, measured) = if all.total <= config.max_input_chars || buffer.len() <= 1 {
                (buffer.len(), all)
            } else {
                fit_prefix(buffer.len(), |n| {
                    let m = measure(&buffer[..n])?;
                    Ok((n == 1 || m.total <= config.max_input_chars).then_some(m))
                })?
                .unwrap()
            };
            let remaining = timeout.checked_sub(started.elapsed()).ok_or("报表生成超过总时限")?;
            previous = super::ask(ctx, model, measured, remaining).await?;
            left -= n;
            if left == 0 {
                return Ok(previous);
            }
            buffer.drain(..n);
        }
    }
    .await;
    apply(&mut r, result);
    ctx.db.finish_report(r).await
}

/// `report`: an interrupted summary is an error, other failures are shown
/// in the report.
pub async fn report(ctx: &Ctx, model: &dyn Model, job: ReportJob, mode: Mode) -> Result<Value> {
    let r = report_result(ctx, model, job, mode).await?;
    if r["summary_error"] == exec::CANCELLED {
        return Err(Error::new(exec::CANCELLED));
    }
    Ok(r)
}

/// Run one queued scheduled report per tick.
pub async fn scheduled_tick(ctx: &Arc<Ctx>, model: &dyn Model) -> Result<Option<ReportJob>> {
    if ctx.exec.ai_busy() {
        return Ok(None);
    }
    let job = ctx.db.claim_report_job().await?;
    let Some(mut job) = job else {
        return Ok(None);
    };
    let result = report_result(ctx, model, job.clone(), Mode::Automatic).await;
    let (status, error, finished) = match &result {
        Ok(r) if ["done", "reused", "fallback"].contains(&r["summary_status"].as_str().unwrap_or("")) => {
            ("succeeded", String::new(), r["finished"].as_i64().unwrap_or(0))
        }
        Ok(r) => (
            "failed",
            r["summary_error"]
                .as_str()
                .filter(|e| !e.is_empty())
                .unwrap_or("报表已生成，但汇总未完成；不会自动重试")
                .to_string(),
            r["finished"].as_i64().unwrap_or(0),
        ),
        Err(e) => ("failed", e.0.clone(), 0),
    };
    job.status = status.into();
    job.error = error;
    let job = ctx.db.finish_report_job(job, finished).await?;
    Ok(Some(job))
}
