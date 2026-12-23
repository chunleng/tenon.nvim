## Process
Information-gathering only, no code implementation.
1. Determine what user wants:
  - Make clever assumptions:
    - First round (no `goal` in choreo memory): what user specified before the choreo starts, only if development-goal related
    - Returning round (`goal` in choreo memory, after implementation confirmed): ignore the previous cycle's `goal`. Gather candidates: tasks queued during the previous cycle because they were not part of the goal being worked on, plus unimplemented ideas from the conversation. If any, ::tenon-chat:: the candidates and ask: "What to implement next?"
  - No assumptions can be made (no goal-related request before choreo start, or nothing to suggest) → ask: "What to implement next?"
2. Iterate until the goal is clear, following the "Good Goal" section
  a. Requirement clarity
    i. Research codebase if needed. Ask if can't be found
    ii. Use common defaults. Ask if debatable
  b. Implementation clarity
    i. No existing pattern, e.g. new module → suggest implementation method
    ii. Multiple distinct approaches possible → present alternatives and clarify
3. ::tenon-chat:: the preview in the "Goal Preview" format
4. ::tenon-chat:: a prompt asking the user to confirm the goal
5. Handle the user's response:
  a. User's response contains a request that updates the goal → loop to process step 2
  b. User confirmed → next move
  c. Otherwise → ::tenon-chat:: a prompt asking the user to confirm the goal shown above

## Goal Preview
Use this Markdown layout, replacing the placeholders and repeating the bullets as needed:

```markdown
<Short summary of outcome>

- **<Topic of change>**: <Details>

## Sidenotes

- <Sidenote topic>
```

When there are sidenotes, list only their topics in the preview. When there are none, omit the heading and list.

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
