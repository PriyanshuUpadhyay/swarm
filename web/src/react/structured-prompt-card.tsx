import {
  CheckIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  LoaderCircleIcon,
  SquareCheckIcon,
  SquareIcon,
} from "lucide-react";
import { useEffect, useId, useRef, useState, type KeyboardEvent, type SyntheticEvent } from "react";
import type { App } from "../core/app";
import type { Input } from "../core/app-types";
import type { Prompt } from "../core/composer";
import {
  activeBatchFor,
  advanceOrSubmit,
  allAnswered,
  answeredCount,
  buildBatchPayload,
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
import { cn } from "../lib/utils";
import { AnswerForm, ChoiceBadge, digitKeyIndex, PromptCardHeader } from "./prompt-card-parts";

function StepTabs({
  idPrefix,
  questions,
  drafts,
  step,
  disabled,
  onSelect,
}: {
  idPrefix: string;
  questions: readonly PromptQuestion[];
  drafts: readonly QuestionAnswerDraft[];
  step: number;
  disabled: boolean;
  onSelect: (index: number) => void;
}) {
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);

  const handleTabKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;

    let target = -1;
    if (e.key === "ArrowLeft") target = step === 0 ? questions.length - 1 : step - 1;
    else if (e.key === "ArrowRight") target = (step + 1) % questions.length;
    else if (e.key === "Home") target = 0;
    else if (e.key === "End") target = questions.length - 1;

    if (target >= 0) {
      e.preventDefault();
      e.stopPropagation();
      onSelect(target);
      tabRefs.current[target]?.focus({ preventScroll: true });
    }
  };

  return (
    <div
      className="flex flex-wrap items-center gap-1"
      role="tablist"
      aria-label="Questions"
      data-testid="prompt-steps"
      onKeyDown={handleTabKey}
    >
      {questions.map((q, i) => {
        const active = i === step;
        const done = isAnswered(drafts[i]);
        return (
          <button
            key={i}
            ref={(el) => { tabRefs.current[i] = el; }}
            id={`${idPrefix}-tab-${i}`}
            type="button"
            role="tab"
            tabIndex={active ? 0 : -1}
            aria-selected={active}
            aria-controls={`${idPrefix}-panel`}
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
  questionId,
  options,
  selected,
  multiSelect,
  disabled,
  onPick,
}: {
  questionId: string;
  options: readonly PromptQuestionOption[];
  selected: readonly string[];
  multiSelect: boolean;
  disabled: boolean;
  onPick: (index: number) => void;
}) {
  const optRefs = useRef<(HTMLButtonElement | null)[]>([]);

  const handleGroupKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    if (multiSelect || options.length < 2) return;
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;

    const currentIdx = optRefs.current.findIndex((el) => el === document.activeElement);
    if (currentIdx < 0) return;

    e.preventDefault();
    const next = e.key === "ArrowDown"
      ? (currentIdx + 1) % options.length
      : (currentIdx - 1 + options.length) % options.length;
    optRefs.current[next]?.focus({ preventScroll: true });
  };

  return (
    <div
      className="grid gap-1"
      role={multiSelect ? "group" : "radiogroup"}
      aria-labelledby={questionId}
      onKeyDown={handleGroupKey}
    >
      {options.map((opt, i) => {
        const checked = selected.includes(opt.label);
        return (
          <button
            key={opt.label}
            ref={(el) => { optRefs.current[i] = el; }}
            type="button"
            role={multiSelect ? "checkbox" : "radio"}
            aria-checked={checked}
            data-testid="prompt-choice"
            title={opt.description ? `${opt.label}\n${opt.description}` : opt.label}
            disabled={disabled}
            onClick={() => onPick(i)}
            className={cn(
              "flex min-h-[34px] min-w-0 items-start gap-2 rounded-lg border px-2.5 py-1.5 text-left text-sm transition-colors disabled:opacity-60",
              checked ? "border-foreground/30 bg-selected text-foreground" : "border-border bg-background hover:bg-hover",
            )}
          >
            <ChoiceBadge index={i} />
            {multiSelect && (checked
              ? <SquareCheckIcon className="mt-0.5 size-4 shrink-0 text-foreground" aria-hidden />
              : <SquareIcon className="mt-0.5 size-4 shrink-0 text-muted-foreground" aria-hidden />)}
            <span className="min-w-0 flex-1 break-words">
              <span className="block whitespace-pre-wrap">{opt.label}</span>
              {opt.description && <span className="line-clamp-2 text-xs whitespace-pre-wrap text-muted-foreground">{opt.description}</span>}
            </span>
            {!multiSelect && checked && <CheckIcon className="mt-0.5 size-4 shrink-0 text-done" aria-hidden />}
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
  const digit = digitKeyIndex(e, opts.optionCount);
  if (digit >= 0) {
    e.preventDefault();
    opts.onPick(digit);
    return;
  }

  if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;

  if (opts.multiQuestion && e.key === "ArrowLeft") {
    e.preventDefault();
    opts.onMove(-1);
  } else if (opts.multiQuestion && e.key === "ArrowRight") {
    e.preventDefault();
    opts.onMove(1);
  } else if (e.key === "Enter" && opts.canEnterSubmit && !(e.target instanceof HTMLButtonElement)) {
    e.preventDefault();
    opts.onSubmit();
  }
}

function QuestionPanel({
  idPrefix,
  step,
  questionId,
  current,
  draft,
  options,
  multiQuestion,
  multiSelect,
  disabled,
  inputRef,
  onPick,
  onChange,
  onSubmit,
}: {
  idPrefix: string;
  step: number;
  questionId: string;
  current: PromptQuestion;
  draft: QuestionAnswerDraft;
  options: readonly PromptQuestionOption[];
  multiQuestion: boolean;
  multiSelect: boolean;
  disabled: boolean;
  inputRef: React.RefObject<HTMLInputElement | null>;
  onPick: (index: number) => void;
  onChange: (value: string) => void;
  onSubmit: (e: SyntheticEvent<HTMLFormElement>) => void;
}) {
  return (
    <div
      id={`${idPrefix}-panel`}
      role={multiQuestion ? "tabpanel" : undefined}
      aria-labelledby={multiQuestion ? `${idPrefix}-tab-${step}` : undefined}
      className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-2.5"
    >
      <div
        id={questionId}
        data-testid="prompt-question"
        className="max-h-[35vh] min-w-0 overflow-y-auto overscroll-contain text-md font-semibold break-words whitespace-pre-wrap select-text"
      >
        {current.question}
      </div>
      {multiSelect && <p className="-mt-1 text-xs text-muted-foreground">Select all that apply</p>}
      {options.length > 0 && (
        <QuestionOptions questionId={questionId} options={options} selected={draft.selected} multiSelect={multiSelect} disabled={disabled} onPick={onPick} />
      )}
      <AnswerForm
        inputRef={inputRef}
        placeholder={options.length > 0 ? "Or type your own answer…" : "Type your answer…"}
        value={draft.text}
        disabled={disabled}
        showButton={!multiQuestion}
        buttonLabel={multiSelect ? "Submit" : "Send"}
        buttonTestId={multiSelect ? "prompt-submit" : "prompt-send"}
        buttonDisabled={multiSelect ? !isAnswered(draft) : !draft.text.trim()}
        spinning={disabled}
        onChange={onChange}
        onSubmit={onSubmit}
      />
    </div>
  );
}

type StructuredCardProps = {
  app: App;
  sessionId: string;
  who: string | null;
  prompt: Prompt;
  questions: readonly PromptQuestion[];
  state: Input;
  showColumn?: () => void;
};

/** Unified stepped question card supporting single-choice, multi-select MCQ, free-text-only,
 *  and multi-question batches with instant local tab switching and always-available typing. */
export function StructuredPromptCard({ app, sessionId, who, prompt, questions, state, showColumn }: StructuredCardProps) {
  const idPrefix = useId();
  const cardRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const stepMovedRef = useRef(false);
  const [batch, setBatch] = useState<QuestionBatchState>(() => initBatchState(prompt.id, questions.length));
  const active = activeBatchFor(batch, prompt.id, questions.length);
  const step = active.step;
  const current = questions[step];
  const draft = active.drafts[step];
  const options = current.options ?? [];
  const multiQuestion = questions.length > 1;
  const multiSelect = Boolean(current.multi_select) && options.length > 0;
  const isBusy = state.answering?.prompt === prompt.id;
  const ready = allAnswered(active.drafts);

  // Restore focus inside the card when stepping (including auto-advance after an option unmounts),
  // without stealing focus on initial mount.
  useEffect(() => {
    if (!stepMovedRef.current) return;
    stepMovedRef.current = false;
    if (options.length === 0) {
      inputRef.current?.focus({ preventScroll: true });
    } else if (!cardRef.current?.contains(document.activeElement)) {
      cardRef.current?.focus({ preventScroll: true });
    }
  }, [step, options.length]);

  const move = (next: number) => {
    stepMovedRef.current = true;
    setBatch((prev) => goToStep(activeBatchFor(prev, prompt.id, questions.length), next, questions.length));
  };

  const submitBatch = (drafts: readonly QuestionAnswerDraft[]) => {
    if (isBusy || !allAnswered(drafts)) return;
    // App state shows the answer result, so the picker does not wait here.
    void app.composing.answer(sessionId, prompt, { answers: buildBatchPayload(drafts) });
  };

  const pickOption = (index: number) => {
    if (isBusy) return;
    const label = options[index].label;
    if (!multiQuestion && !multiSelect) {
      submitBatch([{ selected: [label], text: draft.text }]);
      return;
    }
    stepMovedRef.current = !multiSelect && multiQuestion && step < questions.length - 1;
    setBatch((prev) => selectOption(activeBatchFor(prev, prompt.id, questions.length), questions, label));
  };

  const onFormSubmit = (e: SyntheticEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (multiQuestion) advanceOrSubmit(active, step, questions.length, move, () => submitBatch(active.drafts));
    else submitBatch([draft]);
  };

  const progress = multiQuestion ? (
    <span className="font-mono font-normal text-muted-foreground tabular-nums">
      {answeredCount(active.drafts)}/{questions.length} answered
    </span>
  ) : null;

  const keyOpts = {
    optionCount: options.length,
    multiQuestion,
    canEnterSubmit: ready && (!multiQuestion || step === questions.length - 1),
    onPick: pickOption,
    onMove: (delta: number) => move(step + delta),
    onSubmit: () => submitBatch(active.drafts),
  };

  return (
    <div
      ref={cardRef}
      tabIndex={0}
      role="group"
      data-testid="prompt-card"
      aria-label={`${who ?? "The chair"} is waiting: ${current.question}`}
      className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-2.5 rounded-xl border border-border bg-surface p-4 outline-none focus-visible:ring-1 focus-visible:ring-ring"
      onKeyDown={(e) => { if (!isBusy) handleCardKey(e, keyOpts); }}
    >
      <PromptCardHeader who={who} trailing={progress} showColumn={showColumn} />
      {multiQuestion && <StepTabs idPrefix={idPrefix} questions={questions} drafts={active.drafts} step={step} disabled={isBusy} onSelect={move} />}
      <QuestionPanel
        idPrefix={idPrefix} step={step} questionId={`${idPrefix}-q-${step}`} current={current} draft={draft}
        options={options} multiQuestion={multiQuestion} multiSelect={multiSelect} disabled={isBusy}
        inputRef={inputRef} onPick={pickOption} onSubmit={onFormSubmit}
        onChange={(value) => setBatch((prev) => setDraftText(activeBatchFor(prev, prompt.id, questions.length), value))}
      />
      {multiQuestion && (
        <StepFooter
          step={step} isLast={step === questions.length - 1} ready={ready} busy={isBusy}
          onBack={() => move(step - 1)} onNext={() => move(step + 1)} onSubmit={() => submitBatch(active.drafts)}
        />
      )}
    </div>
  );
}
