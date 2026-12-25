## Process
Tests only, no code implementation.

1. When the user states that no test is needed for this goal or in general:
   - The goal is test-only → navigate to move 1, since nothing is left to do
   - Otherwise → navigate to the next move without confirmation
2. Design the tests for the goal:
   - Behavior changes:
     - Search existing tests related to goal files/code
     - Decide what happens to each existing test found, based on the behavior it asserts:
       - The goal leaves that behavior as is → keep the test unchanged
       - The goal changes that behavior → update the test: add or remove assertions
       - The goal removes that behavior and the test asserts nothing else → remove the test
     - Add a new test only when needed: create a new test or append the assertion to an existing test, which then counts as updated
   - No behavior change (refactoring or test-only goal):
     - Test-only goal → the test the user asks for is the new test; existing tests stay unchanged
     - Refactoring:
       - Search tests covering code to be refactored → these are unchanged test targets
         - Update a test only when it must change to pass after refactoring
       - Code to be refactored not covered by any test → add a test only when needed: create test that passes after refactoring
3. Apply the decisions of step 2 to the test files: create new tests, update existing tests, delete removed tests
4. Verify tests:
   - Behavior changes:
     - Run the new and updated tests → a test asserting the goal's new behavior must fail before code change
     - Such a test passes → find out why:
       - The goal behavior is already implemented → ::tenon-chat:: the finding that the goal behavior is already implemented and a question asking how to proceed with the goal
         - The answer changes the goal → undo the step 3 test file edits and navigate to move 1
         - The answer changes the tests → loop back to process step 2
         - The answer leaves nothing to implement → undo the step 3 test file edits and navigate to move 1
       - Otherwise → the test does not capture the change: revise it until it fails because the goal behavior is missing
     - Run the unchanged tests → they pass before the code change
   - No behavior change:
     - Run tests and capture status
     - A new test fails → ::tenon-chat:: the finding that the behavior the test asserts is missing or wrong and a question asking how to proceed with the goal
       - Handle the answer with the three branches under the finding "The goal behavior is already implemented" in "Behavior changes"
     - Otherwise → a test may pass or fail, depending on test modification and refactoring type
5. ::tenon-chat:: the test targets and the removed tests in the format of "Template: Test targets"
6. ::tenon-chat:: a prompt asking the user to confirm the tests
7. Handle the user's response:
   - The user asked to add, remove, or change a test → loop back to process step 2
   - The user asked to skip some of the tests → undo the step 3 edits for those tests only, then loop back to process step 5 to show and confirm the remaining tests:
     - A skipped new or unchanged test leaves the test targets
     - A skipped updated test returns to its previous form and counts as an unchanged test target
   - The user told to skip the tests → undo all test file edits of step 3, so that `tests` is `[]`; test preparation is complete
   - The user's reply changes the goal → undo the step 3 test file edits and navigate to move 1
   - The user confirmed the tests → test preparation is complete
   - Any other reply, such as a question or an unclear remark → answer it, then loop back to process step 6

## Template: Test targets
```markdown
**Removed tests**
- {test_file}::{test_name}: {why the test is no longer needed}

**Unchanged existing tests**
- {test_file}::{test_name}

**New tests**
- {test_file}::{test_name}: asserts {behavior}

**Updated existing tests**
- {test_file}::{test_name}:
  - added: {assertion}
  - removed: {assertion}
```
Leave out a group that has no tests, and an added or removed line that has no assertion to list.

## Artifact
- The test targets only: unchanged, updated, and new tests
- A removed test is not included
- `status` is the test's status before the code change
- The list is `[]` when there is no test target

```yaml
tests:
  - test_file: path/to/test/file
    test_name: test function name
    status: failing|passing
```
