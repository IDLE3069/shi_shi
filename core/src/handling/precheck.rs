//! One external listener owns a run. Closing its sender also wakes a blocked wait.
use super::*;
use tokio::sync::watch;

const HEARTBEAT: i64 = 10 * time::MINUTE;

pub(super) struct Resident {
    id: String,
    driver: String,
    thread: String,
    day: String,
    last: watch::Sender<i64>,
    stop: watch::Sender<()>,
}

impl Resident {
    fn active(&self) -> bool {
        self.stop.receiver_count() != 0 || (0..HEARTBEAT).contains(&(time::now() - *self.last.borrow()))
    }
}

pub(super) fn status(ctx: &Ctx) -> Value {
    let slot = ctx.handling.resident.lock().unwrap();
    let Some(r) = slot.as_ref() else { return Value::Null };
    json!({"driver":r.driver,"can_open":!r.thread.is_empty(),"last":*r.last.borrow(),
        "waiting":r.stop.receiver_count() != 0,"active":r.active()})
}

pub(crate) async fn wait(ctx: &Arc<Ctx>, mut p: Value) -> Result<Value> {
    let id = p.as_object_mut().unwrap().remove("precheck").unwrap();
    let pause = json!({"precheck_stopped":true,"events":[],"instruction":prompts::default("precheck_pause")});
    let (mut stop, beat) = {
        let mut slot = ctx.handling.resident.lock().unwrap();
        let Some(r) = slot.as_mut().filter(|r| id == r.id && p.str_of("thread_id") == r.thread) else {
            return Ok(pause);
        };
        if r.stop.receiver_count() != 0 {
            crate::bail!("已有预研正在监听");
        }
        let first = r.last.send_replace(time::now()) == 0;
        let beat =
            (first && !r.thread.is_empty()).then(|| json!({"id":r.id,"driver":r.driver,"thread":r.thread,"day":r.day}));
        (r.stop.subscribe(), beat)
    };
    p.as_object_mut().unwrap().remove("thread_id");
    if let Some(beat) = beat {
        ctx.db.save_precheck_heartbeat(beat).await?;
    }
    ctx.db.poke();
    let result = tokio::select! {
        biased;
        _ = stop.changed() => return Ok(pause),
        result = crate::events::handle(ctx, "events_wait", p) => result,
    };
    let _launch = ctx.handling.launch.lock().await;
    drop(stop);
    {
        let mut slot = ctx.handling.resident.lock().unwrap();
        let Some(r) = slot.as_ref().filter(|r| id == r.id) else { return Ok(pause) };
        if matches!(&result, Ok(v) if v["outside_work_hours"] != true && v["backend_stopping"] != true) {
            r.last.send_replace(time::now());
            ctx.db.poke();
            return result;
        }
        slot.take();
    }
    ctx.db.poke();
    ctx.handling.wake.notify_one();
    if !matches!(&result, Ok(v) if v["backend_stopping"] == true) {
        ctx.db.save_precheck_heartbeat(Value::Null).await?;
    }
    let mut reply = result?;
    reply["instruction"] = pause["instruction"].clone();
    Ok(reply)
}

fn prompt(ctx: &Ctx, p: &Value, run: &str, thread: &str) -> Result<String> {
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
    if !thread.is_empty() {
        filters.push_str(&format!(" --thread-id '{}'", thread.replace('\'', "''")));
    }
    text.push_str(
        &command(ctx, "precheck", "", id)
            .replace("{filters}", &filters)
            .replace("{scope}", &scope)
            .replace("{seconds}", &(HEARTBEAT / 1000).to_string()),
    );
    let note = p.str_of("instructions").trim();
    if note.chars().count() > 2000 {
        crate::bail!("预研补充要求不能超过2000字");
    }
    if !note.is_empty() {
        text.push_str(&format!("\n\n本次补充要求（遵守以上只读边界）\n{note}"));
    }
    Ok(text)
}

fn register(ctx: &Arc<Ctx>, id: &str, driver: &str, thread: String) {
    let (last, mut beats) = watch::channel(0);
    *ctx.handling.resident.lock().unwrap() = Some(Resident {
        id: id.into(),
        driver: driver.into(),
        thread,
        day: time::today(),
        last,
        stop: watch::channel(()).0,
    });
    ctx.db.poke();
    if driver == "opencode" {
        let (ctx, id) = (Arc::downgrade(ctx), id.to_owned());
        tokio::spawn(async move {
            let interval = std::time::Duration::from_millis(HEARTBEAT as u64);
            loop {
                match tokio::time::timeout(interval, beats.changed()).await {
                    Ok(Ok(())) => continue,
                    Ok(Err(_)) => break,
                    Err(_) => {}
                }
                let Some(ctx) = ctx.upgrade() else { break };
                if let Err(e) = resume(&ctx, Some(&id)).await {
                    ctx.db.record_activity("handling_recover_failed", json!({"error": e.0})).await;
                }
            }
        });
    }
}

/// Startup and a missed heartbeat both address the same session without changing its cursor.
pub(super) async fn resume(ctx: &Arc<Ctx>, idle: Option<&str>) -> Result<()> {
    let _launch = ctx.handling.launch.lock().await;
    let (id, thread, day) = if let Some(id) = idle {
        let slot = ctx.handling.resident.lock().unwrap();
        let Some(r) = slot.as_ref().filter(|r| r.id == id && !r.active()) else { return Ok(()) };
        (r.id.clone(), r.thread.clone(), r.day.clone())
    } else {
        if ctx.handling.resident.lock().unwrap().is_some() {
            return Ok(());
        }
        let Some(beat) = ctx.db.precheck_heartbeat().await? else { return Ok(()) };
        if beat["driver"] != "opencode" {
            return Ok(());
        }
        (beat.need_str("id")?.to_owned(), beat.need_str("thread")?.to_owned(), beat.need_str("day")?.to_owned())
    };
    let config = ctx.config.get();
    if day != time::today() || !ctx.db.event_window(config.clone(), time::now()).await?.0 {
        ctx.handling.resident.lock().unwrap().take();
        ctx.db.save_precheck_heartbeat(Value::Null).await?;
        ctx.db.poke();
        return Ok(());
    }
    let plan = ctx.db.precheck().await?;
    let c = connection(ctx, &config, plan["options"].need_str("connection_id")?)?;
    if c.driver != "opencode" {
        crate::bail!("预研客户端已更换，请重新启动预研");
    }
    if idle.is_none() {
        register(ctx, &id, &c.driver, thread.clone());
    } else {
        ctx.db.poke();
    }
    send_opencode_prompt(ctx, &c, &thread, command(ctx, "precheck_resume", "", &id)).await
}

const AUTOMATIONS: &str = "/api/experimental/automation";

async fn clear_legacy_automation(ctx: &Ctx, config: &Config, plan: &mut Value) {
    let Some(id) = plan["automation"].as_str().map(str::to_owned) else { return };
    if let Ok(c) = connection(ctx, config, plan["options"].str_of("connection_id")) {
        if c.driver == "opencode" {
            let _ = opencode_api(ctx, &c, "delete", format!("{AUTOMATIONS}/{id}"), Value::Null).await;
        }
    }
    plan["automation"] = Value::Null;
    let _ = ctx.db.save_precheck(plan.clone()).await;
}

pub(super) async fn daily_tick(ctx: &Arc<Ctx>, attempted: &mut Option<String>) -> Result<Option<i64>> {
    let mut plan = ctx.db.precheck().await?;
    let config = ctx.config.get();
    if plan["automation"].is_string() {
        clear_legacy_automation(ctx, &config, &mut plan).await;
    }
    if plan["daily"] != true || plan["provider"] != "opencode" {
        *attempted = None;
        return Ok(None);
    }
    let today = time::today();
    if attempted.as_deref() != Some(today.as_str()) {
        *attempted = None;
    }
    let (in_window, next_at) = ctx.db.event_window(config.clone(), time::now()).await?;
    let wake = Some(next_at.unwrap_or_else(|| time::now() + time::MINUTE));
    if !in_window || attempted.is_some() {
        return Ok(wake);
    }
    if ctx.db.precheck_heartbeat().await?.is_some_and(|beat| beat["stopped"] == today) {
        return Ok(wake);
    }
    {
        let slot = ctx.handling.resident.lock().unwrap();
        if slot.as_ref().is_some_and(|old| old.day == today || old.stop.receiver_count() != 0) {
            return Ok(wake);
        }
    }
    *attempted = Some(today);
    let key = plan.need_str("key")?.to_owned();
    handle(ctx, "precheck_daily", json!({"run_id": key})).await?;
    Ok(wake)
}

/// Event-driven daily launch for OpenCode precheck; sleeps until the next shift
/// boundary (capped at one minute so wake-from-sleep catches up promptly).
pub(super) async fn run_daily(ctx: &Arc<Ctx>) {
    let mut shutdown = ctx.events.stopping.subscribe();
    let mut hours = ctx.db.work_changed.subscribe();
    let mut attempted = None;
    loop {
        if *shutdown.borrow() {
            return;
        }
        hours.borrow_and_update();
        let next_at = match daily_tick(ctx, &mut attempted).await {
            Ok(at) => at,
            Err(e) => {
                ctx.db.record_activity("precheck_daily_failed", json!({"error": e.0})).await;
                Some(
                    ctx.db
                        .event_window(ctx.config.get(), time::now())
                        .await
                        .ok()
                        .and_then(|(_, at)| at)
                        .unwrap_or_else(|| time::now() + time::MINUTE),
                )
            }
        };
        let wait = next_at.map(|at| {
            let ms = (at - time::now()).clamp(200, time::MINUTE) as u64;
            tokio::time::Instant::now() + std::time::Duration::from_millis(ms)
        });
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = hours.changed() => {}
            _ = ctx.handling.wake.notified() => {}
            _ = async {
                match wait {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
    }
}

pub(super) async fn handle(ctx: &Arc<Ctx>, method: &str, p: Value) -> Result<Value> {
    let config = ctx.config.get();
    match method {
        "precheck_prepare" => {
            let plan = ctx.db.precheck().await?;
            let (schedules, picks) = ctx.db.precheck_choices().await?;
            let at = if plan["provider"] == "opencode" { json!(config.work_start) } else { plan["at"].clone() };
            return Ok(json!({"connections":clients(ctx,&config), "options":plan["options"],"picks":picks,
                "daily":plan["daily"],"auto":plan["auto"], "provider":plan["provider"], "at":at,
                "status":status(ctx),"schedules":schedules}));
        }
        "precheck_prompt" => return Ok(prompt(ctx, &p, "", "")?.into()),
        "precheck_open" => {
            let (driver, thread) = {
                let slot = ctx.handling.resident.lock().unwrap();
                let r = slot.as_ref().filter(|r| !r.thread.is_empty()).ok_or("没有可打开的预研会话")?;
                (r.driver.clone(), r.thread.clone())
            };
            let connection = ctx
                .db
                .precheck()
                .await
                .ok()
                .and_then(|plan| connection(ctx, &config, plan["options"].str_of("connection_id")).ok())
                .filter(|c| c.driver == driver)
                .unwrap_or(Connection { driver: driver.clone(), ..Default::default() });
            let backends = ctx.handling.backends();
            let id = thread.clone();
            exec::blocking(move || backends.open(&connection, &id)).await?;
            return Ok(match driver.as_str() {
                "antigravity" => json!({"hint": format!("已唤起Antigravity，请在客户端中打开预研会话 {thread}")}),
                _ => Value::Null,
            });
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
        ctx.db.save_precheck_heartbeat(json!({"stopped":time::today()})).await?;
        ctx.db.poke();
        ctx.handling.wake.notify_one();
        return Ok(Value::Null);
    }
    let mut plan = ctx.db.precheck().await?;
    if method == "precheck_auto" {
        plan["auto"] = (p["auto"] == true).into();
        ctx.db.save_precheck(plan).await?;
        return Ok(Value::Null);
    }
    if method == "precheck_disable" {
        clear_legacy_automation(ctx, &config, &mut plan).await;
        plan["daily"] = false.into();
        plan["auto"] = false.into();
        plan["automation"] = Value::Null;
        ctx.db.save_precheck(plan).await?;
        ctx.handling.wake.notify_one();
        return Ok(Value::Null);
    }
    if method == "precheck_brief" {
        let id = p.need_str("run_id")?;
        let mut slot = ctx.handling.resident.lock().unwrap();
        let r = slot.as_mut().filter(|r| r.id == id).ok_or("预研启动编号已失效")?;
        if matches!(r.driver.as_str(), "codex" | "antigravity") && r.thread.is_empty() {
            r.thread = p.str_of("thread_id").into();
            ctx.db.poke();
        }
        return Ok(prompt(ctx, &plan["options"], id, &r.thread)?.into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let scheduled = method == "precheck_daily";
    let enabled = plan["daily"] == true;
    if scheduled {
        if !enabled || p.need_str("run_id")? != plan.str_of("key") {
            crate::bail!("预研计划已停用或已更换");
        }
        if ctx.db.precheck_heartbeat().await?.is_some_and(|beat| beat["stopped"] == time::today()) {
            return Ok(json!("今天已手动停止预研，本次结束。"));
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
    let text = prompt(ctx, opts, if c.driver == "dsh" { "" } else { &id }, p.str_of("thread_id"))?;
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
    if !enabled && daily && !matches!(c.driver.as_str(), "opencode" | "codex" | "antigravity") {
        crate::bail!("请在此客户端设置自动启动");
    }
    let saved = (!enabled).then(|| {
        let mut next = plan.clone();
        next["provider"] = c.driver.clone().into();
        next
    });
    if c.driver == "dsh" {
        let open_c = c.clone();
        exec::blocking(move || backends.open(&open_c, "")).await?;
        commit_plan(ctx, saved, false).await?;
        return Ok(json!({"paste":text}));
    }
    let mut kickoff = command(ctx, "precheck_kickoff", "", &id);
    if c.driver == "opencode" {
        let title = format!("拾事常驻预研 · {}", time::today());
        let sid = create_opencode_session(ctx, &c, cwd, &title, &model, &effort).await?;
        send_opencode_prompt(ctx, &c, &sid, kickoff).await?;
        commit_plan(ctx, saved, !scheduled).await?;
        register(ctx, &id, &c.driver, sid.clone());
        if scheduled {
            return Ok(json!("已交给OpenCode"));
        }
        let (open_c, open_sid) = (c.clone(), sid);
        exec::blocking(move || backends.open(&open_c, &open_sid)).await?;
        return Ok(Value::Null);
    }
    if scheduled {
        register(ctx, &id, &c.driver, p.str_of("thread_id").into());
        return Ok(text.into());
    }
    if daily {
        kickoff.push_str(
            &command(ctx, "precheck_schedule", "", plan.need_str("key")?).replace("{time}", plan.need_str("at")?),
        );
    }
    if c.driver == "antigravity" {
        let open_c = c.clone();
        exec::blocking(move || backends.open(&open_c, "")).await?;
        commit_plan(ctx, saved, true).await?;
        register(ctx, &id, &c.driver, String::new());
        return Ok(json!({"paste":kickoff}));
    }
    let (dir, prompt_text) = (cwd.to_path_buf(), kickoff.clone());
    exec::blocking(move || backends.compose(&dir, &prompt_text)).await?;
    commit_plan(ctx, saved, true).await?;
    register(ctx, &id, &c.driver, String::new());
    Ok(json!({"kickoff":kickoff}))
}

async fn commit_plan(ctx: &Ctx, saved: Option<Value>, clear_stop: bool) -> Result<()> {
    if let Some(saved) = saved {
        ctx.db.save_precheck(saved).await?;
        ctx.handling.wake.notify_one();
    }
    if clear_stop {
        ctx.db.save_precheck_heartbeat(Value::Null).await?;
    }
    Ok(())
}
