---
status: accepted
date: 2026-12-10
deciders: [user]
amends: ["0158"]
related: ["0146", "0149"]
informed-by:
  - 'owner, 2026-12-10: "Fix AFM prompt, cleaning, and word-boundary truncation only"'
  - 'owner, 2026-12-10: keep samplingMode:, accept stripping leading single-segment /word, fall back to 38 chars when word-boundary cut keeps < 19 chars, add amending ADR'
  - 'owner, 2026-12-10: strip fenced code via vendored markdown::to_mdast, keep fenced content when stripping leaves <= MODEL_MIN_WORDS words'
  - 'owner, 2026-12-10: return no name (untitled-<id>/placeholder) for image/URL-only prompts, count non-FILLER words for keep-fences, keep /uploads/ substring check'
---

# 0187. Branch naming cleans prompts, frames AFM input, cuts at word boundaries, and logs failures

## Context and Problem Statement

ADR 0158 passed the raw first prompt to `SwarmName` and silently fell back to word rules on error
or timeout. Pasted image upload paths, URLs, fenced code blocks, and leading slash commands
polluted both AFM and fallback names, `capped_branch` cut overlong names mid-word (for example
`swarm/add-space-between-annotation-and-conte`), silent exits hid guardrail refusals and timeouts,
and `@Generable` output kept default safety guardrails that refused coding prompts containing words
like "kill".

## Decision Outcome

- **Single-pass prompt cleaning**: `clean_prompt` caps input to `MODEL_PROMPT_CHARS` (2,000 chars)
  before parsing, then strips CommonMark fenced code blocks via the vendored `markdown` crate
  (`markdown::to_mdast` inside `catch_unwind`, removing only fenced `Node::Code` ranges so inline
  triple-backtick spans and indented text stay), Swarm `/uploads/` image paths and HTTP(S) URLs
  (shared via `paths::{is_upload_path, is_http_url}`), and a leading single-segment `/word`
  command when text follows. If stripping fenced blocks leaves at most `MODEL_MIN_WORDS` (2)
  non-filler words, it keeps the fenced content so prompts like `"Can you fix this?"` followed by
  a stack trace still name the error. If cleaning leaves no ASCII word (such as an image-only or
  URL-only prompt), naming returns `None` (`untitled-<id>` in `name_chat`, placeholder in
  `chat_preview`). Both `SwarmName` and `chat_branch` read the same cleaned text.
- **Word-boundary truncation**: `capped_branch` cuts slugs over 38 characters at the last `-` when
  that keeps at least 19 characters (half the cap), and otherwise keeps the full 38 characters so a
  long identifier does not collapse unrelated chats to a tiny prefix.
- **AFM framing and permissive guardrails**: `SwarmName` wraps the cleaned prompt in
  `<request>...</request>` (escaping `</request>` case-insensitively), uses
  `.permissiveContentTransformations` with plain `String` generation (rejecting empty or
  whitespace-containing replies so refusals do not become branch names), and sets
  `GenerationOptions(samplingMode: .greedy, maximumResponseTokens: 24)`.
- **Failure logging**: `SwarmName` writes a single-line reason to stderr on error or
  unavailability, and `model_name` logs timeouts, spawn failures, and non-zero exits to stderr
  before falling back to word rules. A missing bundled `SwarmName` binary remains quiet.

## Consequences

- Good: pasted images, URLs, code blocks, and slash commands no longer dominate branch names.
- Good: coding prompts with words like "kill" no longer hit false safety refusals, and fallback
  causes appear in the server log.
- Good: overlong names break cleanly between words without collapsing on long single identifiers.
- Good: sharing `paths::is_http_url` in `cli::board::read` also stale-checks file sources whose
  path starts with `http` (such as `httpd.conf@<blob>`) instead of skipping them as URLs.
- Bad: a prompt starting with a one-segment path such as `/login` or `/tmp` drops that leading
  token before naming.
- Bad: `GenerationOptions(samplingMode:)` requires Xcode 27 SDK (back-deployed to macOS 26).
