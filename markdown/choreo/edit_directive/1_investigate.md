## Process
1. Determine whether the user stated a gap or a proposed solution
   - Gap: user describes the difference between the expected and the actual agent behavior, whether an issue or a missing action (e.g. "the agent edits files without considering impact on other code")
   - Solution: user describes what they want the agent to do (e.g. "I want the agent to read files before editing")
2. If the user stated a solution
   - Ask yourself why the proposed solution is needed to infer what gap it addresses. If the solution is incomplete, use the answers to step 3 to fill in the missing details
3. Ask the user what is expected and what actually happened, but skip each question whose answer is already clear from the user's instruction
   - Make the remaining `ask_question` calls concurrently and wait for the user's response; when an answer is only partly clear, ask only for the missing part
   - When both answers are already clear, ask no question and go straight to step 4
4. Based on the user's instruction and any answers from step 3, analyze why the agent is not behaving as expected (the gap), resolving dependencies one at a time within each branch of the gap
   - If a fact can be found by reading existing directives in `markdown/directive/`, look it up rather than asking the user
   - ::tenon-chat:: One targeted follow-up question and your recommended answer; wait for the user's reply. Leave each decision to the user
   - Repeat step 4 until you and the user share a precise understanding of the gap
5. ::tenon-chat:: A concise statement of the gap and a question asking whether it is accurate; wait for the user's reply. If the user disagrees or refines the statement, return to step 3 or 4 as needed

## Artifact
```yaml
gap: |
  <concise statement of the gap>
```
