CREATE TABLE IF NOT EXISTS threads (
    item_key TEXT PRIMARY KEY,
    source TEXT NOT NULL,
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
    delivery_scope TEXT,
    last_delivered_hash TEXT
);

CREATE INDEX IF NOT EXISTS idx_threads_created ON threads(created_unix_secs DESC);
CREATE INDEX IF NOT EXISTS idx_threads_session ON threads(swarm_session_id);
CREATE INDEX IF NOT EXISTS idx_threads_active
ON threads(status, created_unix_secs DESC)
WHERE status != 'seeded';

CREATE TABLE IF NOT EXISTS thread_links (
    link_key TEXT NOT NULL,
    item_key TEXT NOT NULL REFERENCES threads(item_key),
    PRIMARY KEY (link_key, item_key)
);

CREATE INDEX IF NOT EXISTS idx_thread_links_item ON thread_links(item_key);

CREATE TABLE IF NOT EXISTS events (
    event_key TEXT PRIMARY KEY,
    item_key TEXT REFERENCES threads(item_key),
    source TEXT NOT NULL,
    received_unix_secs INTEGER NOT NULL,
    disposition TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_received ON events(received_unix_secs DESC);
CREATE INDEX IF NOT EXISTS idx_events_item_key ON events(item_key);

CREATE TABLE IF NOT EXISTS dispatch_queue (
    item_key TEXT NOT NULL,
    event_key TEXT PRIMARY KEY NOT NULL,
    source TEXT NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    payload_json TEXT NOT NULL,
    first_seen_unix_secs INTEGER NOT NULL,
    updated_unix_secs INTEGER NOT NULL,
    ready_after_unix_secs INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_dispatch_queue_ready
ON dispatch_queue(status, ready_after_unix_secs ASC, first_seen_unix_secs ASC);

CREATE INDEX IF NOT EXISTS idx_dispatch_queue_item ON dispatch_queue(item_key, status, first_seen_unix_secs);
CREATE INDEX IF NOT EXISTS idx_dispatch_queue_holds_page
ON dispatch_queue((status = 'uncertain') DESC, ready_after_unix_secs, first_seen_unix_secs);

CREATE INDEX IF NOT EXISTS idx_dispatch_queue_arrival
ON dispatch_queue(status, first_seen_unix_secs);

CREATE TABLE IF NOT EXISTS dispatch_attempts (
    event_key TEXT PRIMARY KEY NOT NULL REFERENCES dispatch_queue(event_key) ON DELETE CASCADE,
    failures INTEGER NOT NULL DEFAULT 0,
    resume_item_key TEXT REFERENCES threads(item_key),
    resume_accepted INTEGER NOT NULL DEFAULT 0
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_dispatch_attempts_resume ON dispatch_attempts(resume_item_key);

CREATE TABLE IF NOT EXISTS dispatch_archive (
    event_key TEXT PRIMARY KEY NOT NULL REFERENCES events(event_key) ON DELETE CASCADE,
    item_key TEXT NOT NULL,
    source TEXT NOT NULL,
    title TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    archived_unix_secs INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_dispatch_archive_item
ON dispatch_archive(item_key, archived_unix_secs DESC);

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
