// Swarm-native Flow wire types (`GET /api/flow`, `GET/POST /api/flow/setup`).

export type FlowConfigSummary = {
  repo: string;
  base_branch: string;
};

export type FlowBridgeState = {
  running: boolean;
  listen_url: string;
};

export type FlowItemStatus =
  | "starting"
  | "open"
  | "waiting"
  | "replied"
  | "done"
  | "skipped"
  | "start_failed"
  | "delivery_failed"
  | "missing"
  | "ended_empty";

export type FlowItem = {
  item_key: string;
  source: string;
  status: FlowItemStatus | (string & {});
  title: string | null;
  swarm_session_id: string | null;
  swarm_workspace: string | null;
  swarm_role: string | null;
  source_url: string | null;
  draft_pr_url: string | null;
  created_unix_secs: number;
  replied_unix_secs: number | null;
};

export type FlowEvent = {
  event_key: string;
  item_key: string | null;
  source: string;
  received_unix_secs: number;
  disposition: string;
  title: string | null;
  delivered_unix_secs: number | null;
};

export type FlowPendingEventStatus = "pending" | "starting" | "failed";

export type FlowPendingEvent = {
  event_key: string;
  item_key: string;
  source: string;
  title: string;
  status: FlowPendingEventStatus | (string & {});
  created_unix_secs: number;
  delivered_unix_secs: number | null;
};

export type FlowSnapshot = {
  version: 2;
  now_unix_secs: number;
  configured: boolean;
  paused: boolean;
  lead_session_id: string | null;
  waiting_total: number;
  config: FlowConfigSummary | null;
  bridge: FlowBridgeState;
  items: FlowItem[];
  pending_events: FlowPendingEvent[];
  events: FlowEvent[];
};

export type SetupRow = {
  id: string;
  title: string;
  state: "ok" | "needs_action" | "waiting";
  detail: string;
  action: { step: string; label: string };
};

export type SetupPrefill = {
  composio_bin: string;
  composio_project: string;
  project_cwd: string;
  repo: string;
  base_branch: string;
  slack_role: string;
  linear_role: string;
  github_role: string;
  slack_enabled: boolean;
  slack_team_id: string;
  slack_workspace_url: string;
  slack_user_id: string;
  slack_mention_names: string;
  slack_draft_dm_channel_id: string;
  slack_ignore_own_messages: boolean;
  github_enabled: boolean;
  github_username: string;
  github_trigger_on_review_requested: boolean;
  github_trigger_on_assigned: boolean;
  github_poll_interval_secs: number;
  linear_enabled: boolean;
  linear_team_id: string;
  linear_label_id: string;
  linear_label_name: string;
  linear_poll_interval_secs: number;
  prompts_dir: string;
};

export type SetupReadResponse = {
  rows: SetupRow[];
  prefill: SetupPrefill;
};

export type SlackDetected = {
  team_id: string;
  workspace_url: string;
  user_id: string;
  mention_name: string;
  draft_dm_channel_id: string;
};

export type SetupStep = { step: string } & Record<string, string | string[] | boolean | number>;

export type FlowStepResult = FlowSnapshot & {
  report?: {
    notice?: string;
    detected?: SlackDetected;
  };
};

export function flowCount(n: number): string {
  return n > 99 ? "99+" : String(n);
}

export function waitingItems(snapshot: FlowSnapshot | null): FlowItem[] {
  return snapshot?.items.filter((item) => item.status === "waiting") ?? [];
}

export function waitingCount(snapshot: FlowSnapshot | null): number | null {
  if (!snapshot) return null;
  return snapshot.waiting_total;
}

export function sourceLabel(source: string): string {
  switch (source) {
    case "slack_mention": return "Slack";
    case "github_pr": return "GitHub PR";
    case "linear": return "Linear";
    default: return source.replaceAll("_", " ");
  }
}

export function shortWorkspace(path: string | null): string | null {
  if (!path) return null;
  const parts = path.split("/").filter(Boolean);
  const wt = parts.lastIndexOf("wt");
  if (wt > 0 && wt < parts.length - 1) return `${parts[wt - 1]}/wt/${parts[wt + 1]}`;
  return parts[parts.length - 1] ?? path;
}

export type FlowGlyphKind = "working" | "blocked" | "done" | "error" | "ended";

export function pendingEvents(snapshot: FlowSnapshot | null): FlowPendingEvent[] {
  return snapshot?.pending_events ?? [];
}

function isPendingDisposition(disposition: string): boolean {
  return disposition === "queued_for_lead" || disposition === "starting_lead" || disposition === "lead_failed";
}

export function completedEvents(snapshot: FlowSnapshot | null): FlowEvent[] {
  if (!snapshot) return [];
  const pendingKeys = new Set(snapshot.pending_events.map((ev) => ev.event_key));
  return snapshot.events.filter((ev) => !pendingKeys.has(ev.event_key) && !isPendingDisposition(ev.disposition));
}

export function pendingStatusMeta(status: FlowPendingEvent["status"]): { status: FlowGlyphKind; label: string } {
  switch (status) {
    case "pending": return { status: "blocked", label: "Queued for Lead" };
    case "starting": return { status: "working", label: "Starting Lead" };
    case "failed": return { status: "error", label: "Delivery failed" };
    default: return { status: "ended", label: status.replaceAll("_", " ") };
  }
}

export function eventStatusMeta(disposition: string): { status: FlowGlyphKind; label: string; detail: string | null } {
  if (disposition.startsWith("lead_skipped:")) {
    const reason = disposition.slice("lead_skipped:".length).trim();
    return { status: "done", label: "Skipped", detail: reason || null };
  }
  switch (disposition) {
    case "queued_for_lead": return { status: "blocked", label: "Queued for Lead", detail: null };
    case "starting_lead": return { status: "working", label: "Starting Lead", detail: null };
    case "sent_to_lead": return { status: "done", label: "Sent to Lead", detail: null };
    case "lead_failed": return { status: "error", label: "Delivery failed", detail: null };
    case "lead_spawned": return { status: "done", label: "Chat spawned", detail: null };
    case "lead_followup": return { status: "done", label: "Follow-up sent", detail: null };
    case "ignored_paused": return { status: "ended", label: "Ignored (paused)", detail: null };
    case "seeded": return { status: "ended", label: "Seeded", detail: null };
    case "intake_failed": return { status: "error", label: "Intake failed", detail: null };
    case "review_chat_starting": return { status: "done", label: "Review started", detail: null };
    default: return { status: "ended", label: disposition.replaceAll("_", " "), detail: null };
  }
}

export type SetupSummary = {
  state: "checking" | "error" | "ready" | "needs_action";
  passCount: number;
  openCount: number;
  total: number;
  failingTitles: string[];
};

export function setupSummary(rows: SetupRow[] | null, notSetUp: boolean, readFailed: boolean): SetupSummary {
  if (!rows) {
    return { state: readFailed ? "error" : "checking", passCount: 0, openCount: 0, total: 0, failingTitles: [] };
  }
  const failing = rows.filter((row) => row.state !== "ok");
  const openCount = failing.length;
  const passCount = rows.length - openCount;
  const ready = openCount === 0 && !notSetUp;
  return {
    state: ready ? "ready" : "needs_action",
    passCount,
    openCount,
    total: rows.length,
    failingTitles: failing.map((row) => row.title.replace(/^\d+\.\s*/, "")),
  };
}
