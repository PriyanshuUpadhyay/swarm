import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { changesLayout, flowBlockers, needActions, paperclipFrameUrl, paperclipTargetUrl, type FlowNeed, type FlowRun, type FlowSnapshot, type FlowSource } from "./flow";

const empty: FlowSnapshot = {
  version: 1, now_unix_secs: 360, day_start_unix_secs: 0, config: null, stopped: null,
  ignored_while_stopped: 0, watchdog: null, sources: [], runs: [], needs: [], events: [], unavailable: [],
  paperclip: { state: "no_data", last_good_read_unix_secs: null, last_error: null }, trees: [],
};

it("holds a source detail change, but not an age update on the same notice", () => {
  const slack: FlowSource = {
    name: "slack", state: "down", since_unix_secs: 300, last_event_unix_secs: null, last_error: "Connection closed",
  };
  const snapshot = { ...empty, sources: [slack] };
  const before = { snapshot, readError: false };
  const aged = { ...before, snapshot: { ...snapshot, now_unix_secs: 480, sources: [{ ...slack, since_unix_secs: 301 }] } };
  const detail = { ...aged, snapshot: { ...aged.snapshot, sources: [{ ...slack, last_error: "Connection refused by the source" }] } };

  expect(changesLayout(before, aged)).toBe(false);
  expect(changesLayout(aged, detail)).toBe(true);
});

it("links an open blocker in Needs you with the task that waits on it", () => {
  const need: FlowNeed = {
    id: "entry", kind: "process_died", issue_id: "blocker", run_id: "old-run", issue_key: "EX-41",
    cause: "Wrapper ended", command_result: null, exit_code: null, at_unix_secs: 340,
    handled_unix_secs: null, newer_run_id: null,
  };
  const blockers = flowBlockers({ ...empty, needs: [need], trees: [{
    parent_issue_id: "lead", issue_key: "EX-40", title: "Repair import", paperclip_url: null,
    lead_result: { kind: "made", tasks: 1, limit: 12, reason: null },
    read_unix_secs: 355, stale: false, truncated: false,
    children: [{ issue_id: "child", issue_key: "EX-42", title: "Check retries", status: "todo",
      blocked_by: [
        { issue_id: "blocker", issue_key: "EX-41", status: "cancelled" },
        { issue_id: "finished", issue_key: "EX-43", status: "done" },
      ], run_id: null, paperclip_url: null }],
  }] });
  expect(blockers.blockedBy.get("child")).toEqual([{ issue_id: "blocker", issue_key: "EX-41", status: "cancelled" }]);
  expect(blockers.needs.has("blocker")).toBe(true);
  expect(blockers.waits.get("blocker")).toEqual(new Set(["child"]));
});

it("offers each Phase 3 answer only where it applies", () => {
  const need = (kind: string, more: Partial<FlowNeed> = {}): FlowNeed => ({
    id: `r1:${kind}`, kind, issue_id: "issue", run_id: "r1", issue_key: "EX-7", cause: "cause",
    command_result: null, exit_code: null, at_unix_secs: 1, handled_unix_secs: null, newer_run_id: null, ...more,
  });
  const working: FlowRun = {
    run_id: "r1", issue_id: "issue", issue_key: "EX-7", issue_title: null, parent_issue_id: null, project_id: null,
    repo: null, base_branch: null, base_commit: null, workspace: null, start_unix_secs: 1, cmd_started_unix_secs: 1,
    deadline_unix_secs: null, cost_usd: null, publish_started_unix_secs: null, settled: null, state: "working", paperclip_url: null,
  };
  const settled: FlowRun = { ...working, state: "stopped", settled: {
    outcome: "stopped", cause: "owner stop", command_result: "killed", publish_result: null, exit_code: null,
    paperclip_status: "blocked", at_unix_secs: 2,
  } };

  expect(needActions(need("ci_change", { held_push: true }))).toEqual(["approve-push", "refuse-push", "handled"]);
  expect(needActions(need("needs_fork", { held_push: true, push: { state: "pushing", at_unix_secs: 1, error: null } }))).toEqual([]);
  expect(needActions(need("no_remote", { held_push: true, push: { state: "failed", at_unix_secs: 1, error: "push failed" } })))
    .toEqual(["approve-push", "refuse-push", "handled"]);
  expect(needActions(need("ask_first"))).toEqual(["ask-approve", "ask-decline"]);
  expect(needActions(need("ask_first", { handled_unix_secs: 2 }))).toEqual([]);
  expect(needActions(need("stopped", { restartable: true }), settled)).toEqual(["start-again", "handled"]);
  expect(needActions(need("failed", { restartable: true }), working)).toEqual(["handled"]);
  expect(needActions(need("cost_limit"), settled)).toEqual(["handled"]);
  expect(needActions(need("stopped", { restartable: true, handled_unix_secs: 2, restarted_issue_key: "EX-8" }), settled)).toEqual([]);
  expect(needActions(need("wake_unknown"))).toEqual(["resolve"]);
  // The server's flag, not the kind, offers a push answer or Start again.
  expect(needActions(need("ci_change"))).toEqual(["handled"]);
  expect(needActions(need("stopped"), settled)).toEqual(["handled"]);
});

it("allows only loopback Paperclip origins in the embedded view", () => {
  expect(paperclipFrameUrl("http://127.0.0.1:3100")).toBe("http://127.0.0.1:3100/");
  expect(paperclipFrameUrl("http://localhost:3100/EX/issues/EX-7")).toBe("http://localhost:3100/EX/issues/EX-7");
  expect(paperclipFrameUrl("https://example.com")).toBeNull();
  expect(paperclipFrameUrl("javascript:alert(1)")).toBeNull();
  expect(paperclipTargetUrl("http://127.0.0.1:3100", "http://127.0.0.1:3100/EX/issues/EX-7")).toBe("http://127.0.0.1:3100/EX/issues/EX-7");
  expect(paperclipTargetUrl("http://127.0.0.1:3100", "http://127.0.0.1:9999/other")).toBe("http://127.0.0.1:3100/");
});

it("allows loopback frames in the built shell CSP", () => {
  const html = readFileSync(new URL("../../index.html", import.meta.url), "utf8");
  const csp = html.match(/http-equiv="Content-Security-Policy"\s+content="([^"]+)"/)?.[1] ?? "";
  const frameSrc = csp
    .split(";")
    .map((directive) => directive.trim())
    .find((directive) => directive.startsWith("frame-src "));
  expect(frameSrc?.split(/\s+/).slice(1)).toEqual([
    "'self'",
    "http://127.0.0.1:*",
    "http://localhost:*",
    "http://[::1]:*",
  ]);
});
