import { plural } from "./count";
import type { App } from "./app";
import { isChair } from "./panes";
import type { Ask } from "./app-types";
import type { Run, SwitchCarry } from "./composer";

/** The fields of `GET /api/workspace/new-options` that the place menu reads. */
export type NewOptions = {
  defaultBranch: string | null;
  /** Free branches, which a new worktree checks out. */
  branches: string[];
  /** Each checked-out branch but the default, with its worktree; picking one opens it. */
  checkouts: Record<string, string>;
  setup_script: string | null;
};

export type Issue = { number: number; title: string; body: string; url?: string; labels?: { name: string }[] };

/** One setup script run, from its `setup` stream frames. */
export type SetupRun = {
  workspace: string | null;
  state: "running" | "completed" | "failed" | "timeout";
  output: string;
  exitCode: number | null;
  error: string | null;
};

/** The End or Archive dialog's words for `chats` chats (`title` names the first) with `agents` open
 *  panes, `busy` of them in a turn. */
export function endConfirm(chats: number, title: string, archive: boolean, agents: number, busy: number): Omit<Confirm, "run"> {
  const many = chats > 1;
  const verb = archive ? "Archiving" : "Ending";
  return {
    title: `${archive ? "Archive" : "End"} ${many ? `${chats} chats` : `“${title}”`}?`,
    body: `${busy ? `${plural(busy, "agent", false)} still working. ${verb} stops them.` : `${verb} closes ${many ? "their" : "its"} agent${agents > 1 ? "s" : ""}.`}${archive ? (many ? " The chats move to Archived." : " The chat moves to Archived.") : ""}`,
    action: `${archive ? "Archive" : "End"} ${many ? `${chats} Chats` : "Chat"}`,
  };
}

/** The session's live agents, children before the chair, as `/api/agent/close` takes them. */
export function liveAgents(app: App, session: string): string[] {
  const { info, agents } = app.agentsOf(session);
  const live = agents.filter((a) => a.alive);
  const chair = (a: (typeof live)[number]) => info !== undefined && isChair(a, info);
  return [...live.filter((a) => !chair(a)).map((a) => a.id), ...(live.some(chair) ? ["chair"] : [])];
}

/** A switch phase after which nothing more runs. */
export function isSettled(phase: string): boolean {
  return phase === "completed" || phase === "failed" || phase === "cancelled";
}

/** A switch model run, from its `handoff` stream frames (P3b). */
export type Handoff = { old: string; attempt: string; phase: string; canCancel: boolean; error: string | null; carry?: SwitchCarry };

export function handoffFrame(h: Handoff | undefined, data: Record<string, unknown>): Omit<Handoff, "error"> | null {
  if (!h || data.attempt !== h.attempt || isSettled(h.phase)) return null;
  return {
    ...h,
    phase: String(data.phase),
    carry: data.carry === "file" ? "file" : h.carry,
    canCancel: data.canCancel === true,
  };
}

/** Enter takes the action, the usual default of a confirm; `cancelFirst` gives Enter to Cancel for
 *  a step that loses data, such as a folder delete. */
export type Confirm = { title: string; body: string; action: string; blocked?: boolean; cancelFirst?: boolean; run: () => Promise<unknown> };

/** One row of `GET /api/sessions/archived`. */
export type ClosedChat = { title?: string; id: string; cwd: string; archivedAt: number; chair_provider: string | null };

/** `GET /api/chats/importable`: a chat on another adapter that the app can show. */
export type ImportableChat = { id: string; workspace: string; title: string; provider: string | null; lastActivity: number; running: boolean };

export type LimitPicker = "account" | "model";

export type Dialog =
  | { kind: "project"; mode: "create" | "import"; path: string; importChoice: string | null; existing: string | null }
  | { kind: "setupScript"; project: string; title: string }
  | { kind: "closed" }
  | { kind: "imports" }
  | ({ kind: "rename" } & Ask)
  | ({ kind: "confirm"; done: () => void } & Confirm)
  | ({ kind: "settingsConfirm" } & Pick<Confirm, "body" | "action" | "run">);

export const isDialog = <K extends Dialog["kind"]>(dialog: Dialog | null, kind: K): dialog is Extract<Dialog, { kind: K }> => dialog?.kind === kind;

export type LifeState = {
  dialog: Dialog | null;
  /** The chat that Switch model continues. */
  switchModel: string | null;
  limitPicker?: LimitPicker | null;
  favoritePick?: { session: string; label: string };
  pendingSwitch?: Readonly<Record<string, Run>>;
  endedRun?: Readonly<Record<string, Run>>;
  resuming?: Readonly<Record<string, boolean>>;
  /** Each chat's switch, by its session; a switch blocks only its own chat. */
  handoffs: Record<string, Handoff>;
};

// ponytail: the start view keeps the last 256 KiB of setup output; a log view if scripts get chatty.
const OUTPUT_CAP = 256 * 1024;

/** Applies one `setup` frame. A run follows the first workspace that starts while it waits. */
export function setupFrame(run: SetupRun | null, frame: Record<string, unknown>): SetupRun | null {
  const workspace = String(frame.workspace);
  if (!run) return frame.state === "running" ? { workspace, state: "running", output: "", exitCode: null, error: null } : null;
  if (run.workspace !== workspace) return run;
  if (frame.state === "output") {
    const output = run.output + String(frame.text ?? "");
    return { ...run, output: output.length > OUTPUT_CAP ? output.slice(-OUTPUT_CAP) : output };
  }
  if (frame.state === "completed" || frame.state === "failed" || frame.state === "timeout")
    return { ...run, state: frame.state, exitCode: typeof frame.exit_code === "number" ? frame.exit_code : null, error: frame.error ? String(frame.error) : null };
  return run;
}

/** What a failed setup script did. */
export function setupFailure(run: SetupRun): string {
  const why = run.state === "timeout" ? "timed out" : run.exitCode !== null ? `failed with exit code ${run.exitCode}` : `failed: ${run.error ?? "unknown error"}`;
  return `The setup script ${why}.`;
}
