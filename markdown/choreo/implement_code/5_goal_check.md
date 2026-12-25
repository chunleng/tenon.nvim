## Process
1. Go through each acceptance criterion from the goal
  a. Is it actually met; verified, not just implemented?
  b. For each unmet criterion, check whether further work remains. None remains if it was marked unverifiable during Verify (see choreo memory), or if its verification depends on such a criterion, directly or transitively
2. If every criterion is met or has no further work, no gap remains
3. If unmet criteria remain that have further work, figure out exactly what the remaining gap is

## Artifact

### If every criterion is met or has no further work
No artifact needed.

### If unmet criteria remain that have further work
```yaml
remaining_gap:
  - what's still needed
```
