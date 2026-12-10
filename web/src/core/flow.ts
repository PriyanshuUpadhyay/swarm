// Swarm-native Flow wire types (`GET /api/flow`, `GET/POST /api/flow/setup`).

export type FlowConfigSummary = {
  repo: string;
  base_branch: string;
};

export type FlowBridgeState = {
  running: boolean;
  listen_url: string;
};

export const FLOW_ITEM_STATUSES = [
  "starting",
  "open",
  "waiting",
  "replied",
  "done",
  "skipped",
  "start_failed",
  "delivery_failed",
  "missing",
  "ended_empty",
] as const;

export type FlowItemStatus = (typeof FLOW_ITEM_STATUSES)[number];

export type FlowItem = {
  item_key: string;
  source: string;
  status: string;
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
