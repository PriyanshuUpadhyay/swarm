import { describe, expect, it } from "vitest";
import { liveTime } from "./transcript";

describe("a running tool's live time", () => {
  it("shows the whole time since a start", () => {
    const now = Date.parse("2026-12-07T10:01:05.400Z");
    expect(liveTime("2026-12-07T10:01:02Z", now)).toBe("3s");
    expect(liveTime("2026-12-07T10:00:00Z", now)).toBe("1m 5s");
    expect(liveTime("not a time", now)).toBeUndefined();
  });
});
