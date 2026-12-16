import { describe, expect, it } from "vitest";
import type { FlowEvent, FlowSnapshot } from "./flow";
import { FLOW_TEST_NOW, makeFlowEvent, makeFlowItem, makeFlowSnapshot, makeSwarmSnapshot, rowByKey } from "./flow-fixtures";
import {
  buildFlowMachine,
  filterDecisionRows,
  itemKeyOfEvent,
} from "./flow-machine";

const NOW = FLOW_TEST_NOW;

function sampleEvents(): FlowEvent[] {
  return [
    makeFlowEvent({ event_key: "github_pr:2527:head2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 100, disposition: "rule_followup", title: "Review PR #2527" }),
    makeFlowEvent({ event_key: "github_pr:2527:head1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 400, disposition: "rule_spawned", title: "Review PR #2527" }),
    makeFlowEvent({ event_key: "lead_notify_dm:slack_mention:C4:81@1700000300", item_key: "slack_mention:C4:81", source: "slack_mention", received_unix_secs: NOW - 200, disposition: "lead_notified_dm", title: "Slack #ops: deploy ready?" }),
    makeFlowEvent({ event_key: "github_pr:2550:head1", item_key: "github_pr:2550", source: "github_pr", received_unix_secs: NOW - 240, disposition: "rule_skipped: release PR", title: "FF to main" }),
    makeFlowEvent({ event_key: "github_pr:2527:head0", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 420, disposition: "rule_superseded" }),
    makeFlowEvent({ event_key: "linear:iss-421", item_key: null, source: "linear", received_unix_secs: NOW - 40, disposition: "intake_failed", title: "[THI-421] Linear intake failed" }),
    makeFlowEvent({ event_key: "linear:iss-422", item_key: null, source: "linear", received_unix_secs: NOW - 45, disposition: "dispatch_failed", title: "[THI-422] Dispatch failed" }),
    makeFlowEvent({ event_key: "gh-seed-2510", item_key: "github_pr:2510", source: "github_pr", received_unix_secs: NOW - 450, disposition: "seeded", title: "PR #2510 seeded" }),
  ];
}

function richFlowSnapshot(): FlowSnapshot {
  return makeFlowSnapshot({
    waiting_total: 1,
    pending_total: 3,
    pending_events: [
      { event_key: "github_pr:2600:head1", item_key: "github_pr:2600", source: "github_pr", title: "PR #2600: rapid push", status: "debouncing", created_unix_secs: NOW - 20, ready_after_unix_secs: NOW + 40 },
      { event_key: "slack_mention:C1:100:100", item_key: "slack_mention:C1:100", source: "slack_mention", title: "Slack #eng: bound undated notes?", status: "queued", created_unix_secs: NOW - 15, ready_after_unix_secs: NOW - 15 },
      { event_key: "linear:iss-418:1", item_key: "linear:iss-418", source: "linear", title: "[THI-418] Add retry budget", status: "dispatching", created_unix_secs: NOW - 10, ready_after_unix_secs: NOW - 10 },
    ],
    items: [
      makeFlowItem({ item_key: "github_pr:2532", source: "github_pr", status: "starting", title: "Review PR #2532", source_url: "https://github.com/acme/demo/pull/2532", created_unix_secs: NOW - 70 }),
      makeFlowItem({ item_key: "github_pr:2527", source: "github_pr", status: "open", holding_worker_ids: ["worker-perm", "reviewer-diff", "worker-null"], title: "Review PR #2527", swarm_session_id: "sess-2527", swarm_workspace: "/tmp/work/demo/wt/feat-artifact-pics", source_url: "https://github.com/acme/demo/pull/2527", created_unix_secs: NOW - 100 }),
      makeFlowItem({ item_key: "slack_mention:C1:90", source: "slack_mention", status: "waiting", title: "Slack #eng: undated fallback", swarm_session_id: "sess-wait", swarm_workspace: "/tmp/work/demo/wt/mcp-undated", created_unix_secs: NOW - 150 }),
      makeFlowItem({ item_key: "slack_mention:C2:50", source: "slack_mention", status: "skipped", title: "Slack #design: check typo", swarm_session_id: "sess-chair-skip", swarm_workspace: "/tmp/work/demo/wt/check-copy", created_unix_secs: NOW - 250, replied_unix_secs: NOW - 220 }),
      makeFlowItem({ item_key: "slack_monitor:C0123456789:1797213618.104159", source: "slack_monitor", status: "replied", title: "Monitor #alerts: llm call failures", swarm_session_id: "sess-mon", swarm_workspace: "/tmp/work/demo/wt/rca-llm", draft_pr_url: "https://github.com/acme/demo/pull/3001", created_unix_secs: NOW - 210, replied_unix_secs: NOW - 190 }),
      makeFlowItem({ item_key: "slack_monitor:C0123456789:1797213700.123456", source: "slack_monitor", status: "delivery_failed", swarm_session_id: "sess-mon-fail" }),
      makeFlowItem({ item_key: "github_pr:2522", source: "github_pr", status: "done", title: "Review PR #2522", swarm_session_id: "sess-done", swarm_workspace: "/tmp/work/demo/wt/refactor-cal", created_unix_secs: NOW - 300, replied_unix_secs: NOW - 280 }),
      makeFlowItem({ item_key: "github_pr:2519", source: "github_pr", status: "delivery_failed", title: "Review PR #2519", swarm_session_id: "sess-deliv-fail", swarm_workspace: "/tmp/work/demo/wt/feat-people", created_unix_secs: NOW - 400, replied_unix_secs: NOW - 350 }),
    ],
    events: sampleEvents(),
  });
}

describe("Flow 4-stage state-machine model", () => {
  it("reads server-parsed item_key without client-side event_key parsing", () => {
    expect(itemKeyOfEvent(makeFlowEvent({ event_key: "github_pr:9:abc", item_key: "github_pr:9", source: "github_pr", received_unix_secs: 1, disposition: "rule_skipped: release PR" }))).toBe("github_pr:9");
  });

  it("derives queued/debouncing rows, pre-rule exits, 4-step tracks, worker ordering, and bridge hold rules", () => {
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
    expect(model.debouncingCount).toBe(1);
    expect(model.pendingRows[0]).toMatchObject({ status: "debouncing", canDismiss: true, badge: "Debouncing", track: ["done", "working", "todo", "todo"] });
    expect(model.pendingRows[1]).toMatchObject({ status: "queued", canDismiss: true, badge: "Queued", track: ["done", "waiting", "todo", "todo"] });
    expect(model.pendingRows[1].detail).toBe("Waiting for dispatch");
    expect(model.pendingRows[1].stages[1]).toMatchObject({ connectorLabel: "wait", detail: "Waiting for dispatch" });
    expect(model.pendingRows[2]).toMatchObject({ status: "dispatching", canDismiss: false, badge: "Dispatching", track: ["done", "working", "todo", "todo"] });

    expect(model.preRuleExits.map((e) => e.badge)).toEqual(["Superseded", "Intake failed", "Dispatch failed", "Seeded"]);
    expect(model.preRuleExits[0].track).toEqual(["done", "ended", "bypass", "bypass"]);
    expect(model.preRuleExits[1].track).toEqual(["failed", "todo", "todo", "todo"]);
    expect(model.preRuleExits[2].track).toEqual(["done", "failed", "todo", "todo"]);
    expect(model.preRuleExits[3].track).toEqual(["ended", "bypass", "bypass", "bypass"]);
    expect(model.preRuleExits[0].detail).not.toMatch(/newer commit/i);
    expect(model.preRuleExits[2].detail).not.toMatch(/retr(y|ies)/i);
    expect(model.counts).toEqual({ all: 10, active: 2, needsInput: 1, failed: 2 });

    const pr2527 = rowByKey(model.decisionRows, "github_pr:2527");
    expect(pr2527.badge).toBe("Follow-up");
    expect(pr2527.track).toEqual(["done", "done", "working", "todo"]);
    expect(pr2527.eventCount).toBe(2);
    expect(pr2527.linkedEvents.map((e) => e.disposition)).toEqual(["rule_superseded", "rule_spawned", "rule_followup"]);
    // Live null-state child holds delivery; done child with background=1 does not (matches flow_delivery.py).
    expect(pr2527.holdingWorkers.map((w) => w.id)).toEqual(["worker-perm", "reviewer-diff", "worker-null"]);

    expect(rowByKey(model.decisionRows, "github_pr:2532")).toMatchObject({
      badge: "Starting", sessionId: null, track: ["done", "done", "working", "todo"],
    });
    expect(rowByKey(model.decisionRows, "slack_mention:C1:90").track).toEqual(["done", "done", "waiting", "todo"]);
    expect(rowByKey(model.decisionRows, "slack_mention:C2:50")).toMatchObject({ track: ["done", "done", "ended", "bypass"], sessionId: "sess-chair-skip" });
    expect(rowByKey(model.decisionRows, "github_pr:2550")).toMatchObject({ kind: "rule_skip", badge: "Skipped (rule)", title: "FF to main", track: ["done", "ended", "bypass", "bypass"] });
    expect(rowByKey(model.decisionRows, "slack_mention:C4:81")).toMatchObject({ kind: "notify_dm", track: ["done", "done", "bypass", "done"] });
    const finished = rowByKey(model.decisionRows, "github_pr:2522");
    expect(finished).toMatchObject({ badge: "Done (no DM)", track: ["done", "done", "done", "ended"] });
    expect(finished.stages[3]).toMatchObject({ headline: "Finished", detail: "No self-DM sent" });
    expect(rowByKey(model.decisionRows, "github_pr:2519")).toMatchObject({ track: ["done", "done", "done", "failed"], sessionId: "sess-deliv-fail" });
    expect(rowByKey(model.decisionRows, "slack_monitor:C0123456789:1797213618.104159").stages[3]).toMatchObject({
      headline: "Delivered (replied)", detail: "Reply + Draft PR",
    });

    const failedMonitor = rowByKey(model.decisionRows, "slack_monitor:C0123456789:1797213700.123456");
    expect(failedMonitor.badge).toBe("Delivery unconfirmed");
    expect(failedMonitor.stages[3]).toMatchObject({
      state: "failed", headline: "Check alert thread", detail: "No auto-resend",
    });

    expect(filterDecisionRows(model.decisionRows, "all", true)).toHaveLength(8);
    expect(filterDecisionRows(model.decisionRows, "needs_input", false)).toHaveLength(1);
    expect(filterDecisionRows(model.decisionRows, "failed", false)).toHaveLength(2);
    expect(filterDecisionRows(model.decisionRows, "active", false)).toHaveLength(2);
  });

  it.each([
    ["start_failed", ["done", "done", "failed", "todo"]],
    ["unknown_status", ["done", "done", "ended", "todo"]],
  ] as const)("leaves delivery pending for %s chats", (status, track) => {
    const item = makeFlowItem({ item_key: "linear:iss-421", source: "linear", status });
    const model = buildFlowMachine(makeFlowSnapshot({ items: [item] }), null);
    expect(model.decisionRows[0].track).toEqual(track);
  });

  it("labels untitled decisions by their projected item or source instead of an internal event key", () => {
    const snap = makeFlowSnapshot({
      events: [
        makeFlowEvent({ event_key: "lead_notify_dm:slack_mention:C4:81@1700000300", source: "slack_mention", item_key: "slack_mention:C4:81", received_unix_secs: NOW, disposition: "lead_notified_dm" }),
        makeFlowEvent({ event_key: "lead_skip:linear:iss-421@1700000300", source: "linear", item_key: "linear:iss-421", received_unix_secs: NOW - 1, disposition: "lead_skipped: duplicate" }),
        makeFlowEvent({ event_key: "github_pr:2550:head1", source: "github_pr", received_unix_secs: NOW - 2, disposition: "rule_skipped: release PR" }),
      ],
    });

    const rows = buildFlowMachine(snap, null).decisionRows;
    const labels = ["slack_mention:C4:81", "linear:iss-421", "GitHub PR"];
    expect(rows.map((row) => row.title)).toEqual(labels);
    expect(rows.map((row) => row.linkedEvents[0].title)).toEqual(labels);
    expect(rows.map((row) => row.stages[0].detail)).toEqual(labels);
  });

  it("renders dismissed events as exits and marks debouncing rows waiting while paused", () => {
    const snap = makeFlowSnapshot({
      paused: true,
      pending_total: 1,
      pending_events: [
        { event_key: "ev-deb", item_key: "github_pr:2521", source: "github_pr", title: "PR #2521", status: "debouncing", created_unix_secs: NOW - 10, ready_after_unix_secs: NOW + 50 },
      ],
      events: [
        makeFlowEvent({ event_key: "ev-dismissed", item_key: "github_pr:2437", source: "github_pr", received_unix_secs: NOW - 900, disposition: "dismissed", title: "PR #2437" }),
        makeFlowEvent({ event_key: "ev-ignored", source: "slack_mention", received_unix_secs: NOW - 901, disposition: "ignored_paused" }),
      ],
    });

    const model = buildFlowMachine(snap, null);
    expect(model.pendingRows[0]).toMatchObject({ eventKey: "ev-deb", badge: "Debouncing", glyphStatus: "blocked", track: ["done", "waiting", "todo", "todo"] });
    expect(model.preRuleExits[0]).toMatchObject({ id: "exit:ev-dismissed", badge: "Dismissed" });
    expect(model.preRuleExits[0].track).toEqual(["ended", "bypass", "bypass", "bypass"]);
    expect(model.preRuleExits[1].track).toEqual(["ended", "bypass", "bypass", "bypass"]);
  });
});

describe("Flow requests that need attention", () => {
  it("points unconfirmed sends to the session without offering a resend", () => {
    const model = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "github_pr:23", source: "github_pr", status: "send_unconfirmed", swarm_session_id: "sess-23" })],
      events: [makeFlowEvent({ event_key: "ev-24", source: "linear", received_unix_secs: NOW, disposition: "lead_unconfirmed" })],
    }), null);

    expect(model.pendingRows).toEqual([]);
    expect(model.legacyRequests).toMatchObject([{ disposition: "lead_unconfirmed" }]);
    expect(model.decisionRows[0]).toMatchObject({
      badge: "Send unconfirmed", sessionId: "sess-23", isWaiting: true, isFailed: false, canResend: false,
      track: ["done", "done", "waiting", "todo"],
    });
    expect(model.decisionRows[0].detail).toMatch(/check the session/i);
  });

  it("propagates server can_resend on failed chats and exits", () => {
    const failedChat = makeFlowItem({
      item_key: "github_pr:2605", source: "github_pr", status: "start_failed", can_resend: true,
    });
    const queuedChat = makeFlowItem({
      item_key: "github_pr:2606", source: "github_pr", status: "ended_empty", can_resend: false,
    });
    const dismissedExit = makeFlowEvent({
      event_key: "linear:ENG-9:ev", source: "linear", received_unix_secs: NOW - 10,
      disposition: "dismissed", title: "ENG-9", can_resend: true,
    });

    const skippedRule = makeFlowEvent({
      event_key: "github_pr:2607:abc", source: "github_pr", received_unix_secs: NOW - 5,
      disposition: "rule_skipped: draft PR", title: "Draft PR #2607",
    });

    const model = buildFlowMachine(makeFlowSnapshot({
      items: [failedChat, queuedChat],
      events: [dismissedExit, skippedRule],
    }), null);

    expect(rowByKey(model.decisionRows, "github_pr:2605").canResend).toBe(true);
    expect(rowByKey(model.decisionRows, "github_pr:2606").canResend).toBe(false);
    expect(model.decisionRows.find((r) => r.kind === "rule_skip")?.canResend).toBe(false);
    expect(model.preRuleExits[0]).toMatchObject({ eventKey: "linear:ENG-9:ev", canResend: true });
  });

  it("shows earlier routing requests without treating them as dismissible dispatches", () => {
    const events = [
      makeFlowEvent({ event_key: "old-1", source: "linear", received_unix_secs: NOW, disposition: "queued_for_lead", title: "Fix export" }),
      makeFlowEvent({ event_key: "old-2", source: "linear", received_unix_secs: NOW - 1, disposition: "sent_to_lead", title: "Fix import" }),
    ];
    const model = buildFlowMachine(makeFlowSnapshot({ events }), null);

    expect(model.legacyRequests).toEqual(events);
    expect(model.pendingRows).toEqual([]);
  });

  it("asks for confirmation instead of promising a retry when dispatch is uncertain", () => {
    const [event] = richFlowSnapshot().pending_events;
    const model = buildFlowMachine(makeFlowSnapshot({ pending_events: [{ ...event, status: "uncertain" }] }), null);

    expect(model.pendingRows[0]).toMatchObject({ badge: "Needs confirmation", glyphStatus: "blocked", canDismiss: true });
    expect(model.pendingRows[0].detail).toContain("Check Swarm before dismissing");
  });
});
