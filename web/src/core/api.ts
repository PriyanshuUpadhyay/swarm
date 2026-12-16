// HTTP client for `swarm serve`. The page saves the token in local storage (ADR 0088).

import { imagePaths } from "./images";
import { type FlowResendTarget, type FlowSnapshot, type FlowStepResult, type SetupReadResponse, type SetupStep } from "./flow";
import type { ChoiceOp, TreeName, TreeView, TabsView } from "./nav";

export type Session = {
  id: string;
  cwd: string;
  created_at: number;
  chair_provider: string | null;
  continuation_of?: string | null;
  adapter: string | null;
  project: string | null;
  workspace: string | null;
  [field: string]: unknown;
};

export type UsageLimit = { reset_label?: string | null };
export type Agent = { id: string; role: string; state: string | null; alive: boolean | null; usage_limit?: UsageLimit | null; turn_start_time_s?: number; turn_clock_time_s?: number; /** Running background tasks of a done turn. */ background?: number; [field: string]: unknown };

export type Snapshot = { version: number; sessions: Session[]; agents: Record<string, Agent[]> };

export function hasLinkedHistory(snapshot: Snapshot | null, id?: string): boolean {
  return snapshot?.sessions.some((s) => !!s.continuation_of && (id === undefined || s.id === id)) ?? false;
}

export type Page = { start_offset: number; end_offset: number; older_cursor?: string | null };

// Row wire types from `src/view` (P0-U1). An absent field means null, false or [].
export type ToolState = "waiting" | "finished" | "failed" | "interrupted" | "unreported";

/** `tail` holds the last lines of a cut tool output; absent when `text` already ends with them. */
export type TextPreview = { id: string; text: string; is_truncated?: boolean; full_lines: number; full_bytes: number; hidden_lines: number; tail?: string };

export type DiffPreview = {
  old_path?: string;
  id: string;
  path: string;
  patch: string;
  full_lines: number;
  full_bytes: number;
  omitted_lines: number;
  shortened_lines: number;
  added: number;
  removed: number;
};

export type ToolActivity = {
  name: string;
  input: unknown;
  output?: TextPreview;
  diffs?: DiffPreview[];
  state: ToolState;
  command?: string;
  path?: string;
  duration_seconds?: number;
  started_at?: string;
  exit_code?: number;
  header_title: string;
  skill_body?: TextPreview;
};

export type CommandChip = { name: string; arguments: string; skill_body?: TextPreview; output?: TextPreview };

export type ShellRun = { command?: string; output: TextPreview; exit_code?: number };

export type FoldSummary = {
  commands: number;
  waits: number;
  other_tools?: { name: string; count: number }[];
  rings: number;
  failed: number;
  interrupted: number;
  unreported: number;
  is_running?: boolean;
  latest_title: string;
  duration_seconds?: number;
  state: ToolState;
  text: string;
};

/** One step of a `todoList` row; `activeText` shows while the step runs. */
export type TodoItem = { text: string; status: "pending" | "in_progress" | "completed"; active_text?: string };
export type SubagentChild = { call_id: string; description: string; state?: string };
export type SubagentRun = { call_id: string; other_call_ids?: string[]; children?: SubagentChild[]; agent_type: string; description: string; state: ToolState; result?: TextPreview };

type RowCommon = {
  id: string;
  text: string;
  detail?: string;
  source_ids?: string[];
  source_session?: string;
  turn?: "none" | "starts" | "ends" | "mid_turn";
  collapsed?: boolean;
  order: [number, number];
  display?: Display | null;
  body_mode?: BodyMode;
  patch?: Record<string, PatchInfo>;
  find?: FindPart[];
  images?: string[];
};

type Body =
  | { kind: "user"; queued_prompt?: boolean }
  | { kind: "assistant" | "thought" | "question" | "error" | "notice" | "result" | "divider" | "model_change" | "queued" | "proposedPlan" }
  | { kind: "toolUse"; tool?: ToolActivity }
  | { kind: "subagent"; subagent?: SubagentRun }
  | { kind: "toolResult"; status?: string; output?: TextPreview }
  | { kind: "diff"; diff?: DiffPreview }
  | { kind: "shell"; shell?: ShellRun }
  | { kind: "system"; system_kind?: string; output?: TextPreview; command?: CommandChip }
  | { kind: "todoList"; todo: TodoItem[] }
  | { kind: "fold"; fold?: FoldSummary; default_open?: boolean };

type Keys<T> = T extends object ? keyof T : never;
type Variant<T, All = T> = T extends object ? T & Partial<Record<Exclude<Keys<All>, keyof T>, never>> : never;
export type Row = RowCommon & Variant<Body | { kind: "unmapped" }> & { steps?: Row[] };
export type RowKind = Row["kind"];
export type WireRow = RowCommon & { body: Body & { steps?: WireRow[] } };

export function decodeRow({ body: { steps, ...body }, ...row }: WireRow): Row {
  return { ...row, ...body, ...(steps && { steps: steps.map(decodeRow) }) };
}

// Unknown or absent body modes select plain text.
export type BodyMode = string | null;

export type Display = { blocks: Block[] };

export type Block =
  | { type: "paragraph"; value: Inline[] }
  | { type: "heading"; value: { depth: number; children: Inline[] } }
  | { type: "thematic_break" }
  | { type: "blockquote"; value: Block[] }
  | { type: "list"; value: { ordered: boolean; start: number | null; tight: boolean; items: Block[][] } }
  | { type: "code"; value: { label: string | null; text: string; diff?: Extract<PatchInfo, { lines: unknown }> | { prefix: { kind: PatchLineWire["kind"]; text: string }[] } } }
  | { type: "table"; value: { source: string; align: Align[]; head: Inline[][]; rows: Inline[][][] } }
  | { type: "later"; value: string };

export type Inline =
  | { type: "text"; value: string }
  | { type: "emphasis"; value: Inline[] }
  | { type: "strong"; value: Inline[] }
  | { type: "delete"; value: Inline[] }
  | { type: "code"; value: string }
  | { type: "break" }
  | { type: "link"; value: { url: string; title: string | null; children: Inline[] } }
  | { type: "image"; value: { alt: string; path: string } }
  | { type: "later"; value: string };

export type Align = "none" | "left" | "center" | "right";

export type PatchLineWire = { kind: "add" | "del" | "ctx" | "hunk" | "meta"; text: string; old?: number; new?: number; quote?: string };
export type PatchSplitWire = { h: number } | { l: number | null; r: number | null };
export type PatchInfo = { lines: PatchLineWire[]; split: PatchSplitWire[] } | { kinds: PatchLineWire["kind"][] };

export type FindPart = { f: string; p?: string } | { t: string };
/** Zero-based UTF-16 offset into lowercase text; fold is the submitted parent row ID. */
export type FindMatch = { id: string; fold: string | null; offset: number; occurrence: number; preview?: string; line?: number; lineOccurrence?: number };
export type FindSnapshot = { version: 1; query: string; rows: readonly Row[]; find: Record<string, readonly FindPart[]>; full: Record<string, string> };

// Keep equal to ROWS_FIND_LIMIT in src/serve/row_pages.rs.
export const FIND_ROWS_LIMIT_BYTES = 16 * 1024 * 1024;

export type RowPage = { page: Page; rows: Row[]; usage: unknown; remove?: string[] };

/** One `rows` stream frame. `usage` is there only when it changed; null clears it. */
export type RowFrame = { key: string; upsert?: Row[]; remove?: string[]; end_offset: number; usage?: unknown };

export type WireRowFrame = Omit<RowFrame, "upsert"> & { upsert?: WireRow[] };

export type SubscribeKey = { key: string; from: number };

type Loc = Pick<Location, "hash" | "pathname" | "search">;
type Hist = Pick<History, "replaceState" | "state">;

type Saved = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export const TOKEN_KEY = "swarm.token";

/** Runs a storage call; a blocked or full store only loses the saved token. */
function quietly<T>(call: () => T): T | undefined {
  try {
    return call();
  } catch {
    return undefined;
  }
}

/** Reads `#token=...`, saves it in `saved`, then removes the hash so the token does not stay in the
 *  URL or history. Without a hash it returns the saved token, so a reload or a new tab needs no
 *  link (ADR 0088). */
export function takeToken(loc: Loc, hist: Hist, saved?: Saved): string | null {
  const token = new URLSearchParams(loc.hash.slice(1)).get("token");
  if (token !== null) {
    hist.replaceState(hist.state, "", loc.pathname + loc.search);
    if (token) quietly(() => saved?.setItem(TOKEN_KEY, token));
    return token || null;
  }
  return quietly(() => saved?.getItem(TOKEN_KEY)) ?? null;
}

/** Drops the saved token, after the server refused it. */
export function forgetToken(saved?: Saved) {
  quietly(() => saved?.removeItem(TOKEN_KEY));
}

/** The server's `error` text, else the body, else the status. */
function apiError(text: string, res: Response): ApiError {
  try {
    const { error, carry, sendUnconfirmed } = JSON.parse(text);
    const actualCarry = carry === "file" ? "file" : undefined;
    if (res.status === 409 && sendUnconfirmed === true && typeof error === "string") {
      return new SendUnconfirmed(res.status, error || "Send unconfirmed. Check the chat before sending again.", actualCarry);
    }
    return new ApiError(res.status, String(error ?? text), actualCarry);
  } catch {
    return new ApiError(res.status, text || `${res.status} ${res.statusText}`);
  }
}

export class ApiError extends Error {
  constructor(readonly status: number, message: string, readonly carry?: "file") {
    super(message);
  }
}

export class SendUnconfirmed extends ApiError {}

const snapshotReceipts = new WeakMap<Snapshot, number>();
export const snapshotReceivedAt = (snapshot: Snapshot) => snapshotReceipts.get(snapshot);

export class Api {
  constructor(
    private readonly token: string,
    readonly fetch: typeof globalThis.fetch = globalThis.fetch.bind(globalThis),
  ) {}

  headers(extra?: Record<string, string>): Record<string, string> {
    return { Authorization: `Bearer ${this.token}`, ...extra };
  }

  private async json<T>(path: string, init?: RequestInit): Promise<T> {
    const res = await this.fetch(path, { ...init, headers: this.headers(init?.headers as Record<string, string>) });
    const body = await res.text();
    if (!res.ok) throw new ApiError(res.status, `${path}: ${res.status} ${body}`);
    return (body ? JSON.parse(body) : null) as T;
  }

  findRows(snapshot: FindSnapshot, signal: AbortSignal): Promise<{ version: 1; matches: FindMatch[] }> {
    const body = JSON.stringify(snapshot, function (key, value: unknown) {
      // Search sends the flat row text and references, not its render data.
      if ("order" in this && ["display", "body_mode", "patch", "find", "images"].includes(key)) return undefined;
      return value;
    });
    if (new TextEncoder().encode(body).byteLength > FIND_ROWS_LIMIT_BYTES) {
      return Promise.reject(new ApiError(413, "find snapshot exceeds size limit"));
    }
    return this.json("/api/rows", {
      method: "POST", signal, headers: { "Content-Type": "application/json" }, body,
    });
  }

  async snapshot(signal?: AbortSignal): Promise<Snapshot> {
    const snapshot = await this.json<Snapshot>("/api/snapshot", { signal });
    snapshotReceipts.set(snapshot, performance.now());
    return snapshot;
  }

  async rows(session: string, agent: string, tail: number, before?: number | string, signal?: AbortSignal): Promise<RowPage> {
    const q = new URLSearchParams({ session, agent, tail: String(tail) });
    if (typeof before === "string") q.set("older_cursor", before);
    else if (before !== undefined) q.set("before", String(before));
    const page = await this.json<Omit<RowPage, "rows"> & { rows: WireRow[] }>(`/api/rows?${q}`, signal ? { signal } : undefined);
    return { ...page, rows: page.rows.map(decodeRow) };
  }

  /** The full text behind a capped preview: a tool or shell output, or a diff's whole patch. */
  async toolOutput(session: string, agent: string, row: string, diff = false): Promise<{ text: string; patch?: PatchInfo }> {
    const q = new URLSearchParams({ session, agent, row, ...(diff && { diff: "true" }) });
    return this.json(`/api/tool-output?${q}`);
  }

  tree(view: TreeName, signal?: AbortSignal): Promise<TreeView> {
    return this.json(`/api/tree?view=${view}`, { signal });
  }

  tabs(workspace: string, signal?: AbortSignal): Promise<TabsView> {
    return this.json(`/api/tabs?${new URLSearchParams({ workspace })}`, { signal });
  }

  /** One owner choice. A stale revision is a 409 `ApiError`. */
  choice(revision: string, op: ChoiceOp): Promise<{ revision: string; version: number }> {
    return this.post("/api/choices", { revision, ...op });
  }

  flow(signal: AbortSignal): Promise<FlowSnapshot> {
    return this.json("/api/flow", { signal });
  }

  flowPause(signal: AbortSignal): Promise<FlowSnapshot> {
    return this.post<FlowSnapshot>("/api/flow/pause", {}, signal);
  }

  flowResume(signal: AbortSignal): Promise<FlowSnapshot> {
    return this.post<FlowSnapshot>("/api/flow/resume", {}, signal);
  }

  flowDismissEvent(eventKey: string, signal: AbortSignal, confirmUncertain: boolean): Promise<FlowSnapshot> {
    return this.post<FlowSnapshot>("/api/flow/events/dismiss", {
      event_key: eventKey, confirm_uncertain: confirmUncertain,
    }, signal);
  }

  flowResendEvent(target: FlowResendTarget, signal: AbortSignal): Promise<FlowSnapshot> {
    const body = "eventKey" in target ? { event_key: target.eventKey } : { item_key: target.itemKey };
    return this.post<FlowSnapshot>("/api/flow/events/resend", body, signal);
  }

  flowSetup(signal: AbortSignal): Promise<SetupReadResponse> {
    return this.json("/api/flow/setup", { signal });
  }

  flowSetupStep(body: SetupStep, signal: AbortSignal): Promise<FlowStepResult> {
    return this.post<FlowStepResult>("/api/flow/setup", body, signal);
  }

  /** A GET with query values. A failure throws the server's `error` text as the message. */
  async get<T>(path: string, query: Record<string, string> = {}): Promise<T> {
    const q = new URLSearchParams(query).toString();
    const res = await this.fetch(q ? `${path}?${q}` : path, { headers: this.headers() });
    const text = await res.text();
    if (res.ok) return JSON.parse(text) as T;
    throw apiError(text, res);
  }

  /** A chat action (P0-U3). A failure throws the server's `error` text as the message. */
  async action(path: string, body: Record<string, unknown>): Promise<void> {
    await this.post(path, body);
  }

  /** A POST with a JSON body and reply. A failure throws the server's `error` text as the message.
   *  A `signal` can end the wait, for example `AbortSignal.timeout`. */
  async post<T>(path: string, body: Record<string, unknown>, signal?: AbortSignal): Promise<T> {
    const headers = this.headers({ "Content-Type": "application/json" });
    // A new chat can send an issue's text even without a prompt in the request.
    if (path === "/api/chat/send" || path === "/api/chat/new") headers["X-Swarm-Send-Unconfirmed"] = "1";
    const res = await this.fetch(path, {
      method: "POST",
      signal,
      headers,
      body: JSON.stringify(body),
    });
    const text = await res.text();
    if (res.ok) return (text ? JSON.parse(text) : null) as T;
    throw apiError(text, res);
  }

  /** A pasted image. The server saves it and returns its path, which the agent opens. */
  async image(file: Blob): Promise<string> {
    const res = await this.fetch("/api/chat/image", { method: "POST", headers: this.headers({ "Content-Type": file.type }), body: file });
    const text = await res.text();
    if (res.ok) return (JSON.parse(text) as { path: string }).path;
    throw apiError(text, res);
  }

  /** A pasted image, or a local image a reply names, as a blob URL; an <img> cannot send the bearer token. */
  async imageUrl(path: string): Promise<string> {
    const name = path.slice(path.lastIndexOf("/") + 1);
    const url = imagePaths(path)[0] === path ? `/api/chat/image?name=${encodeURIComponent(name)}` : `/api/chat/image/file?path=${encodeURIComponent(path)}`;
    const res = await this.fetch(url, { headers: this.headers() });
    if (!res.ok) throw apiError(await res.text(), res);
    return URL.createObjectURL(await res.blob());
  }

  subscribe(stream: string, keys: SubscribeKey[]): Promise<unknown> {
    return this.json("/api/subscribe", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ stream, keys }),
    });
  }
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
