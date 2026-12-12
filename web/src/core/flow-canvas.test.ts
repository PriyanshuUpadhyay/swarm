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
  fitViewport,
  initialSelectedMapRow,
  isNodeOutsideStage,
  mapNodeTargetRef,
  nextScopeTarget,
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
    lead_session_id: "lead-1",
    waiting_total: 1,
    pending_total: 1,
    sent_total: 1,
    pending_events: [
      { event_key: "ev-q1", item_key: "linear:THI-418", source: "linear", title: "[THI-418] Add retry budget", status: "pending", created_unix_secs: NOW - 20 },
    ],
    sent_events: [
      { event_key: "ev-s1", item_key: "slack_mention:C1:88", source: "slack_mention", title: "Slack #eng: check latency", status: "delivered", created_unix_secs: NOW - 50, delivered_unix_secs: NOW - 45 },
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
      makeFlowEvent({ event_key: "lead_spawn:github_pr:2527:s1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 200, disposition: "lead_spawned" }),
      makeFlowEvent({ event_key: "lead_followup:github_pr:2527:s2@1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 80, disposition: "lead_followup" }),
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

describe("Flow Infinite Canvas layout & viewport", () => {
  it("builds a 5-stage focused item canvas, bounds dragged delivery wires, and reports missing items explicitly", () => {
    const flow = sampleFlow();
    const smallModel = buildFlowMachine(flow, swarmWithWorkers(2));
    const g2 = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" }, smallModel, flow.lead_session_id, {});

    expect(g2.nodes.map((n) => n.kind)).toEqual(["event", "lead", "decision", "chat", "worker", "worker", "deliver"]);
    expect(g2.wires.some((w) => w.label === "held")).toBe(true);

    // Dragging Chat below or above Deliver keeps the delivery wire anchor clamped inside Chat's vertical bounds.
    const noWorkerModel = buildFlowMachine(flow, null);
    const draggedLow = buildItemCanvasGraph(
      { kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" },
      noWorkerModel,
      flow.lead_session_id,
      { "chat:chat:github_pr:2527": { x: 562, y: 400 } },
    );
    expect(draggedLow.wires.find((w) => w.id === "w-chat-deliver")?.y1).toBeGreaterThanOrEqual(424);

    const draggedHigh = buildItemCanvasGraph(
      { kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" },
      noWorkerModel,
      flow.lead_session_id,
      { "chat:chat:github_pr:2527": { x: 562, y: -600 } },
    );
    const highChat = draggedHigh.nodes.find((n) => n.kind === "chat");
    expect(highChat).toBeDefined();
    expect(draggedHigh.wires.find((w) => w.id === "w-chat-deliver")?.y1).toBeLessThanOrEqual((highChat?.y ?? 0) + (highChat?.h ?? 0) - 24);

    const manyModel = buildFlowMachine(flow, swarmWithWorkers(10));
    const g10 = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" }, manyModel, flow.lead_session_id, {});
    expect(g10.nodes.some((n) => n.kind === "workers_group")).toBe(true);
    expect(g10.nodes.some((n) => n.kind === "worker" && n.tone === "waiting")).toBe(true);

    const missing = buildItemCanvasGraph({ kind: "item", rowId: "pending:gone", itemKey: "gone" }, smallModel, flow.lead_session_id, {});
    expect(missing.missing).toBe(true);
    expect(missing.nodes).toHaveLength(0);
  });
});

describe("Flow Infinite Canvas target resolution", () => {
  it("tracks pending-to-sent transitions and resolves handoffs to the new decision rather than an older chat", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);

    // Focusing pending:ev-s1 still resolves when the queue row transitions to sent:ev-s1.
    const tracked = buildItemCanvasGraph(
      { kind: "item", rowId: "pending:ev-s1", itemKey: "slack_mention:C1:88", eventKey: "ev-s1", handoffUnixSecs: NOW - 50 },
      model,
      flow.lead_session_id,
      {},
    );
    expect(tracked.missing).toBeUndefined();
    expect(tracked.nodes.filter((n) => n.kind === "candidate")).toHaveLength(4);
    expect(tracked.wires.some((w) => w.kind === "gate")).toBe(true);

    const settledFlow = (events: FlowSnapshot["events"], items = flow.items) =>
      buildFlowMachine({ ...flow, sent_events: [], sent_total: 0, items, events }, null);

    // Even when the older PR 2527 chat stays open or replies after the skip (NOW-5), a new skip at NOW-10 resolves to the skip.
    const skipEvents = [
      ...flow.events,
      makeFlowEvent({ event_key: "lead_skip:github_pr:2527@999", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_skipped: dup push", title: "PR #2527 head2" }),
    ];

    const openSkipModel = settledFlow(skipEvents);
    const openTarget = { kind: "item" as const, rowId: "sent:ev-pr2527-2", itemKey: "github_pr:2527", eventKey: "ev-pr2527-2", handoffUnixSecs: NOW - 20 };
    expect(buildItemCanvasGraph(openTarget, openSkipModel, flow.lead_session_id, {}).nodes.find((n) => n.kind === "decision")?.badge).toBe("Skipped (Lead)");
    expect(resolveCanvasTarget(openTarget, openSkipModel)).toMatchObject({ kind: "item", rowId: "skip:lead_skip:github_pr:2527@999" });

    const laterReplyModel = settledFlow(
      skipEvents,
      flow.items.map((it) => (it.item_key === "github_pr:2527" ? { ...it, status: "replied", replied_unix_secs: NOW - 5 } : it)),
    );
    expect(buildItemCanvasGraph(openTarget, laterReplyModel, flow.lead_session_id, {}).nodes.find((n) => n.kind === "decision")?.badge).toBe("Skipped (Lead)");

    // When a later handoff at NOW-20 becomes a follow-up into an existing open chat (created NOW-200), resolve to that open chat.
    const afterFollowup = settledFlow([
      ...flow.events,
      makeFlowEvent({ event_key: "lead_followup:github_pr:2527:s2@2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 12, disposition: "lead_followup" }),
    ]);
    const followupTarget = { kind: "item" as const, rowId: "sent:ev-pr2527-3", itemKey: "github_pr:2527", eventKey: "ev-pr2527-3", handoffUnixSecs: NOW - 20 };
    expect(buildItemCanvasGraph(followupTarget, afterFollowup, flow.lead_session_id, {}).nodes.find((n) => n.kind === "chat")?.sessionId).toBe("sess-2527");
    expect(resolveCanvasTarget(followupTarget, afterFollowup)).toEqual({ kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" });

    // Two heads on one PR resolve independently via paired intake eventKey (H2 opens its skip, not H1's follow-up).
    const twoHeadsModel = settledFlow([
      makeFlowEvent({ event_key: "lead_skip:github_pr:2527@h2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_skipped: dup" }),
      makeFlowEvent({ event_key: "lead_followup:github_pr:2527:s2@h1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 12, disposition: "lead_followup" }),
      makeFlowEvent({ event_key: "ev-h2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 14, disposition: "sent_to_lead" }),
      makeFlowEvent({ event_key: "ev-h1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 15, disposition: "sent_to_lead" }),
    ]);
    expect(resolveCanvasTarget({ kind: "item", rowId: "sent:ev-h2", itemKey: "github_pr:2527", eventKey: "ev-h2", handoffUnixSecs: NOW - 14 }, twoHeadsModel)).toMatchObject({ rowId: "skip:lead_skip:github_pr:2527@h2" });

    // A cross-item follow-up from B into chat A at NOW-11 must not steal A's own skip at NOW-10.
    const crossSkipModel = settledFlow([
      makeFlowEvent({ event_key: "lead_skip:github_pr:2527@own", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_skipped: self" }),
      makeFlowEvent({ event_key: "lead_followup:slack_mention:C9:9:s2@b", item_key: "github_pr:2527", trigger_key: "slack_mention:C9:9", source: "slack_mention", received_unix_secs: NOW - 11, disposition: "lead_followup" }),
    ]);
    expect(resolveCanvasTarget({ kind: "item", rowId: "sent:ev-own-a", itemKey: "github_pr:2527", eventKey: "ev-own-a", handoffUnixSecs: NOW - 15 }, crossSkipModel)).toMatchObject({ rowId: "skip:lead_skip:github_pr:2527@own" });

    // Opening the only pending item must not label the already-sent row as "Queued next".
    const gPend = buildItemCanvasGraph({ kind: "item", rowId: "pending:ev-q1", itemKey: "linear:THI-418" }, model, flow.lead_session_id, {});
    expect(gPend.nodes.some((n) => n.kind === "queued_next")).toBe(false);
  });
});

describe("Flow Infinite Canvas viewport, map & live session helpers", () => {
  it("fits small graphs at <=100%, fits tall maps without clipping, centers nodes, and projects minimap cues", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, swarmWithWorkers(2));
    const map = buildMapCanvasGraph(model, "chat:github_pr:2527", flow.lead_session_id, {
      "map:hub": { x: 420, y: 210 },
      "map-ev:pending:ev-q1": { x: 20, y: 260 },
    });

    expect(map.nodes.find((n) => n.kind === "hub")).toMatchObject({ x: 420, y: 210 });
    const gateWire = map.wires.find((w) => w.kind === "gate" && w.label === "queued");
    expect(gateWire?.y1).toBe(gateWire?.y2);
    expect(map.nodes.some((n) => n.selected && n.itemKey === "github_pr:2527")).toBe(true);

    // Small single node on a large stage pins the Math.min(1, ...) zoom cap.
    const smallNode: CanvasNode = { id: "n1", kind: "decision", x: 0, y: 0, w: 200, h: 100, title: "Small", stageState: "done", tone: "done" };
    expect(fitViewport([smallNode], 1200, 800).zoom).toBe(1);

    // Tall 100-row map scales down past 0.08 so all nodes still fit inside a 760px stage without clipping.
    const tallItems = Array.from({ length: 100 }, (_, i) => makeFlowItem({ item_key: `github_pr:${i + 1}`, source: "github_pr", status: "open" }));
    const tallMap = buildMapCanvasGraph(buildFlowMachine(makeFlowSnapshot({ items: tallItems }), null), null, "lead-1");
    const tallFit = fitViewport(tallMap.nodes, 1100, 760);
    const maxY = Math.max(...tallMap.nodes.map((n) => n.y + n.h));
    expect(tallFit.zoom).toBeLessThan(0.08);
    expect(tallFit.y + maxY * tallFit.zoom).toBeLessThanOrEqual(760);

    // Default map selection aligns with resolveInitialCanvasTarget when only a pending item and a finished chat exist.
    const pendingPlusDone = buildFlowMachine(makeFlowSnapshot({
      pending_total: 1,
      pending_events: [{ event_key: "ev-p", item_key: "github_pr:50", source: "github_pr", title: "PR #50", status: "pending", created_unix_secs: NOW - 10 }],
      items: [makeFlowItem({ item_key: "github_pr:10", source: "github_pr", status: "done", swarm_session_id: "s-10" })],
    }), null);
    const defaultMap = buildMapCanvasGraph(pendingPlusDone, null, "lead-1");
    expect(defaultMap.nodes.find((n) => n.selected)?.itemKey).toBe("github_pr:50");

    expect(centerViewportOnNode({ x: 100, y: 50, w: 200, h: 100 }, 800, 600, { x: 0, y: 0, zoom: 1 })).toEqual({ x: 200, y: 200, zoom: 1 });
    expect(clampZoom(5)).toBe(1.6);
    expect(clampZoom(0.1)).toBe(0.4);

    const mini = projectMinimap(map.nodes, 160, 78);
    expect(mini).toHaveLength(map.nodes.length);
    expect(mini.some((r) => r.cue === "!")).toBe(true);
  });

  it("resolves 5A default entry and live canvas session helpers cleanly", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);
    expect(resolveInitialCanvasTarget(model)).toEqual({ kind: "item", rowId: "chat:slack_mention:C1:90", itemKey: "slack_mention:C1:90" });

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

    // A pending handoff that hits a terminal pre-Lead exit (lead_failed) must not redirect to a later revision's unpaired skip.
    const failedExitModel = buildFlowMachine(makeFlowSnapshot({
      events: [
        makeFlowEvent({ event_key: "lead_skip:github_pr:2527@h3", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 5, disposition: "lead_skipped: dup" }),
        makeFlowEvent({ event_key: "ev-h2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 8, disposition: "lead_failed" }),
      ],
    }), null);
    const failedTarget = { kind: "item" as const, rowId: "pending:ev-h2", itemKey: "github_pr:2527", eventKey: "ev-h2", handoffUnixSecs: NOW - 8 };
    expect(resolveCanvasTarget(failedTarget, failedExitModel)).toEqual(failedTarget);

    expect(sessionTargetMeta({ kind: "lead" }, "lead-1", "chair").targetLabel).toContain("Shared Lead");
    expect(readOnlyMessage({ kind: "worker", workers: [{ id: "w1", role: "worker", status: "ended", alive: false, holdsDelivery: false }] }, false, null)).toBe("worker pane ended");
    const emptyPreview = { id: "o1", text: "", full_lines: 0, full_bytes: 0, hidden_lines: 0 };
    expect(rowTextPreview({ kind: "shell", text: "", shell: { command: "git status", output: emptyPreview } })).toBe("$ git status");
  });
});

describe("Flow Infinite Canvas stage helpers & pairing guards", () => {
  it("labels delivery wire held even when chat is waiting and prevents off-page handoffs from stealing paired decisions", () => {
    const waitingHeld = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "github_pr:55", source: "github_pr", status: "waiting", holding_worker_ids: ["worker-2"], swarm_session_id: "sess-2527", created_unix_secs: NOW - 100 })],
      events: [makeFlowEvent({ event_key: "lead_spawn:github_pr:55:s1", item_key: "github_pr:55", source: "github_pr", received_unix_secs: NOW - 100, disposition: "lead_spawned" })],
    }), swarmWithWorkers(2));
    const heldGraph = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:55", itemKey: "github_pr:55" }, waitingHeld, "lead-1", {});
    expect(heldGraph.wires.find((w) => w.id === "w-chat-deliver")).toMatchObject({ label: "held", dashed: true });

    // H1's skip and chat follow-up are already paired to ev-h1; off-page unresolved ev-h2 must stay unresolved instead of stealing them.
    const pairedModel = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "github_pr:70", source: "github_pr", status: "open", swarm_session_id: "s-70", created_unix_secs: NOW - 100 })],
      events: [
        makeFlowEvent({ event_key: "lead_skip:github_pr:70@h1", item_key: "github_pr:70", matched_intake_key: "ev-h1", source: "github_pr", received_unix_secs: NOW - 10, disposition: "lead_skipped: dup" }),
        makeFlowEvent({ event_key: "lead_followup:github_pr:70:s-70@1", item_key: "github_pr:70", matched_intake_key: "ev-h1b", source: "github_pr", received_unix_secs: NOW - 12, disposition: "lead_followup" }),
      ],
    }), null);
    const h2Target = { kind: "item" as const, rowId: "sent:ev-h2", itemKey: "github_pr:70", eventKey: "ev-h2", handoffUnixSecs: NOW - 20 };
    expect(resolveCanvasTarget(h2Target, pairedModel)).toEqual(h2Target);

    // Grouped workers with background work show working (not done) even when server holding_worker_ids is empty.
    const bgWorkersSnap = makeSwarmSnapshot("sess-bg", [
      { id: "w1", role: "worker", state: "done", alive: true, pane: "pty:1", background: 1 },
      { id: "w2", role: "worker", state: "done", alive: true, pane: "pty:2" },
      { id: "w3", role: "worker", state: "done", alive: true, pane: "pty:3" },
    ]);
    const bgModel = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "github_pr:71", source: "github_pr", status: "open", holding_worker_ids: [], swarm_session_id: "sess-bg", created_unix_secs: NOW - 50 })],
    }), bgWorkersSnap);
    const bgGraph = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:71", itemKey: "github_pr:71" }, bgModel, "lead-1", {});
    expect(bgGraph.nodes.find((n) => n.kind === "workers_group")?.stageState).toBe("working");
    expect(bgGraph.wires.find((w) => w.id === "w-chat-deliver")?.label).not.toBe("held");
  });

  it("checks stage visibility, scope transitions, and map selection helpers", () => {
    const model = buildFlowMachine(sampleFlow(), null);
    const node: CanvasNode = { id: "n1", kind: "map_cluster", x: 100, y: 100, w: 200, h: 100, title: "T", stageState: "done", tone: "done", rowId: "pending:ev-s1", itemKey: "slack_mention:C1:88", eventKey: "ev-s1", handoffUnixSecs: NOW - 50 };
    const chatRef = { rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" };

    expect(isNodeOutsideStage(node, { x: 0, y: 0, zoom: 1 }, 800, 600)).toBe(false);
    expect(isNodeOutsideStage(node, { x: -400, y: 0, zoom: 1 }, 800, 600)).toBe(true);
    expect(initialSelectedMapRow({ kind: "map", selected: chatRef })).toEqual(chatRef);
    expect(mapNodeTargetRef(node)).toEqual({ rowId: "pending:ev-s1", itemKey: "slack_mention:C1:88", eventKey: "ev-s1", handoffUnixSecs: NOW - 50 });
    expect(resolveMapSelection(mapNodeTargetRef(node), model)).toMatchObject({ rowId: "sent:ev-s1", eventKey: "ev-s1" });
    expect(nextScopeTarget({ kind: "item", ...chatRef }, null, model)).toEqual({ kind: "map", selected: chatRef });
    expect(nextScopeTarget({ kind: "map" }, chatRef, model)).toEqual({ kind: "item", ...chatRef });
    expect(nextScopeTarget({ kind: "map" }, null, model)).toEqual(resolveInitialCanvasTarget(model));
  });
});
