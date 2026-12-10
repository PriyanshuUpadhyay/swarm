import {
  CheckIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  CircleHelpIcon,
  LoaderCircleIcon,
  SquareCheckIcon,
  SquareIcon,
} from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent, type SyntheticEvent } from "react";
import type { App } from "../core/app";
import type { Input } from "../core/app-types";
import type { Prompt } from "../core/composer";
import {
  allAnswered,
  answeredCount,
  buildBatchPayload,
  firstUnanswered,
  goToStep,
  initBatchState,
  isAnswered,
  selectOption,
  setDraftText,
  stepLabel,
  type PromptQuestion,
  type PromptQuestionOption,
  type QuestionAnswerDraft,
  type QuestionBatchState,
} from "../core/question-card";
import { Kbd } from "../components/ui/kbd";
import { cn } from "../lib/utils";

function StepTabs({
  questions,
  drafts,
  step,
  disabled,
  onSelect,
}: {
  questions: readonly PromptQuestion[];
  drafts: readonly QuestionAnswerDraft[];
  step: number;
  disabled: boolean;
  onSelect: (index: number) => void;
}) {
  return (
    <div className="flex flex-wrap items-center gap-1" role="tablist" aria-label="Questions" data-testid="prompt-steps">
      {questions.map((q, i) => {
        const active = i === step;
        const done = isAnswered(drafts[i]);
        return (
          <button
            key={i}
            type="button"
            role="tab"
            aria-selected={active}
            data-testid="prompt-step"
            disabled={disabled}
            onClick={() => onSelect(i)}
            className={cn(
              "flex items-center gap-1.5 rounded-md border px-2 py-1 text-xs transition-colors disabled:opacity-60",
              active
                ? "border-foreground/30 bg-selected font-semibold text-foreground"
                : done
                  ? "border-border bg-background text-foreground hover:bg-hover"
                  : "border-border bg-background text-muted-foreground hover:bg-hover",
            )}
          >
            {done ? <CheckIcon className="size-3 text-done" aria-hidden /> : <span className="font-mono tabular-nums">{i + 1}</span>}
            <span className="max-w-[140px] truncate">{stepLabel(q, i)}</span>
          </button>
        );
      })}
    </div>
  );
}

function QuestionOptions({
  options,
  selected,
  multiSelect,
  busy,
  onPick,
}: {
  options: readonly PromptQuestionOption[];
  selected: readonly string[];
  multiSelect: boolean;
  busy: number | null;
  onPick: (index: number) => void;
}) {
  return (
    <div className="grid gap-1">
      {options.map((opt, i) => {
        const checked = selected.includes(opt.label);
        return (
          <button
            key={opt.label}
            type="button"
            role={multiSelect ? "checkbox" : "radio"}
            aria-checked={checked}
            data-testid="prompt-choice"
            title={opt.description ? `${opt.label}\n${opt.description}` : opt.label}
            disabled={busy !== null}
            onClick={() => onPick(i)}
            className={cn(
              "flex min-h-[34px] min-w-0 items-start gap-2 rounded-lg border px-2.5 py-1.5 text-left text-sm transition-colors disabled:opacity-60",
              checked ? "border-foreground/30 bg-selected text-foreground" : "border-border bg-background hover:bg-hover",
            )}
          >
            {i < 9 ? <Kbd>{i + 1}</Kbd> : <span className="min-w-5 text-center font-mono text-muted-foreground tabular-nums">{i + 1}</span>}
            {multiSelect && (checked
              ? <SquareCheckIcon className="mt-0.5 size-4 shrink-0 text-foreground" aria-hidden />
              : <SquareIcon className="mt-0.5 size-4 shrink-0 text-muted-foreground" aria-hidden />)}
            <span className="min-w-0 flex-1 break-words">
              <span className="block whitespace-pre-wrap">{opt.label}</span>
              {opt.description && <span className="line-clamp-2 text-xs whitespace-pre-wrap text-muted-foreground">{opt.description}</span>}
            </span>
            {!multiSelect && checked && <CheckIcon className="mt-0.5 size-4 shrink-0 text-done" aria-hidden />}
            {busy === i && <LoaderCircleIcon className="mt-0.5 size-3.5 animate-spin motion-reduce:animate-none" />}
          </button>
        );
      })}
    </div>
  );
}

function StepFooter({
  step,
  isLast,
  ready,
  busy,
  onBack,
  onNext,
  onSubmit,
}: {
  step: number;
  isLast: boolean;
  ready: boolean;
  busy: boolean;
  onBack: () => void;
  onNext: () => void;
  onSubmit: () => void;
}) {
  return (
    <div className="flex items-center justify-between gap-2 pt-0.5">
      <button
        type="button"
        data-testid="prompt-back"
        disabled={busy || step === 0}
        onClick={onBack}
        className="flex h-8 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-xs hover:bg-hover disabled:opacity-40"
      >
        <ChevronLeftIcon className="size-3.5" />
        Back
      </button>
      <div className="flex items-center gap-1.5">
        {!isLast && (
          <button
            type="button"
            data-testid="prompt-next"
            disabled={busy}
            onClick={onNext}
            className="flex h-8 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-xs hover:bg-hover disabled:opacity-40"
          >
            Next
            <ChevronRightIcon className="size-3.5" />
          </button>
        )}
        {(isLast || ready) && (
          <button
            type="button"
            data-testid="prompt-submit"
            disabled={busy || !ready}
            onClick={onSubmit}
            className={cn(
              "flex h-8 items-center gap-1.5 rounded-lg border px-3 text-xs font-semibold transition-colors disabled:opacity-40",
              ready ? "border-foreground/30 bg-selected text-foreground hover:bg-hover" : "border-border bg-background text-muted-foreground",
            )}
          >
            Submit
            {busy && <LoaderCircleIcon className="size-3.5 animate-spin motion-reduce:animate-none" />}
          </button>
        )}
      </div>
    </div>
  );
}

function handleCardKey(
  e: KeyboardEvent,
  opts: {
    optionCount: number;
    multiQuestion: boolean;
    canEnterSubmit: boolean;
    onPick: (i: number) => void;
    onMove: (delta: number) => void;
    onSubmit: () => void;
  },
) {
  if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
  if (/^[1-9]$/.test(e.key)) {
    const i = Number(e.key) - 1;
    if (i < opts.optionCount) {
      e.preventDefault();
      opts.onPick(i);
    }
    return;
  }
  if (opts.multiQuestion && e.key === "ArrowLeft") {
    e.preventDefault();
    opts.onMove(-1);
  } else if (opts.multiQuestion && e.key === "ArrowRight") {
    e.preventDefault();
    opts.onMove(1);
  } else if (e.key === "Enter" && opts.canEnterSubmit) {
    e.preventDefault();
    opts.onSubmit();
  }
}

function AnswerInputRow({
  inputRef,
  hasOptions,
  value,
  disabled,
  showButton,
  buttonLabel,
  buttonTestId,
  buttonDisabled,
  busy,
  onChange,
  onSubmit,
}: {
  inputRef: React.RefObject<HTMLInputElement | null>;
  hasOptions: boolean;
  value: string;
  disabled: boolean;
  showButton: boolean;
  buttonLabel: string;
  buttonTestId: string;
  buttonDisabled: boolean;
  busy: boolean;
  onChange: (value: string) => void;
  onSubmit: (e: SyntheticEvent<HTMLFormElement>) => void;
}) {
  return (
    <form className="flex min-w-0 items-center gap-2" onSubmit={onSubmit}>
      <input
        ref={inputRef}
        type="text"
        name="answer"
        autoComplete="off"
        spellCheck={false}
        data-testid="prompt-text"
        aria-label="Your answer"
        placeholder={hasOptions ? "Or type your own answer…" : "Type your answer…"}
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(e.target.value)}
        className="min-w-0 flex-1 rounded-lg border border-border bg-background px-2.5 py-1.5 text-sm pointer-coarse:text-[16px] outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:opacity-60"
      />
      {showButton && (
        <button
          type="submit"
          data-testid={buttonTestId}
          disabled={disabled || buttonDisabled}
          className="flex h-8 items-center gap-1.5 rounded-lg border border-border bg-background px-3 text-sm font-medium hover:bg-hover disabled:opacity-50"
        >
          {buttonLabel}
          {busy && <LoaderCircleIcon className="size-3.5 animate-spin motion-reduce:animate-none" />}
        </button>
      )}
    </form>
  );
}

function advanceOrSubmit(
  batch: QuestionBatchState,
  step: number,
  total: number,
  onMove: (next: number) => void,
  onSubmit: () => void,
) {
  if (step < total - 1 && isAnswered(batch.drafts[step])) {
    onMove(step + 1);
  } else if (allAnswered(batch.drafts)) {
    onSubmit();
  } else {
    const missing = firstUnanswered(batch.drafts);
    if (missing >= 0) onMove(missing);
  }
}

function CardHeader({
  who,
  multiQuestion,
  answered,
  total,
  showColumn,
}: {
  who: string | null;
  multiQuestion: boolean;
  answered: number;
  total: number;
  showColumn?: () => void;
}) {
  return (
    <div className="flex items-center gap-1.5 text-xs font-semibold text-waiting">
      <CircleHelpIcon className="size-3.5 shrink-0" />
      <span className="flex-1">{who ?? "The chair"} is waiting for you</span>
      {multiQuestion && (
        <span className="font-mono text-xs font-normal text-muted-foreground tabular-nums" data-testid="prompt-progress">
          {answered}/{total} answered
        </span>
      )}
      {showColumn && (
        <button type="button" className="t-link font-normal" onClick={showColumn}>
          Show column
        </button>
      )}
    </div>
  );
}

function activeBatchFor(batch: QuestionBatchState, promptId: string, count: number): QuestionBatchState {
  return batch.promptId === promptId && batch.drafts.length === count
    ? batch
    : initBatchState(promptId, count);
}

function submitSingleText(app: App, sessionId: string, prompt: Prompt, text: string) {
  const trimmed = text.trim();
  if (trimmed) void app.composing.answer(sessionId, prompt, { answers: [{ selected: [], text: trimmed }] });
}

export function StructuredPromptCard({
  app,
  sessionId,
  who,
  prompt,
  questions,
  state,
  showColumn,
}: {
  app: App;
  sessionId: string;
  who: string | null;
  prompt: Prompt;
  questions: readonly PromptQuestion[];
  state: Input;
  showColumn?: () => void;
}) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [batch, setBatch] = useState<QuestionBatchState>(() => initBatchState(prompt.id, questions.length));
  const active = activeBatchFor(batch, prompt.id, questions.length);
  const step = Math.min(active.step, questions.length - 1);
  const current = questions[step];
  const options = current.options ?? [];
  const multiQuestion = questions.length > 1;
  const multiSelect = Boolean(current.multi_select && options.length > 0);
  const draft = active.drafts[step];
  const busy = state.answering?.prompt === prompt.id ? state.answering.choice : null;
  const ready = allAnswered(active.drafts);
  const isLast = step === questions.length - 1;
  const instantSingle = !multiQuestion && !multiSelect && options.length > 0;

  useEffect(() => {
    if (options.length === 0) inputRef.current?.focus({ preventScroll: true });
  }, [prompt.id, step, options.length]);

  const move = (target: number) => setBatch(goToStep(active, target, questions.length));
  const submitBatch = () => {
    if (busy === null && ready) void app.composing.answer(sessionId, prompt, { answers: buildBatchPayload(active.drafts) });
  };
  const pickOption = (index: number) => {
    if (busy !== null || index >= options.length) return;
    const label = options[index].label;
    if (instantSingle) void app.composing.answer(sessionId, prompt, { answers: [{ selected: [label], text: "" }] });
    else setBatch(selectOption(active, questions, label));
  };
  const onFormSubmit = (e: SyntheticEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy !== null) return;
    if (instantSingle) submitSingleText(app, sessionId, prompt, draft.text);
    else if (!multiQuestion) submitBatch();
    else advanceOrSubmit(active, step, questions.length, move, submitBatch);
  };

  return (
    <div
      tabIndex={0}
      role="group"
      data-testid="prompt-card"
      aria-label={`${who ?? "The chair"} is waiting: ${current.question}`}
      className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-2.5 rounded-xl border border-border bg-surface p-4 outline-none focus-visible:ring-1 focus-visible:ring-ring"
      onKeyDown={(e) => {
        if (busy === null) {
          handleCardKey(e, { optionCount: options.length, multiQuestion, canEnterSubmit: !instantSingle && ready && (isLast || !multiQuestion), onPick: pickOption, onMove: (d) => move(step + d), onSubmit: submitBatch });
        }
      }}
    >
      <CardHeader who={who} multiQuestion={multiQuestion} answered={answeredCount(active.drafts)} total={questions.length} showColumn={showColumn} />
      {multiQuestion && <StepTabs questions={questions} drafts={active.drafts} step={step} disabled={busy !== null} onSelect={move} />}
      <div className="grid min-w-0 gap-0.5">
        <div data-testid="prompt-question" className="max-h-[40vh] min-w-0 overflow-y-auto overscroll-contain text-md font-semibold break-words whitespace-pre-wrap select-text">
          {current.question}
        </div>
        {multiSelect && <span className="text-xs text-muted-foreground">Select all that apply</span>}
      </div>
      {options.length > 0 && <QuestionOptions options={options} selected={draft.selected} multiSelect={multiSelect} busy={busy} onPick={pickOption} />}
      <AnswerInputRow
        inputRef={inputRef}
        hasOptions={options.length > 0}
        value={draft.text}
        disabled={busy !== null}
        showButton={!multiQuestion}
        buttonLabel={multiSelect ? "Submit" : "Send"}
        buttonTestId={multiSelect ? "prompt-submit" : "prompt-send"}
        buttonDisabled={instantSingle ? !draft.text.trim() : !isAnswered(draft)}
        busy={busy !== null}
        onChange={(value) => setBatch(setDraftText(active, value))}
        onSubmit={onFormSubmit}
      />
      {multiQuestion && <StepFooter step={step} isLast={isLast} ready={ready} busy={busy !== null} onBack={() => move(step - 1)} onNext={() => move(step + 1)} onSubmit={submitBatch} />}
    </div>
  );
}
