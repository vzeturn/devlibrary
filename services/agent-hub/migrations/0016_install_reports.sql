-- install.ps1 run reports (RT-3072): one row per run that failed or finished, plus one row per failure fingerprint.
CREATE TABLE install_reports (
  id           TEXT PRIMARY KEY,
  received_at  INTEGER NOT NULL,
  install_id   TEXT NOT NULL,             -- opaque id of the machine's installer (a GUID kept in the data folder)
  outcome      TEXT NOT NULL CHECK (outcome IN ('success', 'failure')),
  step         TEXT NOT NULL,
  exit_code    INTEGER NOT NULL,
  error        TEXT NOT NULL,             -- redacted
  fingerprint  TEXT NOT NULL,             -- '' for a success
  old_version  TEXT NOT NULL,
  new_version  TEXT NOT NULL,
  channel      TEXT NOT NULL,
  target       TEXT NOT NULL,
  os           TEXT NOT NULL,
  ps_version   TEXT NOT NULL,
  tenant_id    TEXT,                      -- from the enrolment code's hash when the code is known
  site_id      TEXT,
  log_tail     TEXT NOT NULL,             -- redacted, the last ~40 lines
  ip_hash      TEXT NOT NULL
);
CREATE INDEX install_reports_time ON install_reports (received_at);
CREATE INDEX install_reports_tenant ON install_reports (tenant_id, received_at);

CREATE TABLE install_failures (
  fingerprint  TEXT PRIMARY KEY,
  step         TEXT NOT NULL,
  error        TEXT NOT NULL,             -- the normalized message
  first_seen   INTEGER NOT NULL,
  last_seen    INTEGER NOT NULL,
  count        INTEGER NOT NULL,
  last_tenant  TEXT,
  last_version TEXT NOT NULL,
  rt_notified_count INTEGER NOT NULL DEFAULT 0  -- count at the last RT filing (0 = never; no RT client in the hub yet)
);

-- Per-IP bucket of the public report endpoint (pruned by the cron).
CREATE TABLE install_report_rate (
  ip_hash TEXT NOT NULL,
  bucket  INTEGER NOT NULL,
  n       INTEGER NOT NULL,
  PRIMARY KEY (ip_hash, bucket)
);
