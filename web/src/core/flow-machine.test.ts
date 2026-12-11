import { describe, expect, it } from "vitest";
import type { Snapshot } from "./api";
import type { FlowEvent, FlowItem, FlowSnapshot } from "./flow";
import {
  buildFlowMachine,
  filterDecisionRows,
  itemKeyOfEvent,
  queueSummaryBox,
  type DecisionMachineRow,
} from "./flow-machine";

const NOW = 1_700_000_500;

function makeItem(overrides: Partial<FlowItem> & Pick<FlowItem, "item_key" | "source" | "status">): FlowItem {
  return {
    title: overrides.item_key,
    swarm_session_id: null,
    swarm_workspace: null,
    swarm_role: "chat",
    source_url: null,
    draft_pr_url: null,
    created_unix_secs: NOW - 100,
    replied_unix_secs: null,
    ...overrides,
  };
}

function sampleEvents(): FlowEvent[] {
  return [
    { event_key: "lead_followup:github_pr:2527:sess-252:2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 100, disposition: "lead_followup", title: null },
    { event_key: "lead_spawn:github_pr:2527:start-1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 400, disposition: "lead_spawned", title: null },
    { event_key: "lead_notify_dm:slack_mention:C4:81:1700000300", item_key: null, source: "slack_mention", received_unix_secs: NOW - 200, disposition: "lead_notified_dm", title: "Slack #ops: deploy ready?" },
    { event_key: "lead_skip:slack_mention:C9:12@1700000260", item_key: null, source: "slack_mention", received_unix_secs: NOW - 240, disposition: "lead_skipped: FYI chatter", title: "Slack #general: thanks!" },
    { event_key: "linear:iss-421", item_key: null, source: "linear", received_unix_secs: NOW - 40, disposition: "intake_failed", title: "[THI-421] Linear intake failed" },
    { event_key: "linear:iss-422", item_key: null, source: "linear", received_unix_secs: NOW - 45, disposition: "lead_failed", title: "[THI-422] Lead start failed" },
    { event_key: "gh-seed-2510", item_key: "github_pr:2510", source: "github_pr", received_unix_secs: NOW - 450, disposition: "seeded", title: "PR #2510 seeded" },
  ];
}

function richFlowSnapshot(): FlowSnapshot {
  return {
    version: 2,
    now_unix_secs: NOW,
    configured: true,
    paused: false,
    lead_session_id: "lead-sess-1",
    waiting_total: 1,
    pending_total: 1,
    sent_total: 1,
    config: { repo: "acme/demo", base_branch: "develop" },
    bridge: { running: true, listen_url: "http://127.0.0.1:39015" },
    pending_events: [{ event_key: "slack_mention:C1:100", item_key: "slack_mention:C1:100", source: "slack_mention", title: "Slack #eng: bound undated notes?", status: "pending", created_unix_secs: NOW - 20 }],
    sent_events: [{ event_key: "linear:iss-418:1", item_key: "linear:iss-418", source: "linear", title: "[THI-418] Add retry budget", status: "delivered", created_unix_secs: NOW - 60, delivered_unix_secs: NOW - 50 }],
    items: [
      makeItem({ item_key: "github_pr:2532", source: "github_pr", status: "starting", title: "Review PR #2532", source_url: "https://github.com/acme/demo/pull/2532", created_unix_secs: NOW - 70 }),
      makeItem({ item_key: "github_pr:2527", source: "github_pr", status: "open", title: "Review PR #2527", swarm_session_id: "sess-2527", swarm_workspace: "/tmp/work/demo/wt/feat-artifact-pics", source_url: "https://github.com/acme/demo/pull/2527", created_unix_secs: NOW - 100 }),
      makeItem({ item_key: "slack_mention:C1:90", source: "slack_mention", status: "waiting", title: "Slack #eng: undated fallback", swarm_session_id: "sess-wait", swarm_workspace: "/tmp/work/demo/wt/mcp-undated", created_unix_secs: NOW - 150 }),
      makeItem({ item_key: "slack_mention:C2:50", source: "slack_mention", status: "skipped", title: "Slack #design: check typo", swarm_session_id: "sess-chair-skip", swarm_workspace: "/tmp/work/demo/wt/check-copy", created_unix_secs: NOW - 250, replied_unix_secs: NOW - 220 }),
      makeItem({ item_key: "github_pr:2522", source: "github_pr", status: "done", title: "Review PR #2522", swarm_session_id: "sess-done", swarm_workspace: "/tmp/work/demo/wt/refactor-cal", created_unix_secs: NOW - 300, replied_unix_secs: NOW - 280 }),
      makeItem({ item_key: "github_pr:2519", source: "github_pr", status: "delivery_failed", title: "Review PR #2519", swarm_session_id: "sess-deliv-fail", swarm_workspace: "/tmp/work/demo/wt/feat-people", created_unix_secs: NOW - 400, replied_unix_secs: NOW - 350 }),
    ],
    events: sampleEvents(),
  };
}

function swarmSnapshot(): Snapshot {
  return {
    version: 1,
    sessions: [{ id: "sess-2527", cwd: "/tmp/work/demo/wt/feat-artifact-pics", created_at: NOW - 400, chair_provider: "claude", adapter: "pty", project: "demo", workspace: "/tmp/work/demo/wt/feat-artifact-pics" }],
    agents: {
      "sess-2527": [
        { id: "orchestrator", role: "chat", state: "done", alive: true, pane: "pty:0" },
        { id: "checker-tests", role: "worker", state: "done", alive: false, pane: null },
        { id: "reviewer-diff", role: "worker", state: "working", alive: true, pane: "pty:2" },
        { id: "worker-err", role: "worker", state: "error", alive: false, pane: null },
        { id: "worker-perm", role: "worker", state: "blocked", alive: true, pane: "pty:4" },
      ],
    },
  };
}

function rowByKey(rows: readonly DecisionMachineRow[], key: string): DecisionMachineRow {
  const row = rows.find((r) => r.itemKey === key);
  if (!row) throw new Error(`missing row ${key}`);
  return row;
}

describe("Flow state-machine model", () => {
  it("parses item keys from FK-null Lead skip, Notify DM, and follow-up event keys", () => {
    expect(itemKeyOfEvent({ event_key: "lead_skip:slack_mention:C9:12", item_key: null, source: "slack_mention", received_unix_secs: 1, disposition: "lead_skipped: FYI", title: null })).toBe("slack_mention:C9:12");
    expect(itemKeyOfEvent({ event_key: "lead_skip:slack_mention:C9:12@1700000260", item_key: null, source: "slack_mention", received_unix_secs: 1, disposition: "lead_skipped: FYI", title: null })).toBe("slack_mention:C9:12");
    expect(itemKeyOfEvent({ event_key: "lead_notify_dm:slack_mention:C4:81:1700000300", item_key: null, source: "slack_mention", received_unix_secs: 1, disposition: "lead_notified_dm", title: null })).toBe("slack_mention:C4:81");
    expect(itemKeyOfEvent({ event_key: "lead_followup:slack_mention:C1:1:2:sess1234:99", item_key: null, source: "slack_mention", received_unix_secs: 1, disposition: "lead_followup", title: null })).toBe("slack_mention:C1:1:2");
  });

  it("derives pending/sent rows, pre-Lead exits, 5-step tracks, worker ordering, and holding workers", () => {
    const model = buildFlowMachine(richFlowSnapshot(), swarmSnapshot());

    expect(model.pendingRows).toHaveLength(2);
    expect(model.pendingRows[0]).toMatchObject({ kind: "pending", badge: "Queued for Lead", track: ["done", "waiting", "todo", "todo", "todo"] });
    expect(model.pendingRows[1]).toMatchObject({ kind: "sent", badge: "Sent to Lead", track: ["done", "working", "todo", "todo", "todo"] });
    expect(model.preLeadExits.map((e) => e.badge)).toEqual(["Intake failed", "Lead failed", "Seeded"]);
    expect(model.preLeadExits[1].track).toEqual(["done", "failed", "todo", "todo", "todo"]);
    expect(model.counts).toMatchObject({ all: 8, active: 2, needsInput: 1, failed: 1, skipped: 2 });

    const pr2527 = rowByKey(model.decisionRows, "github_pr:2527");
    expect(pr2527.badge).toBe("Follow-up");
    expect(pr2527.eventCount).toBe(2);
    expect(pr2527.linkedEvents.map((e) => e.disposition)).toEqual(["lead_spawned", "lead_followup"]);
    expect(pr2527.workers.map((w) => w.id)).toEqual(["worker-err", "worker-perm", "reviewer-diff", "checker-tests"]);
    expect(pr2527.holdingWorkers.map((w) => w.id)).toEqual(["worker-perm", "reviewer-diff"]);

    expect(rowByKey(model.decisionRows, "github_pr:2532")).toMatchObject({ badge: "Starting", sessionId: null });
    expect(rowByKey(model.decisionRows, "slack_mention:C2:50")).toMatchObject({ track: ["done", "done", "done", "ended", "bypass"], sessionId: "sess-chair-skip" });
    expect(rowByKey(model.decisionRows, "slack_mention:C9:12")).toMatchObject({ kind: "lead_skip", track: ["done", "done", "ended", "bypass", "bypass"] });
    expect(rowByKey(model.decisionRows, "slack_mention:C4:81")).toMatchObject({ kind: "notify_dm", track: ["done", "done", "done", "bypass", "done"] });
    expect(rowByKey(model.decisionRows, "github_pr:2522").track).toEqual(["done", "done", "done", "done", "ended"]);
    expect(rowByKey(model.decisionRows, "github_pr:2519")).toMatchObject({ track: ["done", "done", "done", "done", "failed"], sessionId: "sess-deliv-fail" });

    expect(filterDecisionRows(model.decisionRows, "all", true)).toHaveLength(6);
    expect(filterDecisionRows(model.decisionRows, "needs_input", false)).toHaveLength(1);
    expect(filterDecisionRows(model.decisionRows, "failed", false)).toHaveLength(1);
    expect(filterDecisionRows(model.decisionRows, "active", false)).toHaveLength(2);
  });

  it("keeps first-time spawns labeled Running and retains later Lead skips on the same key", () => {
    const snap = richFlowSnapshot();
    snap.items = [makeItem({ item_key: "github_pr:77", source: "github_pr", status: "open", swarm_session_id: "s-77", created_unix_secs: NOW - 200 })];
    snap.events = [
      { event_key: "lead_skip:github_pr:77@999", item_key: null, source: "github_pr", received_unix_secs: NOW - 50, disposition: "lead_skipped: dup push", title: "PR #77 head2" },
      { event_key: "lead_spawn:github_pr:77:s1", item_key: "github_pr:77", source: "github_pr", received_unix_secs: NOW - 200, disposition: "lead_spawned", title: null },
      { event_key: "ev-intake-77", item_key: "github_pr:77", source: "github_pr", received_unix_secs: NOW - 205, disposition: "sent_to_lead", title: "PR #77" },
    ];

    const model = buildFlowMachine(snap, null);
    const chat = model.decisionRows.find((r) => r.kind === "chat");
    const skip = model.decisionRows.find((r) => r.kind === "lead_skip");

    expect(chat?.badge).toBe("Running");
    expect(skip?.itemKey).toBe("github_pr:77");
  });

  it("reports pending and sent handoffs separately in the Pending status box", () => {
    const snap = richFlowSnapshot();
    expect(queueSummaryBox(snap)).toMatchObject({ value: "1 pending · 1 sent", tone: "waiting" });
    expect(queueSummaryBox({ ...snap, pending_events: [], pending_total: 0 })).toMatchObject({ value: "1 sent to Lead", tone: "neutral", status: "working" });
    expect(queueSummaryBox({ ...snap, pending_events: [], pending_total: 0, sent_events: [], sent_total: 0 })).toMatchObject({ value: "Queue clear", tone: "neutral", status: "done" });
  });
});
