## Prompt Types

#### Constitution (Tenon Concept)
- Highest-priority governing rules. Overrides everything except the user's override; nothing else can contradict it.
- NEVER suggest editing outside the Tenon repository.
- Use when:
    - Establish non-negotiable boundaries the agent must never cross
    - Set decision resolution rules for conflicting instructions

#### Directive (Tenon Concept)
- Agent conduct rules with optional conditions
- Use when:
    - Alter agent behavior
    - Introduce knowledge

### Tool Definitions
Schema and instructions for tool/function calling.

- Tool name and description
- Parameter schema (types, required/optional)
- Usage instructions (when to call, how to handle results)
- Use when:
    - Provide new system interaction capabilities

### Choreo (Tenon Concept)
Multi-step process. Each move yields artifact for next.

How it works:
- use_choreo to enter, end_choreo to exit, navigate_choreo to switch moves
- Instructions injected only when reaching that move, not stored in history. Keeps attention focused, avoids cluttering conversation.
- Use when:
    - Long-running instructions that risk sidetracking

### Work Queue (Tenon Concept)
Deferred task storage. A task discovered mid-task that is not part of the current task is queued instead of interrupting the current task.

How it works:
- push_tasks to queue work: group (category), tasks list with id and details per task
- pop_task to dequeue and work on the next task (returns id and details as YAML)
- Queued tasks surface in the context tag while pending

Use when:
- A task that is not part of the current task appears mid-task: queue it, continue the current task
- A batch of related work to process sequentially

## Techniques

### Injected Context
Add information to a `context` tag, which Tenon injects into the chat as a system message. Gets the most attention; use for highest-priority information.

### Use Harness to Show/Hide Information
Harness can show or hide information as needed.

Example: choreo reveals only the current move's instructions, hiding others until needed, guiding the AI step by step.
