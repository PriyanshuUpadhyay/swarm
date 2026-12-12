import { describe, expect, it } from "vitest";
import type { FlowEvent, FlowSnapshot } from "./flow";
import { FLOW_TEST_NOW, makeFlowEvent, makeFlowItem, makeFlowSnapshot, makeSwarmSnapshot } from "./flow-fixtures";
import {
  buildFlowMachine,
  filterDecisionRows,
  itemKeyOfEvent,
  type DecisionMachineRow,
} from "./flow-machine";

const NOW = FLOW_TEST_NOW;

function sampleEvents(): FlowEvent[] {
  return [
    makeFlowEvent({ event_key: "lead_followup:github_pr:2527:sess-252@2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 100, disposition: "lead_followup" }),
    makeFlowEvent({ event_key: "lead_spawn:github_pr:2527:start-1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 400, disposition: "lead_spawned" }),
    makeFlowEvent({ event_key: "lead_notify_dm:slack_mention:C4:81@1700000300", item_key: "slack_mention:C4:81", source: "slack_mention", received_unix_secs: NOW - 200, disposition: "lead_notified_dm", title: "Slack #ops: deploy ready?" }),
    makeFlowEvent({ event_key: "lead_skip:slack_mention:C9:12@1700000260", item_key: "slack_mention:C9:12", source: "slack_mention", received_unix_secs: NOW - 240, disposition: "lead_skipped: FYI chatter" }),
    makeFlowEvent({ event_key: "ev-intake-c9", item_key: "slack_mention:C9:12", source: "slack_mention", received_unix_secs: NOW - 245, disposition: "sent_to_lead", title: "Slack #general: thanks!" }),
    makeFlowEvent({ event_key: "linear:iss-421", item_key: null, source: "linear", received_unix_secs: NOW - 40, disposition: "intake_failed", title: "[THI-421] Linear intake failed" }),
    makeFlowEvent({ event_key: "linear:iss-422", item_key: null, source: "linear", received_unix_secs: NOW - 45, disposition: "lead_failed", title: "[THI-422] Lead start failed" }),
    makeFlowEvent({ event_key: "gh-seed-2510", item_key: "github_pr:2510", source: "github_pr", received_unix_secs: NOW - 450, disposition: "seeded", title: "PR #2510 seeded" }),
  ];
}

function richFlowSnapshot(): FlowSnapshot {
  return makeFlowSnapshot({
    waiting_total: 1,
    pending_total: 2,
    sent_total: 1,
    pending_events: [
      { event_key: "slack_mention:C1:100", item_key: "slack_mention:C1:100", source: "slack_mention", title: "Slack #eng: bound undated notes?", status: "pending", created_unix_secs: NOW - 20 },
      { event_key: "slack_mention:C1:101", item_key: "slack_mention:C1:101", source: "slack_mention", title: "Slack #eng: starting lead", status: "starting", created_unix_secs: NOW - 10 },
    ],
    sent_events: [{ event_key: "linear:iss-418:1", item_key: "linear:iss-418", source: "linear", title: "[THI-418] Add retry budget", status: "delivered", created_unix_secs: NOW - 60, delivered_unix_secs: NOW - 50 }],
    items: [
      makeFlowItem({ item_key: "github_pr:2532", source: "github_pr", status: "starting", title: "Review PR #2532", source_url: "https://github.com/acme/demo/pull/2532", created_unix_secs: NOW - 70 }),
      makeFlowItem({ item_key: "github_pr:2527", source: "github_pr", status: "open", holding_worker_ids: ["worker-perm", "reviewer-diff", "worker-null"], title: "Review PR #2527", swarm_session_id: "sess-2527", swarm_workspace: "/tmp/work/demo/wt/feat-artifact-pics", source_url: "https://github.com/acme/demo/pull/2527", created_unix_secs: NOW - 100 }),
      makeFlowItem({ item_key: "slack_mention:C1:90", source: "slack_mention", status: "waiting", title: "Slack #eng: undated fallback", swarm_session_id: "sess-wait", swarm_workspace: "/tmp/work/demo/wt/mcp-undated", created_unix_secs: NOW - 150 }),
      makeFlowItem({ item_key: "slack_mention:C2:50", source: "slack_mention", status: "skipped", title: "Slack #design: check typo", swarm_session_id: "sess-chair-skip", swarm_workspace: "/tmp/work/demo/wt/check-copy", created_unix_secs: NOW - 250, replied_unix_secs: NOW - 220 }),
      makeFlowItem({ item_key: "github_pr:2522", source: "github_pr", status: "done", title: "Review PR #2522", swarm_session_id: "sess-done", swarm_workspace: "/tmp/work/demo/wt/refactor-cal", created_unix_secs: NOW - 300, replied_unix_secs: NOW - 280 }),
      makeFlowItem({ item_key: "github_pr:2519", source: "github_pr", status: "delivery_failed", title: "Review PR #2519", swarm_session_id: "sess-deliv-fail", swarm_workspace: "/tmp/work/demo/wt/feat-people", created_unix_secs: NOW - 400, replied_unix_secs: NOW - 350 }),
    ],
    events: sampleEvents(),
  });
}

function rowByKey(rows: readonly DecisionMachineRow[], key: string): DecisionMachineRow {
  const row = rows.find((r) => r.itemKey === key);
  if (!row) throw new Error(`missing row ${key}`);
  return row;
}

describe("Flow state-machine model", () => {
  it("reads server-parsed item_key without client-side event_key parsing", () => {
    expect(itemKeyOfEvent(makeFlowEvent({ event_key: "lead_skip:x@1", item_key: "slack_mention:C9:12", source: "slack_mention", received_unix_secs: 1, disposition: "lead_skipped: FYI" }))).toBe("slack_mention:C9:12");
  });

  it("derives pending/sent rows, pre-Lead exits, 5-step tracks, worker ordering, and bridge hold rules", () => {
    const swarm = makeSwarmSnapshot("sess-2527", [
      { id: "checker-tests", role: "worker", state: "done", alive: false, pane: null },
      { id: "worker-bg-done", role: "worker", state: "done", alive: true, pane: "pty:1", background: 1 },
      { id: "worker-null", role: "worker", state: null, alive: true, pane: "pty:5" },
      { id: "reviewer-diff", role: "worker", state: "working", alive: true, pane: "pty:2" },
      { id: "worker-err", role: "worker", state: "error", alive: false, pane: null },
      { id: "worker-perm", role: "worker", state: "blocked", alive: true, pane: "pty:4" },
    ], "done");

    const model = buildFlowMachine(richFlowSnapshot(), swarm);

    expect(model.pendingRows).toHaveLength(3);
    expect(model.pendingRows[0]).toMatchObject({ kind: "pending", badge: "Queued for Lead", track: ["done", "waiting", "todo", "todo", "todo"] });
    expect(model.pendingRows[1]).toMatchObject({ kind: "pending", badge: "Starting Lead", track: ["done", "working", "todo", "todo", "todo"] });
    expect(model.pendingRows[2]).toMatchObject({ kind: "sent", badge: "Sent to Lead", track: ["done", "working", "todo", "todo", "todo"] });
    expect(model.preLeadExits.map((e) => e.badge)).toEqual(["Intake failed", "Lead failed", "Seeded"]);
    expect(model.preLeadExits[1].track).toEqual(["done", "failed", "todo", "todo", "todo"]);
    expect(model.counts).toEqual({ all: 8, active: 2, needsInput: 1, failed: 1 });

    const pr2527 = rowByKey(model.decisionRows, "github_pr:2527");
    expect(pr2527.badge).toBe("Follow-up");
    expect(pr2527.eventCount).toBe(2);
    expect(pr2527.linkedEvents.map((e) => e.disposition)).toEqual(["lead_spawned", "lead_followup"]);
    // Live null-state child holds delivery; done child with background=1 does not (matches flow_delivery.py).
    expect(pr2527.holdingWorkers.map((w) => w.id)).toEqual(["worker-perm", "reviewer-diff", "worker-null"]);

    expect(rowByKey(model.decisionRows, "github_pr:2532")).toMatchObject({ badge: "Starting", sessionId: null });
    expect(rowByKey(model.decisionRows, "slack_mention:C2:50")).toMatchObject({ track: ["done", "done", "done", "ended", "bypass"], sessionId: "sess-chair-skip" });
    // Title falls back to the linked intake event when the standalone skip event carries title=null.
    expect(rowByKey(model.decisionRows, "slack_mention:C9:12")).toMatchObject({ kind: "lead_skip", title: "Slack #general: thanks!", track: ["done", "done", "ended", "bypass", "bypass"] });
    expect(rowByKey(model.decisionRows, "slack_mention:C4:81")).toMatchObject({ kind: "notify_dm", track: ["done", "done", "done", "bypass", "done"] });
    expect(rowByKey(model.decisionRows, "github_pr:2522").track).toEqual(["done", "done", "done", "done", "ended"]);
    expect(rowByKey(model.decisionRows, "github_pr:2519")).toMatchObject({ track: ["done", "done", "done", "done", "failed"], sessionId: "sess-deliv-fail" });

    expect(filterDecisionRows(model.decisionRows, "all", true)).toHaveLength(6);
    expect(filterDecisionRows(model.decisionRows, "needs_input", false)).toHaveLength(1);
    expect(filterDecisionRows(model.decisionRows, "failed", false)).toHaveLength(1);
    expect(filterDecisionRows(model.decisionRows, "active", false)).toHaveLength(2);
  });
});

describe("Flow state-machine history and pairing", () => {
  it("retains earlier skips, labels fresh spawns after old follow-ups as Running, isolates cross-item history, and handles missing decision events", () => {
    const snap = makeFlowSnapshot({
      items: [
        makeFlowItem({ item_key: "github_pr:77", source: "github_pr", status: "open", swarm_session_id: "s-77", created_unix_secs: NOW - 100 }),
        makeFlowItem({ item_key: "slack_mention:C1:1:1", source: "slack_mention", status: "replied", swarm_session_id: "s-replied", created_unix_secs: NOW - 150, replied_unix_secs: NOW - 80 }),
        makeFlowItem({ item_key: "github_pr:99", source: "github_pr", status: "done", swarm_session_id: "s-old", created_unix_secs: NOW - 900 }),
      ],
      events: [
        // Fresh spawn after an older follow-up must label the active chat Running, not Follow-up.
        makeFlowEvent({ event_key: "lead_spawn:github_pr:77:s2", item_key: "github_pr:77", source: "github_pr", received_unix_secs: NOW - 100, disposition: "lead_spawned" }),
        makeFlowEvent({ event_key: "lead_followup:github_pr:77:s1@1", item_key: "github_pr:77", source: "github_pr", received_unix_secs: NOW - 200, disposition: "lead_followup" }),
        // Earlier skip before the chat must stay visible as its own decision row.
        makeFlowEvent({ event_key: "lead_skip:github_pr:77@999", item_key: "github_pr:77", source: "github_pr", received_unix_secs: NOW - 300, disposition: "lead_skipped: old head", title: "PR #77 head1" }),
        // Cross-item follow-up from :2 into :1 brings only :2's matching intake record, not later spawns on :2.
        makeFlowEvent({ event_key: "lead_followup:slack_mention:C1:1:2:s-rep@1", item_key: "slack_mention:C1:1:1", trigger_key: "slack_mention:C1:1:2", source: "slack_mention", received_unix_secs: NOW - 120, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-in-2", item_key: "slack_mention:C1:1:2", source: "slack_mention", received_unix_secs: NOW - 125, disposition: "sent_to_lead", title: "Follow-up msg" }),
        makeFlowEvent({ event_key: "lead_spawn:slack_mention:C1:1:2:later", item_key: "slack_mention:C1:1:2", source: "slack_mention", received_unix_secs: NOW - 60, disposition: "lead_spawned" }),
      ],
    });

    const swarm = makeSwarmSnapshot("s-replied", [
      { id: "w-new", role: "worker", state: "working", alive: true, pane: "pty:9" },
    ]);

    const model = buildFlowMachine(snap, swarm);
    const pr77 = rowByKey(model.decisionRows, "github_pr:77");
    const skip = model.decisionRows.find((r) => r.kind === "lead_skip");
    const replied = rowByKey(model.decisionRows, "slack_mention:C1:1:1");
    const oldChat = rowByKey(model.decisionRows, "github_pr:99");

    expect(pr77.badge).toBe("Running");
    expect(skip?.itemKey).toBe("github_pr:77");
    expect(replied.linkedEvents.some((e) => e.event_key === "ev-in-2")).toBe(true);
    expect(replied.linkedEvents.some((e) => e.event_key === "lead_spawn:slack_mention:C1:1:2:later")).toBe(false);
    expect(replied.holdingWorkers).toHaveLength(0);
    // A chat whose decision aged out of the 100-event window reports that honestly instead of claiming Spawned.
    expect(oldChat.stages[1].detail).toBe("Decision outside event window");
    expect(oldChat.stages[2].headline).toBe("Tracked Swarm chat");
  });

  it("matches repeated cross-item follow-ups 1-to-1 chronologically without pulling unresolved newer heads", () => {
    const oneFollowup = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "chat:A", source: "github_pr", status: "open", swarm_session_id: "s-a", created_unix_secs: NOW - 200 })],
      events: [
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@1", item_key: "chat:A", trigger_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-b2", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 11, disposition: "sent_to_lead", title: "PR #50 head2" }),
        makeFlowEvent({ event_key: "ev-b1", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 12, disposition: "sent_to_lead", title: "PR #50 head1" }),
      ],
    }), null);

    const rowOne = rowByKey(oneFollowup.decisionRows, "chat:A");
    expect(rowOne.linkedEvents.map((e) => e.event_key)).toEqual(["ev-b1", "lead_followup:github_pr:50:s-a@1"]);

    const twoFollowups = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "chat:A", source: "github_pr", status: "open", swarm_session_id: "s-a", created_unix_secs: NOW - 200 })],
      events: [
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@2", item_key: "chat:A", trigger_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 9, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@1", item_key: "chat:A", trigger_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-b2", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 11, disposition: "sent_to_lead", title: "PR #50 head2" }),
        makeFlowEvent({ event_key: "ev-b1", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 12, disposition: "sent_to_lead", title: "PR #50 head1" }),
      ],
    }), null);

    const rowTwo = rowByKey(twoFollowups.decisionRows, "chat:A");
    expect(rowTwo.linkedEvents.map((e) => e.event_key)).toContain("ev-b1");
    expect(rowTwo.linkedEvents.map((e) => e.event_key)).toContain("ev-b2");

    // When B1 aged out of the 100-event window and B2 is marked unresolved (even past sent_events page), never attach B2 to chat:A.
    const pagedModel = buildFlowMachine(makeFlowSnapshot({
      sent_total: 51,
      sent_events: [],
      items: [
        makeFlowItem({ item_key: "chat:A", source: "github_pr", status: "open", swarm_session_id: "s-a", created_unix_secs: NOW - 200 }),
        makeFlowItem({ item_key: "github_pr:88", source: "github_pr", status: "open", swarm_session_id: "s-88", created_unix_secs: NOW - 50 }),
      ],
      events: [
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@1", item_key: "chat:A", trigger_key: "github_pr:50", matched_intake_key: "ev-b1", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-b2", item_key: "github_pr:50", unresolved: true, source: "github_pr", received_unix_secs: NOW - 11, disposition: "sent_to_lead", title: "PR #50 head2" }),
        makeFlowEvent({ event_key: "ev-legacy-rev", item_key: "github_pr:88", source: "github_pr", received_unix_secs: NOW - 50, disposition: "review_chat_starting" }),
      ],
    }), null);

    expect(rowByKey(pagedModel.decisionRows, "chat:A").linkedEvents.some((e) => e.event_key === "ev-b2")).toBe(false);
    expect(rowByKey(pagedModel.decisionRows, "chat:A").matchedIntakeKeys).toEqual(["ev-b1"]);
    expect(rowByKey(pagedModel.decisionRows, "github_pr:88").stages[2].headline).toBe("Review started");
  });
});

describe("Flow state-machine pairing isolation", () => {
  it("separates server matched_intake_key, unresolved flag, sent_events exclusion, and legacy DB fallback", () => {
    // 1. In-window server matched_intake_key binds directly to ev-b2 instead of chronologically earlier ev-b1.
    const serverPaired = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "chat:A", source: "github_pr", status: "open", swarm_session_id: "s-a", created_unix_secs: NOW - 200 })],
      events: [
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@1", item_key: "chat:A", trigger_key: "github_pr:50", matched_intake_key: "ev-b2", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-b2", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 11, disposition: "sent_to_lead" }),
        makeFlowEvent({ event_key: "ev-b1", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 12, disposition: "sent_to_lead" }),
      ],
    }), null);
    expect(rowByKey(serverPaired.decisionRows, "chat:A").linkedEvents.map((e) => e.event_key)).toEqual(["ev-b2", "lead_followup:github_pr:50:s-a@1"]);

    // 2. ev.unresolved without server matched_intake_key keeps an off-page unresolved intake out of the decision.
    const unresolvedOnly = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "chat:A", source: "github_pr", status: "open", swarm_session_id: "s-a", created_unix_secs: NOW - 200 })],
      events: [
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@1", item_key: "chat:A", trigger_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-b2", item_key: "github_pr:50", unresolved: true, source: "github_pr", received_unix_secs: NOW - 11, disposition: "sent_to_lead" }),
      ],
    }), null);
    expect(rowByKey(unresolvedOnly.decisionRows, "chat:A").linkedEvents.some((e) => e.event_key === "ev-b2")).toBe(false);

    // 3. sent_events excludes an on-page unresolved intake even when ev.unresolved is not set.
    const sentPageOnly = buildFlowMachine(makeFlowSnapshot({
      sent_total: 1,
      sent_events: [{ event_key: "ev-b2", item_key: "github_pr:50", source: "github_pr", title: "head2", status: "delivered", created_unix_secs: NOW - 11, delivered_unix_secs: NOW - 11 }],
      items: [makeFlowItem({ item_key: "chat:A", source: "github_pr", status: "open", swarm_session_id: "s-a", created_unix_secs: NOW - 200 })],
      events: [
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@1", item_key: "chat:A", trigger_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-b2", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 11, disposition: "sent_to_lead" }),
      ],
    }), null);
    expect(rowByKey(sentPageOnly.decisionRows, "chat:A").linkedEvents.some((e) => e.event_key === "ev-b2")).toBe(false);

    // 4. Queue DB null matched_intake_key does not guess chronologically, whereas legacy omitted field falls back.
    const queueNull = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "chat:A", source: "github_pr", status: "open", swarm_session_id: "s-a", created_unix_secs: NOW - 200 })],
      events: [
        makeFlowEvent({ event_key: "lead_followup:github_pr:50:s-a@1", item_key: "chat:A", trigger_key: "github_pr:50", matched_intake_key: null, source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_followup" }),
        makeFlowEvent({ event_key: "ev-b1", item_key: "github_pr:50", source: "github_pr", received_unix_secs: NOW - 12, disposition: "sent_to_lead" }),
      ],
    }), null);
    expect(rowByKey(queueNull.decisionRows, "chat:A").linkedEvents.some((e) => e.event_key === "ev-b1")).toBe(false);
  });
});
