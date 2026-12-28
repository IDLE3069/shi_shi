//! Synthetic data only: an in-memory database, files under a test
//! directory and scripted agents.

use std::sync::mpsc;
use std::time::Duration;

use super::agent::fake::{Backend, Fake};
use super::*;
use crate::testing::temp_dir;

const TASK: &str = "task-h";

async fn setup() -> (Arc<Ctx>, Arc<Fake>) {
    let mut config = Config { codex: "/synthetic/codex".into(), codex_name: "Codex".into(), ..Default::default() };
    config.codex_models = vec![json!({"model": "m1"}), json!({"model": "m2"})];
    let ctx = Ctx::memory_in(config, temp_dir("handling")).unwrap();
    for dir in ["w", "work"] {
        std::fs::create_dir_all(ctx.root.join(dir)).unwrap();
    }
    ctx.db
        .test_write(|tx| {
            tx.execute(
                "INSERT INTO tasks(id, number, title, status, status_changed_at, created, updated)
                 VALUES (?1, 1, '合成事项', '待处理', 0, 0, 0)",
                [TASK],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let fake = Arc::new(Fake::default());
    ctx.handling.set_backends(Arc::new(Backend(fake.clone())));
    (ctx, fake)
}

async fn call(ctx: &Arc<Ctx>, method: &str, p: Value) -> Result<Value> {
    handle(ctx, method, p).await
}

/// The run once its turn has ended.
async fn settled(ctx: &Arc<Ctx>, id: &str) -> Run {
    for _ in 0..500 {
        if ctx.handling.live(id).is_none() {
            return ctx.db.handling_run(id.into()).await.unwrap().unwrap();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("turn did not end");
}

#[tokio::test]
async fn failed_project_reads_do_not_keep_background_loops_awake() {
    let (ctx, fake) = setup().await;
    *fake.projects_error.lock().unwrap() = true;
    let at = time::now();
    for year in crate::ai::calendar::wanted_years(crate::ai::work::shanghai_date(at).unwrap()) {
        ctx.db
            .save_holiday_year(crate::ai::calendar::Year { year, fetched_at: at, days: Default::default() })
            .await
            .unwrap();
    }
    let runtime = crate::Runtime::start(ctx.clone(), true).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = ctx.db.revision();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let growth = ctx.db.revision() - before;
    drop(runtime);
    let _ = std::fs::remove_dir_all(&ctx.root);
    assert!(growth <= 2, "idle revision grew by {growth}");
}

#[tokio::test]
async fn prepare_offers_only_configured_conversation_connections() {
    let (ctx, _) = setup().await;
    let p = call(&ctx, "handling_prepare", json!({"task_id": TASK})).await.unwrap();
    assert_eq!(p["connections"][0]["id"], DEFAULT_CODEX);
    assert_eq!(p["connections"][0]["models"].as_array().unwrap().len(), 2);
    assert!(p.get("projects").is_none(), "projects are read per connection");
    ctx.config
        .update(&ctx.db, |c| {
            c.ai_connections = vec![
                Connection {
                    id: "c-dsh".into(),
                    driver: "dsh".into(),
                    executable: "synthetic-dsh.cmd".into(),
                    ..Default::default()
                },
                Connection { id: "api".into(), driver: "api".into(), ..Default::default() },
                Connection { id: "unset".into(), driver: "codex".into(), ..Default::default() },
            ];
            Ok(())
        })
        .await
        .unwrap();
    let p = call(&ctx, "handling_prepare", json!({"task_id": TASK})).await.unwrap();
    let drivers: Vec<_> = p["connections"].as_array().unwrap().iter().map(|c| c["driver"].clone()).collect();
    assert_eq!(drivers, [json!("codex"), json!("dsh")]);
    ctx.config
        .update(&ctx.db, |c| {
            c.codex.clear();
            c.ai_connections.retain(|c| c.driver == "api");
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(call(&ctx, "handling_prepare", json!({"task_id": TASK})).await.unwrap()["connections"], json!([]));
    assert!(call(&ctx, "handling_start", json!({"task_id": TASK, "connection_id": "api", "cwd": ctx.root.join("w")}))
        .await
        .is_err());
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn projects_come_only_from_the_chosen_connections_client() {
    let (ctx, _) = setup().await;
    let dsh = Connection {
        id: "c-dsh".into(),
        driver: "dsh".into(),
        executable: "synthetic-dsh.cmd".into(),
        ..Default::default()
    };
    ctx.config.update(&ctx.db, |c| Ok(c.ai_connections.push(dsh))).await.unwrap();
    let ids = |v: Value| v.as_array().unwrap().iter().map(|p| p["id"].clone()).collect::<Vec<_>>();
    let codex = call(&ctx, "handling_projects", json!({"connection_id": DEFAULT_CODEX})).await.unwrap();
    assert_eq!(ids(codex), [json!("codex:p")]);
    let dsh = call(&ctx, "handling_projects", json!({"connection_id": "c-dsh"})).await.unwrap();
    assert_eq!(ids(dsh), [json!("dsh:p")]);
    assert!(call(&ctx, "handling_projects", json!({"connection_id": "missing"})).await.is_err());
    let prepared = call(&ctx, "handling_prepare", json!({"task_id": TASK})).await.unwrap();
    let drivers = prepared["connections"].as_array().unwrap().iter().map(|c| c["driver"].clone()).collect::<Vec<_>>();
    assert_eq!(drivers, [json!("codex"), json!("dsh")]);
    let shown =
        call(&ctx, "handling_projects", json!({"connection_id": prepared["connections"][0]["id"]})).await.unwrap();
    assert_eq!(offered(&ctx).await, shown, "analysis suggests from the dialog's default client");
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn codex_composes_then_binds_the_desktop_thread_through_its_brief() {
    let (ctx, fake) = setup().await;
    ctx.db.write_precheck(json!({"task_id":TASK,"updated":0,"ai_precheck":"待核对凭证"})).await.unwrap();
    let cwd = ctx.root.join("work");
    let started = call(
        &ctx,
        "handling_start",
        json!({"task_id": TASK, "cwd": cwd, "project_name": "工作",
        "model": "m2", "effort": "high", "instructions": "先查报销"}),
    )
    .await
    .unwrap();
    let id = started["run_id"].as_str().unwrap().to_string();
    let mut run = ctx.db.handling_run(id.clone()).await.unwrap().unwrap();
    assert_eq!(
        (run.status.as_str(), run.thread_id.as_str(), run.model.as_str(), run.effort.as_str()),
        ("waiting", "", "", "")
    );
    assert!(fake.turns.lock().unwrap().is_empty());
    assert!(ctx.handling.live(&id).is_none());
    assert!(fake.opened.lock().unwrap().is_empty());
    let composed = fake.composed.lock().unwrap().clone();
    assert_eq!(composed.len(), 1);
    assert_eq!(composed[0].0, cwd);
    let kickoff = &composed[0].1;
    assert_eq!(started["kickoff"], *kickoff);
    assert!(kickoff.starts_with("拾事-1 合成事项\n"));
    assert!(kickoff.contains(&id) && kickoff.contains("handling brief") && kickoff.contains("| Out-String"));
    assert!(kickoff.contains("10013"));
    assert!(kickoff.contains(&format!("--root '{}'", ctx.host.install_root().display())));
    assert!(command(&ctx, "handling_kickoff", TASK, "r'b").contains("handling brief 'r''b'"));
    let (calls, logs) = ctx
        .db
        .test_read(|c| {
            let calls: f64 =
                c.query_row("SELECT total(calls) FROM usage_daily WHERE purpose = 'main'", [], |r| r.get(0))?;
            let logs: i64 =
                c.query_row("SELECT count(*) FROM activity WHERE kind = 'handling_round'", [], |r| r.get(0))?;
            Ok((calls, logs))
        })
        .await
        .unwrap();
    assert_eq!((calls, logs), (0.0, 0));
    let reopened = call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap();
    assert_eq!(reopened["kickoff"], *kickoff);
    assert_eq!(fake.composed.lock().unwrap().len(), 2);
    call(&ctx, "handling_brief", json!({"run_id": id})).await.unwrap();
    assert_eq!(ctx.db.handling_run(id.clone()).await.unwrap().unwrap().status, "waiting");
    let brief = call(&ctx, "handling_brief", json!({"run_id": id, "thread_id": "th-1"})).await.unwrap();
    let text = brief.as_str().unwrap();
    assert!(text.contains("先查报销") && text.contains("合成事项"));
    assert!(text.contains(r#""ai_precheck":"待核对凭证""#) && text.contains(r#""description":"""#));
    assert!(text.contains(crate::prompts::default("description_markdown")));
    assert!(text.contains(&format!("tasks get '{TASK}'")) && text.contains("call action"), "{text}");
    // The CLI takes the installation root, never the data directory, and
    // PowerShell waits for the GUI-subsystem program only when it reads the output.
    let install = ctx.host.install_root();
    assert!(text.contains(&format!("--root '{}'", install.display())), "{text}");
    assert!(!text.contains(&format!("--root '{}'", ctx.root.display())), "{text}");
    assert!(text.split("& '").skip(1).all(|c| c.lines().next().unwrap().contains("| Out-String")), "{text}");
    // A sandboxed client asks once for escalation instead of giving up silently.
    assert!(text.contains("10013") && text.contains("提升权限申请一次"), "{text}");
    run = ctx.db.handling_run(id.clone()).await.unwrap().unwrap();
    assert_eq!((run.status.as_str(), run.thread_id.as_str()), ("completed", "th-1"));
    call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap();
    assert_eq!(*fake.opened.lock().unwrap(), ["th-1"]);
    call(&ctx, "handling_brief", json!({"run_id": id, "thread_id": "th-2"})).await.unwrap();
    assert_eq!(ctx.db.handling_run(id.clone()).await.unwrap().unwrap().thread_id, "th-2");
    run.thread_id.clear();
    ctx.db.save_handling_run(run).await.unwrap();
    assert_eq!(
        call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap_err().0,
        "没有记录到 Codex 会话编号，请在 Codex 中查找这条对话，或重新开始处置"
    );
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn opencode_sends_once_and_continues_in_the_created_session() {
    let (ctx, fake) = setup().await;
    ctx.config
        .update(&ctx.db, |c| {
            c.codex.clear();
            c.ai_connections.push(Connection {
                id: "open".into(),
                name: "OpenCode".into(),
                driver: "opencode".into(),
                ..Default::default()
            });
            Ok(())
        })
        .await
        .unwrap();
    let cwd = ctx.root.join("work");
    let params = json!({"task_id": TASK, "cwd": cwd, "connection_id": "open", "instructions":"先核实进度"});
    assert!(call(&ctx, "handling_start", params.clone()).await.is_err());
    *fake.opencode_desktop.lock().unwrap() = true;
    let prepare = call(&ctx, "handling_prepare", json!({"task_id":TASK})).await.unwrap();
    assert_eq!(prepare["connections"][0]["driver"], "opencode");
    assert_eq!(offered(&ctx).await, json!([]));
    let projects = call(&ctx, "handling_projects", json!({"connection_id":"open"})).await.unwrap();
    assert_eq!(projects[0]["id"], "opencode:p");

    let start = call(&ctx, "handling_start", params).await.unwrap();
    let id = start["run_id"].as_str().unwrap().to_owned();
    assert!(start.get("kickoff").is_none());
    assert_eq!(call(&ctx, "handling_prepare", json!({"task_id":TASK})).await.unwrap()["folder"]["cwd"], json!(cwd));
    assert!(fake.composed.lock().unwrap().is_empty());
    {
        let requests = fake.api.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].0, "post");
        assert_eq!(requests[0].1, "/api/session");
        assert_eq!(requests[0].2["location"]["directory"], json!(cwd));
        assert_eq!(requests[0].2["title"], "拾事-1 合成事项");
        assert_eq!(requests[1].0, "post");
        assert_eq!(requests[1].1, "/api/session/ses_precheck/prompt");
        let kickoff = requests[1].2["text"].as_str().unwrap();
        assert!(kickoff.starts_with("拾事-1 合成事项\n") && kickoff.contains(&format!("handling brief '{id}'")));
    }
    let mut run = ctx.db.handling_run(id.clone()).await.unwrap().unwrap();
    assert_eq!((run.status.as_str(), run.thread_id.as_str()), ("completed", "ses_precheck"));
    assert_eq!(*fake.opened.lock().unwrap(), ["ses_precheck"]);
    let brief = call(&ctx, "handling_brief", json!({"run_id":id,"thread_id":"codex-thread"})).await.unwrap();
    let text = brief.as_str().unwrap();
    assert!(text.contains("合成事项") && text.contains("先核实进度"));
    assert_eq!(ctx.db.handling_run(id.clone()).await.unwrap().unwrap(), run);
    call(&ctx, "handling_open", json!({"run_id":id})).await.unwrap();
    assert_eq!(*fake.opened.lock().unwrap(), ["ses_precheck", "ses_precheck"]);
    assert_eq!(fake.api.lock().unwrap().len(), 2);
    assert!(fake.turns.lock().unwrap().is_empty());
    let calls: i64 =
        ctx.db.test_read(|db| Ok(db.query_row("SELECT count(*) FROM usage_daily", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(calls, 0);

    run.status = "waiting".into();
    run.thread_id.clear();
    let mut old = json!(run);
    old.as_object_mut().unwrap().remove("session_title");
    ctx.db.save_handling_run(serde_json::from_value(old).unwrap()).await.unwrap();
    *fake.send_error.lock().unwrap() = true;
    let failed = call(&ctx, "handling_open", json!({"run_id":id})).await.unwrap_err();
    assert_eq!(failed.0, "发送失败");
    let saved = ctx.db.handling_run(id.clone()).await.unwrap().unwrap();
    assert_eq!((saved.status.as_str(), saved.thread_id.as_str()), ("failed", "ses_precheck"));
    call(&ctx, "handling_open", json!({"run_id":id})).await.unwrap();
    let api = fake.api.lock().unwrap();
    assert_eq!(api.len(), 4);
    assert_eq!(api[3].2["text"], command(&ctx, "handling_kickoff", TASK, &id));
    assert_eq!(fake.opened.lock().unwrap().len(), 3);
    let _ = std::fs::remove_dir_all(&ctx.root);
}

async fn advance_precheck_day(ctx: &Ctx) {
    assert_eq!(ctx.db.precheck_heartbeat().await.unwrap().unwrap()["stopped"], time::today());
    ctx.db.save_precheck_heartbeat(json!({"stopped":time::date_from(time::now()-time::DAY)})).await.unwrap();
}

#[tokio::test]
async fn project_models_are_separate_for_handling_and_precheck_and_stale_picks_never_send() {
    let (ctx, fake) = setup().await;
    *fake.opencode_desktop.lock().unwrap() = true;
    let hour = time::minute_of_day(time::now()) / 60;
    ctx.config
        .update(&ctx.db, move |c| {
            c.work_start = format!("{hour:02}:00");
            c.work_end = format!("{:02}:00", (hour + 2) % 24);
            c.ai_connections.push(Connection {
                id: "oc".into(),
                driver: "opencode".into(),
                models: vec![
                    json!({"model":"lab/a/b","supportedReasoningEfforts":[{"reasoningEffort":"max"}]}),
                    json!({"model":"lab/c"}),
                ],
                ..Default::default()
            });
            Ok(())
        })
        .await
        .unwrap();
    let cwd = ctx.root.join("work");
    let req = json!({"connection_id":"oc","task_id":TASK,"cwd":cwd,"model":"lab/a/b","effort":"max","instructions":"仅此一次"});
    for (field, value) in [("model", "lab/missing"), ("effort", "ultra")] {
        let mut bad = req.clone();
        bad[field] = value.into();
        assert!(call(&ctx, "handling_start", bad).await.unwrap_err().0.contains("重新选择"));
    }
    for auto in [false, true] {
        call(&ctx, "precheck_auto", json!({"auto":auto})).await.unwrap();
        let pending = call(&ctx, "precheck_prepare", json!({})).await.unwrap();
        assert_eq!(pending["auto"], auto);
        assert_ne!(pending["daily"], true);
        assert!(pending["status"].is_null());
    }
    assert!(fake.api.lock().unwrap().is_empty());
    let first = call(&ctx, "handling_start", req.clone()).await.unwrap();
    let run = ctx.db.handling_run(first["run_id"].as_str().unwrap().into()).await.unwrap().unwrap();
    assert_eq!((run.model.as_str(), run.effort.as_str()), ("lab/a/b", "max"));
    assert!(run.connection.models.is_empty());
    assert_eq!(fake.api.lock().unwrap()[0].2["model"], json!({"providerID":"lab","id":"a/b","variant":"max"}));
    let other = ctx.root.join("w");
    call(&ctx, "handling_start", json!({"connection_id":"oc","task_id":TASK,"cwd":other})).await.unwrap();
    assert!(fake.api.lock().unwrap()[2].2.get("model").is_none());
    call(&ctx, "handling_start", req.clone()).await.unwrap();
    let picks = json!([{"connection_id":"oc","cwd":cwd,"model":"lab/a/b","effort":"max"},
                       {"connection_id":"oc","cwd":other,"model":"","effort":""}]);
    assert_eq!(call(&ctx, "handling_prepare", req.clone()).await.unwrap()["picks"], picks);
    let options = json!({"connection_id":"oc","project":{"cwd":cwd},"focus":["待处理"],"model":"lab/c"});
    call(&ctx, "precheck_start", json!({"options":options,"daily":true})).await.unwrap();
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    let saved = call(&ctx, "precheck_prepare", json!({})).await.unwrap();
    assert_eq!(saved["picks"], json!([{"connection_id":"oc","cwd":cwd,"model":"lab/c","effort":""}]));
    assert_eq!(saved["connections"][1]["models"][0]["model"], "lab/a/b");
    assert_eq!(call(&ctx, "handling_prepare", req).await.unwrap()["picks"], picks);
    let key = ctx.db.precheck().await.unwrap()["key"].clone();
    crate::dispatch(&ctx, "work_state", json!({"date":time::today(),"kind":"workday"})).await.unwrap();
    advance_precheck_day(&ctx).await;
    call(&ctx, "precheck_daily", json!({"run_id":key})).await.unwrap();
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    ctx.config
        .update(&ctx.db, |c| {
            c.ai_connections[0].models.pop();
            Ok(())
        })
        .await
        .unwrap();
    advance_precheck_day(&ctx).await;
    let err = call(&ctx, "precheck_daily", json!({"run_id":key})).await.unwrap_err();
    assert!(err.0.contains("模型已不可用"));
    let api = fake.api.lock().unwrap();
    assert_eq!(api.len(), 10);
    assert_eq!(api[6].2["model"], json!({"providerID":"lab","id":"c"}));
    assert_eq!(api[8].2["model"], api[6].2["model"]);
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn a_running_first_turn_blocks_a_second_start_and_dsh_is_raised_with_its_project() {
    let (ctx, fake) = setup().await;
    let dsh = Connection {
        id: "c-dsh".into(),
        driver: "dsh".into(),
        executable: "synthetic-dsh.cmd".into(),
        models: vec![json!({"model":"lab/dsh","supportedReasoningEfforts":[{"reasoningEffort":"high"}]})],
        ..Default::default()
    };
    ctx.config.update(&ctx.db, |c| Ok(c.ai_connections.push(dsh))).await.unwrap();
    fake.script.lock().unwrap().push(("sess", Ok("completed")));
    let (release, hold) = mpsc::channel();
    *fake.hold.lock().unwrap() = Some(hold);
    let start = json!({"task_id": TASK, "cwd": ctx.root.join("w"), "connection_id": "c-dsh", "project_name": "合成项目", "model":"lab/dsh","effort":"high"});
    let id = call(&ctx, "handling_start", start.clone()).await.unwrap()["run_id"].as_str().unwrap().to_string();
    let again = call(&ctx, "handling_start", start).await.unwrap_err();
    assert_eq!(again.0, "该事项的处置正在启动，请稍候");
    while ctx.handling.live(&id).is_some_and(|r| r.thread_id.is_empty()) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let busy = call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap_err();
    assert_eq!(busy.0, "首轮进行中，结束后即可继续");
    release.send(()).unwrap();
    let run = settled(&ctx, &id).await;
    assert!(fake.turns.lock().unwrap()[0].0.starts_with("拾事-1 合成事项\n"));
    let (_, _, model, effort) = &fake.turns.lock().unwrap()[0];
    assert_eq!((model.as_str(), effort.as_str()), ("lab/dsh", "high"));
    assert_eq!((run.status.as_str(), run.thread_id.as_str()), ("completed", "sess"));
    assert!(fake.opened.lock().unwrap().is_empty(), "DSH takes the session over in its own client");
    // dsh://open only raises DSH, so the reply names the project and session.
    let opened = call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap();
    assert_eq!(opened["hint"], "已唤起 DSH，请在「合成项目」项目中打开会话 sess");
    assert_eq!(*fake.opened.lock().unwrap(), ["sess"]);
    let missing = json!({"task_id": TASK, "cwd": ctx.root.join("missing")});
    assert!(call(&ctx, "handling_start", missing).await.unwrap_err().0.contains("项目目录不存在"));
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn a_failed_turn_keeps_its_error_and_a_restart_interrupts_running_rows() {
    let (ctx, fake) = setup().await;
    let dsh = Connection {
        id: "c-dsh".into(),
        driver: "dsh".into(),
        executable: "synthetic-dsh.cmd".into(),
        ..Default::default()
    };
    ctx.config.update(&ctx.db, |c| Ok(c.ai_connections.push(dsh))).await.unwrap();
    fake.script.lock().unwrap().push(("", Err("模型不可用".into())));
    let id =
        call(&ctx, "handling_start", json!({"task_id": TASK, "cwd": ctx.root.join("w"), "connection_id": "c-dsh"}))
            .await
            .unwrap()["run_id"]
            .as_str()
            .unwrap()
            .to_string();
    let run = settled(&ctx, &id).await;
    assert_eq!((run.status.as_str(), run.error.as_str()), ("failed", "模型不可用"));
    assert_eq!(call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap_err().0, "会话尚未建立，请稍候");
    let mut running = run.clone();
    running.status = "running".into();
    ctx.db.save_handling_run(running).await.unwrap();
    let waiting = call(&ctx, "handling_start", json!({"task_id": TASK, "cwd": ctx.root.join("w")})).await.unwrap();
    ctx.db.interrupt_handling_runs().await.unwrap();
    assert_eq!(ctx.db.handling_run(id).await.unwrap().unwrap().status, "interrupted");
    assert_eq!(
        ctx.db.handling_run(waiting["run_id"].as_str().unwrap().into()).await.unwrap().unwrap().status,
        "waiting"
    );
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn precheck_copies_without_a_client_and_stops_the_only_listener() {
    let (ctx, fake) = setup().await;
    ctx.config
        .update(&ctx.db, |c| {
            c.codex.clear();
            Ok(())
        })
        .await
        .unwrap();
    let opts = json!({"focus":["待处理","被阻塞"], "existing":true, "ignore_schedule":["rule-1"], "instructions":"核对到期时间"});
    let copy = call(&ctx, "precheck_prompt", opts.clone()).await.unwrap();
    let copy = copy.as_str().unwrap();
    for part in [
        "precheck begin",
        "--cursor shishi-precheck",
        "--focus '待处理,被阻塞'",
        "--include-existing",
        "--ignore-schedule 'rule-1'",
        "--ignore-client shishi-precheck",
        "--client-id shishi-precheck",
        "precheck write '<预研编号>' '<事项ID>' --updated <最新updated>",
        "$OutputEncoding = [System.Text.UTF8Encoding]::new($false)",
        "call evidence_query --input -",
        "严禁在主会话直接执行tasks get",
        "优先使用当前客户端已授权的只读工具",
        "覆盖ai_precheck",
        "拾事会显示“AI预研”标题",
        "--stop-outside-work-hours",
        "核对到期时间",
        "<预研编号>",
    ] {
        assert!(copy.contains(part), "{part}");
    }
    assert!(precheck::status(&ctx).is_null() && fake.composed.lock().unwrap().is_empty());
    assert!(call(&ctx, "precheck_prompt", json!({"focus":["待处理"],"ignore_schedule":["'"]})).await.is_err());
    let id = call(&ctx, "precheck_begin", json!({})).await.unwrap();
    assert!(call(&ctx, "precheck_begin", json!({})).await.is_err());
    let p = json!({"precheck":id,"timeout_sec":0});
    let mut waiting = std::pin::pin!(crate::dispatch(&ctx, "events_wait", p.clone()));
    tokio::select! {
        biased;
        v = &mut waiting => panic!("unexpected wait result {v:?}"),
        _ = tokio::task::yield_now() => {}
    }
    let tasks = json!({"page":"tasks"});
    let active = crate::state::snapshot(&ctx, &tasks).await.unwrap();
    assert_eq!(active["precheck"]["waiting"], true);
    assert!(crate::state::snapshot(&ctx, &json!({"page":"inbox"})).await.unwrap().get("precheck").is_none());
    assert!(crate::dispatch(&ctx, "events_wait", p.clone()).await.is_err());
    let mut write = json!({"run_id":id,"task_id":TASK,"updated":0,"ai_precheck":"已核实"});
    let mut outside = write.clone();
    outside["run_id"] = "other".into();
    assert!(call(&ctx, "precheck_write", outside).await.is_err());
    let updated = call(&ctx, "precheck_write", write.clone()).await.unwrap();
    assert_eq!(updated["ai_precheck"], "已核实");
    assert_eq!(updated["description"], "");
    assert_eq!(updated["manual"], false);
    assert_eq!(updated["content_updated_at"], 0);
    assert!(call(&ctx, "precheck_write", write.clone()).await.is_err());
    write["updated"] = updated["updated"].clone();
    let revision = ctx.db.revision();
    assert_eq!(call(&ctx, "precheck_write", write.clone()).await.unwrap(), updated);
    assert_eq!(ctx.db.revision(), revision);
    write["ai_precheck"] = "  ".into();
    assert!(call(&ctx, "precheck_write", write.clone()).await.is_err());
    write["ai_precheck"] = "新结论".into();
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    let pause = waiting.await.unwrap();
    assert_eq!(pause["precheck_stopped"], true);
    assert!(pause["instruction"].as_str().unwrap().contains("暂停"));
    assert_eq!(crate::dispatch(&ctx, "events_wait", p).await.unwrap()["precheck_stopped"], true);
    assert!(call(&ctx, "precheck_write", write).await.is_err());
    assert!(precheck::status(&ctx).is_null());
    let stopped =
        crate::state::snapshot(&ctx, &json!({"page":"tasks","core_revision":active["core_revision"]})).await.unwrap();
    assert!(stopped.get("precheck").is_none());
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn precheck_codex_hands_over_a_short_instruction_and_reads_the_current_preset() {
    let (ctx, fake) = setup().await;
    let opts = json!({"connection_id":DEFAULT_CODEX,"project":{"cwd":ctx.root.join("work")},
        "focus":["处理中"],"instructions":"查看最新进展"});
    let reply = call(&ctx, "precheck_start", json!({"options":opts,"daily":true})).await.unwrap();
    let plan = ctx.db.precheck().await.unwrap();
    let kickoff = reply["kickoff"].as_str().unwrap();
    assert!(
        kickoff.contains("precheck brief") && kickoff.contains("precheck daily") && !kickoff.contains("查看最新进展")
    );
    assert_eq!(fake.composed.lock().unwrap()[0].1, kickoff);
    let args = json!({"run_id":plan["key"],"thread_id":"th-precheck"});
    let brief = call(&ctx, "precheck_brief", args.clone()).await.unwrap();
    assert!(brief.as_str().unwrap().contains("--thread-id 'th-precheck'"));
    assert!(
        brief.as_str().unwrap().contains("查看最新进展") && !brief.as_str().unwrap().contains("--include-existing")
    );
    call(&ctx, "precheck_open", json!({})).await.unwrap();
    assert_eq!(*fake.opened.lock().unwrap(), ["th-precheck"]);
    assert_eq!(call(&ctx, "precheck_prepare", json!({})).await.unwrap()["options"], opts);
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    assert!(call(&ctx, "precheck_brief", args.clone()).await.is_err());
    call(&ctx, "precheck_disable", json!({})).await.unwrap();
    assert!(call(&ctx, "precheck_daily", args).await.is_err());
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn precheck_dsh_opens_the_client_without_reserving_or_running_a_hidden_turn() {
    let (ctx, fake) = setup().await;
    ctx.config
        .update(&ctx.db, |c| {
            c.ai_connections.push(Connection {
                id: "client".into(),
                driver: "dsh".into(),
                executable: "synthetic.cmd".into(),
                ..Default::default()
            });
            Ok(())
        })
        .await
        .unwrap();
    let p = json!({"options":{"connection_id":"client","project":{"cwd":ctx.root.join("work")},"focus":["待处理"]}});
    let reply = call(&ctx, "precheck_start", p).await.unwrap();
    assert!(reply["paste"].as_str().unwrap().contains("precheck begin"));
    assert_eq!(fake.opened.lock().unwrap().len(), 1);
    assert!(fake.turns.lock().unwrap().is_empty());
    assert!(precheck::status(&ctx).is_null());
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn precheck_heartbeat_resumes_only_the_bound_session_and_stops_for_the_day() {
    let (ctx, fake) = setup().await;
    *fake.opencode_desktop.lock().unwrap() = true;
    let hour = time::minute_of_day(time::now()) / 60;
    ctx.config
        .update(&ctx.db, move |c| {
            c.work_start = format!("{hour:02}:00");
            c.work_end = format!("{:02}:00", (hour + 2) % 24);
            c.ai_connections.push(Connection { id: "open".into(), driver: "opencode".into(), ..Default::default() });
            Ok(())
        })
        .await
        .unwrap();
    crate::dispatch(&ctx, "work_state", json!({"date":time::today(),"kind":"workday"})).await.unwrap();
    let options = json!({"connection_id":"open","project":{"cwd":ctx.root.join("work")},"focus":["待处理"]});
    call(&ctx, "precheck_start", json!({"options":options,"daily":true})).await.unwrap();
    let id = ctx.db.precheck().await.unwrap()["key"].clone();
    let args = json!({"run_id":id});
    let brief = call(&ctx, "precheck_brief", args.clone()).await.unwrap();
    let text = brief.as_str().unwrap();
    assert!(text.contains("--thread-id 'ses_precheck'") && text.contains("--timeout 600"));
    let waiting = json!({"precheck":id,"thread_id":"ses_precheck","timeout_sec":0});
    for p in [json!({"precheck":id}), json!({"precheck":id,"thread_id":"other"})] {
        assert_eq!(crate::dispatch(&ctx, "events_wait", p).await.unwrap()["precheck_stopped"], true);
    }
    assert!(ctx.db.precheck_heartbeat().await.unwrap().is_none());
    let rev = ctx.db.revision();
    let mut wait = std::pin::pin!(crate::dispatch(&ctx, "events_wait", waiting.clone()));
    tokio::select! {
        biased;
        v = &mut wait => panic!("unexpected wait result {v:?}"),
        _ = tokio::task::yield_now() => {}
    }
    assert_eq!(precheck::status(&ctx)["waiting"], true);
    precheck::resume(&ctx, id.as_str()).await.unwrap();
    assert_eq!(fake.api.lock().unwrap().len(), 2);
    ctx.events.stop();
    let shutdown = wait.await.unwrap();
    assert_eq!(shutdown["backend_stopping"], true);
    assert!(shutdown["instruction"].as_str().unwrap().contains("暂停"));
    assert_eq!(ctx.db.revision(), rev);

    let next = Ctx::new(ctx.root.clone(), ctx.db.clone(), ctx.config.clone(), ctx.host.clone());
    next.handling.set_backends(Arc::new(Backend(fake.clone())));
    precheck::resume(&next, None).await.unwrap();
    precheck::resume(&next, None).await.unwrap();
    assert_eq!(call(&next, "precheck_brief", args.clone()).await.unwrap(), brief);
    assert_eq!(fake.api.lock().unwrap().len(), 3);
    precheck::resume(&next, id.as_str()).await.unwrap();
    {
        let calls = fake.api.lock().unwrap();
        assert_eq!(calls.len(), 4);
        for (_, path, body) in &calls[2..] {
            assert_eq!(path, "/api/session/ses_precheck/prompt");
            assert!(body["text"].as_str().unwrap().contains("忽略这条提醒"));
        }
    }
    assert_eq!(fake.opened.lock().unwrap().len(), 1);
    assert!(call(&next, "precheck_daily", args.clone()).await.is_err());
    assert_eq!(crate::state::snapshot(&next, &json!({"page":"tasks"})).await.unwrap()["precheck_daily"], true);
    let mut wait = std::pin::pin!(crate::dispatch(&next, "events_wait", waiting));
    tokio::select! {
        biased;
        v = &mut wait => panic!("unexpected wait result {v:?}"),
        _ = tokio::task::yield_now() => {}
    }
    call(&next, "precheck_stop", json!({})).await.unwrap();
    assert_eq!(wait.await.unwrap()["precheck_stopped"], true);
    precheck::resume(&next, None).await.unwrap();
    precheck::resume(&next, id.as_str()).await.unwrap();
    assert!(call(&next, "precheck_daily", args).await.unwrap().as_str().unwrap().contains("手动停止"));
    let saved = json!({"id":id,"thread":"ses_precheck","driver":"opencode","day":time::today()});
    next.db.save_precheck_heartbeat(saved).await.unwrap();
    crate::dispatch(&next, "work_state", json!({"date":time::today(),"kind":"holiday"})).await.unwrap();
    precheck::resume(&next, None).await.unwrap();
    assert!(precheck::status(&next).is_null());
    assert_eq!(fake.api.lock().unwrap().len(), 4);
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn precheck_opencode_runs_daily_internally_and_clears_legacy_automation() {
    let (ctx, fake) = setup().await;
    *fake.opencode_desktop.lock().unwrap() = true;
    ctx.config
        .update(&ctx.db, |c| {
            c.work_start = "09:15".into();
            c.ai_connections.push(Connection { id: "open".into(), driver: "opencode".into(), ..Default::default() });
            Ok(())
        })
        .await
        .unwrap();
    let cwd = ctx.root.join("work");
    let p = json!({"options":{"connection_id":"open","project":{"cwd":cwd},"focus":["待处理"]},"daily":true});
    call(&ctx, "precheck_start", p.clone()).await.unwrap();
    assert!(call(&ctx, "precheck_start", p.clone()).await.is_err());
    assert_eq!(*fake.opened.lock().unwrap(), ["ses_precheck"]);
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    call(&ctx, "precheck_start", p).await.unwrap();
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    let hour = time::minute_of_day(time::now()) / 60;
    let start = format!("{hour:02}:00");
    ctx.config
        .update(&ctx.db, move |c| {
            c.work_start = format!("{hour:02}:00");
            c.work_end = format!("{:02}:00", (hour + 2) % 24);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(call(&ctx, "precheck_prepare", json!({})).await.unwrap()["at"], start);
    crate::dispatch(&ctx, "work_state", json!({"date":time::today(),"kind":"workday"})).await.unwrap();
    let mut attempted = None;
    // Today was manually stopped, so daily_tick must stay quiet.
    assert!(precheck::daily_tick(&ctx, &mut attempted).await.unwrap().is_some());
    assert!(precheck::status(&ctx).is_null());
    advance_precheck_day(&ctx).await;
    // Inject a legacy automation id from an earlier version; daily_tick deletes it once.
    let mut legacy = ctx.db.precheck().await.unwrap();
    legacy["automation"] = "aut_legacy".into();
    ctx.db.save_precheck(legacy).await.unwrap();
    for kind in ["holiday", "workday"] {
        crate::dispatch(&ctx, "work_state", json!({"date":time::today(),"kind":kind})).await.unwrap();
        assert!(precheck::daily_tick(&ctx, &mut attempted).await.unwrap().is_some());
        assert_eq!(precheck::status(&ctx).is_null(), kind == "holiday");
    }
    assert!(ctx.db.precheck().await.unwrap()["automation"].is_null());
    // Repeat tick on the same day does not launch a second session.
    assert!(precheck::daily_tick(&ctx, &mut attempted).await.unwrap().is_some());
    assert_eq!(fake.opened.lock().unwrap().len(), 2, "scheduled launch must not take focus");
    call(&ctx, "precheck_disable", json!({})).await.unwrap();
    assert_eq!(precheck::daily_tick(&ctx, &mut attempted).await.unwrap(), None);
    let req = fake.api.lock().unwrap();
    assert_eq!(req.len(), 7);
    assert_eq!(req[0].1, "/api/session");
    assert_eq!(req[0].2["location"]["directory"], json!(cwd));
    assert!(req[0].2.get("model").is_none());
    assert_eq!(req[1].1, "/api/session/ses_precheck/prompt");
    assert!(req[1].2["text"].as_str().unwrap().contains("precheck brief"));
    assert_eq!(req[4].0, "delete");
    assert_eq!(req[4].1, "/api/experimental/automation/aut_legacy");
    assert_eq!(req[5].1, "/api/session");
    assert_eq!(req[6].1, "/api/session/ses_precheck/prompt");
    assert!(req.iter().all(|(m, path, _)| !(m == "post" && path == "/api/experimental/automation")));
    drop(req);
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    let options = ctx.db.precheck().await.unwrap()["options"].clone();
    call(&ctx, "precheck_start", json!({"options":options,"daily":false})).await.unwrap();
    let req = fake.api.lock().unwrap();
    assert_eq!(req.len(), 9);
    assert_eq!(req[7].1, "/api/session");
    assert_eq!(req[8].1, "/api/session/ses_precheck/prompt");
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn the_snapshot_carries_the_latest_run_head() {
    let (ctx, _) = setup().await;
    let id = call(&ctx, "handling_start", json!({"task_id": TASK, "cwd": ctx.root.join("w"), "project_name": "工作"}))
        .await
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let list = crate::state::snapshot(&ctx, &json!({"page": "tasks"})).await.unwrap();
    assert_eq!(
        list["handling"][0],
        json!({"id": id, "task_id": TASK, "status": "waiting", "thread_id": "", "driver": "codex",
        "connection_name": "Codex", "project_name": "工作", "error": ""})
    );
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn antigravity_copies_kickoff_raises_window_and_binds_conversation_via_brief() {
    let (ctx, fake) = setup().await;
    *fake.antigravity_desktop.lock().unwrap() = true;
    ctx.config
        .update(&ctx.db, |c| {
            c.ai_connections.push(Connection {
                id: "ag".into(),
                name: "Antigravity".into(),
                driver: "antigravity".into(),
                ..Default::default()
            });
            Ok(())
        })
        .await
        .unwrap();
    let prepared = call(&ctx, "handling_prepare", json!({"task_id": TASK})).await.unwrap();
    assert!(prepared["connections"].as_array().unwrap().iter().any(|c| c["driver"] == "antigravity"));
    assert_eq!(Native.projects("antigravity").unwrap(), Vec::<Value>::new());
    let cwd = ctx.root.join("work");
    let started = call(
        &ctx,
        "handling_start",
        json!({"task_id": TASK, "connection_id": "ag", "cwd": cwd, "project_name": "工作", "instructions": "先看报错"}),
    )
    .await
    .unwrap();
    let id = started["run_id"].as_str().unwrap().to_string();
    let paste = started["paste"].as_str().unwrap().to_string();
    assert!(paste.starts_with("拾事-1 合成事项\n"));
    assert!(paste.contains("handling brief") && paste.contains(&id));
    assert_eq!(*fake.opened.lock().unwrap(), [""]);
    assert!(fake.composed.lock().unwrap().is_empty());
    let reopened = call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap();
    assert_eq!(reopened["paste"], paste);
    assert_eq!(fake.opened.lock().unwrap().len(), 2);
    let brief = call(&ctx, "handling_brief", json!({"run_id": id, "thread_id": "ag-conv-1"})).await.unwrap();
    assert!(brief.as_str().unwrap().contains("先看报错"));
    let run = ctx.db.handling_run(id.clone()).await.unwrap().unwrap();
    assert_eq!((run.status.as_str(), run.thread_id.as_str()), ("completed", "ag-conv-1"));
    let cont = call(&ctx, "handling_open", json!({"run_id": id})).await.unwrap();
    assert_eq!(cont["hint"], "已唤起Antigravity，请在「工作」项目中打开会话「拾事-1 合成事项」");
    assert_eq!(fake.opened.lock().unwrap().last().unwrap(), "ag-conv-1");
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn precheck_antigravity_copies_kickoff_and_binds_conversation_id() {
    let (ctx, fake) = setup().await;
    *fake.antigravity_desktop.lock().unwrap() = true;
    ctx.config
        .update(&ctx.db, |c| {
            c.ai_connections.push(Connection {
                id: "ag".into(),
                name: "Antigravity".into(),
                driver: "antigravity".into(),
                ..Default::default()
            });
            Ok(())
        })
        .await
        .unwrap();
    let opts = json!({"connection_id":"ag","project":{"cwd":ctx.root.join("work")},"focus":["处理中"]});
    let reply = call(&ctx, "precheck_start", json!({"options":opts,"daily":true})).await.unwrap();
    let paste = reply["paste"].as_str().unwrap();
    assert!(
        paste.contains("precheck brief")
            && paste.contains("[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); & '")
            && paste.contains("precheck daily")
    );
    assert_eq!(*fake.opened.lock().unwrap(), [""]);
    let plan = ctx.db.precheck().await.unwrap();
    let brief = call(&ctx, "precheck_brief", json!({"run_id": plan["key"], "thread_id": "ag-pre-1"})).await.unwrap();
    assert!(brief.as_str().unwrap().contains("--thread-id 'ag-pre-1'"));
    let opened = call(&ctx, "precheck_open", json!({})).await.unwrap();
    assert_eq!(opened["hint"], "已唤起Antigravity，请在客户端中打开预研会话 ag-pre-1");
    assert_eq!(fake.opened.lock().unwrap().last().unwrap(), "ag-pre-1");
    let _ = std::fs::remove_dir_all(&ctx.root);
}

#[tokio::test]
async fn failed_precheck_start_does_not_persist_daily_plan_and_manual_restart_clears_stop() {
    let (ctx, fake) = setup().await;
    *fake.opencode_desktop.lock().unwrap() = true;
    ctx.config
        .update(&ctx.db, |c| {
            c.ai_connections.push(Connection { id: "open".into(), driver: "opencode".into(), ..Default::default() });
            Ok(())
        })
        .await
        .unwrap();
    let options = json!({"connection_id":"open","project":{"cwd":ctx.root.join("work")},"focus":["待处理"]});
    *fake.send_error.lock().unwrap() = true;
    assert!(call(&ctx, "precheck_start", json!({"options":options,"daily":true})).await.is_err());
    assert!(ctx.db.precheck().await.unwrap().is_null(), "failed launch must not persist daily plan");
    *fake.send_error.lock().unwrap() = false;
    call(&ctx, "precheck_start", json!({"options":options,"daily":true})).await.unwrap();
    call(&ctx, "precheck_stop", json!({})).await.unwrap();
    assert_eq!(ctx.db.precheck_heartbeat().await.unwrap().unwrap()["stopped"], time::today());
    // Manually starting again on the same day clears the earlier stopped marker.
    call(&ctx, "precheck_start", json!({"options":options,"daily":true})).await.unwrap();
    assert!(ctx.db.precheck_heartbeat().await.unwrap().is_none());
    let _ = std::fs::remove_dir_all(&ctx.root);
}
