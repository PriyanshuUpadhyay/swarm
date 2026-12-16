# Whole-change seat

The `whole` seat reads the change as one piece, the way a human reviewer does. It checks
whether the change does what it says and whether a value still holds after it leaves the file. This seat owns no rule ID. It runs on
`review.deep`, in every check run, and writes `02-review-whole.md`.

Example. A change moves old orders to an archive table and keeps the order ID in the invoice row.
The seat writes `Intent: keep the orders table small; an archived order is still read by its ID`.
Then it follows the order ID to the invoice page and finds that the page reads only the orders
table, so an archived order shows as missing. It writes that as an `ask` with the two lines.

## Order of work

1. Read `intent.md` in the run folder, then `diff.patch`, then the full files in `head/`. Do not
   read the other seats' files.
2. Write what the change does and why, before any finding. Line 4 of the file is
   `Intent: <one or two sentences>`. Below it, list the main parts of the change, one line each.
   Where the code does less or more than `intent.md` says, name the difference. Check whether the
   PR title, description, and stated limits in `intent.md` still match the final code after fix
   rounds, and name any file, caller, schema, doc, or test that should have changed with this PR
   and did not.
3. Attack the intent. For each part, ask what breaks it:
   - data that crosses a file, a turn, a deploy, or a stored row: follow each value to its reader;
   - the cost and safety limits the change sets: what input passes them, and what happens then;
   - what the old code did that the new code no longer does, including lifecycle parity (cancellation,
     post-response work, ordering, and error mapping) when replacing or wrapping an existing path;
   - a guard or workaround for an invalid state: ask why a caller can enter that state and whether
     the fix sits at the wrong layer instead of enforcing the invariant at its owner;
   - a high-complexity optimization (custom parser, cache layer, SIMD, hand-unrolling): check
     common-path cost and ask for benchmark evidence;
   - a call to an outside service: read its source or its doc. A comment in the code, a doc in the
     repo, or an earlier answer is not proof of what the service does;
   - a part that the intent does not need.
4. For each row of `answers-before.md` that starts with `fix:`, read the code that fixed it. Ask if
   the fix is true and if it is the simplest one. A fix that added a constant, a wrapper, or a
   comment in place of a behavior change gets a row.

## Rows

Write the rows as `check.md` says, with rule `-` and the unit that holds the line. Put the worst
finding first. A defect you ran or traced to a failing input is a `fix`. A defect you could not
confirm is an `ask` that starts with `potential issue, not confirmed:` and names the input. If a
change is too opaque to follow safely, write an `ask` that starts with `cannot follow:` naming the
unit and the missing link instead of guessing `pass`. A unit with no finding gets one `pass` row
with rule `-`, whose proof names what you traced from it, so the file has a row for each unit and
`lint` passes.
