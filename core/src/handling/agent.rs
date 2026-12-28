use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{json, Value};
use shishi_acp::SessionUpdate;

use crate::ai::dsh as ai_dsh;
use crate::config::Connection;
use crate::{Error, Result};

const RPC: Duration = Duration::from_secs(20);

pub struct Turn {
    pub text: String,
    pub cwd: PathBuf,
    pub model: String,
    pub effort: String,
    pub timeout: Duration,
}

pub struct Outcome {
    pub status: &'static str,
    pub conclusion: String,
    pub usage: Value,
}

pub trait Agent: Send {
    /// Run the first turn; `thread` receives the session id as soon as the
    /// client reports it.
    fn run(&self, turn: &Turn, thread: &mut dyn FnMut(String)) -> Result<Outcome>;
}

pub trait Backends: Send + Sync {
    fn agent(&self, c: &Connection, root: &Path) -> Result<Box<dyn Agent>>;
    /// The local projects offered by the selected desktop client.
    fn projects(&self, driver: &str) -> Result<Vec<Value>>;
    /// Bring the session up in the desktop app; DSH and Antigravity only raise their window.
    fn open(&self, c: &Connection, thread: &str) -> Result<()>;
    fn opencode_desktop(&self) -> bool;
    fn antigravity_desktop(&self) -> bool;
    fn opencode(&self, c: &Connection, method: &str, path: &str, data: Value) -> Result<Value>;
    fn compose(&self, cwd: &Path, prompt: &str) -> Result<()>;
}

fn draft_url(cwd: &Path, prompt: &str) -> String {
    format!("codex://threads/new?path={}&prompt={}", encode(&cwd.to_string_lossy()), encode(prompt))
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// OpenCode's desktop deep link accepts only absolute paths on a local drive.
pub(super) fn opencode_local_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && match path.components().next() {
            Some(Component::Prefix(p)) => matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
            _ => !cfg!(windows),
        }
}

fn opencode_projects(db: &Path) -> Result<Vec<Value>> {
    if !db.try_exists()? {
        return Ok(vec![]);
    }
    let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(
        "SELECT id, NULLIF(name, ''), worktree FROM project WHERE time_archived IS NULL ORDER BY time_active DESC, id",
    )?;
    let mut rows = stmt.query([])?;
    let mut seen = std::collections::HashSet::new();
    let mut projects = Vec::new();
    while let Some(row) = rows.next()? {
        let cwd: String = row.get(2)?;
        let path = Path::new(&cwd);
        if opencode_local_path(path)
            && seen.insert(cwd.replace('\\', "/").trim_end_matches('/').to_lowercase())
            && path.is_dir()
        {
            let id: String = row.get(0)?;
            let name: Option<String> = row.get(1)?;
            let name = name.as_deref().unwrap_or_else(|| path.file_name().and_then(|s| s.to_str()).unwrap_or(&cwd));
            projects.push(json!({"id": format!("opencode:{id}"), "name": name, "cwd": cwd}));
        }
    }
    Ok(projects)
}

pub struct Native;

impl Backends for Native {
    fn agent(&self, c: &Connection, root: &Path) -> Result<Box<dyn Agent>> {
        Ok(Box::new(Dsh { connection: c.clone(), root: root.into() }))
    }

    fn opencode_desktop(&self) -> bool {
        crate::ai::connections::windows::opencode_desktop().is_some()
    }

    fn antigravity_desktop(&self) -> bool {
        crate::ai::connections::windows::antigravity_desktop().is_some()
    }

    fn opencode(&self, c: &Connection, method: &str, path: &str, data: Value) -> Result<Value> {
        // Use the desktop CLI for batch launchers: --data needs literal JSON quotes.
        let exe = |s: &str| Path::new(s).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
        let found = crate::ai::connections::detect_opencode(if exe(&c.executable) { &c.executable } else { "" });
        let path_to_cli =
            found["candidates"][0]["path"].as_str().filter(|p| exe(p)).ok_or("请选择OpenCode CLI可执行文件")?;
        let mut cmd = std::process::Command::new(path_to_cli);
        cmd.args(["api", method, path]);
        if !data.is_null() {
            cmd.arg("--data").arg(data.to_string());
        }
        let (out, _) = crate::process::run(cmd, None, RPC)?;
        if method == "delete" {
            return Ok(Value::Null);
        }
        let mut response: Value = serde_json::from_str(&out)?;
        Ok(response["data"].take())
    }

    fn compose(&self, cwd: &Path, prompt: &str) -> Result<()> {
        if crate::process::shell_open(&draft_url(cwd, prompt)) {
            return Ok(());
        }
        Err(Error::new("无法打开Codex，请确认已安装Codex桌面端"))
    }

    fn projects(&self, driver: &str) -> Result<Vec<Value>> {
        match driver {
            "dsh" => {
                let Ok(home) = ai_dsh::home() else { return Ok(Vec::new()) };
                shishi_acp::workspace::projects(&home).map_err(Error::new)
            }
            "opencode" => {
                let file = PathBuf::from(std::env::var_os("OPENCODE_DB").unwrap_or_else(|| "opencode.db".into()));
                if file == Path::new(":memory:") {
                    return Ok(vec![]);
                }
                if file.is_absolute() {
                    return opencode_projects(&file);
                }
                let data = std::env::var_os("XDG_DATA_HOME")
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from)
                    .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")))
                    .ok_or_else(|| Error::new("无法定位OpenCode数据目录"))?;
                opencode_projects(&data.join("opencode").join(file))
            }
            "antigravity" => Ok(vec![]),
            _ => crate::ai::codex::projects().map_err(Error),
        }
    }

    fn open(&self, c: &Connection, thread: &str) -> Result<()> {
        match c.driver.as_str() {
            "codex" => crate::ai::codex::open_session(thread),
            "opencode" => crate::ai::connections::open_opencode_session(thread),
            "antigravity" => crate::ai::connections::open_antigravity(),
            "dsh" if crate::process::shell_open("dsh://open") => Ok(()),
            "dsh" => Err("无法唤起 DSH，请手动打开".into()),
            _ => Err(crate::ai::provider::unsupported(c)),
        }
        .map_err(Error)
    }
}

// ---------------------------------------------------------------- DSH

struct Dsh {
    connection: Connection,
    root: PathBuf,
}

/// The first allowing option of a permission request, the lasting one first.
fn allow(options: &[shishi_acp::client::PermissionOption]) -> Option<&str> {
    ["allow_always", "allow_once"]
        .iter()
        .find_map(|kind| options.iter().find(|o| o.kind == *kind))
        .map(|o| o.option_id.as_str())
}

impl Agent for Dsh {
    fn run(&self, turn: &Turn, thread: &mut dyn FnMut(String)) -> Result<Outcome> {
        let (client, _job) = ai_dsh::discovery_client(&self.connection, &self.root, &turn.cwd).map_err(Error)?;
        let session = client.new_session(&turn.cwd, &[], RPC).map_err(|e| Error(e.to_string()))?.session_id;
        thread(session.clone());
        if !turn.model.is_empty() {
            let (provider, model) = ai_dsh::model_route(&turn.model);
            client.select_model(&session, &provider, &model, RPC).map_err(|e| Error(e.to_string()))?;
        }
        if !turn.effort.is_empty() {
            client.select_effort(&session, &turn.effort, RPC).map_err(|e| Error(e.to_string()))?;
        }
        let client = std::sync::Arc::new(client);
        let (tx, rx) = mpsc::channel();
        let worker = {
            let (client, session, text, timeout) = (client.clone(), session.clone(), turn.text.clone(), turn.timeout);
            std::thread::spawn(move || client.prompt(&session, &text, &[], timeout, &mut |e| drop(tx.send(e))))
        };
        let mut answer = String::new();
        loop {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(event) if event.session_id == session => {
                    if let SessionUpdate::AgentMessageChunk { text } = event.update {
                        answer.push_str(&text);
                    }
                }
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    for p in client.permissions_for(&session) {
                        if let Some(option) = allow(&p.options) {
                            let _ = client.respond_permission(&p.request_id, option);
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let result = worker.join().map_err(|_| Error::new("DSH 会话线程异常结束"));
        // Release the session writer, then list the session in the DSH client.
        client.shutdown();
        shishi_acp::workspace::publish(&ai_dsh::home().map_err(Error)?, &session).map_err(Error)?;
        let result = result?.map_err(|e| Error(e.to_string()))?;
        let usage = result.usage.map_or(Value::Null, |u| {
            json!({"input_tokens": u.input_tokens, "output_tokens": u.output_tokens,
                "cached_input_tokens": u.cached_read_tokens})
        });
        let status = match result.stop_reason.as_str() {
            "end_turn" => "completed",
            "cancelled" => "interrupted",
            other => crate::bail!("DSH 停止：{other}"),
        };
        Ok(Outcome { status, conclusion: answer, usage })
    }
}

#[cfg(test)]
pub(crate) mod fake;

#[cfg(test)]
mod tests;
