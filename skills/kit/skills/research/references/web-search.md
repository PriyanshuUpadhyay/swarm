# Wide web search (three visible seats)

Three visible seats search different parts of the web in parallel, and the chair merges their reports.

## When to run

Run the wide search when any of these holds (otherwise search in this session and note why in `notes.md`):

- the user says intensive, wide, forums, or community;
- the question is about practice or opinion rather than fact;
- this session's own fetches are blocked;
- local lookup or a first web pass returned only answers the user already knew.

`<kit root>/blocks/run-workers/SKILL.md` selects the host and its reference. Without a visible host, stop and say so (or, when no user can answer, take the default per `<kit root>/blocks/subagent-brief/SKILL.md`: search with this session's tools and report the missing seat coverage).

## Seat mechanics

Run the seats per `<kit root>/blocks/run-workers/SKILL.md` on the cheap `search.web` route in visible panes, sharing one brief:

- Name seats `ws-<voice>-<run-id>` so a search and a council can run concurrently.
- Keep durable seat outputs in `<seats-dir>` = `<reports>/<YYYY-MM-DD>-<slug>-seats/` (from `<kit root>/references/run-folder.md`), and use the separate launch scratch `<repo-root>/tmp/web-search/<run-id>/` (or `~/.swarm/ws/<run-id>` outside a repo) as each seat's `--cwd` (never `~/.swarm/runs`, which is swarm's own message store).
- Resolve `search.web` (not `council.*`).
- A Codex `search.web` seat gets `-- -c features.network_proxy.allow_local_binding=true` at `swarm launch` so its browser rows reach the local `playwriter` relay. No other Codex seat gets this flag.

## Default site sets

| Seat | Sites |
|---|---|
| forums | Reddit (name exact subreddits in the brief), OpenAI Developer Community, Cursor forum, and other Discourse forums |
| code/long-form | GitHub issues and discussions, blogs and newsletters, X and Bluesky search |
| independent communities | Hacker News via Algolia sorted by date, Lobsters, Tildes, Mastodon, Marginalia Search, and linked blogs |

The caller may replace any set. Every seat also gets one non-SEO index (Marginalia Search, Kagi Small Web, or Exa "find similar" from a primary source).

## Reach tools

`<kit root>/skills/research/scripts/reach.py` holds the fixed fallback routes for each site and prints a `blocked:` line when all routes fail. Before writing the brief, probe each row below once with a short query from the question, keep only rows returning content, and paste the kept rows verbatim with `<kit root>` resolved to its real path:

```text
Search:  python3 <kit root>/skills/research/scripts/reach.py search <site> "<query>" [--days N]
         site: hn, reddit, x, lobsters, github, youtube, web
Page:    python3 <kit root>/skills/research/scripts/reach.py read "<url>"
         an X post, a Reddit thread, a login wall, a JS-only page, an arXiv abstract
Paper:   python3 <kit root>/skills/research/scripts/reach.py paper <arxiv id> refs|cites
         the papers it cites, or the papers that cite it, for origins and forward search
YouTube: yt-dlp --write-auto-sub --skip-download -o "/tmp/%(id)s" "<url>"
```

Browser routes (Reddit, X, Lobsters, blocked pages) use private `browser_read.py` beside `reach.py` via `playwriter` in the user's browser; read-only only (never sign in, post, like, follow, or type). Reddit tries Monid first (`swarm-MONID_API_KEY`, last month), then unmodified `~/.local/share/swarm-vendor/last30days-v3.31.0`, then browser. YouTube falls back to Monid if `yt-dlp` fails.

## Depth gate and shared brief

Follow `<kit root>/blocks/subagent-brief/SKILL.md` for common fields, report-only boundaries, and literal result paths inside the run directory. Include:

1. the question verbatim and the 3–6 chair-split sub-questions;
2. that seat's site set and any sources already cited;
3. **depth** — the deep-search rules from [sources.md](sources.md) (quoted for other providers) with known list and seeds filled in, plus:
   - **Yield**: at least 5 non-known findings with evidence, one honest weakness, source-agreement tag, and why under-discussed (or list searches tried in Coverage if fewer);
   - **Floor**: count threads/pages read from the seat's site set (if under 10, say why the set ran dry);
4. **method** — native search/fetch + kept Reach rows; on block run `reach.py`, then snippet, public mirror, `archive.ph`; stop after ~20 minutes;
5. **blocked log** — call a site blocked only with each tried step and error, matching `reach.py`'s `blocked:` line;
6. **output shape** — `Coverage` matrix (per sub-question: sources found or gap), `Findings` (quote/paraphrase + link + agreement tag), `Origins`, `What is contested`, `Sources` newest first, under 800 words, ending with `RESEARCH_DONE`.

## Chair synthesis

Gate each seat report as it arrives:

1. Reject any report whose findings are all known, stops at "nothing found" without searches tried, misses Floor, claims blocked without a blocked log, or leaves a sub-question with neither sources nor a gap note. Resend once only with the rules quoted, recording `sent back: <seat> 1` in `notes.md`. Drop any finding repeating seed words without a supporting page.
2. Check every cited link per [report.md](report.md).
3. Merge reports into `<reports>/<YYYY-MM-DD>-<slug>-web.md` (matching `<kit root>/references/run-folder.md`) with a seat coverage table (seat, model, sites, threads read, blocked) and a sub-question matrix. Run a second round (<350 words) only if seats contradict each other on the answer.
4. Keep the seat reports in `<seats-dir>`, close all seats per `<kit root>/blocks/run-workers/SKILL.md`, and remove only the launch scratch directory last.
