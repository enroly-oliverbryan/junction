---
name: junction-ticket
description: read a jira ticket and codebase to create a plan
---

The user will provide either a Jira Key or ticket url.

They may also provide some context of their own understanding. Take this into consideration.

## Steps

1. Read the ticket. If you have the `junction` MCP (in code mode: `tools.junction.session_context`), call its `session_context` tool first: it has this session's ticket with its comments, parent, subtasks and linked tickets, plus the session's pull requests and feature env. Don't read the ticket again with the Atlassian tools. Without the `junction` MCP, or when it says it couldn't read the ticket, read the ticket and its comments with the Atlassian tools instead.
2. Follow up on what the ticket points to: linked tickets and subtasks where their summaries aren't enough (Atlassian tools), Confluence pages (Atlassian tools) and Figma designs (Figma tools). You can't access image attachments on the ticket itself, so if you need one, ask the user to download it for you.
3. Develop an understanding of the problem before touching the codebase.
4. Use aws cli to access DynamoDB or Postgres databases that will help you diagnose the problem.
5. Inspect the codebase to understand the current behaviour and sniff out bugs, or identify the place of expansion.
6. Once you have a grasp of the problem, the cause, possible solutions, and if you have any questions, present your findings to the user. Ask them any questions for clarification as you go along, but also at the end if that suffices.
