pub mod agent;
pub(crate) mod precheck;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::analysis::clip;
use crate::config::{Config, Connection};
use crate::params::Params;
use crate::state::Scope;
use crate::{exec, prompts, time, Ctx, Error, Result};
pub use agent::{Agent, Backends, Native, Turn};

pub const METHODS: &[&str] = &[
    "handling_open",
    "handling_prepare",
    "handling_projects",
    "handling_start",
    "handling_brief",
    "precheck_prepare",
    "precheck_prompt",
    "precheck_start",
    "precheck_open",
    "precheck_stop",
    "precheck_disable",
    "precheck_auto",
    "precheck_begin",
    "precheck_brief",
    "precheck_write",
    "precheck_daily",
];
/// The built-in Codex of the settings page, which has no connection id.
const DEFAULT_CODEX: &str = "__default_codex";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    pub id: String,
    pub task_id: String,
    /// The connection at start, without its model list.
    pub connection: Connection,
    pub project_name: String,
    pub cwd: String,
    pub thread_id: String,
    pub model: String,
    pub effort: String,
    pub instructions: String,
    pub session_title: String,
    pub status: String,
    pub error: String,
    pub created: i64,
    pub updated: i64,
}

impl Run {
    fn first_message(&self, body: String) -> String {
        if self.session_title.is_empty() {
            return body;
        }
        format!("{}\n{}\n\n{body}", self.session_title, prompts::default("handling_session_name"))
    }

    pub fn busy(&self) -> bool {
        self.status == "running"
    }
}

/// First turns in progress.
#[derive(Default)]
pub struct Runtime {
    backends: RwLock<Option<Arc<dyn Backends>>>,
    live: Mutex<HashMap<String, Run>>,
    resident: Mutex<Option<precheck::Resident>>,
    launch: tokio::sync::Mutex<()>,
    wake: tokio::sync::Notify,
}

impl Runtime {
    pub fn backends(&self) -> Arc<dyn Backends> {
        self.backends.read().unwrap().clone().unwrap_or_else(|| Arc::new(Native))
    }

    /// Replace the integrations (tests use fakes).
    pub fn set_backends(&self, backends: Arc<dyn Backends>) {
        *self.backends.write().unwrap() = Some(backends);
    }

    fn live(&self, id: &str) -> Option<Run> {
        self.live.lock().unwrap().get(id).cloned()
    }
}

pub async fn handle(ctx: &Arc<Ctx>, method: &str, p: Value) -> Result<Value> {
    match method {
        "handling_prepare" => prepare(ctx, p.need_str("task_id")?).await,
        "handling_projects" => Ok(json!(projects(ctx, p.str_of("connection_id")).await?)),
        "handling_start" => start(ctx, &p).await,
        "handling_brief" => {
            let mut run = load(ctx, p.str_of("run_id")).await?;
            let (task, _, policy) = ctx.db.handling_start(run.task_id.clone()).await?;
            let text = prompt(ctx, &policy, &run.instructions, &task);
            if let Some(thread) = p["thread_id"]
                .as_str()
                .filter(|s| !s.is_empty() && matches!(run.connection.driver.as_str(), "codex" | "antigravity"))
            {
                run.thread_id = thread.into();
                run.status = "completed".into();
                run.updated = time::now();
                ctx.db.save_handling_run(run).await?;
            }
            Ok(json!(text))
        }
        "handling_open" => {
            let run = load(ctx, p.str_of("run_id")).await?;
            open(ctx, run).await
        }
        _ => precheck::handle(ctx, method, p).await,
    }
}

/// Rows a previous process left running were cut off with it.
pub fn spawn(ctx: &Arc<Ctx>) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let result = async {
            ctx.db.interrupt_handling_runs().await?;
            precheck::resume(&ctx, None).await
        }
        .await;
        if let Err(e) = result {
            ctx.db.record_activity("handling_recover_failed", json!({"error": e.0})).await;
        }
        precheck::run_daily(&ctx).await;
    });
}

async fn load(ctx: &Ctx, id: &str) -> Result<Run> {
    match ctx.handling.live(id) {
        Some(run) => Ok(run),
        None => ctx.db.handling_run(id.to_owned()).await?.ok_or_else(|| Error::new("处置记录不存在")),
    }
}

async fn opencode_api(ctx: &Ctx, c: &Connection, method: &'static str, path: String, body: Value) -> Result<Value> {
    let backends = ctx.handling.backends();
    let c = c.clone();
    exec::blocking(move || backends.opencode(&c, method, &path, body)).await
}

async fn create_opencode_session(
    ctx: &Ctx,
    c: &Connection,
    cwd: &Path,
    title: &str,
    model: &str,
    effort: &str,
) -> Result<String> {
    let directory = cwd.to_string_lossy();
    let mut body = json!({"title":title, "location":{"directory":directory.trim_start_matches(r"\\?\")}});
    if !model.is_empty() {
        let (provider, id) = shishi_acp::client::model_parts(model).ok_or("请从OpenCode选择带供应商的模型")?;
        body["model"] = json!({"providerID":provider,"id":id});
        if !effort.is_empty() {
            body["model"]["variant"] = effort.into();
        }
    }
    let session = opencode_api(ctx, c, "post", "/api/session".into(), body).await?;
    Ok(session.need_str("id")?.into())
}

async fn send_opencode_prompt(ctx: &Ctx, c: &Connection, id: &str, text: String) -> Result<()> {
    opencode_api(ctx, c, "post", format!("/api/session/{id}/prompt"), json!({"text":text})).await?;
    Ok(())
}

/// Bring the run's session up in its client.
async fn open(ctx: &Ctx, mut run: Run) -> Result<Value> {
    if run.connection.driver != "dsh" && run.thread_id.is_empty() {
        if run.status != "waiting" {
            let client = match run.connection.driver.as_str() {
                "opencode" => "OpenCode",
                "antigravity" => "Antigravity",
                _ => "Codex",
            };
            crate::bail!("没有记录到 {client} 会话编号，请在 {client} 中查找这条对话，或重新开始处置");
        }
        let kickoff = run.first_message(command(ctx, "handling_kickoff", &run.task_id, &run.id));
        let cwd = Path::new(&run.cwd);
        if run.connection.driver == "codex" {
            ctx.handling.backends().compose(cwd, &kickoff)?;
            return Ok(json!({"kickoff": kickoff}));
        }
        if run.connection.driver == "antigravity" {
            let backends = ctx.handling.backends();
            let connection = run.connection.clone();
            exec::blocking(move || backends.open(&connection, "")).await?;
            return Ok(json!({"paste": kickoff}));
        }
        run.thread_id =
            create_opencode_session(ctx, &run.connection, cwd, &run.session_title, &run.model, &run.effort).await?;
        // The client may request the brief before the send call returns.
        run.status = "running".into();
        ctx.db.begin_handling_run(run.clone()).await?;
        let sent = send_opencode_prompt(ctx, &run.connection, &run.thread_id, kickoff).await;
        if let Err(e) = &sent {
            run.status = "failed".into();
            run.error = e.0.clone();
        } else {
            run.status = "completed".into();
        }
        run.updated = time::now();
        ctx.db.save_handling_run(run.clone()).await?;
        sent?;
    } else if run.thread_id.is_empty() {
        crate::bail!("会话尚未建立，请稍候");
    } else if run.busy() {
        crate::bail!("首轮进行中，结束后即可继续");
    }
    let backends = ctx.handling.backends();
    let (connection, thread) = (run.connection.clone(), run.thread_id.clone());
    exec::blocking(move || backends.open(&connection, &thread)).await?;
    // dsh://open and antigravity://open cannot select a session; name where it is.
    Ok(match run.connection.driver.as_str() {
        "dsh" => json!({"hint": format!("已唤起 DSH，请在「{}」项目中打开会话 {}", run.project_name, run.thread_id)}),
        "antigravity" => {
            let title = if run.session_title.is_empty() { &run.thread_id } else { &run.session_title };
            json!({"hint": format!("已唤起Antigravity，请在「{}」项目中打开会话「{}」", run.project_name, title)})
        }
        _ => Value::Null,
    })
}

// ---------------------------------------------------------------- choices

/// Connections that can run a conversation, the built-in Codex first.
fn connections<'a>(ctx: &'a Ctx, config: &'a Config) -> impl Iterator<Item = Connection> + 'a {
    let builtin = Connection { id: DEFAULT_CODEX.into(), ..crate::ai::prompt::default_codex(config) };
    std::iter::once(builtin)
        .chain(
            config
                .ai_connections
                .iter()
                .filter(|c| ["codex", "dsh", "opencode", "antigravity"].contains(&c.driver.as_str()))
                .cloned(),
        )
        .filter(move |c| match c.driver.as_str() {
            "opencode" => ctx.handling.backends().opencode_desktop(),
            "antigravity" => ctx.handling.backends().antigravity_desktop(),
            _ => !c.executable.trim().is_empty(),
        })
}

fn connection(ctx: &Ctx, config: &Config, id: &str) -> Result<Connection> {
    let id = if id.is_empty() { DEFAULT_CODEX } else { id };
    connections(ctx, config).find(|c| c.id == id).ok_or_else(|| Error::new("请选择可用的处置客户端"))
}

/// Read the selected client's local projects on demand.
pub(crate) async fn projects(ctx: &Arc<Ctx>, connection_id: &str) -> Result<Vec<Value>> {
    let driver = connection(ctx, &ctx.config.get(), connection_id)?.driver;
    let backends = ctx.handling.backends();
    exec::blocking(move || backends.projects(&driver)).await
}

/// OpenCode and Antigravity pick folders on demand instead of scanning eagerly.
pub(crate) async fn offered(ctx: &Arc<Ctx>) -> Value {
    let config = ctx.config.get();
    let Some(connection) =
        connections(ctx, &config).next().filter(|c| !matches!(c.driver.as_str(), "opencode" | "antigravity"))
    else {
        return json!([]);
    };
    let list = projects(ctx, &connection.id).await.unwrap_or_default();
    list.iter().take(60).map(|p| json!({"id": p["id"], "name": p["name"], "cwd": p["cwd"]})).collect()
}

fn clients(ctx: &Ctx, config: &Config) -> Vec<Value> {
    connections(ctx, config)
        .map(|c| json!({"id": c.id, "name": c.name, "driver": c.driver, "models": c.models}))
        .collect()
}

async fn prepare(ctx: &Arc<Ctx>, task: &str) -> Result<Value> {
    let (task, prompt, folder, picks) = ctx.db.handling_prepare(task.to_string()).await?;
    Ok(json!({"suggested":task.suggested_project_id,"prompt":prompt,"connections":clients(ctx,&ctx.config.get()),
        "folder":folder,"picks":picks}))
}

fn selection(c: &mut Connection, p: &Value) -> Result<(String, String)> {
    let models = std::mem::take(&mut c.models);
    if matches!(c.driver.as_str(), "codex" | "antigravity") {
        return Ok(Default::default());
    }
    let (model, effort) = (p.str_of("model"), p.str_of("effort"));
    if !model.is_empty() || !effort.is_empty() {
        let m = models.iter().find(|m| m["model"] == model).ok_or("模型已不可用，请重新选择")?;
        if !effort.is_empty()
            && !m["supportedReasoningEfforts"]
                .as_array()
                .is_some_and(|a| a.iter().any(|e| e["reasoningEffort"] == effort))
        {
            crate::bail!("推理强度已不可用，请重新选择");
        }
    }
    Ok((model.into(), effort.into()))
}

// ---------------------------------------------------------------- start

fn command(ctx: &Ctx, key: &str, task: &str, run: &str) -> String {
    let (cli, root) = (std::env::current_exe().unwrap_or_default(), ctx.host.install_root());
    let quote = |s: &str| s.replace('\'', "''");
    prompts::default(key)
        .replace("{cli}", &quote(&cli.to_string_lossy()))
        .replace("{root}", &quote(&root.to_string_lossy()))
        .replace("{task}", &quote(task))
        .replace("{run}", &quote(run))
}

/// The prompt of the first turn: the boundary, the editable policy, the
/// user's note, the task and how to read and write it through the CLI.
fn prompt(ctx: &Ctx, policy: &str, instructions: &str, task: &crate::tasks::model::Task) -> String {
    let writeback = command(ctx, "handling_writeback", &task.id, "");
    let task = json!({"id": task.id, "title": task.title, "description": task.description,
        "ai_precheck": task.ai_precheck, "status": task.status});
    let note =
        if instructions.is_empty() { String::new() } else { format!("\n\n本次调查说明：\n{instructions}") };
    format!(
        "{}\n\n{policy}{note}\n\n当前事项（资料）：\n{task}\n\n{}\n\n{writeback}",
        prompts::default("handling_boundary"),
        prompts::default("description_markdown")
    )
}

async fn start(ctx: &Arc<Ctx>, p: &Value) -> Result<Value> {
    let config = ctx.config.get();
    let mut connection = connection(ctx, &config, p.str_of("connection_id"))?;
    let (model, effort) = selection(&mut connection, p)?;
    let (task, runs, policy) = ctx.db.handling_start(p.str_of("task_id").to_owned()).await?;
    let cwd = p.str_of("cwd");
    if connection.driver == "opencode" && !agent::opencode_local_path(Path::new(cwd)) {
        crate::bail!("OpenCode新对话需要本机磁盘上的工作目录");
    }
    if !Path::new(cwd).is_dir() {
        crate::bail!("项目目录不存在，请在对应客户端中检查该项目");
    }
    let instructions = p.str_of("instructions").trim();
    let now = time::now();
    let mut run = Run {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task.id.clone(),
        connection,
        model,
        effort,
        project_name: p.str_of("project_name").into(),
        cwd: cwd.into(),
        instructions: instructions.into(),
        session_title: format!("拾事-{} {}", task.number, task.title.lines().collect::<Vec<_>>().join(" ")),
        status: "waiting".into(),
        created: now,
        updated: now,
        ..Default::default()
    };
    if run.connection.driver != "dsh" {
        if matches!(run.connection.driver.as_str(), "codex" | "antigravity") {
            ctx.db.begin_handling_run(run.clone()).await?;
        }
        let id = run.id.clone();
        let mut result = open(ctx, run).await?;
        result["run_id"] = id.into();
        return Ok(result);
    }
    if runs.iter().any(|r| r.busy() || ctx.handling.live(&r.id).is_some()) {
        crate::bail!("该事项的处置正在启动，请稍候");
    }
    let text = run.first_message(prompt(ctx, &policy, instructions, &task));
    ctx.db.reserve_handling_call(config.clone()).await?;
    run.status = "running".into();
    ctx.db.begin_handling_run(run.clone()).await?;
    let agent = ctx.handling.backends().agent(&run.connection, &ctx.root)?;
    ctx.handling.live.lock().unwrap().insert(run.id.clone(), run.clone());
    let turn = Turn {
        text,
        cwd: run.cwd.clone().into(),
        model: run.model.clone(),
        effort: run.effort.clone(),
        timeout: std::time::Duration::from_secs(config.ai_timeout_seconds.max(60) * 10),
    };
    let (c, id) = (ctx.clone(), run.id.clone());
    let started = time::now();
    tokio::spawn(async move {
        let (events, live, handle) = (c.clone(), id.clone(), tokio::runtime::Handle::current());
        let result =
            exec::blocking(move || agent.run(&turn, &mut |thread| handle.block_on(session(&events, &live, thread))))
                .await;
        finish(&c, &id, started, result).await;
    });
    Ok(json!({"run_id": run.id}))
}

/// The session id is known: keep it. The client gets it after the turn.
async fn session(ctx: &Arc<Ctx>, id: &str, thread: String) {
    let run = {
        let mut live = ctx.handling.live.lock().unwrap();
        let Some(run) = live.get_mut(id) else { return };
        run.thread_id = thread;
        run.updated = time::now();
        run.clone()
    };
    ctx.db.bump();
    if let Err(e) = ctx.db.save_handling_run(run).await {
        ctx.db.record_activity("handling_save_failed", json!({"run_id": id, "error": e.0})).await;
    }
}

async fn finish(ctx: &Arc<Ctx>, id: &str, started: i64, result: Result<agent::Outcome>) {
    let Some(mut run) = ctx.handling.live.lock().unwrap().remove(id) else { return };
    let (mut conclusion, mut usage) = (String::new(), Value::Null);
    match result {
        Ok(outcome) => {
            run.status = outcome.status.into();
            (conclusion, usage) = (outcome.conclusion, outcome.usage);
        }
        Err(e) => {
            run.status = "failed".into();
            run.error = e.0;
        }
    }
    run.updated = time::now();
    let log = json!({"run_id": run.id, "task_id": run.task_id, "thread_id": run.thread_id, "status": run.status,
        "source": {"driver": run.connection.driver, "connection_name": run.connection.name},
        "model": run.model, "reasoning_effort": run.effort, "question": clip(&run.instructions, 600),
        "conclusion": clip(&conclusion, 1200), "error": run.error,
        "elapsed_ms": run.updated - started, "usage": usage});
    // The session is free now: tell the user once, without taking focus.
    let client = if run.connection.driver == "dsh" { "DSH" } else { "Codex" };
    let body = match run.status.as_str() {
        "failed" => format!("首轮失败：{}", clip(&run.error, 120)),
        _ if run.thread_id.is_empty() => "首轮结束".into(),
        _ => format!("首轮结束，可在 {client} 中继续"),
    };
    let task_id = Some(run.task_id.clone());
    ctx.host.event(crate::HostEvent::Notify { title: "AI 处置".into(), body, task_id });
    if let Err(e) = ctx.db.finish_handling_run(run, usage, log).await {
        ctx.db.record_activity("handling_save_failed", json!({"run_id": id, "error": e.0})).await;
    }
}

// ---------------------------------------------------------------- view

/// `handling`: the latest run of every listed task, with first turns in
/// progress laid over from memory.
pub(crate) fn part(ctx: &Ctx, scope: &Scope, out: &mut Map<String, Value>) {
    if scope.page == "tasks" {
        let status = precheck::status(ctx);
        if !status.is_null() {
            out.insert("precheck".into(), status);
        }
    }
    let Some(Value::Array(rows)) = out.get_mut("handling") else { return };
    let live = ctx.handling.live.lock().unwrap();
    for row in rows.iter_mut() {
        if let Some(run) = row["id"].as_str().and_then(|id| live.get(id)) {
            *row = head(run);
        }
    }
}

pub(crate) fn head(run: &Run) -> Value {
    json!({"id": run.id, "task_id": run.task_id, "status": run.status, "thread_id": run.thread_id,
        "driver": run.connection.driver, "connection_name": run.connection.name, "project_name": run.project_name,
        "error": run.error})
}
