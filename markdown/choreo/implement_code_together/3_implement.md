## Process
1. Implement what the goal asks for and nothing more:
  - Follow project coding standards (check AGENTS.md or project instructions)
  - Match existing code style
  - `tests` from previous move is not empty → every test must pass as a result of the implementation
2. Verify implementation:
  - Build project
  - `tests` from previous move is empty → skip test run
  - Otherwise → run test (should pass now), run tests in same module/feature area
3. ::tenon-chat:: summary of changes, then a request to confirm the implementation
4. Interpret user's response:
  - Confirm → format code and navigate to move 1
  - Otherwise → use "Decision: Confirm vs. Reject vs. No Answer" to interpret the response

## Decision: Confirm vs. Reject vs. No Answer
**Cohesion test 1:** Is user asking a question?
- question → "No answer" → reply to user, then ::tenon-chat:: the request to confirm the implementation again
- else → continue

**Cohesion test 2:** Is user asking for something part of the goal?
- part of goal → "Rejected" → revise based on feedback and loop to process step 1
- else → "Confirm" → format code and navigate to move 1
