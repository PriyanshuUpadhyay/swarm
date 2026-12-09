# Simplest design

Propose the design with the fewest parts that meets the stated needs before writing code.

Example. Initial state: the user asks to keep a user's entitlements in sync between two services.
Action: the first draft has a push and pull sync, a cache of the whole user object, and a migration.
The parts table shows that no need asks for a push, that only the entitlements are read, and that
the stored shape is in no release yet.
Result: the design caches only the entitlements and reads them on a miss, with no migration. The
reply lists the three cut parts, one line each.

In five real runs the owner removed parts from a design that no need asked for: a cache key that
the array order already gave, a `totalUsage` fallback for a value that `usage` already held, a
wrapper on every call where the shared setup could hold it, a push and pull sync, and a migration
for data that was not in production.

## Steps

1. **Needs.** Write the needs as a numbered list, in the user's words, with each constraint the
   repository states (docstring, ADR, or test). Add nothing the user did not ask for.
2. **What is already there.** For each need, search the code for what already gives it (a value,
   output line, shared setup, constant list, or helper) and quote `file:line`.
3. **Parts.** Draft the design as a table with one row per part: the part, the need number it
   serves, and why existing code does not already give it.
4. **Cut.** Remove each part that fails one of these tests:
   - It serves no need number. A part for a later need becomes a one-line question, not a part.
   - It repeats a value, line, or step found in step 2. Reuse the existing one.
   - It keeps an old name, shape, or path working (fallback, alias, migration) without proof the
     old shape shipped (`git tag --contains <commit>` or deployed data).
   - It is a flag, config file, or environment variable with no stated owner for setting it.
5. **Walk one input.** Pick one input where a new part meets existing code handling part of the
   same input. Follow it step by step through real code and the design, write the values at each
   step, and fix any double-handling or missed case.
6. **Reply.** Show the design, the parts table, the walked input, and a `Cut` list with one line
   per cut part and the test it failed. Put questions last, one line each.

## Rules

- Each part in the design traces to a need number; a part with no number is cut or asked.
- Reuse beats new code: name the existing `file:line` before adding a part beside it.
- A compatibility part needs proof that the old shape shipped.
- A design is shown only with one walked input where a new part meets existing code.
