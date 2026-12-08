# Banai

A Kanban board where a person plans tasks and crews of AI coding agents carry them out, with the person approving work and deciding how much review is automated.

## People and agents

**Person**:
The human who owns the Banai install, approves tasks and answers agents.
_Avoid_: User (in agent-facing text), owner, operator

**Role**:
A reusable kind of agent, with a human display name, avatar, colour, instructions and permissions.
_Avoid_: Agent template, persona, agent type

**Agent**:
One AI session of a role working on one task, known by its saved name.
_Avoid_: Bot, worker, session (alone), AI

**Runner**:
The program an agent runs in, such as Claude Code or Codex.
_Avoid_: Agent (for the program), provider, tool, CLI

**Shell**:
A plain terminal the person opens for a task; never an agent and never part of a crew.
_Avoid_: Agent shell, console

## Teams

**Crew**:
The agents of one task.
_Avoid_: Team (for a task's agents), squad

**Team template**:
A reusable list of roles, with a collaboration mode, that fills a task's crew.
_Avoid_: Team (alone), preset

**Review template**:
A team template whose agents review finished work and give a verdict.
_Avoid_: Reviewer team, review flow

**Collaboration mode**:
How a crew works together: Collaborate all, or Handoff.
_Avoid_: Flow, workflow

**Handoff**:
Passing work from one agent to the next step's agent.
_Avoid_: Transfer, delegation

## Work

**Project**:
A codebase Banai manages, of type standalone, fullstack or microservices.
_Avoid_: Repo (a project may have several), workspace, space

**Scope**:
The part of a project a task changes or an agent works on: a stack (`be`, `fe`) or a service. A task has one or more scopes; an agent has one.
_Avoid_: Target, side, stack (as the general term), area

**Service**:
One independently changed part of a microservices project, with its own key and repository location.
_Avoid_: Microservice, module, component

**Task**:
One unit of work on the board, with a brief, scopes, a crew and a status.
_Avoid_: Ticket, issue, job, story

**Brief**:
The structured description of a task, in shared, per-scope and per-role parts.
_Avoid_: Description, spec, prompt

**Completion report**:
What the crew hands over when submitting a task: summary, configuration changes, notes, manual steps and release steps.
_Avoid_: Summary (alone), handover note

**Review round**:
One automated review of a submitted task, ending in a pass or fail verdict.
_Avoid_: Review cycle, iteration

**Evidence**:
A check Banai itself runs to prove an agent's work, such as a test command.
_Avoid_: Proof, test result

## Configuration

**Project config**:
The `.banai/` folder committed in a project's repository, holding its settings, roles and templates; it overrides global and built-in ones.
_Avoid_: Repo config, local config, dotfile

**Hook**:
A command the person configures to run when an event happens.
_Avoid_: Trigger, callback, webhook

**Before-hook**:
A hook that runs before certain actions and can stop them.
_Avoid_: Guard, veto, pre-hook

**Trusted command**:
A command from a project config that the person has approved to run in its current form.
_Avoid_: Allowed command, whitelisted command

## Attention

**Inbox**:
Where items for the person collect.
_Avoid_: Notifications, feed

**Needs You**:
The view of Inbox items that wait on the person: permission prompts, questions and blockers.
_Avoid_: Blocked list, alerts, approvals

**Attachment**:
An image stored by Banai and referenced from text in a task.
_Avoid_: Upload, file, screenshot (as the general term)
