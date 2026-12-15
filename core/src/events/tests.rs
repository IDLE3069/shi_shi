use super::*;
use crate::data::{messages, tasks};
use crate::messages::{ImageRef, Message};
use crate::testing::temp_dir;

fn setup() -> Arc<Ctx> {
    Ctx::memory_in(Default::default(), temp_dir("task-events")).unwrap()
}

#[tokio::test]
async fn rolled_back_task_wakes_no_reader() {
    let ctx = setup();
    let watch = ctx.db.event_seq.subscribe();
    let error = ctx
        .db
        .test_write(|tx| {
            tasks::edit(tx, &json!({"task":{"title":"rolled back","status":"待处理"}}))?;
            Err::<(), _>(Error::new("fixture rollback"))
        })
        .await
        .unwrap_err();
    assert_eq!(error.0, "fixture rollback");
    assert!(!watch.has_changed().unwrap());
    assert_eq!(ctx.db.event_bounds().await.unwrap(), (0, 0, 0));
}

#[tokio::test]
async fn evidence_addition_removal_and_later_images_are_distinct() {
    let ctx = setup();
    let (id, after) = ctx
        .db
        .test_write(|tx| {
            let m = Message { id: "m".into(), text: "synthetic".into(), ..Default::default() };
            messages::upsert(tx, &m)?;
            let t = tasks::edit(tx, &json!({"task":{"title":"fixture","status":"待处理"}}))?;
            let after: i64 = tx.query_row("SELECT max(seq) FROM task_events", [], |r| r.get(0))?;
            tasks::edit(
                tx,
                &json!({"task":{"id":t["id"],"updated":t["updated"],"description":"new"},
            "changes":[{"field":"evidence.direct","op":"add","value":["m"]}]}),
            )?;
            Ok((t["id"].as_str().unwrap().to_owned(), after))
        })
        .await
        .unwrap();
    let first = handle(&ctx, "events_query", json!({"after":after,"events":["description_changed","evidence_added"]}))
        .await
        .unwrap();
    assert_eq!(first["events"][0]["event_types"], json!(["task.description_changed", "task.evidence_added"]));
    ctx.db
        .test_write(|tx| {
            with_actor("scan", || {
                let mut m = messages::get(tx, "m")?.unwrap();
                m.images.push(ImageRef { id: "image1".into(), path: "fixture.png".into() });
                messages::upsert(tx, &m)?;
                messages::upsert(tx, &m)?;
                Ok(())
            })
        })
        .await
        .unwrap();
    let image = handle(
        &ctx,
        "events_query",
        json!({"after":first["cursor"],"events":["evidence_added"],"no_task_snapshot":true}),
    )
    .await
    .unwrap();
    let row = &image["events"][0];
    assert_eq!(row["changed_fields"], json!(["message.images"]));
    assert_eq!(row["actors"], json!(["scan"]));
    assert_eq!(row["first_seq"], row["last_seq"]);
    assert!(row.get("task").is_none());
    let updated = row["task_updated"].clone();
    ctx.db
        .test_write(move |tx| {
            tasks::edit(
                tx,
                &json!({"task":{"id":id,"updated":updated},
        "changes":[{"field":"evidence.direct","op":"remove","value":["m"]}]}),
            )
        })
        .await
        .unwrap();
    let removal = handle(&ctx, "events_query", json!({"after":image["cursor"]})).await.unwrap();
    assert_eq!(removal["events"][0]["event_types"], json!(["task.updated"]));
}

#[tokio::test]
async fn both_expired_deferrals_emit_the_reopened_focus() {
    let ctx = setup();
    ctx.db
        .test_write(|tx| {
            for (id, resume) in [("pending", false), ("working", true)] {
                let t = crate::tasks::model::Task {
                    id: id.into(),
                    title: id.into(),
                    status: "待处理".into(),
                    deferred_until: time::now() - 1,
                    resume_processing: resume,
                    ..Default::default()
                };
                tasks::save(tx, &t)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let after = *ctx.db.event_seq.borrow();
    ctx.db.run_due_tasks(time::now()).await.unwrap();
    let response = handle(&ctx, "events_query", json!({"after":after,"events":["reopened"]})).await.unwrap();
    let rows = response["events"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["meta"]["task.reopened"]["old_focus"], "延后处理");
        assert_eq!(row["task"]["focus"], if row["task_id"] == "working" { "处理中" } else { "待处理" });
    }
}

#[tokio::test]
async fn merging_and_undoing_and_reopening_an_archive_keep_the_semantic_events() {
    let ctx = setup();
    let (target, source, after) = ctx
        .db
        .test_write(|tx| {
            let a = tasks::edit(tx, &json!({"task":{"title":"target","status":"待处理"}}))?;
            let b = tasks::edit(tx, &json!({"task":{"title":"source","status":"待处理"}}))?;
            let after: i64 = tx.query_row("SELECT max(seq) FROM task_events", [], |r| r.get(0))?;
            tasks::merge(tx, &json!({"ids":[a["id"],b["id"]]}))?;
            Ok((a["id"].clone(), b["id"].clone(), after))
        })
        .await
        .unwrap();
    let merged = handle(&ctx, "events_query", json!({"after":after,"events":["merged"]})).await.unwrap();
    assert_eq!(merged["events"].as_array().unwrap().len(), 1);
    assert_eq!(merged["events"][0]["task_id"], source);
    assert_eq!(merged["events"][0]["meta"]["task.merged"]["target_id"], target);
    ctx.db
        .test_write(|tx| {
            let token: String = tx.query_row(
                "SELECT token FROM audit_history WHERE kind='merge' AND before IS NOT NULL LIMIT 1",
                [],
                |r| r.get(0),
            )?;
            tasks::undo(tx, &json!({"audit_id": token}))
        })
        .await
        .unwrap();
    let undo = handle(&ctx, "events_query", json!({"after":merged["cursor"],"events":["reopened"]})).await.unwrap();
    let row = &undo["events"][0];
    assert_eq!(row["task_id"], source);
    let id = source.clone();
    let updated = row["task"]["updated"].clone();
    let archived = ORIGIN
        .scope(
            ("gui", String::new()),
            ctx.db.test_write(move |tx| tasks::archive(tx, &json!({"id":id,"updated":updated,"status":"已完成"}))),
        )
        .await
        .unwrap();
    let archive = handle(&ctx, "events_query", json!({"after":undo["cursor"],"only_actor":["gui"]})).await.unwrap();
    assert_eq!(archive["events"][0]["event_types"], json!(["task.archived", "task.status_changed"]));
    ctx.db
        .test_write(move |tx| {
            tasks::action(tx, &json!({"id":source,"updated":archived["updated"],"action":"reopen"}), "08:00")
        })
        .await
        .unwrap();
    let reopened = handle(&ctx, "events_query", json!({"after":archive["cursor"],"focus":["待处理"]})).await.unwrap();
    assert_eq!(
        reopened["events"][0]["event_types"],
        json!(["task.archived", "task.focus_changed", "task.reopened", "task.status_changed"])
    );
}

#[tokio::test]
async fn retention_requires_both_age_and_distance_and_reports_only_real_gaps() {
    let ctx = setup();
    let now = time::now();
    ctx.db
        .test_write(move |tx| {
            tx.execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<20003)
            INSERT INTO task_events(ts_ms,event_type,task_id,task_updated,actor,client_id,changed_fields_json,meta_json)
            SELECT CASE WHEN i=3 THEN ?1 ELSE 1 END,'task.updated','x',1,'system','','[]','{}' FROM n",
                [now],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    ctx.db.prune_archive(90, 365, now).await.unwrap();
    assert_eq!(ctx.db.event_bounds().await.unwrap(), (2, 20003, 0));
    let old = handle(&ctx, "events_query", json!({"after":1,"initialize":true})).await.unwrap();
    assert_eq!(old["cursor_trimmed"], true);
    let exact = handle(&ctx, "events_query", json!({"after":2,"initialize":true})).await.unwrap();
    assert_eq!(exact["cursor_trimmed"], false);
    ctx.db.prune_archive(90, 365, now + 31 * time::DAY).await.unwrap();
    assert_eq!(ctx.db.event_bounds().await.unwrap(), (3, 20003, 0));
}

#[tokio::test]
async fn ignore_schedule_filters_both_existing_and_live_events() {
    let ctx = setup();
    let (scheduled_id, plain_id) = ctx
        .db
        .test_write(|tx| {
            let s = crate::tasks::model::Task {
                id: "sched-task".into(),
                title: "每日巡检".into(),
                status: "待处理".into(),
                schedule_id: "sched-daily".into(),
                ..Default::default()
            };
            tasks::save(tx, &s)?;
            let p = tasks::edit(tx, &json!({"task":{"title":"普通事项","status":"待处理"}}))?;
            Ok((s.id, p["id"].as_str().unwrap().to_owned()))
        })
        .await
        .unwrap();
    let init = handle(
        &ctx,
        "events_query",
        json!({"initialize":true,"include_existing":true,"ignore_schedule":["sched-daily"]}),
    )
    .await
    .unwrap();
    let existing = handle(
        &ctx,
        "events_query",
        json!({"after":init["cursor"],"backfill":init["backfill"],"ignore_schedule":["sched-daily"]}),
    )
    .await
    .unwrap();
    let existing_ids: Vec<_> =
        existing["events"].as_array().unwrap().iter().map(|e| e["task_id"].as_str().unwrap()).collect();
    assert_eq!(existing_ids, vec![plain_id.as_str()]);

    let after = *ctx.db.event_seq.borrow();
    let sid = scheduled_id.clone();
    let pid = plain_id.clone();
    ctx.db
        .test_write(move |tx| {
            let s = tasks::get(tx, &sid)?.unwrap();
            tasks::edit(tx, &json!({"task":{"id":s.id,"updated":s.updated,"description":"脚本更新"}}))?;
            let p = tasks::get(tx, &pid)?.unwrap();
            tasks::edit(tx, &json!({"task":{"id":p.id,"updated":p.updated,"description":"人工更新"}}))?;
            Ok(())
        })
        .await
        .unwrap();
    let live = handle(&ctx, "events_query", json!({"after":after,"ignore_schedule":["sched-daily"]})).await.unwrap();
    let live_ids: Vec<_> = live["events"].as_array().unwrap().iter().map(|e| e["task_id"].as_str().unwrap()).collect();
    assert_eq!(live_ids, vec![plain_id.as_str()]);
    assert!(handle(&ctx, "events_query", json!({"ignore_schedule":["bad/id"]})).await.is_err());
}

#[tokio::test]
async fn stop_outside_work_hours_returns_immediately_and_on_shift_end() {
    let ctx = setup();
    let today = crate::ai::work::WorkSchedule::of(&ctx.config.get()).unwrap().business_date(time::now()).unwrap();
    let next_day = today.succ_opt().unwrap();
    ctx.db
        .test_write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO calendar_overrides(date,kind,updated) VALUES(?1,'holiday',1),(?2,'workday',1)",
                [today.to_string(), next_day.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let started = Instant::now();
    let off = handle(&ctx, "events_wait", json!({"stop_outside_work_hours":true,"timeout_sec":30})).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(off["outside_work_hours"], true);
    assert_eq!(off["timed_out"], false);
    assert!(off["next_work_at"].as_str().unwrap().starts_with(&next_day.to_string()));

    let mut cfg = (*ctx.config.get()).clone();
    cfg.work_start = "00:00".into();
    cfg.work_end = "23:59".into();
    ctx.config.save(&ctx.db, cfg).await.unwrap();
    ctx.db
        .test_write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO calendar_overrides(date,kind,updated) VALUES(?1,'workday',2)",
                [today.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let wait_ctx = ctx.clone();
    let waiting = tokio::spawn(async move {
        handle(&wait_ctx, "events_wait", json!({"stop_outside_work_hours":true,"timeout_sec":30})).await.unwrap()
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    ctx.db
        .test_write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO calendar_overrides(date,kind,updated) VALUES(?1,'holiday',3)",
                [today.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let _ = ctx.db.work_changed.send(());
    let ended = tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap().unwrap();
    assert_eq!(ended["outside_work_hours"], true);
    assert_eq!(ended["timed_out"], false);
}
