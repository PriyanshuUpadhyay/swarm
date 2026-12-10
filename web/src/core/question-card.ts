// Pure state helpers for Swarm's stepped multi-question / MCQ / free-text PromptCard.

export type PromptQuestionOption = {
  label: string;
  description?: string;
};

export type PromptQuestion = {
  question: string;
  header?: string;
  options?: PromptQuestionOption[];
  multi_select?: boolean;
};

export type QuestionAnswerDraft = {
  selected: string[];
  text: string;
};

export type QuestionBatchState = {
  promptId: string;
  step: number;
  drafts: QuestionAnswerDraft[];
};

export function initBatchState(promptId: string, count: number): QuestionBatchState {
  return {
    promptId,
    step: 0,
    drafts: Array.from({ length: count }, () => ({ selected: [], text: "" })),
  };
}

export function isAnswered(draft: QuestionAnswerDraft | undefined): boolean {
  if (!draft) return false;
  return draft.selected.length > 0 || draft.text.trim().length > 0;
}

export function answeredCount(drafts: readonly QuestionAnswerDraft[]): number {
  return drafts.filter(isAnswered).length;
}

export function allAnswered(drafts: readonly QuestionAnswerDraft[]): boolean {
  return drafts.length > 0 && drafts.every(isAnswered);
}

export function firstUnanswered(drafts: readonly QuestionAnswerDraft[]): number {
  return drafts.findIndex((d) => !isAnswered(d));
}

export function stepLabel(q: PromptQuestion, index: number): string {
  const header = q.header?.trim();
  return header ? header : `Q${index + 1}`;
}

/** Toggle or pick an option on `step`. For single-choice multi-question batches, advances to the
 *  next step automatically (unless already on the last step). */
export function selectOption(
  state: QuestionBatchState,
  questions: readonly PromptQuestion[],
  optionLabel: string,
): QuestionBatchState {
  const q = questions[state.step];
  const current = state.drafts[state.step];
  let nextSelected: string[];
  if (q.multi_select) {
    nextSelected = current.selected.includes(optionLabel)
      ? current.selected.filter((item) => item !== optionLabel)
      : [...current.selected, optionLabel];
  } else {
    nextSelected = [optionLabel];
  }
  const drafts = state.drafts.map((d, idx) =>
    idx === state.step ? { ...d, selected: nextSelected } : d,
  );
  const autoAdvance = !q.multi_select && questions.length > 1 && state.step < questions.length - 1;
  return {
    ...state,
    step: autoAdvance ? state.step + 1 : state.step,
    drafts,
  };
}

export function setDraftText(
  state: QuestionBatchState,
  text: string,
): QuestionBatchState {
  const drafts = state.drafts.map((d, idx) =>
    idx === state.step ? { ...d, text } : d,
  );
  return { ...state, drafts };
}

export function goToStep(
  state: QuestionBatchState,
  step: number,
  total: number,
): QuestionBatchState {
  if (total <= 0) return state;
  const clamped = Math.max(0, Math.min(total - 1, step));
  return clamped === state.step ? state : { ...state, step: clamped };
}

export function buildBatchPayload(
  drafts: readonly QuestionAnswerDraft[],
): QuestionAnswerDraft[] {
  return drafts.map((d) => ({
    selected: [...d.selected],
    text: d.text.trim(),
  }));
}
