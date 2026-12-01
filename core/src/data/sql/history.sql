CREATE TABLE task_versions (
    version INTEGER PRIMARY KEY, task_id TEXT NOT NULL, updated INTEGER NOT NULL, at INTEGER NOT NULL,
    UNIQUE (task_id, updated)
) STRICT;
CREATE TABLE task_fields (
    task_id TEXT NOT NULL, field TEXT NOT NULL, version INTEGER NOT NULL REFERENCES task_versions ON DELETE CASCADE,
    base INTEGER NOT NULL, value TEXT NOT NULL, PRIMARY KEY(task_id, field, version)
) STRICT, WITHOUT ROWID;
CREATE INDEX task_fields_base ON task_fields(task_id,field,version) WHERE base=1;
CREATE INDEX task_fields_version ON task_fields(version);
CREATE TABLE audit_refs (
    seq INTEGER NOT NULL REFERENCES task_audit ON DELETE CASCADE, version INTEGER NOT NULL REFERENCES task_versions,
    PRIMARY KEY(seq,version)
) STRICT, WITHOUT ROWID;
CREATE INDEX audit_refs_version ON audit_refs(version);
CREATE VIEW audit_history AS
    SELECT seq, token, time, kind, task_id, detail, change_summary,
           audit_image(before) AS before, audit_image(after) AS after FROM task_audit;

ALTER TABLE schedules RENAME TO old_schedules;
CREATE TABLE schedules (
    id TEXT PRIMARY KEY, title TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', tags TEXT NOT NULL DEFAULT '[]',
    frequency TEXT NOT NULL CHECK(frequency IN ('daily','weekly','monthly')), weekdays TEXT NOT NULL DEFAULT '[]',
    time TEXT NOT NULL, enabled INTEGER NOT NULL, active_from INTEGER NOT NULL, last_generated_on TEXT NOT NULL DEFAULT '',
    created INTEGER NOT NULL, updated INTEGER NOT NULL, month_day INTEGER NOT NULL DEFAULT 1,
    report_period TEXT NOT NULL DEFAULT ''
) STRICT;
INSERT INTO schedules(id,title,description,tags,frequency,weekdays,time,enabled,active_from,last_generated_on,created,updated)
SELECT id,title,description,tags,frequency,weekdays,time,enabled,active_from,last_generated_on,created,updated FROM old_schedules;
DROP TABLE old_schedules;
ALTER TABLE work_days DROP COLUMN morning_claim;
ALTER TABLE work_days DROP COLUMN morning_claimed_at;
ALTER TABLE morning_jobs RENAME TO report_jobs;
ALTER TABLE report_jobs ADD COLUMN source_id TEXT NOT NULL DEFAULT 'legacy';
ALTER TABLE report_jobs ADD COLUMN label TEXT NOT NULL DEFAULT '早报';
ALTER TABLE report_jobs ADD COLUMN since INTEGER NOT NULL DEFAULT 0;
ALTER TABLE report_jobs ADD COLUMN until INTEGER NOT NULL DEFAULT 0;
ALTER TABLE reports ADD COLUMN archive INTEGER GENERATED ALWAYS AS (coalesce(body ->> '$.attempt_id','') <> '') VIRTUAL;
ALTER TABLE reports ADD COLUMN source_id TEXT GENERATED ALWAYS AS (coalesce(body ->> '$.source_id', CASE body ->> '$.label' WHEN '早报' THEN 'legacy' ELSE '' END)) VIRTUAL;
CREATE INDEX reports_catalog ON reports(archive,time DESC,seq DESC);
CREATE TABLE report_rows (
    report_id TEXT NOT NULL REFERENCES reports(id) ON DELETE CASCADE, section TEXT NOT NULL, position INTEGER NOT NULL,
    item TEXT NOT NULL, input TEXT, PRIMARY KEY(report_id,section,position)
) STRICT, WITHOUT ROWID;
CREATE INDEX report_rows_item ON report_rows(item);
CREATE INDEX report_rows_position ON report_rows(report_id,position);
DELETE FROM kv WHERE key='report_cursor';
ALTER TABLE task_tags ADD COLUMN position INTEGER NOT NULL DEFAULT 0;
