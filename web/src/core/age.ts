/** Format an elapsed time in whole seconds. Archived chats use a one-minute minimum. */
export function formatAge(elapsedSeconds: number, style: "compact" | "archived" | "spaced" = "compact"): string {
  const seconds = Math.max(0, Math.floor(elapsedSeconds));
  if (seconds < 60 && style !== "archived") return `${seconds}${style === "spaced" ? " sec" : "s"}`;
  if (seconds < 3_600) return `${Math.max(1, Math.floor(seconds / 60))}${style === "spaced" ? " min" : "m"}`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3_600)}h`;
  return `${Math.floor(seconds / 86_400)}d`;
}
