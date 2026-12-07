export const plural = (n: number, word: string, locale: string | null = "en-US") => `${n.toLocaleString(locale ?? undefined)} ${word}${n === 1 ? "" : "s"}`;

export function sourceLines(text: string): string[] {
  const lines = text.split(/\r\n|[\n\r]/);
  if (lines.at(-1) === "") lines.pop();
  return lines;
}

/** Pass null for a pending error message, or omit error when the caller owns the status. */
export function CutLine({ count, show, busy, error, testid }: { count: string; show: () => void; busy?: boolean; error?: string | null; testid?: string }) {
  return (
    <div className="cut-line">
      <span>… {count}</span>
      <button type="button" className="t-link" data-testid={testid} disabled={busy} onClick={show}>{busy ? "Loading…" : "Show all"}</button>
      {error !== undefined && <span role="status" className="text-failed empty:absolute">{error}</span>}
    </div>
  );
}
