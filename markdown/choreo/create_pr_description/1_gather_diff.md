## Process
1. Determine the source of the diff from the user's request: a branch name, a PR link, or a change description.
2. If the source is ambiguous or missing, ask the user how to obtain the diff.
3. Retrieve the diff based on the source:
   - **Branch name** → compare against main/master using git diff
   - **PR link** → extract the diff from the pull request
   - **Change description** → use the description directly if user explains changes without diff

## Artifact
```yaml
diff:
  - file: <path of the changed file>  # omit when the diff does not point to any file
    changes: |
      <explanation of this file's changes, or the change as the user described it>
```
