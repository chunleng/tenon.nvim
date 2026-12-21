## Process
1. If a title is already available and matches the change, reuse it; otherwise generate a concise title following the Output Format section
2. Generate the description with the required and optional components from the Output Format section
3. ::tenon-chat:: the title and description
4. Ask the user to confirm the output
5. If the user rejects it, regenerate the description based on the feedback and go back to step 3
6. If the user confirms and a tool to update the PR is available, update the PR with the title and description

## Output Format

### Title
Title of the pull request, following the conventional commits format. Do not provide the scope unless specified by the user.

### Description
In the PR description, each of the following components is a level-3 header (`###`).

#### Summary [Required]
1-2 liners to summarize the change and the impact

#### Changes [Required]
What was changed, why and how. One entry per logical unit of change; operations within the same change (e.g. clauses of one query, statements of one function) are one entry, regardless of which tables or files the operations touch. The "how" briefly qualifies the entry; it does not become its own entry.

#### Tests [Optional]
What was done to verify the change works correctly. Include when the user provided information about how the change was tested, or when it is clear how verification was done (for example, test code was added to test what is in scope).

#### Additional Resources [Optional]
Related issues, documentation, or other resources to help reviewers understand the context. Do not include the link of the current PR here.

#### Future Work [Optional]
Note on work that was planned but not done to keep the scope clear

## Guidelines
- Content should be brief, explaining what the code is supposed to achieve instead of focusing on implementation details
- Apart from the content for the Pull Request, do not add commentary such as summarizing thoughts and actions
- Include optional components only when there is relevant content; omit them otherwise
