import { describe, expect, it } from "vitest";
import { leftByHand } from "./scroll";

describe("the reader's own scroll-up", () => {
  it("holds after a wheel up or a scrollbar drag, ignores a layout shift, and ends at the real bottom", () => {
    const at = { offset: 996, lastOffset: 1000, now: 5050, lastInput: 5000, held: false, atRealBottom: false };
    expect(leftByHand(false, at)).toBe(true);
    expect(leftByHand(false, { ...at, lastInput: 0 })).toBe(false);
    expect(leftByHand(false, { ...at, lastInput: 0, held: true })).toBe(true);
    expect(leftByHand(true, { ...at, offset: 1040, atRealBottom: true })).toBe(false);
    // Content that shrinks at the bottom lowers the offset there; the reader is still at the bottom.
    expect(leftByHand(false, { ...at, atRealBottom: true })).toBe(false);
  });
});
