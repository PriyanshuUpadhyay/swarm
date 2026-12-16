import { describe, expect, it } from "vitest";
import type { Agent } from "./api";
import { chair, session } from "./chat-fixtures";
import type { FlowSnapshot } from "./flow";
import { FLOW_TEST_NOW, makeFlowEvent, makeFlowItem, makeFlowSnapshot, makeSwarmSnapshot } from "./flow-fixtures";
import { buildFlowMachine } from "./flow-machine";
import {
  buildItemCanvasGraph,
  buildMapCanvasGraph,
  centerViewportOnNode,
  clampZoom,
  decisionTarget,
  fitViewport,
  initialSelectedMapRow,
  isNodeOutsideStage,
  mapNodeTargetRef,
  nextScopeTarget,
  pendingTarget,
  projectMinimap,
  resolveCanvasTarget,
  resolveInitialCanvasTarget,
  resolveMapSelection,
  type CanvasNode,
} from "./flow-canvas";
import {
  agentSignature,
  isAgentWorking,
  readOnlyMessage,
  rowTextPreview,
  sessionTargetMeta,
} from "./flow-canvas-session";

const NOW = FLOW_TEST_NOW;

function sampleFlow(): FlowSnapshot {
  return makeFlowSnapshot({
    waiting_total: 1,
    pending_total: 2,
    pending_events: [
      { event_key: "ev-q1", item_key: "linear:THI-418", source: "linear", title: "[THI-418] Add retry budget", status: "queued", created_unix_secs: NOW - 20, ready_after_unix_secs: NOW - 20 },
      { event_key: "ev-d1", item_key: "github_pr:2600", source: "github_pr", title: "PR #2600: debounce", status: "debouncing", created_unix_secs: NOW - 10, ready_after_unix_secs: NOW + 50 },
    ],
    items: [
      makeFlowItem({
        item_key: "github_pr:2527",
        source: "github_pr",
        status: "open",
        holding_worker_ids: ["worker-2"],
        title: "Review PR #2527",
        swarm_session_id: "sess-2527",
        swarm_workspace: "/tmp/work/demo/wt/feat-artifact-pics",
        source_url: "https://github.com/acme/demo/pull/2527",
        created_unix_secs: NOW - 200,
      }),
      makeFlowItem({
        item_key: "slack_mention:C1:90",
        source: "slack_mention",
        status: "waiting",
        title: "Slack #eng: undated items",
        swarm_session_id: "sess-wait",
        swarm_workspace: "/tmp/work/demo/wt/mcp-undated",
        created_unix_secs: NOW - 150,
      }),
    ],
    events: [
      makeFlowEvent({ event_key: "github_pr:2527:s1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 200, disposition: "rule_spawned" }),
      makeFlowEvent({ event_key: "github_pr:2527:s2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 80, disposition: "rule_followup" }),
    ],
  });
}

function swarmWithWorkers(workerCount: number) {
  const workers: Agent[] = Array.from({ length: workerCount }, (_, i) => ({
    id: `worker-${i + 1}`,
    role: "worker",
    state: i === 0 ? "error" : i === 1 ? "blocked" : "working",
    alive: i > 0,
    pane: i > 0 ? `pty:${i + 1}` : null,
  }));
  return makeSwarmSnapshot("sess-2527", workers);
}

describe("Flow 4-stage Infinite Canvas layout & viewport", () => {
  it("builds a 4-stage focused item canvas, bounds dragged delivery wires, and reports missing items explicitly", () => {
    const flow = sampleFlow();
    const smallModel = buildFlowMachine(flow, swarmWithWorkers(2));
    const target = { kind: "item" as const, rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" };
    const g2 = buildItemCanvasGraph(target, smallModel, {});

    expect(g2.nodes.map((n) => n.kind)).toEqual(["event", "rules", "chat", "worker", "worker", "deliver"]);
    expect(g2.wires.some((w) => w.label === "held")).toBe(true);

    // Dragging Chat below or above Deliver keeps the delivery wire anchor clamped inside Chat's vertical bounds.
    const noWorkerModel = buildFlowMachine(flow, null);
    const draggedLow = buildItemCanvasGraph(target, noWorkerModel, { "chat:chat:github_pr:2527": { x: 572, y: 400 } });
    expect(draggedLow.wires.find((w) => w.id === "w-chat-deliver")?.y1).toBeGreaterThanOrEqual(424);

    const draggedHigh = buildItemCanvasGraph(target, noWorkerModel, { "chat:chat:github_pr:2527": { x: 572, y: -600 } });
    const highChat = draggedHigh.nodes.find((n) => n.kind === "chat");
    expect(highChat).toBeDefined();
    expect(draggedHigh.wires.find((w) => w.id === "w-chat-deliver")?.y1).toBeLessThanOrEqual((highChat?.y ?? 0) + (highChat?.h ?? 0) - 24);

    const manyModel = buildFlowMachine(flow, swarmWithWorkers(10));
    const g10 = buildItemCanvasGraph(target, manyModel, {});
    expect(g10.nodes.some((n) => n.kind === "workers_group")).toBe(true);
    expect(g10.nodes.some((n) => n.kind === "worker" && n.tone === "waiting")).toBe(true);

    const missing = buildItemCanvasGraph({ kind: "item", rowId: "pending:gone", itemKey: "gone" }, smallModel, {});
    expect(missing.missing).toBe(true);
    expect(missing.nodes).toHaveLength(0);
  });
});

describe("Flow Infinite Canvas target resolution", () => {
  it("shows an in-flight dispatch as work, not another event waiting in the queue", () => {
    const [queued] = sampleFlow().pending_events;
    const dispatching = { ...queued, event_key: "sending", status: "dispatching" };
    const single = buildFlowMachine(makeFlowSnapshot({ pending_events: [dispatching] }), null);
    const map = buildMapCanvasGraph(single, null);
    expect(map.nodes.find((n) => n.kind === "hub")).toMatchObject({ stageState: "working", tone: "focus" });

    const both = buildFlowMachine(makeFlowSnapshot({ pending_events: [dispatching, queued] }), null);
    const focused = buildItemCanvasGraph(pendingTarget(both.pendingRows[1]), both, {});
    expect(focused.nodes.some((n) => n.kind === "queued_next")).toBe(false);
  });

  it("keeps a missing event unavailable when a later decision for the same PR is loaded", () => {
    const [, event] = sampleFlow().pending_events;
    const before = buildFlowMachine(makeFlowSnapshot({ pending_events: [event] }), null);
    const target = pendingTarget(before.pendingRows[0]);
    const later = makeFlowEvent({
      event_key: "later", item_key: event.item_key, source: event.source,
      received_unix_secs: NOW, disposition: "rule_skipped: release PR",
    });

    const otherEvents = Array.from({ length: 99 }, (_, i) => makeFlowEvent({
      event_key: `github_pr:${i + 1}:head`, source: "github_pr", received_unix_secs: NOW, disposition: "seeded",
    }));
    const after = buildFlowMachine(makeFlowSnapshot({ events: [later, ...otherEvents], events_total: 101 }), null);
    expect(resolveCanvasTarget(target, after)).toEqual(target);
    expect(buildItemCanvasGraph(target, after, {}).missing).toBe(true);
  });

  it("follows the first session of the selected start only", () => {
    const chat = (swarm_start_id: string, swarm_session_id = "") => buildFlowMachine(makeFlowSnapshot({
      items: [{ ...sampleFlow().items[0], status: swarm_session_id ? "open" : "starting", swarm_start_id, swarm_session_id }],
    }), null);
    const target = decisionTarget(chat("a").decisionRows[0]);
    const graph = buildItemCanvasGraph(target, chat("a", "first"), {});
    expect(graph.nodes.find((n) => n.kind === "chat")?.sessionId).toBe("first");
    expect(buildItemCanvasGraph(target, chat("b", "other"), {}).missing).toBe(true);
    expect(buildItemCanvasGraph(decisionTarget(chat("").decisionRows[0]), chat("", "other"), {}).missing).toBe(true);
  });

  it("never redirects a pending or previously opened event to a replacement session", () => {
    const { events, items: [item] } = sampleFlow();
    const pending = { kind: "item" as const, rowId: `pending:${events[0].event_key}`, itemKey: item.item_key, eventKey: events[0].event_key };
    const original = buildFlowMachine(makeFlowSnapshot({ items: [item], events }), null);
    const opened = resolveCanvasTarget(pending, original);
    expect(opened).toMatchObject({ rowId: "chat:github_pr:2527" });

    const items = [{ ...item, swarm_session_id: "replacement" }];
    const replacement = { ...events[0], event_key: "github_pr:2527:s3", received_unix_secs: NOW };
    const current = buildFlowMachine(makeFlowSnapshot({ items, events: [replacement, ...events] }), null);
    const partial = buildFlowMachine(makeFlowSnapshot({ items, events, events_total: 101 }), null);
    const followup = { ...events[0], disposition: "rule_followup" };
    const orphan = buildFlowMachine(makeFlowSnapshot({ items, events: [followup] }), null);

    if (opened.kind !== "item") throw new Error("Expected a focused chat");
    expect(buildItemCanvasGraph(pending, current, {}).missing).toBe(true);
    expect(buildItemCanvasGraph(pending, partial, {}).missing).toBe(true);
    expect(buildItemCanvasGraph(pending, orphan, {}).missing).toBe(true);
    expect(buildItemCanvasGraph(opened, current, {}).missing).toBe(true);
  });

  it("tracks queued items on the 4-stage canvas and resolves settled events by eventKey", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);

    const pendingGraph = buildItemCanvasGraph(
      { kind: "item", rowId: "pending:ev-q1", itemKey: "linear:THI-418", eventKey: "ev-q1" },
      model,
      {},
    );
    expect(pendingGraph.missing).toBeUndefined();
    expect(pendingGraph.nodes.map((n) => n.kind)).toEqual(["event", "queued_next", "rules", "chat", "deliver"]);
    expect(pendingGraph.wires.some((w) => w.kind === "gate")).toBe(true);

    const settledFlow = (events: FlowSnapshot["events"], items = flow.items) =>
      buildFlowMachine({ ...flow, pending_events: [], pending_total: 0, items, events }, null);

    // The earlier skip wins a timestamp search, but only the second skip owns the target.
    const skipModel = settledFlow([
      ...flow.events,
      makeFlowEvent({ event_key: "ev-other", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 15, disposition: "rule_skipped: head already tracked" }),
      makeFlowEvent({ event_key: "ev-pr2527-2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 10, disposition: "rule_skipped: release PR", title: "PR #2527 head2" }),
    ]);
    const openTarget = { kind: "item" as const, rowId: "pending:ev-pr2527-2", itemKey: "github_pr:2527", eventKey: "ev-pr2527-2" };
    expect(resolveCanvasTarget(openTarget, skipModel)).toMatchObject({ kind: "item", rowId: "skip:ev-pr2527-2" });
    expect(buildItemCanvasGraph(openTarget, skipModel, {}).nodes.find((n) => n.kind === "rules")?.badge).toBe("Skipped (rule)");

    // Settled follow-up resolves directly to the tracked chat.
    const afterFollowup = settledFlow([
      ...flow.events,
      makeFlowEvent({ event_key: "ev-pr2527-3", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 12, disposition: "rule_followup" }),
    ]);
    const followupTarget = { kind: "item" as const, rowId: "pending:ev-pr2527-3", itemKey: "github_pr:2527", eventKey: "ev-pr2527-3" };
    expect(buildItemCanvasGraph(followupTarget, afterFollowup, {}).nodes.find((n) => n.kind === "chat")?.sessionId).toBe("sess-2527");
    expect(resolveCanvasTarget(followupTarget, afterFollowup)).toEqual({ kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527", sessionId: "sess-2527" });
  });
});

describe("Flow Infinite Canvas viewport, map & live session helpers", () => {
  it("fits small graphs at <=100%, fits tall maps without clipping, centers nodes, and projects minimap cues", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, swarmWithWorkers(2));
    const map = buildMapCanvasGraph(model, "chat:github_pr:2527", {
      "map:hub": { x: 420, y: 210 },
      "map-ev:pending:ev-q1": { x: 20, y: 260 },
    });

    expect(map.nodes.find((n) => n.kind === "hub")).toMatchObject({ x: 420, y: 210, title: "2. Flow Rules Hub" });
    const gateWire = map.wires.find((w) => w.kind === "gate" && w.label === "queued");
    expect(gateWire?.y1).toBe(gateWire?.y2);
    expect(map.wires.some((w) => w.label === "debounce")).toBe(true);

    const partial = buildFlowMachine({ ...flow, pending_total: 51 }, null);
    const partialMap = buildMapCanvasGraph(partial, null);
    expect(partialMap.nodes.find((n) => n.kind === "hub")?.hubCounts).toMatchObject({ pending: 51, debouncing: null });
    expect(map.nodes.some((n) => n.selected && n.itemKey === "github_pr:2527")).toBe(true);

    // Small single node on a large stage pins the Math.min(1, ...) zoom cap.
    const smallNode: CanvasNode = { id: "n1", kind: "rules", x: 0, y: 0, w: 200, h: 100, title: "Small", stageState: "done", tone: "done" };
    expect(fitViewport([smallNode], 1200, 800).zoom).toBe(1);

    // Tall 100-row map scales down past 0.08 so all nodes still fit inside a 760px stage without clipping.
    const tallItems = Array.from({ length: 100 }, (_, i) => makeFlowItem({ item_key: `github_pr:${i + 1}`, source: "github_pr", status: "open" }));
    const tallMap = buildMapCanvasGraph(buildFlowMachine(makeFlowSnapshot({ items: tallItems }), null), null);
    const tallFit = fitViewport(tallMap.nodes, 1100, 760);
    const maxY = Math.max(...tallMap.nodes.map((n) => n.y + n.h));
    expect(tallFit.zoom).toBeLessThan(0.08);
    expect(tallFit.y + maxY * tallFit.zoom).toBeLessThanOrEqual(760);

    // Default map selection aligns with resolveInitialCanvasTarget when only a pending item and a finished chat exist.
    const pendingPlusDone = buildFlowMachine(makeFlowSnapshot({
      pending_total: 1,
      pending_events: [{ event_key: "ev-p", item_key: "github_pr:50", source: "github_pr", title: "PR #50", status: "queued", created_unix_secs: NOW - 10, ready_after_unix_secs: NOW - 10 }],
      items: [makeFlowItem({ item_key: "github_pr:10", source: "github_pr", status: "done", swarm_session_id: "s-10" })],
    }), null);
    const defaultMap = buildMapCanvasGraph(pendingPlusDone, null);
    expect(defaultMap.nodes.find((n) => n.kind === "hub")).toMatchObject({ stageState: "waiting", tone: "waiting" });
    expect(defaultMap.nodes.find((n) => n.selected)?.itemKey).toBe("github_pr:50");

    expect(centerViewportOnNode({ x: 100, y: 50, w: 200, h: 100 }, 800, 600, { x: 0, y: 0, zoom: 1 })).toEqual({ x: 200, y: 200, zoom: 1 });
    expect(clampZoom(5)).toBe(1.6);
    expect(clampZoom(0.1)).toBe(0.4);

    const mini = projectMinimap(map.nodes, 160, 78);
    expect(mini).toHaveLength(map.nodes.length);
    expect(mini.some((r) => r.cue === "!")).toBe(true);
  });

  it("resolves default entry and live canvas session helpers cleanly", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);
    expect(resolveInitialCanvasTarget(model)).toEqual({ kind: "item", rowId: "chat:slack_mention:C1:90", itemKey: "slack_mention:C1:90", sessionId: "sess-wait" });

    const empty = buildFlowMachine(makeFlowSnapshot(), null);
    expect(resolveInitialCanvasTarget(empty)).toEqual({ kind: "map" });

    const swarm = swarmWithWorkers(2);
    expect(agentSignature(swarm, "sess-2527", "chair")).toContain("working:true");
    expect(isAgentWorking(swarm, "sess-2527", "chair")).toBe(true);

    // Custom session.chair_id and done-with-background-task both match isChair / paneStatus === "working".
    const customChairSnap = {
      version: 1,
      sessions: [session({ id: "sess-custom", cwd: "/tmp", created_at: NOW, adapter: "pty", chair_id: "c1" })],
      agents: {
        "sess-custom": [
          { id: "w1", role: "worker", state: "done" as const, alive: true, pane: "pty:1" },
          chair({ id: "c1", role: "chair", state: "done", pane: "pty:0", background: 1 }),
        ],
      },
    };
    expect(isAgentWorking(customChairSnap, "sess-custom", "chair")).toBe(true);

    // A pending event that hits a terminal exit (dispatch_failed) must not redirect to a later revision's skip.
    const failedExitModel = buildFlowMachine(makeFlowSnapshot({
      events: [
        makeFlowEvent({ event_key: "ev-h3", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 5, disposition: "rule_skipped: release PR" }),
        makeFlowEvent({ event_key: "ev-h2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 8, disposition: "dispatch_failed" }),
      ],
    }), null);
    const failedTarget = { kind: "item" as const, rowId: "pending:ev-h2", itemKey: "github_pr:2527", eventKey: "ev-h2" };
    expect(resolveCanvasTarget(failedTarget, failedExitModel)).toEqual(failedTarget);

    expect(sessionTargetMeta({ kind: "chat", itemKey: "github_pr:2527" }, "sess-2527", "chair").targetLabel).toContain("Chair");
    expect(readOnlyMessage({ kind: "worker", workers: [{ id: "w1", role: "worker", status: "ended", alive: false, holdsDelivery: false }] }, false, null)).toBe("worker pane ended");
    const emptyPreview = { id: "o1", text: "", full_lines: 0, full_bytes: 0, hidden_lines: 0 };
    expect(rowTextPreview({ kind: "shell", text: "", shell: { command: "git status", output: emptyPreview } })).toBe("$ git status");
  });
});

describe("Flow Infinite Canvas stage helpers", () => {
  it("labels delivery wire held even when chat is waiting and keeps background workers working", () => {
    const waitingHeld = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "github_pr:55", source: "github_pr", status: "waiting", holding_worker_ids: ["worker-2"], swarm_session_id: "sess-2527", created_unix_secs: NOW - 100 })],
      events: [makeFlowEvent({ event_key: "github_pr:55:s1", item_key: "github_pr:55", source: "github_pr", received_unix_secs: NOW - 100, disposition: "rule_spawned" })],
    }), swarmWithWorkers(2));
    const heldGraph = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:55", itemKey: "github_pr:55" }, waitingHeld, {});
    expect(heldGraph.wires.find((w) => w.id === "w-chat-deliver")).toMatchObject({ label: "held", dashed: true });

    // Grouped workers with background work show working (not done) even when server holding_worker_ids is empty.
    const bgWorkersSnap = makeSwarmSnapshot("sess-bg", [
      { id: "w1", role: "worker", state: "done", alive: true, pane: "pty:1", background: 1 },
      { id: "w2", role: "worker", state: "done", alive: true, pane: "pty:2" },
      { id: "w3", role: "worker", state: "done", alive: true, pane: "pty:3" },
    ]);
    const bgModel = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "github_pr:71", source: "github_pr", status: "open", holding_worker_ids: [], swarm_session_id: "sess-bg", created_unix_secs: NOW - 50 })],
    }), bgWorkersSnap);
    const bgGraph = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:71", itemKey: "github_pr:71" }, bgModel, {});
    expect(bgGraph.nodes.find((n) => n.kind === "workers_group")?.stageState).toBe("working");
    expect(bgGraph.wires.find((w) => w.id === "w-chat-deliver")?.label).not.toBe("held");
  });

  it("checks stage visibility, scope transitions, and map selection helpers", () => {
    const model = buildFlowMachine(sampleFlow(), null);
    const node: CanvasNode = { id: "n1", kind: "map_cluster", x: 100, y: 100, w: 200, h: 100, title: "T", stageState: "done", tone: "done", rowId: "pending:ev-q1", itemKey: "linear:THI-418", eventKey: "ev-q1" };
    const chatRef = { rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" };

    expect(isNodeOutsideStage(node, { x: 0, y: 0, zoom: 1 }, 800, 600)).toBe(false);
    expect(isNodeOutsideStage(node, { x: -400, y: 0, zoom: 1 }, 800, 600)).toBe(true);
    expect(initialSelectedMapRow({ kind: "map", selected: chatRef })).toEqual(chatRef);
    expect(mapNodeTargetRef(node)).toEqual({ rowId: "pending:ev-q1", itemKey: "linear:THI-418", eventKey: "ev-q1" });
    expect(resolveMapSelection(mapNodeTargetRef(node), model)).toMatchObject({ rowId: "pending:ev-q1", eventKey: "ev-q1" });
    expect(nextScopeTarget({ kind: "item", ...chatRef }, null, model)).toEqual({ kind: "map", selected: chatRef });
    expect(nextScopeTarget({ kind: "map" }, chatRef, model)).toEqual({ kind: "item", ...chatRef });
    expect(nextScopeTarget({ kind: "map" }, null, model)).toEqual(resolveInitialCanvasTarget(model));
  });
});
