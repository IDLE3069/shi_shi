use super::*;

#[test]
fn migrates_once_and_rejects_newer_files() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate(&mut conn).unwrap();
    migrate(&mut conn).unwrap();
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(v as usize, STEPS.len());
    conn.pragma_update(None, "user_version", 99).unwrap();
    assert!(migrate(&mut conn).unwrap_err().0.contains("高于"));
}

#[test]
fn built_in_prompts_follow_the_release_unless_the_user_changed_them() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate(&mut conn).unwrap();
    // As left by an older release: one target still built in, one saved by the user.
    conn.execute("UPDATE prompt_versions SET content = '旧内置' WHERE target IN ('format', 'report')", []).unwrap();
    super::super::prompts::record(&conn, "report", "人工改的汇总规则", "manual", "手动保存系统提示词").unwrap();
    migrate(&mut conn).unwrap();
    migrate(&mut conn).unwrap();
    let current = |target| super::super::prompts::current(&conn, target).unwrap().unwrap();
    let format = current("format");
    assert_eq!(
        (format.action.as_str(), format.content.as_str(), format.reason.as_str()),
        ("upgrade", crate::prompts::default("format"), "内置提示词随版本更新")
    );
    assert_eq!(current("report").content, "人工改的汇总规则");
    let versions: i64 = conn.query_row("SELECT count(*) FROM prompt_versions", [], |r| r.get(0)).unwrap();
    assert_eq!(versions as usize, crate::prompts::TARGETS.len() + 2, "only format was upgraded, once");
}

#[test]
fn v2_history_reopens_with_the_same_values_and_schedule() {
    use serde_json::{json, Value};
    let file = crate::testing::temp_dir("history-migration").join("old.db");
    let mut c = Connection::open(&file).unwrap();
    for step in &STEPS[..2] {
        c.execute_batch(step).unwrap();
    }
    c.pragma_update(None, "user_version", 2).unwrap();
    let first = json!({"id":"old","updated":12,"title":"甲","description":"合成原文","evidence":{"direct":["z"],"background":[],"completion":[]}});
    let mut second = first.clone();
    second["updated"] = json!(13);
    second["evidence"]["direct"] = json!(["z", "a"]);
    c.execute(
        "INSERT INTO task_audit(token,time,kind,task_id,after) VALUES('a',12,'manual_edit','old',?1)",
        [first.to_string()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO task_audit(token,time,kind,task_id,before,after) VALUES('b',13,'manual_edit','old',?1,?2)",
        [first.to_string(), second.to_string()],
    )
    .unwrap();
    c.execute_batch("INSERT INTO schedules(id,title,frequency,time,enabled,active_from,created,updated) VALUES('s','旧定时','weekly','09:00',1,1,1,1);
                     INSERT INTO kv VALUES('report_cursor','32'),('archive_cursor','20');").unwrap();
    migrate(&mut c).unwrap();
    drop(c);
    let mut c = Connection::open(&file).unwrap();
    migrate(&mut c).unwrap();
    let (before, after): (String, String) = c
        .query_row("SELECT before,after FROM audit_history WHERE token='b'", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&before).unwrap(), first);
    assert_eq!(serde_json::from_str::<Value>(&after).unwrap(), second);
    assert_eq!(
        c.query_row("SELECT count(*) FROM task_fields WHERE field='evidence.direct' AND base=0", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    let s = crate::data::schedules::list(&c).unwrap().into_iter().find(|s| s.id == "s").unwrap();
    assert_eq!(s.title, "旧定时");
    assert!(s.report_period.is_empty());
    assert_eq!(crate::data::kv::get_i64(&c, "archive_cursor").unwrap(), 20);
    assert!(crate::data::kv::get::<i64>(&c, "report_cursor").unwrap().is_none());
}

#[test]
fn morning_schedule_groups_existing_reports_by_source() -> Result<()> {
    use crate::data::{archive, schedules};
    use serde_json::json;

    let mut c = Connection::open_in_memory()?;
    functions(&c)?;
    for step in &STEPS[..3] {
        c.execute_batch(step)?;
    }
    c.pragma_update(None, "user_version", 3)?;
    for report in [
        json!({"id":"first","label":"早报","time":1,"date":"2000-01-01"}),
        json!({"id":"second","label":"早报","time":2,"date":"2000-01-02"}),
        json!({"id":"manual","label":"早报","time":3,"source_id":"","date":"2000-01-03"}),
        json!({"id":"other","label":"早报","time":4,"source_id":"custom","date":"2000-01-04"}),
        json!({"id":"archive","label":"早报","time":5,"attempt_id":"end","date":"2000-01-05"}),
    ] {
        archive::put_report(&c, &report)?;
    }
    let history = archive::reports(&c)?;
    migrate(&mut c)?;
    let rules = schedules::list(&c)?;
    assert_eq!(rules.len(), 1);
    let morning = &rules[0];
    assert_eq!(morning.last_generated_on, "2000-01-02");
    let result = archive::query(&c, &json!({"source": morning.id}))?;
    let ids: Vec<_> = result["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["second", "first"]);
    assert_eq!(archive::reports(&c)?, history);
    Ok(())
}

#[test]
fn default_morning_runs_once_and_respects_edits_and_deletion() -> Result<()> {
    use crate::data::{archive, schedules};
    use crate::{tasks::schedule, time};
    use serde_json::json;

    let mut c = Connection::open_in_memory()?;
    migrate(&mut c)?;
    migrate(&mut c)?;
    let rules = schedules::list(&c)?;
    assert_eq!(rules.len(), 1);
    let s = &rules[0];
    assert_eq!(
        (s.title.as_str(), s.frequency.as_str(), s.time.as_str(), s.report_period.as_str()),
        ("早报", "daily", "08:00", "1:day")
    );
    assert!(s.enabled && s.last_generated_on.is_empty());
    let at = schedule::tomorrow_start(s.active_from) + 8 * time::HOUR;
    assert_eq!(schedules::generate(&c, at - 1)?, 0);
    assert_eq!(schedules::generate(&c, at)?, 1);
    assert_eq!(schedules::generate(&c, at)?, 0);
    let job = archive::jobs(&c)?.pop().unwrap();
    assert_eq!((&job.source_id, &job.label), (&s.id, &s.title));
    assert_eq!((job.since, job.until), schedule::report_range("1:day", at)?);

    let mut edit = json!(s);
    edit["title"] = json!("晨间简报");
    edit["enabled"] = json!(false);
    let saved = schedules::edit(&c, &json!({"schedule":edit}))?;
    migrate(&mut c)?;
    assert_eq!(json!(schedules::list(&c)?), json!([saved]));
    schedules::delete(&c, &saved)?;
    migrate(&mut c)?;
    assert!(schedules::list(&c)?.is_empty());
    Ok(())
}
