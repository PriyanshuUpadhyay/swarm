CREATE TABLE IF NOT EXISTS threads (
    item_key TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    slack_channel TEXT,
    slack_thread_ts TEXT,
    linear_issue_id TEXT,
    linear_identifier TEXT,
    status TEXT NOT NULL,
    created_unix_secs INTEGER NOT NULL,
    replied_unix_secs INTEGER,
    source_url TEXT,
    github_pr_number INTEGER,
    github_head_oid TEXT,
    draft_pr_url TEXT,
    swarm_start_id TEXT,
    swarm_session_id TEXT,
    swarm_workspace TEXT,
    swarm_role TEXT,
    chat_title TEXT,
    waiting_notified INTEGER NOT NULL DEFAULT 0,
    last_delivered_hash TEXT
);

CREATE INDEX IF NOT EXISTS idx_threads_created ON threads(created_unix_secs DESC);

CREATE TABLE IF NOT EXISTS events (
    event_key TEXT PRIMARY KEY,
    item_key TEXT REFERENCES threads(item_key),
    source TEXT NOT NULL,
    received_unix_secs INTEGER NOT NULL,
    disposition TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_received ON events(received_unix_secs DESC);

CREATE TABLE IF NOT EXISTS lead_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    event_key TEXT UNIQUE NOT NULL,
    source TEXT NOT NULL,
    item_key TEXT NOT NULL,
    title TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    created_unix_secs INTEGER NOT NULL,
    delivered_unix_secs INTEGER
);

CREATE INDEX IF NOT EXISTS idx_lead_queue_status_id ON lead_queue(status, id);

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
