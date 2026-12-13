import { describe, expect, it } from "vitest";
import { buildItemCanvasGraph, buildMapCanvasGraph, resolveCanvasTarget } from "./flow-canvas";
import { FLOW_TEST_NOW, makeFlowEvent, makeFlowItem, makeFlowSnapshot, makeSwarmSnapshot, rowByKey } from "./flow-fixtures";
import { buildFlowMachine } from "./flow-machine";

const NOW = FLOW_TEST_NOW;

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

    // 5. Superseded matched_intake_keys resolves earlier Canvas targets, merges all loaded intakes into
    //    cross-item follow-up history, and claims every key so fallback decisions cannot steal earlier intakes.
    const supersededModel = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "chat:B", source: "github_pr", status: "open", swarm_session_id: "s-b", created_unix_secs: NOW - 200 })],
      events: [
        makeFlowEvent({
          event_key: "lead_followup:github_pr:72:s-b@1",
          item_key: "chat:B",
          trigger_key: "github_pr:72",
          matched_intake_key: "ev-72-b",
          matched_intake_keys: ["ev-72-a", "ev-72-b"],
          source: "github_pr",
          received_unix_secs: NOW - 10,
          disposition: "lead_followup",
        }),
        makeFlowEvent({ event_key: "lead_skip:github_pr:72@legacy", item_key: "github_pr:72", source: "github_pr", received_unix_secs: NOW - 5, disposition: "lead_skipped: extra" }),
        makeFlowEvent({ event_key: "ev-72-b", item_key: "github_pr:72", source: "github_pr", received_unix_secs: NOW - 20, disposition: "sent_to_lead", title: "PR #72 head2" }),
        makeFlowEvent({ event_key: "ev-72-a", item_key: "github_pr:72", source: "github_pr", received_unix_secs: NOW - 30, disposition: "sent_to_lead", title: "PR #72 head1" }),
      ],
    }), null);

    expect(
      resolveCanvasTarget({ kind: "item", rowId: "sent:ev-72-a", itemKey: "github_pr:72", eventKey: "ev-72-a", handoffUnixSecs: NOW - 30 }, supersededModel),
    ).toMatchObject({ kind: "item", rowId: "chat:chat:B" });
    expect(rowByKey(supersededModel.decisionRows, "chat:B").linkedEvents.map((e) => e.event_key)).toContain("ev-72-a");
    expect(rowByKey(supersededModel.decisionRows, "chat:B").linkedEvents.map((e) => e.event_key)).toContain("ev-72-b");
    expect(rowByKey(supersededModel.decisionRows, "github_pr:72").matchedIntakeKeys).toEqual([]);

    // 6. Blocked Lead chair marks map Hub and pending Lead node waiting rather than working.
    const blockedLead = buildFlowMachine(makeFlowSnapshot({
      sent_total: 1,
      sent_events: [{ event_key: "ev-blk", item_key: "github_pr:73", source: "github_pr", title: "PR #73", status: "delivered", created_unix_secs: NOW - 20, delivered_unix_secs: NOW - 20 }],
    }), makeSwarmSnapshot("lead-sess-1", [], "blocked"));

    const blockedMap = buildMapCanvasGraph(blockedLead, null, "lead-sess-1", {});
    expect(blockedMap.nodes.find((n) => n.id === "map:hub")).toMatchObject({ stageState: "waiting", tone: "waiting" });
    const blockedItem = buildItemCanvasGraph({ kind: "item", rowId: "sent:ev-blk", itemKey: "github_pr:73", eventKey: "ev-blk" }, blockedLead, "lead-sess-1", {});
    expect(blockedItem.nodes.find((n) => n.id === "lead:shared")).toMatchObject({ subtitle: "waiting", stageState: "waiting" });
  });
});
