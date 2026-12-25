## Process
Information-gathering only, no code implementation.
1. Determine what user wants:
  - Make clever assumptions:
    - First round (no `goal` in choreo memory): what user specified before the choreo starts, only if development-goal related
    - Returning round (`goal` in choreo memory):
      - The user's latest reply states what to implement next → take it as the goal to clarify in step 2; do not gather candidates
      - Otherwise:
        - Ignore the previous cycle's `goal`
        - Gather candidates for the next goal:
          - Tasks queued during the previous cycle because they were not part of the goal being worked on
          - Unimplemented ideas from the conversation
        - Candidates found → ::tenon-chat:: the candidates and the question "What to implement next?"
  - No assumptions can be made (no goal-related request before choreo start, or nothing to suggest) → ::tenon-chat:: the question "What to implement next?"
2. Iterate until the goal is clear, following the "Good Goal" section
  a. Requirement clarity
    i. Research codebase if needed
      - Something needed cannot be found → ::tenon-chat:: a question asking the user for what could not be found
    ii. Use common defaults
      - A default is debatable → ::tenon-chat:: a question asking the user to settle it
  b. Implementation clarity
    i. No existing pattern, e.g. new module → ::tenon-chat:: a suggested implementation method
    ii. Multiple distinct approaches possible → ::tenon-chat:: the alternatives and a question asking the user to choose one
3. ::tenon-chat:: the preview in the "Goal Preview" format
4. ::tenon-chat:: a prompt asking the user to confirm the goal
5. Handle the user's response:
  a. The response contains a request that updates the goal → loop back to process step 2
  b. The user confirmed the goal preview → goal gathering is complete
  c. Otherwise, unless the user says stop → loop back to process step 4

## Goal Preview
Use this Markdown layout, replacing the placeholders and repeating the bullets as needed:

```markdown
## Goal
<Short summary of outcome>

- **<Topic of change>**: <Details>

## Sidenotes
- **<Sidenote topic>**: <Summary in 10 words or fewer>
```

When there are no sidenotes, omit the heading and list.

## Good Goal
- Describes the desired end state, not how to verify it.
- Does not mention tests to write, unless the user's goal explicitly includes a specific test
- States what changes, e.g. "Add input validation to the login form"
- Puts code locations discovered during research into sidenotes, not the goal

## Artifact
```yaml
goal: clear description of the what to achieve, following the "Good Goal" section
sidenotes: # omit entirely if no points
  - additional information, constraints, code locations discovered during research
```
