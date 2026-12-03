import { expect, it } from "vitest";
import { changesLayout, flowBlockers, type FlowNeed, type FlowSnapshot, type FlowSource } from "./flow";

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
    lead_run_id: "lead-run", lead_result: { kind: "made", tasks: 1, limit: 12, reason: null },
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
