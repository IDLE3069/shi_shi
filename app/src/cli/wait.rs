use super::{wire, Options};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(super) fn option(o: &mut Options, flag: &str, args: &mut impl Iterator<Item = String>) -> Result<(), String> {
    let mut value = || args.next().ok_or_else(|| format!("{flag} 缺少参数"));
    let key = flag.trim_start_matches('-').replace('-', "_");
    match flag {
        "--cursor" => o.cursor = Some(value()?),
        "--precheck" | "--thread-id" => {
            o.wait.insert(key, value()?.into());
        }
        "--work-hours-only" | "--stop-outside-work-hours" | "--include-existing" | "--no-task-snapshot" => {
            o.wait.insert(key, true.into());
        }
        "--events" | "--focus" => {
            o.wait.insert(key, json!(value()?.split(',').map(str::trim).collect::<Vec<_>>()));
        }
        "--ignore-actor" | "--only-actor" | "--ignore-client" | "--ignore-schedule" => {
            o.wait.entry(key).or_insert_with(|| json!([])).as_array_mut().unwrap().push(value()?.into())
        }
        "--after" | "--limit" | "--timeout" | "--debounce" | "--max-debounce" => {
            let raw = value()?;
            let (name, n) = match flag {
                "--debounce" | "--max-debounce" => {
                    let s = raw.parse::<f64>().map_err(|_| format!("{flag} 需要非负秒数"))? * 1000.;
                    if !(0.0..=u32::MAX as f64).contains(&s) {
                        return Err(format!("{flag} 超出范围"));
                    }
                    (format!("{key}_ms"), s.round() as u64)
                }
                _ => (
                    if flag == "--timeout" { "timeout_sec".into() } else { key },
                    raw.parse::<u64>().map_err(|_| format!("{flag} 需要非负整数"))?,
                ),
            };
            o.wait.insert(name, n.into());
        }
        _ => return Err(format!("未知选项：{flag}")),
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    version: u8,
    cursor: i64,
    updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    backfill: Value,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    through: Value,
}
impl Cursor {
    fn from_reply(v: &Value) -> Result<Self, String> {
        Ok(Self {
            version: 1,
            cursor: v["cursor"].as_i64().ok_or("事件响应缺少游标")?,
            updated_at_ms: shishi_core::time::now(),
            backfill: v["backfill"].clone(),
            through: v["through"].clone(),
        })
    }
    fn params(&self, p: &mut Value) {
        p["after"] = self.cursor.into();
        p["backfill"] = self.backfill.clone();
        p["through"] = self.through.clone();
    }
}

fn cursor_file(root: &Path, name: &str) -> Result<(PathBuf, File), String> {
    let upper = name.to_ascii_uppercase();
    if !(1..=64).contains(&name.len())
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        || matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
    {
        return Err("游标名称无效".into());
    }
    let dir = wire::data_directory(root)?.join("cli-cursors");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!("{name}.lock")))
        .map_err(|e| e.to_string())?;
    lock.try_lock().map_err(|e| format!("游标 {name} 无法独占使用：{e}"))?;
    Ok((dir.join(format!("{name}.json")), lock))
}

pub(super) fn run(o: Options, delivered: &mut bool) -> Result<(), String> {
    if o.input.is_some() || o.params.is_some() {
        return Err("wait使用命令行筛选参数".into());
    }
    let root = super::root(&o)?;
    let file = o.cursor.as_deref().map(|n| cursor_file(&root, n)).transpose()?;
    let route = super::ensure(&root, o.no_jobs)?;
    let call = |method, p| wire::success(wire::call(&route, method, p, o.client.as_deref())?);
    let mut p = Value::Object(o.wait);
    let mut stored = None;
    if let Some((path, _)) = &file {
        match fs::read(path) {
            Ok(bytes) if p["after"].is_null() => {
                let c: Cursor = serde_json::from_slice(&bytes).map_err(|e| format!("游标文件无效：{e}"))?;
                if c.version != 1 || c.cursor < 0 {
                    return Err("游标文件版本或位置无效".into());
                }
                c.params(&mut p);
                stored = Some(c);
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut init = p.clone();
                let params = init.as_object_mut().unwrap();
                params.remove("precheck");
                params.remove("thread_id");
                init["initialize"] = true.into();
                let c = Cursor::from_reply(&call("events_query", init)?)?;
                crate::storage::write_json(path, &c)?;
                c.params(&mut p);
                stored = Some(c);
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let data = call("events_wait", p)?;
    let mut out = io::stdout().lock();
    writeln!(out, "{{\"ok\":true,\"data\":{data}}}").and_then(|_| out.flush()).map_err(|e| e.to_string())?;
    *delivered = true;
    if let Some((path, _)) = &file {
        if data["outside_work_hours"] != true && data["backend_stopping"] != true && data["precheck_stopped"] != true {
            let next = Cursor::from_reply(&data)?;
            if !stored
                .is_some_and(|c| c.cursor == next.cursor && c.backfill == next.backfill && c.through == next.through)
            {
                crate::storage::write_json(path, &next)?;
            }
        }
    }
    Ok(())
}
