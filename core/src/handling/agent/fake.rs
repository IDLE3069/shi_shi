//! Scripted agents: each run reports the queued session id and outcome.

use std::sync::Mutex;

use super::*;

#[derive(Default)]
pub struct Fake {
    /// Per run: the session id it reports, then the outcome (`Err` text fails it).
    pub script: Mutex<Vec<(&'static str, std::result::Result<&'static str, String>)>>,
    /// The turns run: text, cwd, model and effort.
    pub turns: Mutex<Vec<(String, String, String, String)>>,
    pub opened: Mutex<Vec<String>>,
    pub api: Mutex<Vec<(String, String, Value)>>,
    pub send_error: Mutex<bool>,
    pub composed: Mutex<Vec<(PathBuf, String)>>,
    pub projects_error: Mutex<bool>,
    pub opencode_desktop: Mutex<bool>,
    pub antigravity_desktop: Mutex<bool>,
    /// A run blocks until released when set.
    pub hold: Mutex<Option<mpsc::Receiver<()>>>,
}

pub struct Backend(pub std::sync::Arc<Fake>);

impl Backends for Backend {
    fn agent(&self, _: &Connection, _: &Path) -> Result<Box<dyn Agent>> {
        Ok(Box::new(Handle(self.0.clone())))
    }
    fn projects(&self, driver: &str) -> Result<Vec<Value>> {
        if *self.0.projects_error.lock().unwrap() {
            return Err(Error::new("项目目录不可读"));
        }
        Ok(vec![
            json!({"id": format!("{driver}:p"), "name": format!("{driver} 项目"), "cwd": format!("/synthetic/{driver}")}),
        ])
    }
    fn open(&self, _: &Connection, thread: &str) -> Result<()> {
        self.0.opened.lock().unwrap().push(thread.into());
        Ok(())
    }
    fn opencode(&self, _: &Connection, method: &str, path: &str, data: Value) -> Result<Value> {
        if path == "/api/experimental/automation" && data["action"]["type"] == "shell" && data["sessionID"].is_null() {
            crate::bail!("A shell action needs a session");
        }
        self.0.api.lock().unwrap().push((method.into(), path.into(), data));
        if path.ends_with("/prompt") && *self.0.send_error.lock().unwrap() {
            crate::bail!("发送失败");
        }
        Ok(match path {
            "/api/session" => json!({"id":"ses_precheck"}),
            "/api/experimental/automation" => json!({"id":"aut_precheck"}),
            _ => Value::Null,
        })
    }
    fn opencode_desktop(&self) -> bool {
        *self.0.opencode_desktop.lock().unwrap()
    }
    fn antigravity_desktop(&self) -> bool {
        *self.0.antigravity_desktop.lock().unwrap()
    }
    fn compose(&self, cwd: &Path, prompt: &str) -> Result<()> {
        self.0.composed.lock().unwrap().push((cwd.into(), prompt.into()));
        Ok(())
    }
}

struct Handle(std::sync::Arc<Fake>);

impl Agent for Handle {
    fn run(&self, turn: &Turn, thread: &mut dyn FnMut(String)) -> Result<Outcome> {
        let f = &self.0;
        let cwd = turn.cwd.to_string_lossy().into_owned();
        f.turns.lock().unwrap().push((turn.text.clone(), cwd, turn.model.clone(), turn.effort.clone()));
        let (id, outcome) = f.script.lock().unwrap().remove(0);
        if !id.is_empty() {
            thread(id.into());
        }
        if let Some(hold) = f.hold.lock().unwrap().take() {
            let _ = hold.recv();
        }
        Ok(Outcome {
            status: outcome.map_err(Error)?,
            conclusion: "结论".into(),
            usage: json!({"input_tokens": 3, "output_tokens": 2}),
        })
    }
}
