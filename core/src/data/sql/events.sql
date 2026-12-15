CREATE TABLE task_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_ms INTEGER NOT NULL,
    event_type TEXT NOT NULL,
    task_id TEXT NOT NULL,
    task_updated INTEGER NOT NULL,
    actor TEXT NOT NULL,
    client_id TEXT NOT NULL,
    changed_fields_json TEXT NOT NULL,
    meta_json TEXT NOT NULL
) STRICT;
CREATE INDEX task_events_type ON task_events(event_type,seq);
CREATE INDEX task_events_task ON task_events(task_id,seq);
CREATE INDEX task_events_time ON task_events(ts_ms);
DROP INDEX tasks_resume;
CREATE INDEX tasks_resume ON tasks(deferred_until) WHERE deferred_until > 0;
