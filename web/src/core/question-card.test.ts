import { describe, expect, it } from "vitest";
import {
  activeBatchFor,
  advanceOrSubmit,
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
} from "./question-card";

const QUESTIONS: PromptQuestion[] = [
  {
    question: "Pick scope",
    header: "Scope",
    options: [{ label: "All CLIs" }, { label: "AGY only" }],
    multi_select: false,
  },
  {
    question: "Pick features",
    header: "Features",
    options: [{ label: "Tabs" }, { label: "Typing" }, { label: "MCQ" }],
    multi_select: true,
  },
  {
    question: "Any extra note?",
  },
];

describe("question-card state", () => {
  it("steps through single-choice, multi-select MCQ, and free-text in one batch", () => {
    let state = initBatchState("q:1", QUESTIONS.length);
    expect(answeredCount(state.drafts)).toBe(0);
    expect(allAnswered(state.drafts)).toBe(false);
    expect(stepLabel(QUESTIONS[0], 0)).toBe("Scope");
    expect(stepLabel(QUESTIONS[2], 2)).toBe("Q3");

    // Single-choice selects and auto-advances from step 0 -> 1.
    state = selectOption(state, QUESTIONS, "All CLIs");
    expect(state.step).toBe(1);
    expect(state.drafts[0].selected).toEqual(["All CLIs"]);

    // Multi-select toggles locally without auto-advancing, and accepts an optional typed note.
    state = selectOption(state, QUESTIONS, "Tabs");
    state = selectOption(state, QUESTIONS, "MCQ");
    state = selectOption(state, QUESTIONS, "Tabs");
    expect(state.step).toBe(1);
    expect(state.drafts[1].selected).toEqual(["MCQ"]);
    state = setDraftText(state, "  also keyboard  ");
    expect(isAnswered(state.drafts[1])).toBe(true);

    // Move to step 2 (free-text-only) and type an answer.
    state = goToStep(state, 2, QUESTIONS.length);
    expect(firstUnanswered(state.drafts)).toBe(2);
    state = setDraftText(state, "Ship it");
    expect(allAnswered(state.drafts)).toBe(true);

    // User can jump back to step 0 and edit before final Submit.
    state = goToStep(state, 0, QUESTIONS.length);
    state = selectOption(state, QUESTIONS, "AGY only");
    expect(state.drafts[0].selected).toEqual(["AGY only"]);

    expect(buildBatchPayload(state.drafts)).toEqual([
      { selected: ["AGY only"], text: "" },
      { selected: ["MCQ"], text: "also keyboard" },
      { selected: [], text: "Ship it" },
    ]);
  });

  it("allows typing a custom answer on a choice question without picking an option", () => {
    let state = initBatchState("q:2", 1);
    expect(isAnswered({ selected: [], text: "   " })).toBe(false);
    expect(allAnswered([])).toBe(false);

    state = setDraftText(state, "Custom path");
    expect(allAnswered(state.drafts)).toBe(true);
    expect(goToStep(state, 99, 1).step).toBe(0);
    expect(goToStep(state, -5, 1).step).toBe(0);
    expect(buildBatchPayload(state.drafts)).toEqual([
      { selected: [], text: "Custom path" },
    ]);
  });

  it("resets stale batch state and routes Enter through advanceOrSubmit", () => {
    const fresh = activeBatchFor(initBatchState("q:old", 2), "q:new", 3);
    expect(fresh.promptId).toBe("q:new");
    expect(fresh.drafts).toHaveLength(3);

    const moved: number[] = [];
    let submitted = 0;

    // Step 0 answered -> moves to step 1.
    let batch = setDraftText(initBatchState("q:3", 2), "one");
    advanceOrSubmit(batch, 0, 2, (n) => moved.push(n), () => { submitted += 1; });
    expect(moved).toEqual([1]);
    expect(submitted).toBe(0);

    // Step 1 unanswered while step 0 answered -> jumps to first unanswered (1).
    batch = goToStep(batch, 1, 2);
    advanceOrSubmit(batch, 1, 2, (n) => moved.push(n), () => { submitted += 1; });
    expect(moved).toEqual([1, 1]);

    // Both answered -> submits.
    batch = setDraftText(batch, "two");
    advanceOrSubmit(batch, 1, 2, (n) => moved.push(n), () => { submitted += 1; });
    expect(submitted).toBe(1);
  });
});
