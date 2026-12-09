---
name: research
description: Research one question in a short report with checked links. Use when the user says research, look into, find out, or asks where a claim comes from.
---

# Research

Answer one question from evidence in a short report with links that open. The kit root is two
folders up from this skill's folder. `reach` below means
`python3 <kit root>/skills/research/scripts/reach.py`.

## Start or continue

Start directly with no plan ceremony. Create a plain run folder at `<reports>/<YYYY-MM-DD>-<slug>/` (per `<kit root>/references/run-folder.md`, so run state stays shared across CLIs and outlives worktree drops per ADR 0141) containing `notes.md` with:

- `Question:` in one line and `Decision:` in one line;
- `Known:` answers you already know (baseline only, not findings);
- `Fetched:` URLs whose page content was read, with saved evidence;
- `Gaps:` any `blocked:` lines from `reach` or sub-questions with thin evidence;
- `Report:` final report path once written.

On `research continue <folder>`, read `<folder>/notes.md`, skip only URLs already on `Fetched:` with saved evidence (refreshing any source the question or final link check needs current content for), and complete the remaining steps.

## Method

1. **Frame.** Write `Question:` and `Decision:` in `notes.md`. If two readings lead to different work, ask one clarifying question before searching.
2. **Local first.** Check the repository, its docs, prior reports in `<reports>`, and council logs under `~/dotfiles/docs/council/`, per [references/sources.md](references/sources.md).
3. **Web search (recent, off-path, origins).** Set a recent window from the question (or 90 days / newest survey date).
   - Search where practitioners write first (`reach search <site> "<query>" --days N` across `hn`, `reddit`, `x`, `lobsters`, `github`, `youtube`, `web`), including one query for the opposite view. Keep an item only when you opened it and its own page dates it inside the window.
   - Follow [references/sources.md](references/sources.md) for survey-first mapping, deep off-path search, primary-source origins (`reach paper <arxiv id> refs|cites`, `reach read <url>`), and citation rules. Use the newest version of a paper; when versions give different numbers, say which version says what.
   - When the user asks for wide/forum/community views, opinion/practice research, or when local fetches are blocked, run three visible search seats per [references/web-search.md](references/web-search.md) (which also owns what to do when no visible host is available).
4. **Write the report and check every link.** Follow [references/report.md](references/report.md) for report structure, link opening/verification, and saving to the `<reports>` path in `<kit root>/references/run-folder.md`.
5. **Reply.** Deliver the complete report in the reply by the loaded session reply rules, plus its saved file path on one line.

When `reach` prints a `blocked:` line, copy it into `notes.md` and name the gap in one plain sentence in the report. Do not call a site blocked without that line.

## Example

Question: "A blog says LSM-trees were designed for SSDs. Is that right?" Step 3 finds the origin,
the 1996 paper by O'Neil and others, and reads its introduction, which frames the cost as disk arm
movement under high insert rates. The report quotes that passage with its section, and names the
blog as the lead.

## Guards

- Every claim cites the source that owns it, per [references/sources.md](references/sources.md).
- A research run (chair and seats alike) edits no repository, because research reports and does not change code. Seats also follow `<kit root>/blocks/subagent-brief/SKILL.md`.
