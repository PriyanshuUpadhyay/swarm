// The version-1 page projection in paperclip-flow/STATE.md, not the state-file types.
export type FlowSnapshot = {
  version: 1;
  now_unix_secs: number;
  day_start_unix_secs: number;
  config: { repo: string; base_branch: string; paperclip_web_url: string } | null;
  stopped: { at_unix_secs: number } | null;
  ignored_while_stopped: number;
  watchdog: {
    last_check_unix_secs: number | null;
    tick_secs: number | null;
    state: "ok" | "stale" | "missing" | "no_data";
  } | null;
  sources: FlowSource[] | null;
  runs: FlowRun[] | null;
  needs: FlowNeed[] | null;
  events: FlowEvent[] | null;
  unavailable: string[];
};

export type FlowSource = {
  name: string;
  state: string;
  since_unix_secs: number | null;
  last_event_unix_secs: number | null;
  last_error: string | null;
};

export type FlowRunState = "working" | "done" | "blocked" | "stopped" | "not_started";

export type FlowRun = {
  run_id: string;
  issue_id: string | null;
  issue_key: string | null;
  issue_title: string | null;
  project_id: string | null;
  repo: string | null;
  base_branch: string | null;
  base_commit: null;
  workspace: string | null;
  start_unix_secs: number;
  cmd_started_unix_secs: number | null;
  deadline_unix_secs: number | null;
  cost_usd: null;
  publish_started_unix_secs: number | null;
  settled: {
    outcome: string;
    cause: string;
    command_result: string;
    publish_result: string | null;
    exit_code: number | null;
    paperclip_status: string | null;
    at_unix_secs: number;
  } | null;
  state: FlowRunState | (string & Record<never, never>);
  paperclip_url: string | null;
};

export type FlowNeed = {
  id: string;
  kind: string;
  issue_id: string;
  run_id: string;
  issue_key: string | null;
  cause: string;
  command_result: string | null;
  exit_code: number | null;
  at_unix_secs: number;
  handled_unix_secs: number | null;
  newer_run_id: string | null;
};

export type FlowEvent = {
  at_unix_secs: number;
  source: string;
  delivery_id: string | null;
  verified: boolean;
  filter: string | null;
  duplicate: boolean;
  item_key: string | null;
  sender: string | null;
  action: string | null;
  result: string;
  routine_run_id: string | null;
  issue_id: string | null;
  error: string | null;
};

export type HandledRequest = { id: string; handled: boolean };

export const isOpenNeed = (need: FlowNeed) => need.handled_unix_secs === null && need.newer_run_id === null;
export const flowCount = (count: number) => count.toLocaleString("en-US");

function sameOrder<T>(a: T[] | null, b: T[] | null, same: (x: T, y: T) => boolean) {
  return a === null || b === null ? a === b : a.length === b.length && a.every((item, i) => same(item, b[i]));
}

export function changesRows(before: FlowSnapshot, after: FlowSnapshot) {
  return !sameOrder(before.runs, after.runs, (a, b) => a.run_id === b.run_id)
    || !sameOrder(before.needs, after.needs, (a, b) => a.id === b.id && isOpenNeed(a) === isOpenNeed(b))
    || !sameOrder(before.events, after.events, (a, b) => a.source === b.source && a.delivery_id === b.delivery_id && a.at_unix_secs === b.at_unix_secs);
}

export function flowNotices(snapshot: FlowSnapshot) {
  const { config, unavailable, watchdog, sources } = snapshot;
  return {
    noConfig: !config && !unavailable.includes("config"),
    local: unavailable.filter((part) => part !== "needs" && part !== "runs" && part !== "events" && !part.startsWith("run:")),
    missingRuns: unavailable.some((part) => part.startsWith("run:")),
    late: watchdog?.state === "stale" || watchdog?.state === "missing" ? watchdog : null,
    down: sources?.filter((source) => source.state === "down" || source.state === "token_refused") ?? [],
  };
}

/** Fields that can change the space taken by the notices or the header. */
export function flowNoticeLayout(snapshot: FlowSnapshot) {
  const { config, stopped, sources } = snapshot;
  const { noConfig, local, missingRuns, late, down } = flowNotices(snapshot);
  return JSON.stringify([
    config?.repo, config?.base_branch, noConfig, local, missingRuns,
    stopped ? (snapshot.events === null ? true : snapshot.ignored_while_stopped) : null,
    late?.state, late?.last_check_unix_secs != null,
    sources?.map((source) => [source.name, source.state]),
    down.map((source) => [source.last_error, source.since_unix_secs !== null]),
  ]);
}
