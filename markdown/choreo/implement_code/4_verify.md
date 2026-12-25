## Process
Verify only what was just implemented this cycle (the `next` item from the plan); unstarted plan items are remaining work, not failures.
1. Run the existing checks in the areas you touched
  - When an existing test fails because the change deliberately altered the behavior it asserts, update the test to assert the intended behavior, then run it again
  - When an existing test fails for any other reason, treat it as a verification failure
    - Exception: when the failure predates the change, leave it to Finalize, which reports it as unrelated
2. Think hard about how the implementation could fail
  - What inputs fall outside the normal path?
  - What assumptions does the implementation rely on?
  - What existing behavior might this change have disrupted?
3. Verify based on the weaknesses identified in process step 2
  - Write a test only if it has value per the Testing Basics directive, then run it
  - Otherwise, consider whether the build/lint/type-check covers the weaknesses
  - If no check covers a weakness, mark that weakness as unverifiable

## Artifact

### If verification failed
```yaml
failures:
  - "what broke and why"
```

### If verification passed
```yaml
unverifiable:
  - "what couldn't be verified automatically and why"
```
Leave empty if nothing was unverifiable. Do not invent items. Accumulate with items already in choreo memory.
<!-- Why accumulate: navigate_choreo replaces the `unverifiable` memory key with the artifact Verify passes on its way to Goal Check, so an artifact that lists only this cycle's items drops the earlier ones from memory. -->
