"""Offline Windows acceptance for shishi wait. Run with a staged or debug shishi.exe."""
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

from installer_update import HIDDEN, ROOT, cli, start, stop, wait_for


def launch(root, *args, env=None):
    return subprocess.Popen([str(root / "shishi.exe"), "--root", str(root), "--no-background-jobs", *args],
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            encoding="utf-8", creationflags=HIDDEN, env=env)


def reply(proc, ok=True, timeout=10):
    out, err = proc.communicate(timeout=timeout)
    value = json.loads(out)
    assert (proc.returncode, value["ok"]) == ((0, True) if ok else (1, False)), (value, err)
    return value["data"] if ok else value["error"]


def listening(root, *args):
    proc = launch(root, "wait", *args)
    cursor = root/"data/cli-cursors"/(args[args.index("--cursor")+1]+".json") if "--cursor" in args else None
    wait_for(lambda: proc.poll() is not None or ((cursor is None or cursor.is_file())
             and cli(root, "backend", "status")["active_requests"] >= 1), 6)
    assert proc.poll() is None, proc.communicate()
    return proc


def call(root, method, data, client=None):
    args = ("--client-id", client) if client else ()
    return cli(root, "call", method, *args, data=data)


def create(root, title, client=None):
    return call(root, "edit", {"task": {"title": title, "status": "待处理"}}, client)


def edit(root, task, client=None, changes=(), **fields):
    return call(root, "edit", {"task": {"id": task["id"], "updated": task["updated"], **fields}, "changes": list(changes)}, client)


def ids(result):
    return [e["task_id"] for e in result["events"]]


def exercise(root):
    cursor_dir = root / "data/cli-cursors"
    proc = listening(root, "--cursor", "first", "--debounce", "0", "--timeout", "20")
    stamp = time.monotonic()
    task = create(root, "first")
    first = reply(proc)
    assert time.monotonic() - stamp < 2
    assert not first["timed_out"] and ids(first) == [task["id"]]
    row = first["events"][0]
    assert row["event_types"] == ["task.created"] and row["task"]["focus"] == "待处理"
    assert row["task"]["updated"] == task["updated"]
    saved = (cursor_dir / "first.json").read_bytes()
    assert json.loads(saved)["cursor"] == first["cursor"]
    stamp = time.monotonic()
    empty = cli(root, "wait", "--cursor", "first", "--timeout", "2")
    assert 1.9 <= time.monotonic() - stamp < 5 and empty["timed_out"] and not empty["events"]
    assert (cursor_dir / "first.json").read_bytes() == saved
    print("TC-01/02 wake, snapshot, persisted cursor and idle timeout", flush=True)

    proc = listening(root, "--debounce", "1", "--timeout", "12")
    task = edit(root, task, title="second title")
    task = edit(root, task, description="new text")
    task = edit(root, task, changes=[{"field":"evidence.direct","op":"add","value":["fixture-message"]}])
    stamp = time.monotonic()
    data = reply(proc)
    assert time.monotonic()-stamp >= .8 and ids(data) == [task["id"]]
    row = data["events"][0]
    assert set(row["event_types"]) == {"task.updated","task.description_changed","task.evidence_added"}
    assert {"description","title","evidence.direct"} <= set(row["changed_fields"])
    assert row["task"]["updated"] == task["updated"] and row["task"]["evidence"]["direct"] == ["fixture-message"]
    print("TC-03 coalesced latest task, text and evidence", flush=True)

    proc = listening(root, "--ignore-client", "self", "--debounce", "0", "--timeout", "10")
    task = edit(root, task, "self", title="own write")
    other = create(root, "other", "duty")
    filtered = reply(proc)
    assert ids(filtered) == [other["id"]] and filtered["events"][0]["client_ids"] == ["duty"]
    assert not call(root, "events_query", {"after":filtered["cursor"]})["events"]
    proc = listening(root, "--ignore-client", "self", "--debounce", ".5", "--timeout", "10")
    task = edit(root, task, "self", title="only mine")
    task = edit(root, task, description="another user's question")
    mixed = reply(proc)["events"]
    assert len(mixed) == 1 and mixed[0]["task_id"] == task["id"]
    assert mixed[0]["client_ids"] == [] and mixed[0]["event_types"] == ["task.description_changed"]
    assert "title" not in mixed[0]["changed_fields"]
    print("TC-04/05 excluded origin, including interleaved edits to one task", flush=True)

    proc = listening(root, "--focus", "待处理", "--debounce", ".5", "--timeout", "2")
    closing = create(root, "closing")
    call(root, "action", {"id":closing["id"],"updated":closing["updated"],"action":"done"})
    closed = reply(proc)
    assert closed["timed_out"] and not closed["events"]
    proc = listening(root, "--events", "created,description_changed", "--debounce", "0", "--timeout", "10")
    task = edit(root, task, title="cosmetic")
    task = edit(root, task, description="follow-up")
    row = reply(proc)["events"][0]
    assert row["event_types"] == ["task.description_changed"]
    print("TC-06/07 current focus and event type filtering", flush=True)

    cursor = call(root, "events_query", {})["cursor"]
    task = edit(root, task, description="still being edited")
    options = ("--cursor","debounce","--debounce","10","--max-debounce","2")
    short = cli(root, "wait", *options, "--after",str(cursor),"--timeout","1")
    assert short["timed_out"] and not short["events"] and short["cursor"] == cursor
    task = edit(root, task, description="last draft")
    stamp = time.monotonic()
    capped = cli(root, "wait", *options, "--timeout","5")
    assert time.monotonic()-stamp < 1.8 and ids(capped) == [task["id"]]
    assert capped["events"][0]["task"]["description"] == "last draft"
    print("Debounce: short timeout preserves unquiet data and the original maximum deadline", flush=True)

    now = datetime.now(timezone(timedelta(hours=8)))
    opening = now - timedelta(hours=1)
    call(root, "settings_patch", {"work_start":opening.strftime("%H:%M"),"work_end":(now+timedelta(hours=1)).strftime("%H:%M")})
    day = opening.date()
    call(root, "work_state", {"date":str(day),"kind":"holiday"})
    call(root, "work_state", {"date":str(day+timedelta(days=1)),"kind":"workday"})
    proc = listening(root, "--cursor", "shift", "--work-hours-only", "--timeout", "2")
    baseline = (cursor_dir / "shift.json").read_bytes()
    night = create(root, "outside work")
    outside = reply(proc)
    assert outside["outside_work_hours"] and outside["timed_out"] and not outside["events"]
    assert outside["next_work_at"].startswith(str(day+timedelta(days=1))) and outside["next_work_at"].endswith("+08:00")
    assert (cursor_dir / "shift.json").read_bytes() == baseline
    stock = call(root, "events_query", {"work_hours_only": True, "include_existing": True, "limit": 1})
    assert stock["outside_work_hours"] and stock["backfill"]["after_number"] == 0
    stamp = time.monotonic()
    fast_off = cli(root, "wait", "--cursor", "shift", "--stop-outside-work-hours", "--timeout", "30")
    assert time.monotonic() - stamp < 2 and fast_off["outside_work_hours"] and not fast_off["timed_out"]
    assert (cursor_dir / "shift.json").read_bytes() == baseline
    proc = listening(root, "--cursor", "shift", "--work-hours-only", "--timeout", "10", "--debounce", "0")
    call(root, "work_state", {"date":str(day),"kind":"workday"})
    data = reply(proc)
    assert ids(data) == [night["id"]] and data["previous_cursor"] == json.loads(baseline)["cursor"]
    stock_page = call(root, "events_query", {"after": stock["cursor"], "backfill": stock["backfill"], "limit": 1})
    assert stock_page["events"][0]["event_types"] == ["task.existing"] and stock_page["has_more"]
    print("TC-08 off-shift initialization, unchanged cursor and live reopening", flush=True)

    proc = listening(root, "--timeout", "1", "--debounce", "0")
    invalid = {"task":{"id":task["id"],"updated":0,"description":"stale"}}
    err = reply(launch(root, "call", "edit", "--params", json.dumps(invalid)), ok=False)
    assert "更新" in err
    rollback = reply(proc)
    assert rollback["timed_out"] and not rollback["events"] and rollback["previous_cursor"] == rollback["cursor"]
    print("TC-09 stale write produces no notification", flush=True)

    before = call(root, "events_query", {})["cursor"]
    args = ["call", "edit", "--params", json.dumps({"task":{"title":"environment client","status":"待处理"}})]
    env = dict(os.environ, SHISHI_CLIENT_ID="from-env")
    reply(launch(root, *args, env=env))
    reply(launch(root, *args, "--client-id", "explicit", env=env))
    source = call(root, "events_query", {"after":before,"only_actor":["cli"],"ignore_client":["explicit"],"no_task_snapshot":True})
    assert len(source["events"]) == 1 and source["events"][0]["client_ids"] == ["from-env"] and "task" not in source["events"][0]
    assert "client_id" in reply(launch(root, *args, "--client-id", "invalid/id"), ok=False)
    assert not call(root, "events_query", {"after":before,"ignore_actor":["cli"]})["events"]
    proc = listening(root, "--cursor", "stop", "--timeout", "0")
    stopped_cursor = (cursor_dir / "stop.json").read_bytes()
    stamp = time.monotonic()
    cli(root, "backend", "stop")
    ending = reply(proc, timeout=3)
    assert time.monotonic()-stamp < 2 and ending["backend_stopping"] and not ending["timed_out"]
    assert not ending["events"] and (cursor_dir / "stop.json").read_bytes() == stopped_cursor
    print("TC-10 clean shutdown of infinite wait and client identity precedence", flush=True)

    wait_for(lambda: not cli(root, "backend", "status")["running"], 15)
    start(root)
    one, two = create(root, "restarted-1"), create(root, "restarted-2")
    restored = cli(root, "wait", "--cursor", "stop", "--debounce", "0")
    assert ids(restored) == [one["id"],two["id"]]
    for name in ("../evil","CON","a/b"):
        assert "游标" in reply(launch(root, "wait", "--cursor", name), ok=False)
    assert not (root/"data/evil.json").exists()
    print("TC-11/12 restart and isolated cursor paths", flush=True)

    call(root, "work_state", {"date":str(day),"kind":"holiday"})
    waiting = cli(root, "wait", "--cursor", "incremental", "--work-hours-only", "--timeout", "1")
    assert waiting["outside_work_hours"] and waiting["timed_out"]
    backlog = [create(root, f"batch-{n}")["id"] for n in range(103)]
    call(root, "work_state", {"date":str(day),"kind":"workday"})
    options = ("--limit","100","--debounce","0","--no-task-snapshot","--work-hours-only")
    page1 = cli(root,"wait","--cursor","incremental",*options)
    assert page1["previous_cursor"] == waiting["cursor"]
    assert ids(page1) == backlog[:100] and page1["has_more"] and page1["cursor"] < page1["through"]
    stock = cli(root,"wait","--cursor","initial","--include-existing",*options)
    assert stock["has_more"] and len(ids(stock)) == 100
    assert all(row["event_types"] == ["task.existing"] for row in stock["events"])
    extra = create(root, "arrived between pages")
    stop(root)
    start(root)
    page2 = cli(root,"wait","--cursor","incremental",*options)
    assert ids(page2) == backlog[100:] and not page2["has_more"] and page2["cursor"] == page1["through"]
    assert ids(cli(root,"wait","--cursor","incremental",*options)) == [extra["id"]]
    stock2 = cli(root,"wait","--cursor","initial","--include-existing",*options)
    all_stock = ids(stock) + ids(stock2)
    expected = cli(root,"tasks","list","--params",json.dumps({"focus":"待处理","limit":100}))["total"]
    assert not stock2["has_more"] and len(set(all_stock)) == len(all_stock) == expected-1
    assert set(backlog) <= set(all_stock) and extra["id"] not in all_stock
    assert ids(cli(root,"wait","--cursor","initial",*options)) == [extra["id"]]
    print("Pagination: 103 off-shift tasks, existing tasks, interleaved new task and restart", flush=True)

    clients = [listening(root, "--cursor", "exclusive", "--timeout", "0")]
    clients.extend(launch(root, "wait", "--timeout", "0") for _ in range(31))
    try:
        wait_for(lambda: cli(root,"backend","status")["active_requests"] == 32, 10)
        assert reply(launch(root,"wait","--timeout","1"),ok=False) == "events_wait_busy"
        assert "独占" in reply(launch(root,"wait","--cursor","exclusive","--timeout","1"),ok=False)
        clients[0].kill()
        clients[0].wait(timeout=5)
        wait_for(lambda: cli(root,"backend","status")["active_requests"] == 31, 5)
        clients.append(launch(root,"wait","--cursor","exclusive","--timeout","10","--debounce","0"))
        wait_for(lambda: cli(root,"backend","status")["active_requests"] == 32, 5)
        released = create(root, "capacity")
        for proc in clients[1:]:
            assert ids(reply(proc)) == [released["id"]]
    finally:
        for proc in clients:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
    print("Capacity: 32 waits, explicit overflow, disconnected client releases its slot", flush=True)

    note_file = root / "note.md"
    note_file.write_text("初版结论\n- 要点1", encoding="utf-8")
    sec_task = create(root, "section target")
    s1 = cli(root, "tasks", "section", sec_task["id"], "--key", "review", "--updated", str(sec_task["updated"]),
             "--client-id", "bot", "--input", str(note_file))
    assert "<!-- review:start -->\n初版结论\n- 要点1\n<!-- review:end -->" in s1["description"]
    s2 = cli(root, "tasks", "section", sec_task["id"], "--key", "review", "--updated", str(s1["updated"]),
             "--client-id", "bot", "--text", "第二版结论")
    assert s2["description"] == "<!-- review:start -->\n第二版结论\n<!-- review:end -->"
    same = cli(root, "tasks", "section", sec_task["id"], "--key", "review", "--updated", str(s2["updated"]),
               "--client-id", "bot", "--text", "第二版结论")
    assert same["updated"] == s2["updated"]
    after_sec = call(root, "events_query", {})["cursor"]
    cli(root, "tasks", "section", sec_task["id"], "--key", "review", "--updated", str(s2["updated"]),
        "--client-id", "bot", "--text", "第三版")
    assert not call(root, "events_query", {"after": after_sec, "ignore_client": ["bot"]})["events"]

    sched_task = create(root, "daily patrol")
    with sqlite3.connect(root / "data/shishi.db") as conn:
        conn.execute("UPDATE tasks SET schedule_id='sched-patrol' WHERE id=?", (sched_task["id"],))
        conn.commit()
    kept_ids = []
    while True:
        page = cli(root, "wait", "--cursor", "no-sched", "--include-existing", "--ignore-schedule", "sched-patrol",
                   "--limit", "100", "--debounce", "0", "--no-task-snapshot")
        kept_ids.extend(ids(page))
        if not page["has_more"]:
            break
    assert sched_task["id"] not in kept_ids and sec_task["id"] in kept_ids
    wait_sched = listening(root, "--cursor", "no-sched", "--ignore-schedule", "sched-patrol", "--debounce", "0", "--timeout", "10")
    edit(root, sched_task, description="patrol updated")
    live_plain = create(root, "live plain")
    assert ids(reply(wait_sched)) == [live_plain["id"]]
    assert "state" in reply(launch(root, "call", "config"), ok=False)
    print("Section, IgnoreSchedule & ConfigGuard: passed", flush=True)

    start_run = launch(root, "precheck", "begin")
    run_id, err = start_run.communicate(timeout=10)
    assert start_run.returncode == 0, err
    run_id = run_id.strip()
    assert "已有预研" in reply(launch(root, "precheck", "begin"), ok=False)
    watch = ("--precheck", run_id, "--cursor", "precheck-test", "--ignore-client", "shishi-precheck",
             "--events", "created,description_changed", "--debounce", "0", "--timeout", "20")
    rejected = cli(root, "wait", *watch, "--thread-id", "wrong-session")
    assert rejected["precheck_stopped"] and "暂停" in rejected["instruction"]
    proc = listening(root, *watch)
    task = create(root, "synthetic review")
    first = reply(proc)
    assert ids(first) == [task["id"]]
    change = ("precheck", "write", run_id, task["id"], "--client-id", "shishi-precheck", "--text", "核实交付时间")
    updated = cli(root, *change, "--updated", str(task["updated"]))
    assert updated["description"] == task["description"] and updated["ai_precheck"] == "核实交付时间"
    assert cli(root, "tasks", "get", task["id"])["ai_precheck"] == "核实交付时间"
    assert call(root, "tasks_query", {"query": "核实交付时间"})["items"][0]["id"] == task["id"]
    row, = call(root, "events_query", {"after": first["cursor"]})["events"]
    assert row["event_types"] == ["task.updated"] and row["changed_fields"] == ["ai_precheck"]
    history = call(root, "task_changes", {"id": task["id"]})["rows"][0]
    assert history["kind"] == "ai_precheck" and history["before"]["ai_precheck"] == ""
    assert history["after"]["ai_precheck"] == updated["ai_precheck"]
    updated = edit(root, updated, description="人工新正文", ai_precheck="普通编辑不可覆盖")
    assert updated["ai_precheck"] == "核实交付时间" and updated["description"] == "人工新正文"
    assert ids(cli(root, "wait", *watch)) == [task["id"]]
    proc = listening(root, *watch)
    assert call(root, "precheck_prepare", {})["status"]["waiting"]
    call(root, "precheck_stop", {})
    pause = reply(proc)
    assert pause["precheck_stopped"] and "暂停" in pause["instruction"]
    assert "已结束" in reply(launch(root, *change, "--updated", str(updated["updated"])), ok=False)
    assert call(root, "precheck_prepare", {})["status"] is None
    print("Precheck: exclusive listener, independent write, history, stop and stale run rejection", flush=True)


def main():
    exe = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="task-events-", dir=ROOT/"build", ignore_cleanup_errors=True) as directory:
        root = Path(directory)
        shutil.copy2(exe,root/"shishi.exe")
        loader = exe.with_name("WebView2Loader.dll")
        shutil.copy2(loader if loader.is_file() else ROOT/"build/stage/WebView2Loader.dll",root/"WebView2Loader.dll")
        try:
            start(root)
            stop(root)
            with sqlite3.connect(root/"data/shishi.db") as db:
                db.execute("""INSERT INTO messages(id,source_id,external_id,chat,time,inserted_at,updated_at,
                    withdrawn,content_hash,source_name,sender,"group",text,payload)
                    VALUES('fixture-message','fixture','1','fixture',1,1,1,0,'test','fixture','','','synthetic','{}')""")
            start(root)
            exercise(root)
        finally:
            if cli(root, "backend", "status")["running"]:
                stop(root)


if __name__ == "__main__":
    main()
