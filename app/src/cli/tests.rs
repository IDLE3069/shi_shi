use super::*;

#[test]
fn discovery_contains_shared_mutations_and_versioned_queries() {
    let catalogue = methods();
    for name in [
        "edit",
        "action",
        "task_batch_action",
        "memory_read",
        "memory_save",
        "tasks_query",
        "task_get",
        "storage_change",
        "tool_save",
        "schedule_edit",
        "cli_skill",
        "ai_job_result",
    ] {
        assert!(catalogue["methods"].as_array().unwrap().contains(&json!(name)), "{name}");
    }
}

#[test]
fn skill_quotes_the_instance_paths_for_powershell() {
    let text = skill(Path::new("C:\\it's")).get("text").and_then(Value::as_str).unwrap().to_string();
    assert!(text.starts_with("---\nname: shishi-cli"));
    assert!(text.contains("--root 'C:\\it''s' --help"));
}
#[test]
fn json_file_and_inline_are_mutually_exclusive() {
    assert!(parse(["--input", "a.json", "--params", "{}"].map(str::to_owned)).is_err());
}
#[test]
fn forced_stop_is_explicit_and_default_is_no() {
    let o = parse(["backend", "stop"].map(str::to_owned)).unwrap();
    assert!(!o.force);
    assert_eq!(o.words, ["backend", "stop"]);
}
#[test]
fn accepts_global_options_after_subcommand() {
    let o = parse(["tasks", "get", "事项-a", "--root", r"C:\Synthetic Data"].map(str::to_owned)).unwrap();
    assert_eq!(o.words, ["tasks", "get", "事项-a"]);
    assert!(o.root.is_some());
}
#[test]
fn rejects_unknown_flags_and_unisolated_test_options() {
    assert_eq!(parse(["--x".to_string()]).unwrap_err(), "未知选项：--x");
    assert!(parse(["--no-background-jobs".to_string()]).is_err());
    assert_eq!(parse(["--version".to_string()]).unwrap().words, ["version"]);
    assert!(parse(["--root".to_string()]).is_err());
}
#[test]
fn inline_params_must_be_an_object_and_bom_is_ignored() {
    let mut o = parse(["call", "x", "--params", "\u{feff}{\"a\":1}"].map(str::to_owned)).unwrap();
    assert_eq!(payload(&o).unwrap()["a"], 1);
    o.params = Some("[1]".into());
    assert_eq!(payload(&o).unwrap_err(), "参数必须是 JSON 对象");
    o.params = Some("{".into());
    assert!(payload(&o).unwrap_err().starts_with("输入不是有效 JSON"));
}
#[test]
fn commands_select_the_console_and_options_the_desktop() {
    let r = |a: &[&str]| requested(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(r(&["tasks", "list"]) && r(&["--root", "R", "backend", "status"]) && r(&["--help"]) && r(&["-V"]));
    assert!(!r(&[]) && !r(&["--background", "--root", "R"]) && !r(&["--plugin-worker"]));
    assert!(!r(&["--apply-update", "plan"]) && !r(&["--root", "tasks"]));
}

#[test]
fn wait_parses_schedule_exclusion_and_stop_outside_work_hours() {
    let o = parse(
        [
            "wait",
            "--precheck",
            "run",
            "--thread-id",
            "ses_demo",
            "--ignore-schedule",
            "sched-a",
            "--ignore-schedule",
            "sched-b",
            "--stop-outside-work-hours",
        ]
        .map(str::to_owned),
    )
    .unwrap();
    assert_eq!(o.wait["precheck"], "run");
    assert_eq!(o.wait["thread_id"], "ses_demo");
    assert_eq!(o.wait["ignore_schedule"], json!(["sched-a", "sched-b"]));
    assert_eq!(o.wait["stop_outside_work_hours"], json!(true));
}

#[test]
fn tasks_section_builds_edit_payload_and_validates_inputs() {
    let o =
        parse(["tasks", "section", "t1", "--key", "review", "--updated", "42", "--text", "结论"].map(str::to_owned))
            .unwrap();
    assert_eq!(
        text_payload(&o, "t1", None).unwrap(),
        json!({
            "task": {"id": "t1", "updated": 42},
            "changes": [{"field": "description", "op": "section", "key": "review", "value": "结论"}]
        })
    );
    let write =
        parse(["precheck", "write", "r", "t1", "--updated", "42", "--text", "预研"].map(str::to_owned)).unwrap();
    assert_eq!(
        text_payload(&write, "t1", Some("r")).unwrap(),
        json!({"task_id":"t1","updated":42,"run_id":"r","ai_precheck":"预研"})
    );
    assert!(parse(["precheck", "write", "r", "t1", "--key", "review"].map(str::to_owned)).is_err());
    let missing = parse(["tasks", "section", "t1", "--key", "k", "--updated", "1"].map(str::to_owned)).unwrap();
    assert!(text_payload(&missing, "t1", None).is_err());
    let both = parse(
        ["tasks", "section", "t1", "--key", "k", "--updated", "1", "--text", "a", "--input", "b.md"].map(str::to_owned),
    )
    .unwrap();
    assert!(text_payload(&both, "t1", None).is_err());
    assert!(parse(["tasks", "section", "t1", "--updated", "not-a-number"].map(str::to_owned)).is_err());
}

#[test]
fn text_payload_rejects_question_mark_mojibake() {
    let broken = parse(
        ["precheck", "write", "r", "t1", "--updated", "42", "--text", "???????123456?????????flag=false??"]
            .map(str::to_owned),
    )
    .unwrap();
    assert!(text_payload(&broken, "t1", Some("r")).unwrap_err().contains("PowerShell编码"));
    let normal = parse(
        [
            "precheck",
            "write",
            "r",
            "t1",
            "--updated",
            "42",
            "--text",
            "结论：已核对日志，偶发占位????不影响正常中文判断。",
        ]
        .map(str::to_owned),
    )
    .unwrap();
    assert!(text_payload(&normal, "t1", Some("r")).is_ok());
}
