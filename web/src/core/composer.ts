// Composer rules ported from the SwiftUI app (ComposerState, ComposerQueue, QueuedMessages,
// SwarmSessionInteraction, ChatUsage). Pure, so vitest covers them.

import type { Agent, Display, Session, UsageLimit } from "./api";
import { paneStatus } from "./panes";
import type { PromptQuestion, QuestionAnswerDraft } from "./question-card";
import type { Meter } from "./settings-types";
import type { Profile } from "./settings-types";

/** `swarm agents --json` `prompt`: a question on the agent's screen (ADR 0029). */
/** `input` marks a question that takes typed text, not a choice (Pi's text dialog). `screen` marks
 *  a screen card: `question` holds the pane's rows, and each choice presses one key (ADR 0159).
 *  `questions` carries a structured multi-question / MCQ / free-text batch answered in one submit. */
export type Prompt = {
  id: string;
  question: string;
  choices: string[];
  details?: string[];
  input?: boolean;
  screen?: boolean;
  questions?: PromptQuestion[];
};

/** A choice's index, typed text, or a full structured batch of question answers. */
export type Answer = number | { text: string } | { answers: QuestionAnswerDraft[] };

export type SendKey = "return" | "commandReturn";

/** The owner's send key; a missing pref is ⌘Return. */
export function sendKeyOf(prefs: { sendKey?: string } | undefined): SendKey {
  return prefs?.sendKey === "return" ? "return" : "commandReturn";
}

/** Only a bare Return, or ⌘Return when the setting says so, sends; any other Return adds a line. */
export function sends(e: Pick<KeyboardEvent, "metaKey" | "shiftKey" | "altKey" | "ctrlKey">, key: SendKey): boolean {
  return !e.shiftKey && !e.altKey && !e.ctrlKey && e.metaKey === (key === "commandReturn");
}

/** The text that leaves the box, or null when nothing should be sent. */
export function outgoing(draft: string): string | null {
  const text = draft.trim();
  return text ? text : null;
}

/** The text to type into a CLI, so the Enter after it can only submit (Composer.submission).
 *  A typed ESC interrupts the turn, so C0 controls other than TAB and LF go, and CR and CRLF become
 *  LF. A last word ending in `\` or `:`, or starting with `@`, `$` or `/`, gets one space, so a CLI
 *  popup does not take the Enter. */
export function submission(text: string): string {
  // eslint-disable-next-line no-control-regex
  const cleaned = text.replace(/\r\n?/g, "\n").replace(/[\x00-\x08\x0B\x0C\x0E-\x1F\x7F]/g, "");
  if (!cleaned || /\s$/.test(cleaned)) return cleaned;
  const word = cleaned.split(/\s+/).pop()!;
  return word.endsWith("\\") || word.endsWith(":") || "@$/".includes(word[0]) ? cleaned + " " : cleaned;
}

/** One message that the agent's CLI holds, as its screen lists it (ADR 0130). */
export type QueuedMessage = { mode: string; text: string; id: string; detail: string; display?: Display | null; body?: string | null; images?: string[] };

/** What the composer can do for one agent of a chat, from the snapshot. */
export type AgentInput = {
  /** The child agent's id; null for the chair. */
  who: string | null;
  provider: string | null;
  model: string | null;
  effort: string | null;
  /** The swarm account; null for the CLI's own login. */
  account: string | null;
  /** Why the composer cannot send now, or null. */
  disabled: string | null;
  /** True when no pane takes input at all; ⌘. and the prompt card need one. */
  unreachable: boolean;
  /** An unreachable chair whose own CLI session can start again in this chat (ADR 0107). */
  resumable: boolean;
  running: boolean;
  failed: boolean;
  /** The agent works, as every status surface shows it (paneStatus): its turn runs, or a background
   *  task runs after it. False for a closed pane or a missing agent. */
  works: boolean;
  waiting: boolean;
  usageLimit?: UsageLimit;
  turnStartTimeS?: number;
  turnClockTimeS?: number;
  prompt: Prompt | null;
  /** Claude and pi in tmux keep a queue that Up pulls back (ADR 0038). */
  pullBack: boolean;
  /** The messages the CLI holds, as its screen lists them; empty when swarm does not read them. */
  queue: QueuedMessage[];
};

/** The name used by the composer and by Stop. */
export const inputTarget = (agent: AgentInput) => agent.who ?? (agent.provider ? `the ${agent.provider} agent` : "the agent");

export const MISSING_ADAPTER = "This session does not record an adapter, so Swarm cannot reach its panes.";

/** The providers whose chat can branch from a message. */
const BRANCH_PROVIDERS = ["claude", "pi"];

/** Esc Esc and Branch from here need the chair not working and of a CLI that can branch. */
export const canBranch = (agent: AgentInput) => agent.who === null && !agent.running && BRANCH_PROVIDERS.includes(agent.provider ?? "");

export const canPullQueued = (agent: AgentInput, queued: number, draftEmpty: boolean) =>
  agent.pullBack && !agent.disabled && queued > 0 && draftEmpty;

/** A live usage limit can outlast the turn while the pane still reports working. */
export const runActive = (agent: AgentInput) => agent.running && !agent.usageLimit;

/** The chair's input, or the input of the child agent `child` (ChildColumnView). */
export function agentInput(session: Session | undefined, agents: readonly Agent[] | undefined, child: string | null = null): AgentInput {
  const agent = agents?.find((a) => a.id === (child ?? "orchestrator"));
  const provider = (agent?.provider as string | null | undefined) ?? (child ? null : session?.chair_provider) ?? null;
  const prompt = (agent?.prompt as Prompt | null | undefined) ?? null;

  const adapter = session?.adapter?.trim() || null;
  let disabled: string | null = null;
  // A child with no live pane has no column (ADR 0083), so only the chair's pane is checked here.
  if (!adapter) disabled = MISSING_ADAPTER;
  else if (!child && !agent?.pane) disabled = "The chair has no pane to receive input.";
  else if (!child && agent?.alive === false) disabled = "This chat's pane has closed. Start a new chat or switch model.";
  const unreachable = disabled !== null;

  // A blocked agent has a dialog open, where Enter means yes, so typed text could approve a tool.
  // A picker that waits on the owner shows as a card too. The card is above the box, or comes with
  // the next listing.
  const waiting = !unreachable && (agent?.state === "blocked" || prompt !== null);
  if (waiting) disabled = "The agent is asking a question. Answer it above first.";

  return {
    who: child,
    provider,
    model: (agent?.model as string | undefined) ?? null,
    effort: (agent?.effort as string | undefined) ?? null,
    account: (agent?.account as string | undefined) ?? null,
    disabled,
    unreachable,
    resumable: unreachable && !child && provider !== null && typeof session?.chair_id === "string",
    running: agent?.state === "working",
    failed: agent?.state === "error",
    works: !!agent && paneStatus(agent) === "working",
    waiting,
    usageLimit: !child && !waiting && agent?.alive === true && !unreachable ? agent.usage_limit ?? undefined : undefined,
    turnStartTimeS: agent?.turn_start_time_s,
    turnClockTimeS: agent?.turn_clock_time_s,
    prompt: unreachable ? null : prompt,
    pullBack: (provider === "claude" || provider === "pi") && (adapter === "tmux" || adapter === "tmux-swarm"),
    queue: (agent?.queue as QueuedMessage[] | undefined) ?? [],
  };
}

/** `/api/rows` `usage` (view::ChatUsage). */
export type Usage = { context?: { context_tokens?: number | null } | null; remaining_percent?: number | null } | null;

const compact = (n: number) => new Intl.NumberFormat("en-US", { notation: "compact" }).format(n);

/** The composer's context line (ChatUsage.contextMeter). */
export function usageLabel(usage: Usage): string {
  const tokens = usage?.context?.context_tokens;
  if (tokens == null) return "Context";
  if (usage?.remaining_percent != null) return `Context ${usage.remaining_percent}% left`;
  return `Context ${compact(tokens)}`;
}

/** The context line's tooltip, which says what its number measures. */
export function usageTitle(usage: Usage): string {
  const tokens = usage?.context?.context_tokens;
  if (tokens == null) return "The context of this chat is not known yet.";
  if (usage?.remaining_percent != null) return `Context of this chat: ${usage.remaining_percent}% of the window is left.`;
  return `Context of this chat: ${compact(tokens)} tokens.`;
}

const CLI_NAMES: Record<string, string> = { claude: "Claude", codex: "Codex", agy: "AGY", pi: "Pi" };

/** The CLI's name in the chip, the popover's groups, and the outcome line. */
export function cliName(id: string): string {
  return Object.hasOwn(CLI_NAMES, id) ? CLI_NAMES[id] : id;
}

/** The CLI whose accounts a run uses. Pi's `claude-bridge/` models run `claude`, so they take a
 *  Claude account; Pi's `default` model is left to the launch, which reads Pi's settings. */
export function accountCli(provider: string, model: string | null): string {
  if (provider !== "pi") return provider;
  return model?.startsWith("claude-bridge/") ? "claude" : model?.startsWith("openai-codex/") ? "codex" : provider;
}

/** The run chip: `account · model · thinking`. AGY, and Pi with no Claude or Codex account, have no swarm
 *  account, so their CLI name stands in. */
export function runLabel(input: AgentInput): string {
  return [input.account ?? (input.provider ? cliName(input.provider) : null), input.model ?? "Default model", input.effort].filter(Boolean).join(" · ");
}

const LEVEL_WORDS: Record<string, string> = { minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "Extra high", max: "Max", ultra: "Ultra" };

/** A thinking level in plain words; an id the app does not know shows as the CLI wrote it. */
export function levelWord(id: string): string {
  return Object.hasOwn(LEVEL_WORDS, id) ? LEVEL_WORDS[id] : id;
}

/** The chip's tooltip: the account and its email when known, then the model and level. */
export function runTip(run: Run, email: string | null = null): string {
  const who = run.account ? `${cliName(run.provider)} account: ${run.account}${email ? ` (${email})` : ""}` : `${cliName(run.provider)} login`;
  return `${who}\n${[run.model ?? "Default model", run.effort && levelWord(run.effort)].filter(Boolean).join(" · ")}`;
}

// Eight hues at one lightness and chroma, so each dot reads the same on both themes.
const ACCOUNT_HUES = [250, 150, 30, 300, 80, 200, 0, 120];

/** One color per account name, the same on every load. */
export function accountColor(name: string): string {
  let h = 0;
  for (const c of name) h = (h * 31 + c.codePointAt(0)!) >>> 0;
  return `oklch(0.68 0.14 ${ACCOUNT_HUES[h % ACCOUNT_HUES.length]})`;
}

/** A meter window's short name: 5h, wk, or the window id. A named Codex limit (`<id>:<window>`)
 *  keeps its id in front, so two limits of one account do not read the same. */
function windowName(m: Meter): string {
  // Claude's Fable week ("fb", src/usage/claude.rs) is a week as long as the plain one.
  const limit = m.window === "fb" ? "Fable " : m.window?.includes(":") ? `${m.window.split(":")[0]} ` : "";
  if (m.window_minutes === 10080 || m.window === "7d") return `${limit}wk`;
  if (m.window_minutes && m.window_minutes % 60 === 0 && m.window_minutes < 1440) return `${limit}${m.window_minutes / 60}h`;
  return m.window ?? m.label;
}

/** What is left in each limit window of one account ("5h 62% · wk 40%"), and the lowest for its
 *  bar. With no meter read, the account list's summary stands in. */
export function limitText(meters: readonly Meter[], provider: string, account: string, summary: string | null): { text: string; left: number | null } {
  const mine = meters.filter((m) => m.provider === provider && m.account === account && m.used_pct !== null);
  if (!mine.length) return { text: summary ?? "", left: null };
  const left = mine.map((m) => 100 - m.used_pct!);
  return { text: mine.map((m, i) => `${windowName(m)} ${left[i]}%`).join(" · "), left: Math.min(...left) };
}

/** One agent run: what the popover picks. */
export type Run = { provider: string; model: string | null; effort: string | null; account: string | null };

export type Carry = (typeof CARRY_OPTIONS)[number][0];

/** What `/api/chat/continue` does with the old chat. */
export type SwitchCarry = Carry | "resume";

export type Outcome = "none" | "resume" | "handoff";

/** What to bring on a CLI switch (Settings). */
export const CARRY_OPTIONS = [
  ["file", "File"],
  ["summary", "Summary"],
  ["clean", "No history"],
] as const satisfies [string, string][];

/** The limit shortcut always uses a file (ADR 0168). Other picks keep an explicit no-history choice. */
export function handoffCarry(chair: AgentInput, saved: Carry, limitPicker = false): Carry {
  if (limitPicker) return "file";
  return saved === "summary" && (chair.unreachable || chair.failed || chair.usageLimit) ? "file" : saved;
}

export function savedCarry(prefs: { switchCarry?: string } | undefined): Carry {
  const mode = prefs?.switchCarry;
  return CARRY_OPTIONS.find(([key]) => key === mode)?.[0] ?? "file";
}

/** One CLI resumes its own session. Another CLI continues this chat in a linked session. */
export function switchOutcome(current: Run, draft: Run): Outcome {
  if (current.provider !== draft.provider) return "handoff";
  if (current.model === draft.model && current.effort === draft.effort && current.account === targetAccount(current, draft)) return "none";
  return "resume";
}

/** The account a resume runs on. A Codex chat with no account picked stays in its own. */
function targetAccount(current: Run, draft: Run): string | null {
  return draft.provider === "codex" ? (draft.account ?? current.account) : draft.account;
}

const REREAD = "The next reply re-reads the whole chat once, so it costs more.";

/** The What happens line under the popover (design A). `label` names the draft's model. */
export function outcomeText(outcome: Outcome, current: Run, draft: Run, carry: Carry, label: string): string {
  if (outcome === "none") return "Pick a change to see what will happen.";
  const target = [label, draft.effort && levelWord(draft.effort)].filter(Boolean).join(" · ");
  return outcome === "handoff" ? handoffLine(draft, target, carry) : outcome === "resume" ? resumeLine(current, draft, target) : (outcome satisfies never);
}

function handoffLine(draft: Run, target: string, carry: Carry): string {
  const history = { file: "the chat text in a file", summary: "a summary", clean: "no history" }[carry];
  return `This chat continues on ${cliName(draft.provider)} · ${target} with ${history}. Thinking, tools and attachments do not carry.`;
}

function resumeLine(current: Run, draft: Run, target: string): string {
  const account = targetAccount(current, draft);
  if (current.account !== account) {
    const on = current.model !== draft.model || current.effort !== draft.effort ? ` on ${target}` : "";
    const who = account ?? "the default account";
    // A Codex session lives in one account's home, so the move copies it there.
    if (draft.provider === "codex") return `Moves this chat${on} to ${who}. History stays. Usage now counts against ${who}. The next reply re-reads the whole chat once.`;
    return `Restarts this chat${on} under ${who}. History stays. Usage now counts against ${who}. The next reply may re-read the chat once.`;
  }
  if (current.model !== draft.model) return `Restarts this chat on ${target}. History stays. ${REREAD}`;
  return `Restarts this chat on ${draft.effort ? levelWord(draft.effort) : "the default"} thinking. History stays. ${REREAD}`;
}

/** The levels a model can run on: its own list within the CLI's, or the CLI's. */
export function modelLevels(cli: string[], model: string[] | undefined): string[] {
  return model ? model.filter((level) => cli.includes(level)) : cli;
}

/** The draft after a pick of model `m` of CLI `cli`. The draft keeps its level when the model
 *  takes it, else the model's default, else the CLI's, and its account while the login stays; back on the chat's own login, the
 *  chat's account comes back. */
export function chooseModel(current: Run, draft: Run, cli: { id: string; efforts: string[]; default_effort: string }, m: { id: string; efforts?: string[]; default_effort?: string } | string): Run {
  const model = typeof m === "string" ? m : m.id;
  // launch takes only the CLI's own levels, also when the model lists more.
  const allowed = modelLevels(cli.efforts, typeof m === "string" ? undefined : m.efforts);
  const own = typeof m === "string" ? undefined : m.default_effort;
  const effort = [draft.effort, own, cli.default_effort].find((l) => l && allowed.includes(l)) ?? allowed[0] ?? null;
  const login = accountCli(cli.id, model);
  const account = login === accountCli(draft.provider, draft.model) ? draft.account : login === accountCli(current.provider, current.model) ? current.account : null;
  return { provider: cli.id, model, effort, account };
}

/** A profile's run: its first runner, on the CLI's login. */
export function profileRun(profile: Profile | undefined): Run | null {
  const r = profile?.runners[0];
  return r ? { provider: r.provider, model: r.model, effort: r.effort, account: null } : null;
}

export const sameRun = (a: Run | null, b: Run | null) => a?.provider === b?.provider && a?.model === b?.model && a?.effort === b?.effort && a?.account === b?.account;
