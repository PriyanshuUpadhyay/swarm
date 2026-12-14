import { describe, expect, it } from "vitest";
import { buildItemCanvasGraph, buildMapCanvasGraph } from "./flow-canvas";
import { FLOW_TEST_NOW, makeFlowSnapshot, makeSwarmSnapshot } from "./flow-fixtures";
import { buildFlowMachine } from "./flow-machine";

const NOW = FLOW_TEST_NOW;

describe("Flow canvas Lead status", () => {
  it("marks map Hub and pending Lead node waiting when the Lead chair is blocked", () => {
    const blockedLead = buildFlowMachine(makeFlowSnapshot({
      sent_total: 1,
      sent_events: [
        {
          event_key: "ev-blk",
          item_key: "github_pr:73",
          source: "github_pr",
          title: "PR #73",
          status: "delivered",
          created_unix_secs: NOW - 20,
          delivered_unix_secs: NOW - 20,
          stale: false,
        },
      ],
    }), makeSwarmSnapshot("lead-sess-1", [], "blocked"));

    const blockedMap = buildMapCanvasGraph(blockedLead, null, "lead-sess-1", {});
    expect(blockedMap.nodes.find((n) => n.id === "map:hub")).toMatchObject({ stageState: "waiting", tone: "waiting" });

    const blockedItem = buildItemCanvasGraph(
      { kind: "item", rowId: "sent:ev-blk", itemKey: "github_pr:73", eventKey: "ev-blk" },
      blockedLead,
      "lead-sess-1",
      {},
    );
    expect(blockedItem.nodes.find((n) => n.id === "lead:shared")).toMatchObject({ subtitle: "waiting", stageState: "waiting" });
  });
});
