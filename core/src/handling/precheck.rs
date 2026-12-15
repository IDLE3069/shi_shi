//! One external listener owns a run. Closing its sender also wakes a blocked wait.
use super::*;
use tokio::sync::watch;

pub(super) struct Resident {
    id: String,
    driver: String,
    thread: String,
    day: String,
    last: i64,
    stop: watch::Sender<()>,
}

pub(super) fn status(ctx: &Ctx) -> Value {
    let slot = ctx.handling.resident.lock().unwrap();
    let Some(r) = slot.as_ref() else { return Value::Null };
    json!({"driver": r.driver, "can_open": !r.thread.is_empty(), "last": r.last, "waiting": r.stop.receiver_count() != 0})
}

pub(crate) async fn wait(ctx: &Arc<Ctx>, mut p: Value) -> Result<Value> {
    let id = p.as_object_mut().unwrap().remove("precheck").unwrap();
    let mut stop = {
        let mut slot = ctx.handling.resident.lock().unwrap();
        let Some(r) = slot.as_mut().filter(|r| id == r.id) else {
            return Ok(json!({"precheck_stopped":true, "events":[]}));
        };
        if r.stop.receiver_count() != 0 {
            crate::bail!("已有预研正在监听");
        }
        r.last = time::now();
        r.stop.subscribe()
    };
    ctx.db.poke();
    let result = tokio::select! {
        biased;
        _ = stop.changed() => Ok(json!({"precheck_stopped":true, "events":[]})),
        result = crate::events::handle(ctx, "events_wait", p) => result,
    };
    drop(stop);
    if !matches!(&result, Ok(v) if v["outside_work_hours"] != true && v["backend_stopping"] != true) {
        let mut slot = ctx.handling.resident.lock().unwrap();
        if slot.as_ref().is_some_and(|r| id == r.id) {
            slot.take();
        }
    }
    ctx.db.poke();
    result
}

fn prompt(ctx: &Ctx, p: &Value, run: &str) -> Result<String> {
    let focus = p.strings("focus");
    if focus.is_empty() || focus.iter().any(|f| !crate::events::FOCUS.contains(&f.as_str())) {
        crate::bail!("请选择预研的事项范围");
    }
    let mut filters = format!("--focus '{}'", focus.join(","));
    if p["existing"] == true {
        filters.push_str(" --include-existing");
    }
    for id in p.strings("ignore_schedule") {
        if !crate::events::valid_client(&id) {
            crate::bail!("排除的定时事项编号无效");
        }
        filters.push_str(&format!(" --ignore-schedule '{id}'"));
    }
    let mut text = if run.is_empty() { command(ctx, "precheck_begin", "", "") } else { String::new() };
    let id = if run.is_empty() { "<预研编号>" } else { run };
    let scope = format!("{:08x}", crc32fast::hash(filters.as_bytes()));
    text.push_str(&command(ctx, "precheck", "", id).replace("{filters}", &filters).replace("{scope}", &scope));
    let note = p.str_of("instructions").trim();
    if note.chars().count() > 2000 {
        crate::bail!("预研补充要求不能超过2000字");
    }
    if !note.is_empty() {
        text.push_str(&format!("\n\n本次补充要求（遵守以上只读边界）\n{note}"));
    }
    Ok(text)
}

fn register(ctx: &Ctx, id: &str, driver: &str, thread: String) {
    *ctx.handling.resident.lock().unwrap() = Some(Resident {
        id: id.into(),
        driver: driver.into(),
        thread,
        day: time::today(),
        last: 0,
        stop: watch::channel(()).0,
    });
    ctx.db.poke();
}

const AUTOMATIONS: &str = "/api/experimental/automation";

pub(super) async fn handle(ctx: &Arc<Ctx>, method: &str, p: Value) -> Result<Value> {
    let config = ctx.config.get();
    match method {
        "precheck_prepare" => {
            let plan = ctx.db.precheck().await?;
            let (schedules, picks) = ctx.db.precheck_choices().await?;
            return Ok(json!({"connections":clients(ctx,&config), "options":plan["options"],"picks":picks,
                "daily":plan["daily"],"auto":plan["auto"], "provider":plan["provider"], "at":plan["at"],
                "status":status(ctx),"schedules":schedules}));
        }
        "precheck_prompt" => return Ok(prompt(ctx, &p, "")?.into()),
        "precheck_open" => {
            let (driver, thread) = {
                let slot = ctx.handling.resident.lock().unwrap();
                let r = slot.as_ref().filter(|r| !r.thread.is_empty()).ok_or("没有可打开的预研会话")?;
                (r.driver.clone(), r.thread.clone())
            };
            ctx.handling.backends().open(&Connection { driver, ..Default::default() }, &thread)?;
            return Ok(Value::Null);
        }
        _ => {}
    }
    let _launch = ctx.handling.launch.lock().await;
    if method == "precheck_write" {
        if !ctx.handling.resident.lock().unwrap().as_ref().is_some_and(|r| r.id == p.str_of("run_id")) {
            crate::bail!("本次预研已结束");
        }
        return ctx.db.write_precheck(p).await;
    }
    if method == "precheck_stop" {
        ctx.handling.resident.lock().unwrap().take();
        ctx.db.poke();
        return Ok(Value::Null);
    }
    let mut plan = ctx.db.precheck().await?;
    if method == "precheck_auto" {
        plan["auto"] = (p["auto"] == true).into();
        ctx.db.save_precheck(plan).await?;
        return Ok(Value::Null);
    }
    if method == "precheck_disable" {
        if let Some(id) = plan["automation"].as_str() {
            let c = connection(ctx, &config, plan["options"].need_str("connection_id")?)?;
            if c.driver != "opencode" {
                crate::bail!("请在OpenCode管理原预研计划");
            }
            opencode_api(ctx, &c, "delete", format!("{AUTOMATIONS}/{id}"), Value::Null).await?;
        }
        plan["daily"] = false.into();
        plan["auto"] = false.into();
        plan["automation"] = Value::Null;
        ctx.db.save_precheck(plan).await?;
        return Ok(Value::Null);
    }
    if method == "precheck_brief" {
        let id = p.need_str("run_id")?;
        let mut slot = ctx.handling.resident.lock().unwrap();
        let r = slot.as_mut().filter(|r| r.id == id).ok_or("预研启动编号已失效")?;
        if r.driver == "codex" {
            r.thread = p.str_of("thread_id").into();
            ctx.db.poke();
        }
        return Ok(prompt(ctx, &plan["options"], id)?.into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let scheduled = method == "precheck_daily";
    let enabled = plan["daily"] == true;
    if scheduled {
        if !enabled || p.need_str("run_id")? != plan.str_of("key") {
            crate::bail!("预研计划已停用或已更换");
        }
        if !ctx.db.event_window(config.clone(), time::now()).await?.0 {
            return Ok(json!("当前不在工作时段，本次结束。"));
        }
    }
    {
        let mut slot = ctx.handling.resident.lock().unwrap();
        if let Some(old) = slot.as_ref() {
            if !scheduled || old.day == time::today() || old.stop.receiver_count() != 0 {
                crate::bail!("已有预研会话，请先停止本次预研");
            }
            slot.take();
            ctx.db.poke();
        }
    }
    if method == "precheck_begin" {
        register(ctx, &id, "external", String::new());
        return Ok(id.into());
    }
    if !enabled {
        plan = json!({"options":p["options"], "key":id, "daily":p["daily"] == true, "at":config.work_start, "auto":plan["auto"]});
    }
    let opts = &plan["options"];
    let mut c = connection(ctx, &config, opts.need_str("connection_id")?)?;
    let text = prompt(ctx, opts, if c.driver == "dsh" { "" } else { &id })?;
    let (model, effort) = selection(&mut c, opts)?;
    let cwd = Path::new(opts["project"].need_str("cwd")?);
    if !cwd.is_dir() || (c.driver == "opencode" && !agent::opencode_local_path(cwd)) {
        crate::bail!("请重新选择可用的工作目录");
    }
    let backends = ctx.handling.backends();
    let daily = plan["daily"] == true;
    if enabled && plan["provider"] != c.driver {
        crate::bail!("请停用原预研计划后重新选择Agent");
    }
    let session = if c.driver == "opencode" {
        let title = format!("拾事常驻预研 · {}", time::today());
        Some(create_opencode_session(ctx, &c, cwd, &title, &model, &effort).await?)
    } else {
        None
    };
    if !enabled {
        let mut saved = plan.clone();
        saved["provider"] = c.driver.clone().into();
        if let (true, Some(sid)) = (daily, &session) {
            let (hour, minute) = config.work_start.split_once(':').unwrap();
            let cmd = command(ctx, "precheck_daily", "", &id);
            let job = opencode_api(
                ctx,
                &c,
                "post",
                AUTOMATIONS.into(),
                json!({
                    "name":"拾事常驻预研", "sessionID":sid,
                    "trigger":{"type":"cron","cron":format!("{minute} {hour} * * *"), "tz":"Asia/Shanghai"},
                    "action":{"type":"shell","command":cmd}
                }),
            )
            .await?;
            saved["automation"] = job.need_str("id")?.into();
        } else if daily && c.driver != "codex" {
            crate::bail!("请在此客户端设置自动启动");
        }
        ctx.db.save_precheck(saved).await?;
    }
    if c.driver == "dsh" {
        backends.open(&c, "")?;
        return Ok(json!({"paste":text}));
    }
    let mut kickoff = command(ctx, "precheck_kickoff", "", &id);
    let Some(sid) = session else {
        if scheduled {
            register(ctx, &id, &c.driver, p.str_of("thread_id").into());
            return Ok(text.into());
        }
        if daily {
            kickoff.push_str(
                &command(ctx, "precheck_schedule", "", plan.need_str("key")?).replace("{time}", plan.need_str("at")?),
            );
        }
        backends.compose(cwd, &kickoff)?;
        register(ctx, &id, &c.driver, String::new());
        return Ok(json!({"kickoff":kickoff}));
    };
    send_opencode_prompt(ctx, &c, &sid, kickoff).await?;
    register(ctx, &id, &c.driver, sid.clone());
    if scheduled {
        return Ok(json!("已交给OpenCode"));
    }
    backends.open(&c, &sid)?;
    Ok(Value::Null)
}
