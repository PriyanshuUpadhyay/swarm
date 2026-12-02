import { expect, it } from "vitest";
import { changesLayout, type FlowSnapshot, type FlowSource } from "./flow";

it("holds a source detail change, but not an age update on the same notice", () => {
  const slack: FlowSource = {
    name: "slack", state: "down", since_unix_secs: 300, last_event_unix_secs: null, last_error: "Connection closed",
  };
  const snapshot: FlowSnapshot = {
    version: 1, now_unix_secs: 360, day_start_unix_secs: 0, config: null, stopped: null,
    ignored_while_stopped: 0, watchdog: null, sources: [slack], runs: [], needs: [], events: [], unavailable: [],
  };
  const before = { snapshot, readError: false };
  const aged = { ...before, snapshot: { ...snapshot, now_unix_secs: 480, sources: [{ ...slack, since_unix_secs: 301 }] } };
  const detail = { ...aged, snapshot: { ...aged.snapshot, sources: [{ ...slack, last_error: "Connection refused by the source" }] } };

  expect(changesLayout(before, aged)).toBe(false);
  expect(changesLayout(aged, detail)).toBe(true);
});
