import { afterEach, describe, expect, it, vi } from "vitest";
import { clock } from "./clock";

afterEach(() => vi.useRealTimers());

describe("the clock with no listener", () => {
  it("reads the time itself, so a first render is not stale", () => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-12-07T10:00:00Z"));
    clock.subscribe(() => {})();
    vi.setSystemTime(Date.parse("2026-12-07T10:05:00Z"));
    expect(clock.now()).toBe(Date.parse("2026-12-07T10:05:00Z"));
  });
});
