// The live text of a pi turn for the swarm chat (ADR 0131). `swarm launch` loads this file with
// `--extension` and names the file with `--swarm-live`. The file holds `{thinking, text}` of the
// assistant message that still streams, so tool boxes, clocks, and queued messages never reach the
// chat. It is empty between messages, because pi logs a message when it ends.
// pi has no `swarm guard` hook (ADR 0086), so each bash call goes to the `swarm` binary that
// `--swarm-bin` names, for swarm's own walls. Like `swarm guard`, a call it cannot check is blocked.
import { spawn, spawnSync } from "node:child_process";
import { renameSync, rmSync, writeFileSync } from "node:fs";
import { stripVTControlCharacters } from "node:util";
import type { ExtensionAPI, ExtensionUIContext } from "@earendil-works/pi-coding-agent";
import { ProcessTerminal, Text, truncateToWidth } from "@earendil-works/pi-tui";
import { Type } from "typebox";
import { nativeChild, registerSubagents, reportChildReady } from "./swarm-subagents.ts";

/** How often the file is written while text streams; serve reads it at the same rate. */
const WRITE_MS = 250;
const PLAN_CHOICES = ["Request changes", "Approve"];
// The screen reader finds this footer, and then reads the whole plan from the session log.
const PLAN_FOOTER = "Pi plan approval";

async function selectPlan(ui: ExtensionUIContext, body: string, tuiMode: boolean, signal: AbortSignal | undefined) {
  const title = `Approve this plan?\n\n${body}\n\nReview the plan above before you answer.\n`;
  if (!tuiMode) return ui.select(title, PLAN_CHOICES, { signal });

  const terminal = new ProcessTerminal();
  const titleRows = new Text(title, 1, 0);
  // Leave space for the native selector's borders, options and help, and Pi's own footer.
  const fits = () => terminal.columns >= 52 && titleRows.render(terminal.columns).length + 12 <= terminal.rows;
  if (fits()) {
    const resize = new AbortController();
    const check = () => { if (!fits()) resize.abort(); };
    process.stdout.on("resize", check);
    try {
      const choice = await ui.select(title, PLAN_CHOICES, {
        signal: signal ? AbortSignal.any([signal, resize.signal]) : resize.signal,
      });
      if (!resize.signal.aborted || signal?.aborted) return choice;
    } finally {
      process.stdout.off("resize", check);
    }
  }

  return ui.custom<string | undefined>((tui, theme, keys, done) => {
    const text = new Text(body, 0, 0);
    let selected = 0;
    let offset = 0;
    const close = () => done(undefined);
    if (signal?.aborted) close();
    else signal?.addEventListener("abort", close, { once: true });

    const enoughRoom = () => tui.terminal.rows >= 4 && tui.terminal.columns >= PLAN_FOOTER.length;
    const pageSize = () => Math.max(1, tui.terminal.rows - 4);
    const clamp = (offset: number, width: number) =>
      Math.max(0, Math.min(offset, text.render(width).length - pageSize()));
    const hint = (key: Parameters<typeof keys.getKeys>[0]) => keys.getKeys(key).join("/");
    const choiceRows = () =>
      PLAN_CHOICES.map((choice, index) => index === selected ? theme.fg("accent", `→ ${choice}`) : `  ${choice}`);
    return {
      render(width) {
        // The choices stay on a small pane, because the app reads them there and answers with keys.
        if (!enoughRoom()) {
          return [...choiceRows(), PLAN_FOOTER]
            .slice(-tui.terminal.rows).map((line) => truncateToWidth(line, width, ""));
        }
        offset = clamp(offset, width);
        const lines = text.render(width);
        const end = Math.min(offset + pageSize(), lines.length);
        const heading = `Approve this plan? Rows ${offset + 1}–${end} of ${lines.length}`;
        const help = `${PLAN_FOOTER} | ${hint("tui.select.pageUp")}/${hint("tui.select.pageDown")} scroll · ${hint("tui.select.up")}/${hint("tui.select.down")} choose · ${hint("tui.select.confirm")} select`;
        return [
          ...(tui.terminal.rows >= 5 ? [theme.fg("accent", heading)] : []),
          ...lines.slice(offset, end),
          ...choiceRows(),
          theme.fg("dim", help),
        ].map((line) => truncateToWidth(line, width, ""));
      },
      handleInput(data) {
        if (keys.matches(data, "tui.select.cancel")) return close();
        if (keys.matches(data, "tui.select.confirm")) return done(PLAN_CHOICES[selected]);
        if (keys.matches(data, "tui.select.up")) selected = 0;
        else if (keys.matches(data, "tui.select.down")) selected = 1;
        else if (!enoughRoom()) return;
        else if (keys.matches(data, "tui.select.pageUp")) offset -= pageSize();
        else if (keys.matches(data, "tui.select.pageDown")) offset += pageSize();
        else return;
        offset = clamp(offset, tui.terminal.columns);
        tui.requestRender();
      },
      invalidate() { text.invalidate(); },
      dispose() { signal?.removeEventListener("abort", close); },
    };
  }, {
    overlay: true,
    overlayOptions: { width: "100%", maxHeight: "100%", anchor: "bottom-center" },
    blocked: { kind: "question", message: PLAN_FOOTER },
  });
}

// Inside a Swarm session, `ask_user_question` delegates to `swarm ask` so Pi uses Swarm's unified
// multi-question / MCQ / free-text card with always-available typing. Outside Swarm, it falls back
// to Pi's native dialogs.
const QUESTION_TOOL_NAME = "__SWARM_TOOL_NAME__";
const QUESTION_MAX_ITEMS = __SWARM_MAX_QUESTIONS__;
const QUESTION_DESCRIPTION = __SWARM_TOOL_DESCRIPTION__;

function registerQuestions(pi: ExtensionAPI) {
  const OptionSchema = Type.Object({
    label: Type.String({ minLength: 1 }),
    description: Type.Optional(Type.String()),
  });

  const QuestionItemSchema = Type.Object({
    question: Type.String({ minLength: 1 }),
    header: Type.Optional(Type.String()),
    options: Type.Optional(Type.Array(OptionSchema)),
    choices: Type.Optional(Type.Array(OptionSchema)),
    multi_select: Type.Optional(Type.Boolean()),
  });

  pi.registerTool({
    name: QUESTION_TOOL_NAME,
    label: "Ask the owner",
    description: QUESTION_DESCRIPTION,
    parameters: Type.Object({
      questions: Type.Optional(Type.Array(QuestionItemSchema, { minItems: 1, maxItems: QUESTION_MAX_ITEMS })),
      question: Type.Optional(Type.String({ minLength: 1 })),
      choices: Type.Optional(Type.Array(OptionSchema)),
      options: Type.Optional(Type.Array(OptionSchema)),
      multi_select: Type.Optional(Type.Boolean()),
    }),
    executionMode: "sequential",
    async execute(_id, params, signal, _onUpdate, ctx) {
      const bin = pi.getFlag("swarm-bin");
      const inSwarm =
        typeof bin === "string" &&
        bin !== "" &&
        Boolean(process.env.SWARM_SESSION_ID) &&
        Boolean(process.env.SWARM_AGENT_ID);
      if (inSwarm) return runSwarmAsk(bin, params, signal);

      if (!ctx.hasUI) throw new Error("Cannot ask the owner without an interactive UI.");

      const list = Array.isArray(params.questions) && params.questions.length > 0
        ? params.questions
        : params.question
          ? [{ question: params.question, options: params.options ?? params.choices }]
          : [];
      if (list.length === 0) throw new Error("Give at least one nonempty question.");

      const answers: { question: string; answer: string }[] = [];
      for (const item of list) {
        const title = dialogText(item.question);
        const rawOpts = item.options ?? item.choices;
        const options = rawOpts?.map((o) =>
          dialogText(typeof o === "string" ? o : o.label).replace(/\s+/g, " ")
        );
        if (!title || options?.some((o) => !o) || (options && new Set(options).size !== options.length)) {
          throw new Error("Give a nonempty question and distinct, nonempty choices.");
        }

        const answer = options && options.length > 0
          ? await ctx.ui.select(`${title}\n`, options, { signal })
          : await ctx.ui.input(title, "", { signal });
        if (answer === undefined) {
          return {
            content: [{ type: "text", text: "The owner did not answer." }],
            details: { answer: null },
          };
        }
        answers.push({ question: title, answer });
      }

      if (answers.length === 1) {
        return {
          content: [{ type: "text", text: `Owner answered:\n${answers[0].answer}` }],
          details: { answer: answers[0].answer, answers },
        };
      }

      const payload = JSON.stringify({ answers });
      return {
        content: [{ type: "text", text: payload }],
        details: { answers },
      };
    },
  });
  pi.registerTool({
    name: "approve_plan",
    label: "Request plan approval",
    description: "Show the owner the full proposed plan and wait for a decision. Do not act on the plan unless the owner approves it explicitly.",
    parameters: Type.Object({ plan: Type.String({ minLength: 1, description: "The full plan for the owner to review" }) }),
    executionMode: "sequential",
    async execute(_id, { plan }, signal, _onUpdate, ctx) {
      if (!ctx.hasUI) throw new Error("Cannot request approval without an interactive UI.");
      const body = dialogText(plan);
      if (!body) throw new Error("Give a nonempty plan for the owner to review.");
      const choice = await selectPlan(ctx.ui, body, ctx.mode === "tui", signal);
      const approved = choice === "Approve" && !signal?.aborted;
      const changes = choice === "Request changes" && !signal?.aborted
        ? (await ctx.ui.input("What should change? Enter a note or press Esc to skip.", "", { signal }))?.trim()
        : undefined;
      let text = approved ? "The owner approved the plan." : choice === "Request changes"
        ? "The owner requested changes. Do not act on this plan."
        : "The owner did not approve the plan. Do not act on it.";
      if (changes) text += `\n\nOwner feedback:\n${changes}`;
      return { content: [{ type: "text", text }], details: { approved } };
    },
  });
}

function cancelledResult(): { content: [{ type: "text"; text: string }]; details: Record<string, unknown> } {
  return {
    content: [{ type: "text", text: "The owner cancelled the question." }],
    details: { cancelled: true },
  };
}

function parseSwarmAskReply(trimmed: string): { content: [{ type: "text"; text: string }]; details: Record<string, unknown> } {
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return { content: [{ type: "text", text: trimmed || "The owner did not answer." }], details: {} };
  }

  if (!parsed || typeof parsed !== "object") {
    return { content: [{ type: "text", text: trimmed || "The owner did not answer." }], details: {} };
  }

  const record = parsed as Record<string, unknown>;
  if (record.cancelled === true) return cancelledResult();

  const rawAnswers = Array.isArray(record.answers) ? record.answers : [];
  const answers = rawAnswers.filter(
    (a): a is { question: string; answer: string } =>
      Boolean(a) && typeof a === "object" && typeof (a as Record<string, unknown>).answer === "string",
  );
  const single = answers.length === 1 ? answers[0].answer : null;

  return {
    content: [{ type: "text", text: trimmed }],
    details: { answer: single, answers },
  };
}

function runSwarmAsk(
  bin: string,
  params: unknown,
  signal: AbortSignal | undefined,
): Promise<{ content: [{ type: "text"; text: string }]; details: Record<string, unknown> }> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      resolve(cancelledResult());
      return;
    }

    const child = spawn(bin, ["ask"], { stdio: ["pipe", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => { stdout += chunk; });
    child.stderr.on("data", (chunk: string) => { stderr += chunk; });
    child.stdin.on("error", () => {});

    const onAbort = () => { child.kill("SIGTERM"); };
    signal?.addEventListener("abort", onAbort, { once: true });

    child.on("error", (err) => {
      signal?.removeEventListener("abort", onAbort);
      reject(err);
    });

    child.on("close", (code, sig) => {
      signal?.removeEventListener("abort", onAbort);
      if (signal?.aborted) {
        resolve(cancelledResult());
        return;
      }
      if (code !== 0) {
        const why = code !== null ? `exit ${code}` : `signal ${sig ?? "unknown"}`;
        reject(new Error(stderr.trim() || `swarm ask failed (${why})`));
        return;
      }
      resolve(parseSwarmAskReply(stdout.trim()));
    });

    child.stdin.end(JSON.stringify(params));
  });
}

function dialogText(text: string): string {
  return stripVTControlCharacters(text).replace(/\r\n?/g, "\n").replace(/\t/g, "   ")
    // Keep line breaks but not terminal controls or bidirectional overrides from the model.
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, (ch) => ch === "\n" ? ch : "")
    .trim();
}

export default function (pi: ExtensionAPI) {
  // A native child has no person at its pane, so only a pane gets the owner dialogs.
  if (!nativeChild) registerQuestions(pi);
  pi.registerFlag("swarm-live", {
    type: "string",
    description: "File that swarm reads for the text of the streaming message",
  });
  pi.registerFlag("swarm-bin", {
    type: "string",
    description: "The swarm binary that checks each bash call",
  });
  pi.on("tool_call", async (event, ctx) => {
    if (event.toolName !== "bash" && event.toolName !== "process") return;
    const bin = pi.getFlag("swarm-bin");
    if (typeof bin !== "string" || bin === "") {
      return { block: true, reason: "Swarm guard has no binary path, so the call is blocked" };
    }
    const run = spawnSync(bin, ["guard", "pi", "PreToolUse"], {
      input: JSON.stringify({
        tool_name: event.toolName,
        tool_input: event.input,
        cwd: ctx.cwd,
        session_id: ctx.sessionManager.getSessionId(),
      }),
      encoding: "utf8",
      timeout: 10_000,
    });
    if (run.status === 0) return;
    const reason = run.stderr?.trim() || `swarm guard could not run (${run.error ?? `exit ${run.status}`}), so the call is blocked`;
    return { block: true, reason };
  });
  if (nativeChild) reportChildReady(pi);
  else registerSubagents(pi);

  let written = "";
  let next = "";
  let timer: ReturnType<typeof setTimeout> | undefined;
  const file = () => {
    const path = pi.getFlag("swarm-live");
    return typeof path === "string" && path !== "" ? path : undefined;
  };
  // pi awaits each handler, so a write is small, local, and never awaited on a slow reader.
  const write = () => {
    timer = undefined;
    const path = file();
    if (!path || next === written) return;
    try {
      writeFileSync(`${path}.tmp`, next);
      renameSync(`${path}.tmp`, path);
      written = next;
    } catch {
      // A preview that cannot be written must not stop the turn.
    }
  };
  pi.on("message_update", (event) => {
    if (event.message.role !== "assistant") return;
    const thinking: string[] = [];
    const text: string[] = [];
    for (const block of event.message.content) {
      if (block.type === "thinking") thinking.push(block.thinking);
      else if (block.type === "text") text.push(block.text);
    }
    next = JSON.stringify({ thinking: thinking.join("\n\n"), text: text.join("\n\n") });
    timer ??= setTimeout(write, WRITE_MS);
  });
  pi.on("message_end", () => {
    clearTimeout(timer);
    next = "";
    write();
  });
  pi.on("session_shutdown", () => {
    clearTimeout(timer);
    const path = file();
    if (path) rmSync(path, { force: true });
  });
}
