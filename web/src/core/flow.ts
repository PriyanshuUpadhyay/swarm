// Swarm-native Flow wire types (`GET /api/flow`, `GET/POST /api/flow/setup`).

export type FlowRoles = {
  slack_mention: string;
  linear: string;
  github_pr: string;
};

export type FlowConfigSummary = {
  project_cwd: string;
  repo: string;
  base_branch: string;
  composio_project: string;
  slack_enabled: boolean;
  github_enabled: boolean;
  linear_enabled: boolean;
  roles: FlowRoles;
};

export type FlowBridgeState = {
  running: boolean;
  listener_running: boolean;
  listen_url: string;
};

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
  config: FlowConfigSummary | null;
  bridge: FlowBridgeState;
  items: FlowItem[];
  events: FlowEvent[];
};

export type SetupRow = {
  id: string;
  state: "ok" | "needs_action" | "waiting" | "down";
  detail: string;
  action: { step: string; label: string } | null;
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
  linear_enabled: boolean;
  linear_team_id: string;
  linear_label_id: string;
  linear_label_name: string;
  prompts_dir: string;
  configured: boolean;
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

export function waitingCount(snapshot: FlowSnapshot | null): number | null {
  if (!snapshot) return null;
  return snapshot.items.filter((item) => item.status === "waiting").length;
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

/** Allow only http/https URLs for external links in Flow rows. */
export function safeHref(url: string | null | undefined): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    return parsed.protocol === "https:" || parsed.protocol === "http:" ? parsed.toString() : null;
  } catch {
    return null;
  }
}
