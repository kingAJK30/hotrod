# Hotrod

A local-first desktop agent for Linux that carries out plain-language requests on the user's computer, asking first when an action is risky.

## Language

### Work

**Task**:
One request from the user and everything Hotrod does to complete it.
_Avoid_: Job, session, run

**Action**:
A single thing Hotrod does within a **Task**, such as running a command or editing a file. The unit that is approved, logged and undone.
_Avoid_: Step, operation

**Rung**:
One of the three ways to act, in order of preference: commands, APIs, then keyboard and mouse control. The rung does not decide whether an **Approval** is needed; **Risk** does.
_Avoid_: Level, tier

**Probe**:
A built-in tool that can only read system state, such as processes or audio devices.
_Avoid_: Diagnostic, inspector

**Client**:
Any program through which the user talks to Hotrod.
_Avoid_: Frontend, UI

**Adapter**:
The optional part that lets Hotrod see and arrange windows on one particular desktop.
_Avoid_: Backend, driver, plugin

**Delegation**:
Handing part of a **Task** to an outside model, with the user's **Approval**.
_Avoid_: Escalation, offloading

### Safety

**Risk**:
What an **Action** could cost if it is wrong: whether it changes anything, can be undone, needs root or sends anything out. Set by fixed rules, never by the model.
_Avoid_: Danger level, severity

**Reversible**:
Said of an **Action** that Hotrod itself can undo from what it recorded. An action the user could only undo by hand is not reversible.
_Avoid_: Safe, undoable

**Approval**:
The user's clear yes to a shown **Action**, given once, for this **Task**, or always.
_Avoid_: Permission, confirmation

**Standing rule**:
An **Approval** given as "always", kept as a narrow rule the user can view and remove.
_Avoid_: Allowlist entry, policy

**Trusted project**:
A project folder whose own commands may run without **Approval**, because the user said yes to that for the conversation or always. What they build is kept. What they change in the user's own files is still shown as a diff.
_Avoid_: Allowed project, safe folder

**Free-edit directory**:
A directory where Hotrod may change code and config without waiting for **Approval**, because the user said yes to it for the conversation or always. It still shows every diff.
_Avoid_: Trusted directory, auto-edit folder

**Hidden files**:
Files Hotrod cannot see at all by default, such as keys, password stores and browser profiles. Not the same as dotfiles.
_Avoid_: Blocklist, secrets, dotfiles

### Records

**Memory**:
Facts Hotrod keeps about the user's projects, preferences and past fixes, which the user can see and edit.
_Avoid_: Knowledge base, context

**Activity history**:
The short-lived record of which apps and projects the user was in, and when.
_Avoid_: Memory, tracking

**Action log**:
The record of every **Action**, its **Approval** and its result.
_Avoid_: History, audit trail

**File index**:
The searchable record of the text in the user's documents. File names are searched live instead.
_Avoid_: Memory, database
