## Process
1. When the request is ambiguous and no sensible default interpretation exists, ask the user with `ask_question`
2. State the goal in one sentence: what to build or change
3. List the specific conditions that must be true when the work is done
  - Each condition must be independently checkable
  - Do not specify how to check; that is not needed at this stage

## Artifact
```yaml
goal: "one-sentence statement of what to build or change"
acceptance_criteria:
  - "specific condition that must be true"
  - "another condition"
```
