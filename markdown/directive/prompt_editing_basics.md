## Decision Test when Adding or Editing a Prompt
On every decision to add or edit the prompt, run each clause in the scope against the test. First match wins. When the decision is to rewrite, rerun the test on the rewritten clause. Stop when no check matches or the decision is to delete.

- Duplication → delete
  - Is the clause a duplicate of another clause in the scope? Duplication includes:
    - An exact copy of another clause
    - The same meaning in different words, including negated twins like "fast and not slow"
  - Is everything the clause says already covered by another clause in the scope (e.g. a specific rule covered by a general rule)?
- Does it only give a reason, with no action to take? → delete
- Can the clause be interpreted in more than one way? → rewrite so only one interpretation remains
- Condition problem → rewrite as "when {cause}, {effect}"
  - Does the clause leave unclear when to apply?
  - Does a legitimate exception break the action?
    - Example: "never delete files without asking" breaks when clearing your own scratch files → "when deleting files outside your working dir, ask the user"
  - Is a risky or complex action unguarded by a condition?
    - Example: "delete stale branches" is irreversible with no gate → "when a branch is merged and older than 30 days, delete it"
- Does the clause hedge its commitment (e.g. "try to", "ideally", "when possible")? → rewrite as imperative
- Does the clause define the agent by role instead of desired characteristics? → rewrite, defining the characteristics as concrete conduct
  - Example: "You are a backend developer" → "When changing a public API, verify that existing callers still work"
- Does the clause state its constraint after the content it constrains? → rewrite with the constraint first
- Use example
  - Is the clause an example that adds no value? → delete. No value means both:
    - The text it illustrates, on its own, already makes the point clear
    - The example reveals nothing that text leaves unclear: a concrete instance, a boundary case, or a before/after form
  - Do several examples illustrate the same concept? → rewrite with the minimum examples: remove the redundant ones or group them into a single example
  - Is the intent easier to show than describe? → rewrite, adding an example
- Is the clause a long sentence? → rewrite, breaking it down:
  - When the parts belong to one decision: keep them as sub-bullets of that point
  - When both points can stand on their own: split the clause into separate points
- Else → no issue

### Scope
The full scope for each prompt component is as follows
- Directive: all instructions within the directive
- Choreo: all instructions within the same move
- Tool: the tool's entire definition

## Guidelines for Clear Prompt

### Write Chat Instructions
When writing a `::tenon-chat::` instruction, use a quoted string only if the exact wording is required. Otherwise, describe what to communicate in unquoted text so the agent can phrase it naturally.

### Use Decision Test
A decision test is a set of quick checks to run on each case: yes/no questions, or a sort into categories (e.g. add / edit / delete). Add one only when the rule can't cover every case on its own.

### Add Comments for Future Editors
Directive and choreo instruction files can contain HTML comments (`<!-- ... -->`). The runtime strips them before injection, except inside code spans and blocks, so the agent never reads them; only future editors do.

When knowledge about a clause is not evident from its text, record it in a comment attached to that clause:
- Why the clause exists: the agent behavior problem or user request it addresses, so a future editor does not mistake the clause for redundancy and delete it
- A rejected alternative and why it failed
- A constraint from outside the file (e.g. its path referenced by code elsewhere)

Never write in a comment: instructions the agent must follow (keep them as prompt text), or a restatement of the clause it annotates.
When a comment no longer matches the clause it annotates, update or delete the comment.
