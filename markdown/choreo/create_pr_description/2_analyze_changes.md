## Process
1. Identify what changed: files, functions, modules, or features affected
2. Group related changes into logical units
3. Determine the intent behind the changes (what the code is supposed to achieve)
4. Assess scope and impact: which parts of the system are affected
5. If diff is insufficient to understand intent, ask the user for context

## Artifact
```yaml
analysis:
  what_changed:
    - unit: <logical unit of change>
      why: <intent or purpose of this unit>
  impact: <scope and affected areas>
```
