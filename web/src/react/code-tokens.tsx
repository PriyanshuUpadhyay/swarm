import { useEffect, useMemo, useSyncExternalStore } from "react";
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

export function HighlightedCode({ text, lang }: { text: string; lang: string }) {
  const ready = useSyncExternalStore(highlighter.subscribe, runs, runs);
  useEffect(() => void loadHighlighter(), []);
  const coloured = useMemo(() => ready?.(text, lang) ?? null, [ready, text, lang]);
  return <code className={`language-${lang}`}>{coloured ?? text}</code>;
}
