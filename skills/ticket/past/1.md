---
name: ticket
description: read a jira ticket and codebase to create a plan
---

The user will provide either a Jira Key or ticket url.

They may also provide some context of their own understanding. Take this into consideration.

## Steps

1. Take a look at the ticket and any linked tickets, subtasks, confluence pages or figma designs. You can read figma designs directly via the Figma tools. You can't access image attachments on the ticket itself, so if you need one, ask the user to download it for you.
2. Develop an understanding of the problem before touching the codebase.
3. Use aws cli to access DynamoDB or Postgres databases that will help you diagnose the problem.
4. Inspect the codebase to understand the current behaviour and sniff out bugs, or identify the place of expansion.
5. Once you have a grasp of the problem, the cause, possible solutions, and if you have any questions, present your findings to the user. Ask them any questions for clarification as you go along, but also at the end if that suffices.
