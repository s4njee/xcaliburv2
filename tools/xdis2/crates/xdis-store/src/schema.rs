//! `fleet.db`'s migrations. Append; never edit a released one.

pub(crate) const MIGRATIONS: &[&str] = &[
    V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19, V20, V21,
];

/// Version 1: every table of plan.md §4.3. Hosts and staged sources are used from phase 2.
const V1: &str = r#"
CREATE TABLE queues (
    name TEXT PRIMARY KEY,
    priority INTEGER NOT NULL DEFAULT 0,
    weight INTEGER NOT NULL DEFAULT 1 CHECK (weight >= 1),
    open INTEGER NOT NULL DEFAULT 1 CHECK (open >= 1),
    prepare_ahead INTEGER NOT NULL DEFAULT 1 CHECK (prepare_ahead >= 0),
    hosts TEXT,
    profile TEXT
) STRICT;

CREATE TABLE titles (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    queue TEXT NOT NULL REFERENCES queues (name),
    recipe TEXT,
    added_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE jobs (
    id INTEGER PRIMARY KEY,
    title INTEGER NOT NULL REFERENCES titles (id),
    identity TEXT NOT NULL,
    video_key TEXT NOT NULL,
    spec TEXT NOT NULL,
    source BLOB NOT NULL,
    output BLOB NOT NULL,
    xq_id INTEGER,
    state TEXT NOT NULL CHECK (state IN
        ('added', 'preparing', 'ready', 'open', 'muxing', 'published', 'failed', 'stopped', 'withdrawn')),
    error TEXT,
    published_size INTEGER,
    published_xxh3 TEXT,
    added_ms INTEGER NOT NULL,
    started_ms INTEGER,
    ended_ms INTEGER
) STRICT;
CREATE UNIQUE INDEX jobs_live_identity ON jobs (identity) WHERE state != 'withdrawn';
CREATE UNIQUE INDEX jobs_live_output ON jobs (output) WHERE state != 'withdrawn';
CREATE INDEX jobs_state ON jobs (state);

CREATE TABLE tasks (
    id INTEGER PRIMARY KEY,
    job INTEGER NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('index', 'encode', 'audio', 'subs', 'mux')),
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    start_frame INTEGER,
    frames INTEGER,
    state TEXT NOT NULL CHECK (state IN ('planned', 'leased', 'running', 'returned', 'verified', 'failed')),
    host TEXT,
    epoch INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    failure_class TEXT,
    error TEXT,
    started_ms INTEGER,
    ended_ms INTEGER,
    UNIQUE (job, kind, ordinal)
) STRICT;
CREATE INDEX tasks_state ON tasks (state);

CREATE TABLE artifacts (
    task INTEGER PRIMARY KEY REFERENCES tasks (id) ON DELETE CASCADE,
    host TEXT NOT NULL,
    path BLOB NOT NULL,
    size INTEGER NOT NULL,
    xxh3 TEXT NOT NULL,
    at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE hosts (
    name TEXT PRIMARY KEY,
    slots INTEGER NOT NULL CHECK (slots BETWEEN 0 AND 32),
    min_free_mib INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'draining', 'offline')),
    facts TEXT
) STRICT;

CREATE TABLE staged (
    job INTEGER NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    host TEXT NOT NULL,
    source_key TEXT NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (job, host)
) STRICT;

CREATE TABLE intents (
    job INTEGER PRIMARY KEY REFERENCES jobs (id),
    part BLOB NOT NULL,
    target BLOB NOT NULL,
    size INTEGER NOT NULL,
    xxh3 TEXT NOT NULL,
    created_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    job INTEGER,
    body TEXT NOT NULL
) STRICT;
"#;

const V2: &str = r#"
CREATE TABLE source_cache (
    host TEXT NOT NULL REFERENCES hosts (name),
    source_key TEXT NOT NULL,
    path BLOB NOT NULL,
    index_task INTEGER REFERENCES tasks (id) ON DELETE SET NULL,
    PRIMARY KEY (host, source_key)
) STRICT;

CREATE TABLE file_placements (
    job INTEGER PRIMARY KEY REFERENCES jobs (id) ON DELETE CASCADE,
    host TEXT NOT NULL REFERENCES hosts (name)
) STRICT;
"#;

const V3: &str = r#"
ALTER TABLE source_cache ADD COLUMN last_used_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE source_cache ADD COLUMN evicting INTEGER NOT NULL DEFAULT 0 CHECK (evicting IN (0, 1));
UPDATE source_cache SET last_used_ms = COALESCE(
    (SELECT ended_ms FROM tasks WHERE id = source_cache.index_task), 0
);
"#;

const V4: &str = r#"
ALTER TABLE queues ADD COLUMN removed INTEGER NOT NULL DEFAULT 0 CHECK (removed IN (0, 1));
ALTER TABLE jobs ADD COLUMN queue_override TEXT REFERENCES queues (name);
ALTER TABLE jobs ADD COLUMN xq_socket BLOB;
CREATE UNIQUE INDEX jobs_xq_id ON jobs (COALESCE(xq_socket, X''), xq_id) WHERE xq_id IS NOT NULL;

CREATE TABLE queue_submissions (
    key TEXT PRIMARY KEY,
    queue TEXT NOT NULL REFERENCES queues (name),
    request TEXT NOT NULL
) STRICT;
CREATE TABLE queue_submission_jobs (
    submission TEXT NOT NULL REFERENCES queue_submissions (key) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    job INTEGER NOT NULL UNIQUE REFERENCES jobs (id),
    created INTEGER NOT NULL CHECK (created IN (0, 1)),
    PRIMARY KEY (submission, ordinal)
) STRICT;

CREATE TABLE withdrawn_releases (
    job INTEGER NOT NULL REFERENCES jobs (id),
    host TEXT NOT NULL REFERENCES hosts (name),
    PRIMARY KEY (job, host)
) STRICT;
"#;

const V5: &str = r#"
ALTER TABLE withdrawn_releases RENAME TO scratch_releases;
CREATE TABLE mux_placements (
    job INTEGER PRIMARY KEY REFERENCES jobs (id) ON DELETE CASCADE,
    host TEXT NOT NULL REFERENCES hosts (name),
    remote INTEGER NOT NULL CHECK (remote IN (0, 1))
) STRICT;
"#;

const V6: &str = r#"
CREATE TABLE host_outages (
    host TEXT PRIMARY KEY REFERENCES hosts (name),
    since_ms INTEGER NOT NULL,
    notified INTEGER NOT NULL DEFAULT 0 CHECK (notified IN (0, 1))
) STRICT;

CREATE TABLE busy_queues (
    socket BLOB NOT NULL,
    queue TEXT NOT NULL REFERENCES queues (name),
    PRIMARY KEY (socket, queue)
) STRICT;
"#;

const V7: &str = r#"
CREATE TABLE task_capability_failures (
    task INTEGER NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    host TEXT NOT NULL REFERENCES hosts (name),
    error TEXT NOT NULL,
    PRIMARY KEY (task, host)
) STRICT;
"#;

/// `slots` and `min_free_mib` stay the values in force. `file_*` are hosts.toml's values at the
/// last start, NULL until a coordinator that knows about them has started once; the flags say
/// that the value in force is a live change on top of the file.
const V8: &str = r#"
ALTER TABLE hosts ADD COLUMN file_slots INTEGER CHECK (file_slots BETWEEN 0 AND 32);
ALTER TABLE hosts ADD COLUMN file_min_free_mib INTEGER;
ALTER TABLE hosts ADD COLUMN slots_override INTEGER NOT NULL DEFAULT 0 CHECK (slots_override IN (0, 1));
ALTER TABLE hosts ADD COLUMN min_free_override INTEGER NOT NULL DEFAULT 0 CHECK (min_free_override IN (0, 1));
"#;

/// Pieces of sources on the hosts that will encode them (backlog.md G27): checked when they came,
/// and kept across a restart. `whole_only` says why a job's chunks go as whole sources.
const V9: &str = r#"
CREATE TABLE pieces (
    task INTEGER PRIMARY KEY REFERENCES tasks (id) ON DELETE CASCADE,
    host TEXT NOT NULL REFERENCES hosts (name),
    path BLOB NOT NULL,
    fingerprint TEXT NOT NULL
) STRICT;
ALTER TABLE jobs ADD COLUMN whole_only TEXT;
"#;

/// A live change of how a host gets sources (G27.3): 'pieces' or 'whole' on top of hosts.toml,
/// NULL when the file counts.
const V10: &str = r#"
ALTER TABLE hosts ADD COLUMN staging TEXT CHECK (staging IN ('pieces', 'whole'));
"#;

/// More live changes on top of hosts.toml (G12, G14, G15): the cores, as x-hosts' `Choice` writes
/// them, and the priority. A pause has its start, and the time its chunks go back to the pile.
/// `file_settings` is what hosts.toml said at the last start. A timer says when a setting goes
/// back to `value`, the live change of before, or to the file's value if that is NULL.
const V11: &str = r#"
ALTER TABLE hosts ADD COLUMN cores TEXT;
ALTER TABLE hosts ADD COLUMN yield TEXT CHECK (yield IN ('on', 'off'));
ALTER TABLE hosts ADD COLUMN paused_ms INTEGER;
ALTER TABLE hosts ADD COLUMN give_back_ms INTEGER;
ALTER TABLE hosts ADD COLUMN file_settings TEXT;
CREATE TABLE host_timers (
    host TEXT NOT NULL REFERENCES hosts (name),
    setting TEXT NOT NULL,
    until_ms INTEGER NOT NULL,
    value TEXT,
    PRIMARY KEY (host, setting)
) STRICT;
"#;

/// Machines that leave the fleet while others work (G13.4).
const V12: &str = r#"
CREATE TABLE departures (
    host TEXT PRIMARY KEY REFERENCES hosts (name),
    entry TEXT NOT NULL,
    handed_back INTEGER NOT NULL CHECK (handed_back IN (0, 1))
) STRICT;
"#;

/// The last job number in use before a ledger was restored (G23.1): new jobs come after it.
const V13: &str = r#"
CREATE TABLE job_numbers (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    last INTEGER NOT NULL
) STRICT;
"#;

/// A live limit of the copies to and from a host (G25.4), such as `50M`, or `off`.
const V14: &str = r#"
ALTER TABLE hosts ADD COLUMN bandwidth TEXT;
"#;

/// What needs a person now (G23.4).
const V15: &str = r#"
CREATE TABLE concerns (
    key TEXT PRIMARY KEY,
    since_ms INTEGER NOT NULL,
    message TEXT NOT NULL
) STRICT;
"#;

/// What `xdis2 report` needs and nothing else keeps (G24). Events are only the last 10000.
const V16: &str = r#"
CREATE TABLE usage (
    job INTEGER NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    host TEXT NOT NULL,
    what TEXT NOT NULL CHECK (what IN ('in', 'out', 'idle', 'work', 'power')),
    ms INTEGER NOT NULL,
    amount INTEGER NOT NULL,
    PRIMARY KEY (job, host, what)
) STRICT;
CREATE TABLE failures (
    id INTEGER PRIMARY KEY,
    job INTEGER NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    host TEXT,
    at_ms INTEGER NOT NULL,
    class TEXT NOT NULL,
    message TEXT NOT NULL
) STRICT;
CREATE INDEX failures_job ON failures (job);
CREATE TABLE host_changes (
    host TEXT NOT NULL,
    what TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (host, what, at_ms)
) STRICT;
"#;

/// A job that takes the place of a published one (G22.2) shares its output until then. `old_to`
/// is the folder for the old file; none is the trash.
const V17: &str = r#"
ALTER TABLE jobs ADD COLUMN replaces INTEGER REFERENCES jobs (id);
ALTER TABLE jobs ADD COLUMN old_to BLOB;
DROP INDEX jobs_live_output;
CREATE UNIQUE INDEX jobs_live_output ON jobs (output)
    WHERE state != 'withdrawn' AND replaces IS NULL;
CREATE UNIQUE INDEX jobs_replaces ON jobs (replaces)
    WHERE state != 'withdrawn' AND replaces IS NOT NULL;
"#;

/// Subtitle lines that the user has put right, by the source and not by the job (G20.3).
const V18: &str = r#"
CREATE TABLE corrections (
    source TEXT NOT NULL,
    track INTEGER NOT NULL,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    text TEXT NOT NULL,
    PRIMARY KEY (source, track, start_ms)
) STRICT;
"#;

/// The files that `xdis2 watch` has seen (G22.3).
const V19: &str = r#"
CREATE TABLE watched (
    path BLOB PRIMARY KEY,
    size INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    since_ms INTEGER NOT NULL,
    seen TEXT NOT NULL CHECK (seen IN ('new', 'added', 'refused')),
    settings TEXT NOT NULL
) STRICT;
"#;

/// A live limit of the processor in percent (G15.4).
const V20: &str = "ALTER TABLE hosts ADD COLUMN cpu TEXT;";

/// Where the ledger went, or where it came to (G23.2).
const V21: &str = r#"
CREATE TABLE moves (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    token TEXT NOT NULL,
    host TEXT NOT NULL,
    away INTEGER NOT NULL CHECK (away IN (0, 1)),
    at_ms INTEGER NOT NULL,
    -- What xq had to do, as the coordinator's JSON.
    queue TEXT NOT NULL
) STRICT;
"#;
