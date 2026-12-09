# Research sources, depth, and citations

Rules for local-first lookup, survey mapping, deep off-path search, primary-source origins, and source attribution.

## Shared lead rule

- A blog post, a forum answer, a summary, or an answer from memory points you to the source that owns a claim. It is a lead, not the evidence.

## Local research

- Read local sources per `<kit root>/references/fan-out.md`. When they disagree, trust them in this order: the repository at hand, its docs, prior reports in the reports folders that `<kit root>/references/run-folder.md` names, then council logs under `~/dotfiles/docs/council/`.
- For each decision, track the open question, the primary evidence, the contrary evidence, and the gap that remains.
- Read the source's actual method or code before you accept its headline. Agent agreement does not add evidence.
- When evidence is thin, name the gap and limit the claim to what the evidence supports. Each local finding cites its `path:line` or report path.

## Literature map (when a question has a body of papers or reports)

- Before the first open search, look for what already sums up the field: a survey or review paper, systematic review, benchmark paper, vendor/lab overview, or long report. Search `survey`, `review`, `systematic review`, `benchmark`, `taxonomy`, and `state of` with the field's own terms.
- For each survey, record its date, the period its sources cover, and its scope in one line. A survey older than fast change in the field is a map of the past; name which part it no longer covers. With no survey found, write `no survey: <the searches tried>` in `notes.md`.
- Walk back from origin papers cited by two or more surveys into the Primary sources pass below.
- Walk forward on the 2–4 most cited origins using `reach paper <arxiv id> cites`, a paper index's "cited by" list, or searches after the newest survey date, then filter results through the recent window below.
- Record a map table (survey or origin, year, scope or claim, link, newer citing work) from opened pages only. Skip this pass for questions with no literature body (such as current prices or product settings) and write `skipped: <reason>` in `notes.md`.

## Deep search (beyond known answers)

- Search engines rank famous names first. List those in `notes.md` as "known, baseline only" and report each in one line in the comparison baseline.
- Seed the search with candidates you suspect are under-discussed from prior reports and your own knowledge; an empty seed list needs a reason.
- Split the question into 3–6 sub-questions before searching so the easiest sources do not skew coverage. When running multiple seats, the chair splits once before any seat starts and every seat reports per sub-question. Record a gap for any sub-question with fewer than two independent sources.
- Dig: sort by new, not top; read comments, not only posts; follow threads to the author's repo, model card, or paper; search the technique, format, and runtime names, not only product names; on GitHub and Hugging Face sort by recently updated and inspect low-star repos; search non-English communities when relevant.
- Search off the usual path on purpose: the opposite of the usual answer ("we removed X", "X considered harmful"), the same problem in another field, a way to drop the problem instead of solving it, older tools with still-good ideas, and people who moved away from the popular answer with their reason.
- Search a recent window on purpose (starting at the newest survey date, or 12 months back if none) across preprints, recently updated repos, changelogs, and conference programs. Log searches tried, candidates found, and keep/reject reasons; judge recent items by what they show, not star/citation count.
- Keep each sourced off-path idea with why it might work and why it might fail.

## Primary sources (how or why a technique, protocol, or implementation works)

- Name the origin of each core claim before answering: the paper that introduced it, the RFC/spec defining it, the design doc/proposal, or the reference implementation.
- Walk back from leads: follow citations, spec changelogs/errata, or `git log -S '<symbol>' --reverse` / `git blame` in the author's own repo (not a fork). When a paper and its later code drifted, read both and state where they differ (the paper owns the idea; code at the commit owns what runs).
- Open the origin and read the exact section carrying the claim (plus its limits/assumptions), not an abstract or top-level README. When a secondary source and the origin disagree, the origin wins and the disagreement goes in "What is contested".
- Record each origin row with three fields: source (title, authors/owner, year, version, link), exact location (section/page/figure, or `path:line@commit`), and a quote you read there.
- When an origin cannot be reached (paywall, dead link, private repo), try the author's page, an archive, and a preprint server, log each route tried with its result, and mark the claim `(secondary, origin not reached)`.
- Skip this pass for questions with no origin to read (current prices, polls, UI how-tos, or vendor docs that already are the origin) and write `skipped: <reason>`.

## Citing sources

- This section measures source agreement; `<kit root>/blocks/prove-it-works/SKILL.md` owns proof strength.
- Cite the owning source (official docs, source code, spec, first-party API). If unreachable, cite the secondary page and mark the claim `(secondary)`.
- Two sources citing the same origin count as one source. A homepage or product page is not evidence for a specific claim.
- Quote only text you read. Mark `(snippet only)` when a page could not be opened and only its search snippet was available.
- When converting a page, PDF, or table to text, check headers, units, and values against the source and keep the page or cell location; cite the original if conversion lost structure.
- Label source agreement `high` (two independent primary sources agree), `medium` (mixed or secondary evidence), or `low` (one source or inference).
- Prefer sources from the last two years, and say so when the best source is older.
