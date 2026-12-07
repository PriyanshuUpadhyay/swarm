/** A smaller offset this soon after a wheel, touch or key up is the reader's own scroll. */
const USER_SCROLL_MS = 200;

/** The keys that scroll the transcript up. */
export const scrollsUp = (e: Pick<KeyboardEvent, "key" | "shiftKey">) =>
  e.key === "PageUp" || e.key === "Home" || e.key === "ArrowUp" || (e.key === " " && e.shiftKey);

/** Whether the reader has left the bottom by hand, after one scroll event. It turns on when the
 *  offset falls while the reader holds the pointer (a scrollbar drag) or soon after their own up
 *  input, not on a layout shift, and turns off only at the element's real bottom. */
export function leftByHand(left: boolean, s: { offset: number; lastOffset: number; now: number; lastInput: number; held: boolean; atRealBottom: boolean }): boolean {
  if (s.atRealBottom) return false;
  return left || (s.offset < s.lastOffset && (s.held || s.now - s.lastInput < USER_SCROLL_MS));
}
