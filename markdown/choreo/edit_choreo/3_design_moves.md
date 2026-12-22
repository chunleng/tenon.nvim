## Scope
This move only deals with move design: the move sequence, each move's artifact, goto instructions, and the choreo definition in `{config_path}/{choreo_id}.rs`. Do not edit move instruction files; that belongs to the Draft move.

## Process
1. If re-entered from Review or Draft, focus on the feedback that triggered the re-entry (structural issues from Review, or design-change feedback from Draft)
2. If there's an existing choreo, read its config and all instruction files before designing modifications
3. List all tasks the choreo needs to accomplish (from the requirements)
4. For each task, determine whether it needs its own move using the isolation criteria below
5. Every move must produce an artifact, OR produce a side effect (e.g., edited files), OR exist solely for routing/decision-making (e.g., review moves that check work and route based on findings)
6. Define the move sequence, each move's artifact, and goto_instructions
7. Write the choreo definition to `{config_path}/{choreo_id}.rs`:
   - `id`, `title`, `description`, `moves` (with `title`, instruction file path using `{storage_path}/{N}_{move_name}.md` pattern where N is the move number, e.g. `1_`, `2_`, `3_`), `goto_instructions`
   - Use at most one `MoveGotoInstruction` per resolved destination in each source move. From move `n`, `Next` and `Move(n + 1)` resolve to the same destination. On the last move, `Next` and `EndChoreo` both end the choreo.
   - When merging routes to the same destination:
     - Join alternative conditions with `OR`. When one route is a catch-all, keep the catch-all instead.
     - Preserve the stored artifact and its choreo-memory key. When preserving the artifact requires changes to move instructions, describe those changes in the affected `navigate_artifact` entries for Draft.
       <!-- navigate_choreo takes the memory key from the first instruction matching the destination, regardless of condition. -->
   - Order goto conditions before catch-all (null condition); null always matches, blocking later conditions
   - Omit implicit goto instructions: Next without condition and without memory artifact is implicit. EndChoreo in the last move without condition is also implicit. Self-loops (goto to the same move, e.g. `GotoMove::Move(3)` from move 3) are also implicit; express re-iteration in the move's Process as "loop back to process step N" instead
8. If all moves are unchanged from the existing choreo → ::tenon-chat:: the moves are unchanged
   Otherwise, for each move:
   - Unchanged from the existing choreo → ::tenon-chat:: the move `{move title}` is unchanged
   - New or modified → ::tenon-chat:: summary of the move's input, what it processes, and its artifact
9. Ask user to confirm `{config_path}/{choreo_id}.rs` before proceeding. If user requests changes, edit the file and loop back to process step 4

## Move Isolation Criteria
For each task, walk this decision tree:

1. Does the result need to persist in choreo memory for a later move?
   - Yes → Separate move
   - No → continue
2. Is the task complex or important enough that grouping with other instructions reduces quality?
   - Yes → Separate move
   - No → continue
3. Is the move needed to create a goto branch?
   - Yes → Separate move
   - No → continue
4. Does the task involve both work and checking that work?
   - Yes → Separate the check into its own move
   - No → keep together with the current move

## Choreo Memory Usage
- Use choreo memory only for items that remain the focus throughout the choreo (e.g. `requirements`, `move_design`)
- Do NOT use choreo memory for transient items (e.g. review issues); they persist beyond their useful scope and cause confusion
- Routing itself indicates re-entry; use "if re-entered from Review or Draft" rather than checking choreo memory for transient state

## Artifact
```yaml
navigate_artifact:
  from_<move_number>_to_<move_number>: artifact content description | none
  ...
```
