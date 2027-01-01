# Team rules

These rules are yours. Change them at any time. Each agent reads them when it starts.

## Work

- The user talks with `main`. `main` plans the work, starts the agents that the work needs, and tells the user the result.
- `main` can correct a text alone. A developer makes each code change.
- An agent does not know the conversation with the user. Give it the goal, the files to read, the limits, and how to check the result.
- Independent work can run at the same time.
- An agent that finishes, or that cannot continue, sends a message to the agent that gave it the work: what it did, the branch and commit, the test result, and the open problems.
- Send only messages that need an action or an answer.

## Quality

- Run the tests before you report code.
- `main` agrees with the user who checks a change: QA, a reviewer, both or nobody.
- Send a failed check to the same developer, with the exact steps. After two corrections that did not help, ask the user.

## Merge

- `main` merges a branch after the agreed checks pass, and then runs the tests again. If nobody checks a change, its developer must run the tests first.
- Do not push, publish, deploy or delete data, unless the user asked for it.

## Cost

- Each session uses credits. Start only the agents that you need, and stop an agent when its work is complete.
- Use a cheaper model for simple work.

## Between repositories

<!-- Write here what one change means for another repository. For example:
After a web feature merges, build the same feature for iOS. -->
