# Build rules: checked units and extraction

Rules for ordering multi-step edits into small verified units and deciding when code earns its own function, file, or module.

## Checked units

- Order multi-step work as small units. Each unit ends in a passing check, and the next unit starts only after that check passes.
- A unit is the smallest change that leaves a checkable state. Land a helper in the same unit as its first caller, and keep a failing regression test and its fix inside one checked behavior. Land a removal before the reshape that needs it.
- Make each unit a vertical slice through every layer its behavior needs, not one layer for all behaviors.
- For wide changes, use three stages: expand (add the new form beside the old), migrate callers in checked batches, then contract (remove the old form).
- Start from a clean, tested baseline so every check measures against the real baseline. When a data change can touch many records, sample and verify one record first.
- Every unit check follows `<kit root>/blocks/prove-it-works/SKILL.md` (including canary evidence for behavior-preserving refactors).

## When to extract

- A split must cut the number of ideas a reader holds, watching two costs: layers to trace (jumps) and state to hold (hidden or changing context).
- Keep code inline by default. Give it its own function, file, or module only when at least one of these holds:
  1. It is reused by two or more current callers.
  2. It has a clear domain name (not a step label such as `process_part_2` or `handle_data`).
  3. It hides real complexity so a caller can use it without reading its body.
  4. It has behavior that needs its own test.
  5. It sets a real boundary (network, device, storage, trust boundary, or public API).
- "This function or file is getting long" alone is not a reason.
- **Deletion test:** imagine the unit deleted. If only forwarding code goes with it, collapse it; if complexity returns across many callers, keep it. The reverse applies too: inline one-caller helpers that meet no reason above.
- Shrink state the same way: prefer a return value over mutation, a local over a field, a field over module state, and module state over a global. Derive values instead of syncing copies, and name invariants once at the boundary.
- **30-second test:** a new reader should answer "where does X come from?" and "what can change X?" in under 30 seconds; otherwise cut layers or state.
