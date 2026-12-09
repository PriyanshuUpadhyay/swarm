// A chat that is starting (ADR 0149): full chat UI with setup progress centered in the transcript
// and the chat composer ready at the bottom. An unsubmitted draft stays in the composer when the
// chat opens; pressing the send key queues a message to send automatically once setup finishes.

import { ArrowUpIcon, CircleCheckIcon, Maximize2Icon, Minimize2Icon, TriangleAlertIcon } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import type { App } from "../core/app";
import { cliName, levelWord, outgoing, sendKeyOf, sends, type Run, type SendKey } from "../core/composer";
import { isComposing } from "../core/focus";
import { hasPendingImage, type Draft } from "../core/images";
import { setupFailure, type SetupRun } from "../core/lifecycle-state";
import { defaultRun, type Starting, type StartStep } from "../core/new-chat";
import { pick, type MenuRow } from "../core/slash";
import { Button } from "../components/ui/button";
import { Kbd } from "../components/ui/kbd";
import { cn } from "../lib/utils";
import { CliMark } from "./cli-mark";
import { DROP_RING, dropFiles } from "./composer-image";
import { Glyph } from "./glyph";
import { PromptBox, PromptImages } from "./prompt-box";
import { SlashMenu } from "./slash-menu";
import { useSlashMenu } from "./slash-menu-state";

export function StartingView({ app, start }: { app: App; start: Starting }) {
  const activeStep = [...start.steps].reverse().find((s) => s.state === "running");
  const statusLabel = activeStep ? (activeStep.words ?? activeStep.step) : "Getting ready";

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col" data-testid="starting-chat" data-state={start.error ? "failed" : "starting"}>
      <div className="relative min-h-0 flex-1">
        <div className="strip">
          <section className="strip-chat">
            <div className="transcript flex min-h-0 flex-1 flex-col">
              <div className="mx-auto flex w-full max-w-[760px] flex-1 flex-col">
                {start.prompt && <FirstPromptBubble prompt={start.prompt} />}
                <SetupCard app={app} start={start} />
                {start.queued.length > 0 && <QueuedBubbles queued={start.queued} showHint={!start.draft} />}
              </div>
            </div>
            {!start.error && <StartingComposer app={app} start={start} statusLabel={statusLabel} />}
          </section>
        </div>
      </div>
    </div>
  );
}

function FirstPromptBubble({ prompt }: { prompt: string }) {
  return (
    <div className="line pt-3">
      <div className="bubble-row">
        <div className="bubble">
          <div className="whitespace-pre-wrap">{prompt}</div>
        </div>
      </div>
    </div>
  );
}

function SetupCard({ app, start }: { app: App; start: Starting }) {
  const setupFailed = start.setup && start.setup.state !== "running" && start.setup.state !== "completed";
  return (
    <div className="my-auto flex flex-col items-center py-6">
      <div className="grid w-full max-w-[560px] gap-3 rounded-xl border border-border bg-surface p-4">
        <div className="flex items-center gap-2 text-sm font-medium">
          {start.error ? (
            <TriangleAlertIcon className="size-4 shrink-0 text-failed" aria-hidden />
          ) : (
            <Glyph form="working" size={16} className="shrink-0" aria-hidden />
          )}
          <span className="min-w-0 flex-1 truncate">{start.error ? "Chat did not start" : "Setting up chat"}</span>
          {start.branch && (
            <span className="truncate font-mono text-xs font-normal text-muted-foreground" title={start.branch}>
              {start.branch}
            </span>
          )}
        </div>
        <ol className="grid gap-1.5" aria-label="Start steps" aria-live="polite" data-testid="start-steps">
          {start.steps.length === 0 && !start.error && <Step state="running" text="Getting ready" />}
          {start.steps.map((s) => (
            <Step key={s.step} state={s.state} text={stepText(s, start.branch)} error={s.error} />
          ))}
        </ol>
        {start.setup && <SetupOutput setup={start.setup} />}
        {setupFailed && start.setup && <p className="text-sm text-failed">{setupFailure(start.setup)}</p>}
        {start.error && <Failed app={app} start={start} />}
      </div>
    </div>
  );
}

function stepText(s: StartStep, branch: string | null): string {
  const base = s.words ?? s.step;
  return s.step === "worktree" && branch ? `${base}: ${branch}` : base;
}

function QueuedBubbles({ queued, showHint }: { queued: string[]; showHint: boolean }) {
  return (
    <div className="pb-1">
      {queued.map((msg, i) => (
        <div key={`${i}:${msg}`} className="line" data-testid="starting-queued-row">
          {i === 0 && showHint && (
            <div className="flex h-5 items-center justify-end gap-1 text-xs text-muted-foreground">
              <Kbd>↑</Kbd> to edit queued messages
            </div>
          )}
          <div className="bubble-row">
            <div className="bubble queued">
              <div className="row-label">Queued</div>
              <div className="whitespace-pre-wrap">{msg}</div>
            </div>
          </div>
        </div>
      ))}
    </div>
  );
}

function SetupOutput({ setup }: { setup: SetupRun }) {
  const preRef = useRef<HTMLPreElement>(null);
  const pinnedRef = useRef(true);

  useEffect(() => {
    const el = preRef.current;
    if (el && pinnedRef.current) el.scrollTop = el.scrollHeight;
  }, [setup.output]);

  return (
    <pre
      ref={preRef}
      data-testid="setup-output"
      aria-label="Setup output"
      onScroll={(e) => {
        const el = e.currentTarget;
        pinnedRef.current = el.scrollTop + el.clientHeight >= el.scrollHeight - 8;
      }}
      className="max-h-[240px] overflow-auto rounded-lg border border-border bg-code p-2.5 font-mono text-xs break-words whitespace-pre-wrap select-text"
    >
      {setup.output || (setup.state === "running" ? "Waiting for output…" : "(no output)")}
    </pre>
  );
}

function Failed({ app, start }: { app: App; start: Starting }) {
  return (
    <div className="grid gap-2">
      <p className="text-sm break-words text-failed" role="alert" data-testid="start-error">
        {start.error}
      </p>
      <div className="flex gap-2">
        <Button type="button" size="sm" data-testid="start-retry" onClick={() => app.newChat.retry(start.id)}>
          Edit and retry
        </Button>
        <Button type="button" size="sm" variant="outline" onClick={() => app.newChat.dismiss(start.id)}>
          Close
        </Button>
      </div>
    </div>
  );
}

function startingCaption(start: Starting, sendKey: SendKey): string {
  if (hasPendingImage(start.draft)) return "Uploading image… Queue waits for the upload.";
  const waiting = start.queued.length;
  if (waiting > 0 && !start.draft) return "↑ to edit queued messages · Sends when ready.";
  if (waiting > 0) return `${waiting === 1 ? "1 message queued." : `${waiting} messages queued.`} Draft stays here until you send it.`;
  return sendKey === "return"
    ? "Draft stays here when ready. Press Return to queue."
    : "Draft stays here when ready. Press ⌘Return to queue.";
}

type KeyArgs = {
  e: React.KeyboardEvent<HTMLTextAreaElement>;
  start: Starting;
  sendKey: SendKey;
  slash: ReturnType<typeof useSlashMenu>;
  insert: (row: MenuRow) => void;
  queueMessage: () => void;
  changeDraft: (next: string) => void;
  pullQueued: () => void;
};

function handleEnterKey({ e, sendKey, slash, insert, queueMessage, changeDraft }: Omit<KeyArgs, "start" | "pullQueued">, plain: boolean) {
  if (slash.menu && slash.row && (plain || sends(e, sendKey))) {
    e.preventDefault();
    return insert(slash.row);
  }
  if (e.shiftKey && e.metaKey) return;
  if (sends(e, sendKey)) {
    e.preventDefault();
    return queueMessage();
  }
  if (e.metaKey || e.ctrlKey) {
    e.preventDefault();
    e.currentTarget.setRangeText("\n", e.currentTarget.selectionStart, e.currentTarget.selectionEnd, "end");
    changeDraft(e.currentTarget.value);
  }
}

function handleComposerKey(args: KeyArgs) {
  const { e, start, slash, insert, pullQueued } = args;
  if (isComposing(e.nativeEvent) || slash.onKeyDown(e, insert)) return;
  const plain = !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey;
  if (e.key === "Enter") return handleEnterKey(args, plain);
  if (e.key === "ArrowUp" && plain && start.draft === "" && start.queued.length > 0) {
    e.preventDefault();
    pullQueued();
  }
}

/** Bottom chat composer shown while the chat starts; matches ComposerBox layout so the swap to the
 *  live chat keeps the box in place and preserves the owner's draft. */
function StartingComposer({ app, start, statusLabel }: { app: App; start: Starting; statusLabel: string }) {
  const sendKey = useSyncExternalStore(app.subscribe, () => sendKeyOf(app.state.tree?.prefs), () => sendKeyOf(app.state.tree?.prefs));
  const savedRun = useSyncExternalStore(app.subscribe, () => defaultRun(app.state.tree?.prefs), () => defaultRun(app.state.tree?.prefs));
  const run = start.run.run ?? savedRun;
  const provider = run?.provider ?? null;
  const cwd = start.workspace ?? start.cwd;

  const boxRef = useRef<HTMLTextAreaElement>(null);
  const pickedCaret = useRef<number | null>(null);
  const [expanded, setExpanded] = useState(false);

  const boxDraft: Draft = {
    read: () => (Object.hasOwn(app.newChat.state.starts, start.id) ? app.newChat.state.starts[start.id].draft : ""),
    change: (next) => app.newChat.setDraft(start.id, next),
  };

  const slash = useSlashMenu({
    text: start.draft,
    provider,
    disabled: false,
    source: `${cwd}\n${provider}`,
    commands: () => (provider ? app.newChat.commands(cwd, provider) : Promise.resolve({ commands: [], note: null })),
    files: () => app.newChat.files(cwd),
  });

  useEffect(() => {
    if (!document.querySelector('[role="dialog"], [role="alertdialog"]')) boxRef.current?.focus();
  }, [start.id]);

  // Grows with text up to ~8 lines, matching ComposerBox.
  useLayoutEffect(() => {
    const el = boxRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = expanded ? "" : `${Math.min(el.scrollHeight, 200)}px`;
    if (pickedCaret.current !== null) {
      el.setSelectionRange(pickedCaret.current, pickedCaret.current);
      pickedCaret.current = null;
    }
  }, [start.draft, expanded]);

  const canQueue = outgoing(start.draft) !== null && !hasPendingImage(start.draft);
  const queueMessage = () => { if (canQueue) app.newChat.queue(start.id); };
  const insert = (row: MenuRow) => {
    if (!slash.menu) return;
    const next = pick(start.draft, slash.menu, row);
    pickedCaret.current = next.caret;
    boxDraft.change(next.text);
    slash.setCaret(next.caret);
  };
  const pullQueued = () => {
    pickedCaret.current = start.queued.join("\n\n").length;
    app.newChat.pullQueued(start.id);
  };

  return (
    <div className="chat-input shrink-0 px-6 pt-1 pb-4">
      <div className="mx-auto grid max-w-[760px] grid-cols-1 gap-2">
        <div data-testid="chat-status-line" className="flex h-7 min-w-0 items-center gap-2 text-sm text-muted-foreground">
          <Glyph form="working" size={12} className="shrink-0" aria-hidden />
          <span role="status" className="min-w-0 truncate">{statusLabel}</span>
        </div>
        <div>
          <div data-testid="composer-box" className={`relative rounded-2xl border border-border bg-surface focus-within:border-ring ${DROP_RING}`} {...dropFiles(app, boxDraft)}>
            {slash.open && slash.menu && (
              <SlashMenu id={slash.listId} menu={slash.menu} rows={slash.rows} current={slash.current} list={slash.shownList} select={slash.setSelected} choose={insert} />
            )}
            <PromptImages app={app} text={start.draft} change={boxDraft.change} />
            <div className="relative">
              <PromptBox
                app={app}
                draft={boxDraft}
                slash={slash}
                ref={boxRef}
                rows={2}
                className={cn("block w-full", expanded ? "h-[60vh]" : "max-h-[200px]", "resize-none bg-transparent px-3 pt-2.5 text-md outline-none placeholder:text-muted-foreground")}
                data-testid="composer"
                aria-label="Message the agent"
                placeholder="Message the agent. Press ⌘L to focus."
                value={start.draft}
                onChange={(e) => { boxDraft.change(e.target.value); slash.setCaret(e.target.selectionStart); }}
                onKeyDown={(e) => handleComposerKey({ e, start, sendKey, slash, insert, queueMessage, changeDraft: boxDraft.change, pullQueued })}
              />
            </div>
            <StartingComposerFooter
              run={run}
              expanded={expanded}
              sendKey={sendKey}
              canQueue={canQueue}
              menuOpen={Boolean(slash.menu)}
              boxRef={boxRef}
              toggleExpand={() => { setExpanded(!expanded); boxRef.current?.focus(); }}
              queueMessage={queueMessage}
            />
          </div>
          <div role="status" className="flex min-h-9 items-center gap-2 px-1 pt-1 text-xs text-muted-foreground" data-testid="start-queued">
            <span className="flex-1">{startingCaption(start, sendKey)}</span>
          </div>
        </div>
      </div>
    </div>
  );
}

function StartingComposerFooter({
  run, expanded, sendKey, canQueue, menuOpen, boxRef, toggleExpand, queueMessage,
}: {
  run: Run | null;
  expanded: boolean;
  sendKey: SendKey;
  canQueue: boolean;
  menuOpen: boolean;
  boxRef: React.RefObject<HTMLTextAreaElement | null>;
  toggleExpand: () => void;
  queueMessage: () => void;
}) {
  const runText = run ? [cliName(run.provider), run.model ?? "Default model", run.effort && levelWord(run.effort)].filter(Boolean).join(" · ") : null;
  return (
    <div className="flex items-center gap-2 px-2 pb-2 text-xs text-muted-foreground">
      {run && runText && (
        <span className="inline-flex min-w-0 items-center gap-1.5 rounded-md px-1.5 py-1">
          <CliMark provider={run.provider} />
          <span className="truncate">{runText}</span>
        </span>
      )}
      <span className="flex-1" />
      <Button
        variant="ghost"
        size="icon"
        data-testid="composer-expand"
        aria-label={expanded ? "Shrink composer" : "Expand composer"}
        title={expanded ? "Shrink composer" : "Expand composer"}
        onClick={toggleExpand}
      >
        {expanded ? <Minimize2Icon className="size-3.5" /> : <Maximize2Icon className="size-3.5" />}
      </Button>
      <Button
        size="send"
        data-testid="send"
        aria-label="Queue message"
        title={sendKey === "return" ? "Queue message (Return)" : "Queue message (⌘Return)"}
        disabled={!canQueue}
        onMouseDown={(e) => {
          if (e.button === 0 && !menuOpen && document.activeElement === boxRef.current) e.preventDefault();
        }}
        onClick={queueMessage}
      >
        <ArrowUpIcon className="size-4" />
      </Button>
    </div>
  );
}

function Step({ state, text, error }: { state: StartStep["state"]; text: string; error?: string | null }) {
  return (
    <li className="flex items-start gap-2 text-sm" data-state={state}>
      {state === "completed" ? (
        <CircleCheckIcon className="mt-0.5 size-4 shrink-0 text-done" aria-label="Done" />
      ) : state === "failed" ? (
        <TriangleAlertIcon className="mt-0.5 size-4 shrink-0 text-failed" aria-label="Failed" />
      ) : (
        <Glyph form="working" size={16} className="mt-0.5 shrink-0" label="Running" />
      )}
      <span className="min-w-0 break-words">
        {text}
        {error && <span className="block text-xs text-failed">{error}</span>}
      </span>
    </li>
  );
}
