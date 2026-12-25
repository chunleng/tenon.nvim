## Process
1. Implement `next` from the plan
  -  Write only what this step calls for
  -  No speculative abstractions, no changes to unrelated code
  -  Match the style and conventions already in the file
  -  Write production code only; tests that verify this change are written in the Verify move
    - Exception: when `next` is itself a test change (for example, adding tests for a module, fixing a failing test), implement it as planned
2. Run whatever checks confirm the code is valid for this project
  a. Compiled languages: build
  b. Interpreted languages: lint or type-check
3. If there are errors, fix them before moving on
4. When the change stops an existing test from passing these checks, edit or remove it, and only as far as needed to pass
