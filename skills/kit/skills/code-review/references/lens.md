# Lens

Files: `**/*.{ts,tsx,js,jsx,mjs,cjs,py,go,swift,m,rs,java,kt,rb,sql,sh}`

The review reads both parts for every unit, in every language. Each line is "what to flag → what
to ask for". The repo rules file and the domain catalog's `review` paths add to this list and win
when they disagree. `engineering-standards` owns the rows for API shapes, keys and indexes, query
cost, retries, and timeouts, so cite its row id instead of restating it.

Example. A diff adds `function parseId(v: unknown): string` that trims and checks a value that
the same service wrote one call earlier. The cleanup part flags "validation of data we produced",
and the comment asks if the helper is needed, because our own code sets the value.

## Cleanup

The goal is a change that the next reader can follow without holding extra state in their head.

- `C-1` A new or kept helper, wrapper, or file → check every permitted extraction reason in `skills/implement/references/build-rules.md`; quote the reason that holds, or the unit that meets none.
- `C-2` A shallow module whose interface is as big as its body → apply the deletion test in `skills/implement/references/build-rules.md`; quote what deleting it would remove.
- `C-3` Validation, `unknown`, or a schema on locally produced data → apply section 6 of `skills/code-review/references/cleanup-rules.md`; quote the check and its boundary before asking to remove it.
- `C-4` A second type for a shape that already has one → apply the state and derivation rules in `skills/implement/references/build-rules.md`; quote both shapes and their owner.
- `C-5` The same logic shape in two hunks → one shared piece, or say which one stays (Fowler, duplicated code).
- `C-6` A boolean flag that adds a mode next to an older flag → one enum.
- `C-7` A magic number or repeated literal → a named const. For its location, apply section 3 of `skills/code-review/references/cleanup-rules.md`; quote its consumers and location.
- `C-8` A name that does not say what the value holds → rename. A name that needs a comment to make sense → rename first, comment second.
- `C-9` A new comment, public schema doc, or constraint that code cannot express → apply the global comment rule and section 5 of `skills/code-review/references/cleanup-rules.md`; quote the code and comment. Files: `**/*.{ts,tsx,js,jsx,mjs,cjs,py,go,swift,m,rs,java,kt,rb,sql,sh,proto,capnp}, **/*openapi*.{yaml,yml,json}`
- `C-10` Debug routes, repair scripts, or feature flags that the change no longer needs → remove them.
- `C-11` Speculative parameters, hooks, or config with no current caller → remove them (Fowler, speculative generality).
- `C-12` One change that forces edits in many unrelated files → ask where the concept should live (Fowler, shotgun surgery).
- `C-13` Hand-written code or a new dependency for what the standard library, the platform, or an installed dependency already does → prefer platform, standard library, or installed dependency over hand-rolled code; name the function or feature that replaces it.

## Logic

The goal is a change that stays correct under real load, real failures, and real data.

- `L-1` A storage, RPC, or network call inside a loop → one batched call. Name the loop bound.
- `L-2` A list or query with no limit, or a limit with no signal to the caller → a bounded page and a cursor, or a truncation flag the consumer can act on.
- `L-3` Two writes that must both happen, or neither → one transaction. For a shared counter compared with a limit, apply `engineering-standards` J1 and quote its check result.
- `L-4` A read-modify-write that two requests can interleave → name the race and the serializing owner.
- `L-5` An error path that swallows the error, or turns "failed to read" into "empty" → fail loudly, or say why empty is safe (`engineering-standards` R4 for authorization reads).
- `L-6` An outbound call with no timeout, or a retry with no budget → cite `engineering-standards` R1 and R3.
- `L-7` A loop whose exit depends on data (`for (;;)`, a date search) → a proven bound or a max iteration count.
- `L-8` Memory that grows with user data (whole tables, whole files, full histories in one array) → stream, page, or cap it against the runtime limit.
- `L-9` Text cut by a byte or UTF-16 index before it goes to an LLM or a user → cut by code point or grapheme so a multi-byte character stays whole.
- `L-10` Time zones, day boundaries, and date math done by hand → the repo's date library.
- `L-11` A migration that rewrites or rebuilds existing data or indexes → an additive change, or proof that the rewrite is bounded.
- `L-12` A contract that a caller relies on (return shape, ordering, null meaning) that the change alters → name each caller that breaks. Search callers before you claim none break.
- `L-13` A client, stub, connection, or session resolved once before a retry loop (or cached in a field or closure that each retry reuses) → re-acquire it inside each attempt. A broken handle fails every retry at once, and the retry budget is spent in zero time. Applies: `(?i)(retr(y|ies)|attempt|backoff)`. Source: https://github.com/cloudflare/agents/issues/1918 (all step retries failed on one cached stub after a platform reset); https://developers.cloudflare.com/durable-objects/best-practices/error-handling/ (make a new stub after an exception)

- `L-14` A new or changed test that the same diff adds next to a code change → revert that code change in a scratch copy, run the test, and quote the result. When the diff has more than one code change, revert each one alone, because a test that fails only when all are reverted does not guard each one. A test that passes with and without the change proves nothing, so it is a `fix`. Reading the code is not proof; when the test cannot run, write a `limit`. A diff that only adds or tightens a check, with no code change under it, is out of scope for this rule.
- `L-15` A change that states a guarantee in its commit message, a new comment, or a doc line ("at most 64 KiB", "never empty") → try inputs past the happy path. When one input breaks the guarantee, the change made a false claim, so it is a `fix`, even when the gap is older than the change.
- `L-16` A new stored value (a column, a struct field, a file, a cache, a counter, a copied or generated file) that existing data can compute → compute it on read. If the copy must stay, name its source and the check that compares the two: a write-time constraint, a hash stamp, or a test that runs the generator again and diffs the output. Source: https://www.seas.upenn.edu/~zives/03f/cis550/codd.pdf (Codd 1970, §2.2–2.3: a stored relation that others can derive is "strongly redundant", and its consistency is checked on each write or in a batch)
- `L-17` Multiple read or write endpoints (`get`, `head`, `list`, `put`/`create`) that return the same entity with fields derived from different sources or units (such as mismatched `version`, `etag`, or timestamp precision) → derive each shared field from one canonical source and unit across every path. Source: https://github.com/cloudflare/workerd/pull/8507 (`@piscisaureus`: `list()` vs `head()`/`get()`/`put()` returned different `version` and `uploaded` precision for the same object)
- `L-18` An adapter or wrapper over an external backend, protocol, or RPC boundary whose caller-facing size, charset, framing, or signing guarantees exceed what the downstream accepts → enforce or translate to the downstream limit at the boundary and document any narrower cap. Source: https://github.com/cloudflare/workerd/pull/8507 (`@piscisaureus`: R2 8 KB metadata against S3 2 KB cap, unsigned `x-amz-meta-*` SigV4 headers, non-ASCII HTTP headers, 1 MiB RPC cap)
- `L-19` An in-memory index or cache built once over shared persistent state (a local folder, file, or database), or startup cleanup that sweeps a shared directory → check what happens when two processes open the same path concurrently; coordinate with locks, per-instance paths, or reread checks. Source: https://github.com/cloudflare/workerd/pull/8507 (`@piscisaureus`: two `workerd serve` processes sharing one local R2 dir); https://github.com/cloudflare/workerd/pull/8508 (startup sweep deleting live peer directories)
- `L-20` A comment-only precondition ("caller must ensure X"), a silent fallback branch that hides an impossible or misconfigured state, or an unsafe/fast-by-default option with an unchecked invariant → enforce the invariant in types or construction, fail loudly (error or compile-time check), or make the safe path the default. Source: https://github.com/cloudflare/workerd/pull/6272 (`@mikea`: `Lock` proves locked state; no unsafe trait defaults); https://github.com/cloudflare/workerd/pull/6380 (`@kentonv`: `#error`/throw over silent wrong accounting); https://github.com/cloudflare/workerd/pull/7955 (`@piscisaureus`: safe-by-default over unchecked fast path)

## Language lenses

Each `lens-<name>.md` file next to this one adds rules for one language or platform. The script
picks the rules for a unit by each file's and each rule's `Files:` and `Applies:` lines. A missing
language lens still leaves every unit reviewed.

Sources: John Ousterhout, *A Philosophy of Software Design* (deep modules, information hiding,
cognitive load); Martin Fowler, *Refactoring* ch. 3 (code smells); Google Engineering Practices,
"What to look for in a code review" (design, functionality, complexity, naming, comments).
