-- Every time is in milliseconds since the Unix epoch, in UTC.

CREATE TABLE monitor (
    -- AUTOINCREMENT, so that the id of a deleted monitor never names another.
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Grows with each change of the settings: a check begun before a change records nothing after it.
    revision        INTEGER NOT NULL DEFAULT 1,
    name            TEXT    NOT NULL,
    kind            TEXT    NOT NULL CHECK (kind IN ('http', 'tcp')),
    address         TEXT    NOT NULL,
    interval_s      INTEGER NOT NULL,
    timeout_s       INTEGER NOT NULL,
    statuses        TEXT    NOT NULL,
    contains        TEXT    NOT NULL,
    cert_days       INTEGER NOT NULL,
    allow_private   INTEGER NOT NULL,
    paused          INTEGER NOT NULL DEFAULT 0,
    next_check_at   INTEGER NOT NULL DEFAULT 0,
    -- What the last check found, NULL before the first.
    last_check_at   INTEGER,
    last_ok         INTEGER,
    last_millis     INTEGER,
    last_failure    TEXT,
    cert_expires_at INTEGER
);

-- Each check of the last days, for the response times.
CREATE TABLE check_result (
    id         INTEGER PRIMARY KEY,
    monitor_id INTEGER NOT NULL REFERENCES monitor (id) ON DELETE CASCADE,
    at         INTEGER NOT NULL,
    ok         INTEGER NOT NULL,
    millis     INTEGER,
    status     INTEGER,
    failure    TEXT
);

CREATE INDEX check_result_of_monitor ON check_result (monitor_id, at);
CREATE INDEX check_result_at ON check_result (at);

-- The checks of each hour, for the uptime, which are kept for longer.
CREATE TABLE hour_total (
    monitor_id INTEGER NOT NULL REFERENCES monitor (id) ON DELETE CASCADE,
    -- Hours since the Unix epoch.
    hour       INTEGER NOT NULL,
    checks     INTEGER NOT NULL,
    failures   INTEGER NOT NULL,
    PRIMARY KEY (monitor_id, hour)
) WITHOUT ROWID;
