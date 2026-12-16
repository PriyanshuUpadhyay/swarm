# What would 2× mean?

Choose one outcome before changing code. Compare the same workload, failure schedule, versions and observation window. Record raw counts, not just a ratio.

- **Reliability:** halve stranded eligible items per 1,000 accepted items by an agreed deadline. Example target: 8 → 4 or fewer. Report exhausted and discarded items separately so deleting work cannot improve the score.
- **Cost:** halve avoidable repeat provider calls for the same completed jobs. Count successful completions too. Do not hide abandoned jobs.
- **Review productivity:** double independently reproduced, distinct defects per review hour on comparable unseen flows. Count duplicates once. Track false alarms and missed defects separately.

Do not combine these into a “code quality” score. A zero baseline, one synthetic trace or a faster run with worse safety is not a 2× result. If there is no representative baseline, report counts and the next measurement instead.

For the report queue, require zero duplicate saved replies, no loop on blocked work, and no loss of eligible work. Compare oldest ready age and wake-ups per completion. A 101-item example establishes a behavior, not a production improvement.
