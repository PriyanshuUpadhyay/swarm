import { useDeferredValue, useEffect, useMemo, useSyncExternalStore } from "react";
import { createStore } from "../core/store";
import type { codeRuns } from "./code-runs";

// The highlighter compiles WebAssembly at import. It loads in its own chunk after the first code
// block, so a failed load leaves plain code and never stops the app from starting.
const highlighter = createStore<typeof codeRuns | null>(null);
let loading: Promise<void> | null = null;
const runs = () => highlighter.state;

export function loadHighlighter(): Promise<void> {
  loading ??= import("./code-runs").then((m) => {
    highlighter.set(m.codeRuns);
  }, (error: unknown) => console.warn("Code colours are off:", error));
  return loading;
}

/** A longer block stays plain, so highlighting it cannot stall the page. */
export const HIGHLIGHT_MAX_LINES = 500;

export function HighlightedCode({ text, lang }: { text: string; lang: string }) {
  const ready = useSyncExternalStore(highlighter.subscribe, runs, runs);
  useEffect(() => void loadHighlighter(), []);
  // A streamed update colours at low priority, so typing in the composer is not blocked.
  const shown = useDeferredValue(text);
  const coloured = useMemo(
    () => (shown.split("\n").length > HIGHLIGHT_MAX_LINES ? null : ready?.(shown, lang) ?? null),
    [ready, shown, lang],
  );
  return <code className={`language-${lang}`}>{coloured ?? shown}</code>;
}
