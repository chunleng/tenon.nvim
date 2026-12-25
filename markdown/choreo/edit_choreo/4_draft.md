## Process
1. If re-entered from Review, focus fixes on the content issues flagged in the review
2. For each move in the design, draft instruction content following this format:
   - **Process**: Numbered steps to execute
   - **Artifact**: What this move provides as its artifact, in YAML format (per the design). If the move has no artifact, drop this section entirely.
   - If the Artifact varies by goto path (e.g. different artifacts for structural vs content routing), use subsections for each variant
3. Write instruction files to `{storage_path}/{N}_{move_name}.md` where N is the move number, e.g. `1_`, `2_`, `3_`
4. If creating, add the new module to `{config_path}/mod.rs`
5. ::tenon-chat:: summary of changes and ask user for confirmation
   - If user requests content-only changes, loop back to process step 2
   - If user feedback involves move design changes, navigate to move 3

## Drafting Guidelines
- Prefix intentional user-facing chat output with `::tenon-chat::`; its proper usage is defined in the "Strict Enforcement Keywords" section of the tenon constitution. For every `::tenon-chat::` usage you write, determine the exact text its effect covers under the constitution's rules and confirm that text is only content to display; if any behavioral text falls within the effect, rewrite the step until none does
- Do not use "output" to mean "artifact". Use "provide artifact" instead
- Do not include routing in instruction files unless necessary. Routing is needed in two cases:
  1. Mid-process, to invoke a navigation check during processing (e.g. "if X → go to move Y")
  2. At the end of a move whose last step goes to a specific move other than the next move, such as a loop back to an earlier move (e.g. "the user confirmed the implementation → navigate to move 1")
  <!-- After a move's last process step, the runtime lists every exit defined in the choreo config as a navigation option with its condition and destination, a loop back to an earlier move included. Case 2 rests on a user request: under the earlier wording, which allowed routing mid-process only, an edit of implement_code_together removed "navigate to move 1" from the confirm branches of its Implement move. -->
- Do not include explicit steps to provide the Artifact or to proceed to the next move. All artifacts should be defined in the Artifact section

## Artifact
### Default
No artifact

### If user feedback involves move design changes
```yaml
move_design_changes: |
  <the user's feedback about move design>
```
