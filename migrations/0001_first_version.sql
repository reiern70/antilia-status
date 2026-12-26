-- The tables of the first version. Every time (`_at`) is in milliseconds since the Unix epoch, in UTC; a truth is 0 or 1.
-- Until the first release this file changes in place; after it, each change is a migration of its own.

CREATE TABLE monitor (
    -- AUTOINCREMENT, so that the id of a deleted monitor never names another.
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Grows with each change of the settings: a check begun before a change records nothing after it.
    revision         INTEGER NOT NULL DEFAULT 1,
    name             TEXT    NOT NULL,
    -- The id of its plugin, which may be gone.
    kind             TEXT    NOT NULL,
    -- What the plugin shows for the settings, without a secret.
    address          TEXT    NOT NULL,
    -- A JSON object with what the plugin declares.
    settings         TEXT    NOT NULL,
    interval_s       INTEGER NOT NULL,
    timeout_s        INTEGER NOT NULL,
    paused           INTEGER NOT NULL DEFAULT 0,
    failures_to_open INTEGER NOT NULL,
    -- The secret in the address where its results are reported, NULL when it is asked for them.
    report_key       TEXT    UNIQUE,
    public           INTEGER NOT NULL DEFAULT 0,
    public_name      TEXT    NOT NULL,
    public_group     TEXT    NOT NULL
);

-- What the program knows of a monitor now. Apart from the settings, which only an administrator changes. Every monitor
-- has a row, which is made with it.
CREATE TABLE monitor_state (
    monitor_id      INTEGER PRIMARY KEY REFERENCES monitor (id) ON DELETE CASCADE,
    next_check_at   INTEGER NOT NULL DEFAULT 0,
    failures_in_row INTEGER NOT NULL DEFAULT 0,
    -- The last result, NULL before the first.
    checked_at      INTEGER,
    up              INTEGER,
    millis          INTEGER,
    reason          TEXT,
    -- When something the checks saw ends, as a certificate.
    expires_at      INTEGER,
    -- When the job last reported.
    reported_at     INTEGER,
    -- Why the last check could not be made, which says nothing of the service, and how many in a row could not.
    cannot_check        TEXT,
    cannot_check_in_row INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE check_result (
    id          INTEGER PRIMARY KEY,
    monitor_id  INTEGER NOT NULL REFERENCES monitor (id) ON DELETE CASCADE,
    checked_at  INTEGER NOT NULL,
    up          INTEGER NOT NULL,
    millis      INTEGER,
    status      INTEGER,
    reason      TEXT,
    -- Made during planned maintenance, so its failure is not downtime.
    maintenance INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX check_result_of_monitor ON check_result (monitor_id, checked_at);
CREATE INDEX check_result_by_age ON check_result (checked_at);

-- The results of an hour or of a day, in UTC, which are kept for longer than each result.
CREATE TABLE summary (
    monitor_id  INTEGER NOT NULL REFERENCES monitor (id) ON DELETE CASCADE,
    span        TEXT    NOT NULL CHECK (span IN ('hour', 'day')),
    start_at    INTEGER NOT NULL,
    -- All the checks, those that failed outside maintenance, and all those made during it.
    checks      INTEGER NOT NULL,
    failures    INTEGER NOT NULL,
    maintenance INTEGER NOT NULL,
    -- The response times of the checks that went well: how many, their sum, and their 95th percentile.
    timed       INTEGER NOT NULL,
    millis_sum  INTEGER NOT NULL,
    millis_p95  INTEGER,
    PRIMARY KEY (monitor_id, span, start_at)
) WITHOUT ROWID;

CREATE TABLE incident (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    -- NULL for one opened by hand that is of no one monitor. A deleted monitor takes its incidents with it.
    monitor_id INTEGER REFERENCES monitor (id) ON DELETE CASCADE,
    -- For the public page. The reason, which may name what is private, is for the administrator alone.
    title      TEXT    NOT NULL,
    reason     TEXT,
    by_hand    INTEGER NOT NULL DEFAULT 0,
    public     INTEGER NOT NULL DEFAULT 0,
    opened_at  INTEGER NOT NULL,
    closed_at  INTEGER
);

-- The checks never open a second incident of a monitor.
CREATE UNIQUE INDEX incident_open ON incident (monitor_id) WHERE closed_at IS NULL AND NOT by_hand;
CREATE INDEX incident_by_time ON incident (opened_at);
-- Also for the end of a monitor, which looks for its incidents.
CREATE INDEX incident_of_monitor ON incident (monitor_id, opened_at);

CREATE TABLE incident_note (
    id          INTEGER PRIMARY KEY,
    incident_id INTEGER NOT NULL REFERENCES incident (id) ON DELETE CASCADE,
    written_at  INTEGER NOT NULL,
    text        TEXT    NOT NULL
);

CREATE INDEX incident_note_of_incident ON incident_note (incident_id, written_at);

-- A time in which a monitor could not be checked, for so long that the administrator is told. It is no incident.
CREATE TABLE blind (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    monitor_id INTEGER NOT NULL REFERENCES monitor (id) ON DELETE CASCADE,
    reason     TEXT    NOT NULL,
    began_at   INTEGER NOT NULL,
    ended_at   INTEGER
);

CREATE UNIQUE INDEX blind_now ON blind (monitor_id) WHERE ended_at IS NULL;
-- For the deletion of a monitor, which looks for all of them.
CREATE INDEX blind_of_monitor ON blind (monitor_id);

-- Where alerts go.
CREATE TABLE channel (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    kind    TEXT    NOT NULL CHECK (kind IN ('email', 'webhook')),
    name    TEXT    NOT NULL,
    -- An email address, or a URL.
    target  TEXT    NOT NULL,
    -- What signs a webhook's body.
    secret  TEXT,
    enabled INTEGER NOT NULL DEFAULT 1
);

-- The alerts to send, written with the incident they tell of, so that a restart neither loses nor repeats one.
CREATE TABLE delivery (
    -- AUTOINCREMENT, so that an attempt under way when its alert is deleted never marks another as sent.
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id      INTEGER NOT NULL REFERENCES channel (id) ON DELETE CASCADE,
    -- What it tells of: one of the two.
    incident_id     INTEGER REFERENCES incident (id) ON DELETE CASCADE,
    blind_id        INTEGER REFERENCES blind (id) ON DELETE CASCADE,
    event           TEXT    NOT NULL CHECK (event IN ('opened', 'closed')),
    attempts        INTEGER NOT NULL DEFAULT 0,
    -- NULL once it was sent, or given up.
    next_attempt_at INTEGER,
    sent_at         INTEGER,
    last_error      TEXT,
    CHECK ((incident_id IS NULL) <> (blind_id IS NULL)),
    UNIQUE (channel_id, incident_id, event),
    UNIQUE (channel_id, blind_id, event)
);

-- For the end of an incident, which looks for its alerts.
CREATE INDEX delivery_of_incident ON delivery (incident_id);
CREATE INDEX delivery_of_blind ON delivery (blind_id);
CREATE INDEX delivery_waiting ON delivery (next_attempt_at) WHERE next_attempt_at IS NOT NULL;

CREATE TABLE maintenance (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    title     TEXT    NOT NULL,
    -- The first period, or the only one.
    starts_at INTEGER NOT NULL,
    ends_at   INTEGER NOT NULL,
    repeats   TEXT    NOT NULL CHECK (repeats IN ('never', 'daily', 'weekly', 'monthly')),
    -- The IANA time zone whose clock the repeated periods follow.
    zone      TEXT    NOT NULL DEFAULT 'UTC'
);

CREATE TABLE maintenance_monitor (
    maintenance_id INTEGER NOT NULL REFERENCES maintenance (id) ON DELETE CASCADE,
    monitor_id     INTEGER NOT NULL REFERENCES monitor (id) ON DELETE CASCADE,
    PRIMARY KEY (maintenance_id, monitor_id)
) WITHOUT ROWID;

-- Which maintenances a monitor is in, asked for each of its results.
CREATE INDEX maintenance_monitor_of_monitor ON maintenance_monitor (monitor_id);

CREATE TABLE user (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT    NOT NULL,
    created_at    INTEGER NOT NULL
);

-- Settings changed in the browser, such as the mail server's: a JSON value for each name.
CREATE TABLE setting (
    name  TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
