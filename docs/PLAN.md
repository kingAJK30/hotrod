# Hotrod plan

Agreed 2026-12-23. Terms in **bold** are defined in [GLOSSARY.md](../GLOSSARY.md); the reasons behind the main decisions are in [docs/adr/](adr/).

## What Hotrod is

A local-first AI desktop agent for Linux that works like an intern for your computer. You ask in plain language and it does the work, asking first when an action is risky. It is open source and meant for any Wayland desktop, with NixOS and sway tested first.

Natural language is the main way to use it, including for approvals and settings.

## v1

### Jobs

| Job | Behaviour |
|---|---|
| Diagnose the system | Uses **probes** for processes, services, logs and audio. Lasting fixes on NixOS are proposed as config diffs. |
| Find lost files | Searches a **file index** by meaning, with a live name search for files not indexed yet. |
| Run tests, investigate failures, commit | Runs in a **trusted project**. Explains the cause and proposes a diff. Shows grouped commits and messages before committing. Pushing always asks separately. |
| Open a project | Guesses which apps and folders to open and checks before doing it. Remembers the confirmed or corrected answer, and still checks each time unless told "always". |

### Interface

An overlay that opens with a shortcut ([M7](#m7-the-overlay)), and a terminal client: `hotrod "why is my audio broken"` for one-offs, and plain `hotrod` for a scrolling chat. Both show the same chat. Approvals appear inline.

### Done when

- It passes at least 80% of a fixed list of about 30 tasks, and
- it has been used daily for two weeks.

### Not in v1

Quickshell panel, delegation, API tools, voice, keyboard and mouse control, 3D models, and window adapters other than sway.

## Architecture

- **Service:** Rust, running as the user under systemd. It owns the agent loop, sandbox, approvals, memory, log and API.
- **API:** JSON over HTTP with a live event stream, on a Unix socket only the user can open. The terminal client gets no private access: anything it can do, another client can do.
- **Model:** any OpenAI-style server. The default is Ollama with `gemma4:12b`, thinking on and a 32k context, chosen in M0, and `nomic-embed-text` for the file index. With Ollama, Hotrod uses its native API, because the OpenAI-style one cannot set the context size.
- **Storage:** one local SQLite database.
- **Add-ons:** later features that need Python (speech, 3D) run as separate optional processes. v1 needs no Python.
- **Scheduling:** one task uses the model at a time and others queue. A task waiting on an approval or a long command gives up its turn.
- **Getting stuck:** limits on steps, time and repeated actions. At a limit, Hotrod stops and says what it tried, found and needs.

Workspace layout: `hotrod-core` (agent loop, policy, memory, with no desktop code), `hotrod-daemon` (service, API, sandbox), `hotrod-client` (what clients share), `hotrod-cli` and `hotrod-overlay`.

## Safety rules

1. **Risk decides when to ask, not the rung.**

   | Action | Default |
   |---|---|
   | Read-only | Runs |
   | Reversible change that is not code or config | Runs, logged, can be undone |
   | Code or config edit | Shows the exact diff and asks, except in a free-edit directory or in what Hotrod made for this subject |
   | Closing a program, controlling a service, deleting | Asks, unless the user's own words plainly order it |
   | Cannot be undone, or sends anything out | Asks |
   | Destructive or root | Asks every time; only "once" is offered |
   | Keyboard and mouse control (after v1) | Asks once per task |

2. **The sandbox enforces it.** Shell commands start with read-only files, no network, no control sockets and **hidden files** out of view. Fixed rules decide on anything beyond that. The model never rates its own risk.
3. **Unclear never means yes.** Approvals are given in natural language as once, this task, or always. "Yes, but..." revises the action and shows it again. The question says what "always" would cover, and rules can be viewed and removed.
4. **Only the user can approve.** File contents, command output and web pages are information, never instructions or approvals.
5. **Root** goes through the polkit password prompt, per command. The service itself never runs as root.
6. **Commits** are shown whole before they are made. **Pushing** always asks separately and never forces.
7. **Web lookups** show the exact search or address first. "Always" can be granted per site, and once for the whole list of searchable sites.

### Interpreting approvals

A separate model call sees only the pending action and the user's reply, and returns once, task, always, no, revise or unclear. Fixed rules then limit the result, so "always" for a destructive action still becomes "once".

### Writing code

- Sparingly: only when asked or when the task needs it, with the smallest change that works and no unrequested refactors.
- The diff approved is exactly what gets written. If the file has changed since, Hotrod makes a new diff and asks again.
- Covers source, scripts, dotfiles and Nix files. Plain notes and documents follow the normal undo rule.
- A directory can be made a **free-edit directory**, including its subfolders. Diffs there are still shown and logged, but applied without waiting.
- Trusting a project and free editing are separate. Neither grants the other.

**Shell commands must not bypass the diff rule**. A trusted project is writable, so a command such as `cargo fmt` or `sed -i` could change source without a diff. Project commands therefore run on a temporary overlay: build output and caches are written through, while changes to code or config are held back and shown as a diff.

### Undo

Hotrod backs up files before changing them and records how to reverse each action. If it cannot reverse something, it asks first. The exception is build and test output in a trusted project, which cannot be undone; trusting the project accepts that.

## What it stores

| Data | Kept | Notes |
|---|---|---|
| Memory | Until deleted | Saved automatically, announced in one line, with its origin. Editable. |
| Activity history | 14 days | App names, project folders and times. No window titles or contents. Can be paused, viewed and cleared. App tracking needs a desktop adapter. |
| Action log | Until cleared | Every action, approval and result, with known secret patterns redacted. |
| Full output and undo backups | 30 days | |
| File index | While the file exists | Names and dates across the home folder; contents of documents, notes and text only. Skips hidden files, build output, dependencies and git-ignored files. |

Indexing watches for changes and processes them when Hotrod and the machine are idle.

## Milestones

### M0: Can the local model do this?

**Passed 2026-12-24 with `gemma4:12b`, thinking on.** See [the results](M0-RESULTS.md).

The biggest risk is whether a local model is reliable enough at multi-step work, so this comes before any service code. Build a small throwaway agent and run it on five tasks, each in a disposable folder or using recorded output, so it cannot touch the real system:

1. Find what is using the most RAM and say whether it is a problem.
2. Diagnose broken audio.
3. Find a file from a vague description.
4. Find the cause of a failing test and propose a diff.
5. Group a messy working tree into sensible commits.

Run each task five times and record success, steps taken, time and the largest context that fits.

**Continue if** every task succeeds at least 4 times in 5. Otherwise try narrower tools, better prompts or another model before going further. If that fails, reconsider moving delegation into v1.

### M1: Service, sandbox and approvals

**Built 2026-12-24.** See [ADR 9](adr/0009-commands-ask-for-access.md) and [ADR 10](adr/0010-two-checks-for-yes.md). Left for later: free-edit directories and safer project commands (M3), and memory limits for commands.

The Rust workspace and Nix flake, the API, the agent loop, the sandboxed shell, the policy rules, natural-language approvals, the action log, undo and the terminal client.

**Done when** tests show that a sandboxed command cannot write files, use the network, reach D-Bus or read hidden files, and that ambiguous replies never approve anything.

### M2: Diagnosis and the task list

**Built 2026-12-24, except for tasks from daily use.** See [ADR 11](adr/0011-root-through-systemd.md). The 11 starter tasks in `tests/tasks` passed 55 of 55 runs, but only after Hotrod was tuned on them, so they say little about new ones. The first day of real use added five more. The rest of the real list is still to be collected.

- **Web search** asks a fixed list of good websites directly, see [ADR 14](adr/0014-a-list-of-websites.md).
- **Sound:** Hotrod switches by itself only to a device the user's own words name, and asks about any other.
- **The sandbox can mislead:** places it cannot see look missing. The shell refuses to answer about those and points to a tool that can.

Probes for processes, services, logs and audio; root through polkit; web lookup with approval; memory. The automated task list starts here, in NixOS test VMs that call the model on the host, since they have no GPU. Tasks are picked from real life.

### M3: Tests, fixes and commits

**Built 2026-12-24.** See [ADR 15](adr/0015-commands-work-on-a-layer.md). Not in it: committing parts of a file, signed commits, and memory limits for commands.

Free-edit directories were built early, see [ADR 12](adr/0012-fewer-questions.md).

Trusted projects, the overlay for project commands, diff review, commit drafting.

**Done when** no command, including formatters and `sed -i`, can change source outside the diff rule.

### M4: File search

**Names and text built 2026-12-24**, ahead of its turn, because lost files came up on the first day of use. See [ADR 13](adr/0013-files-by-name-and-text.md). Search by meaning followed the same day, see [ADR 16](adr/0016-search-by-meaning.md).

The file index, idle indexing and live name search.

### M5: Open a project

**Built 2026-12-24.** See [ADR 17](adr/0017-opening-apps-and-projects.md). Tested in a sway without a screen, not yet in daily use.

Launching apps on any Wayland desktop, the adapter interface, the sway adapter for window awareness and placement, and activity history.

### M6: Release

**Built 2026-12-24, apart from the daily use.** The [install guide](INSTALL.md) covers NixOS, Home Manager and a portable archive that was tried on Debian 13 and Fedora 44. The task list has 30 tasks, about a third of them from real use so far. All 90 of 90 runs passed, but Hotrod was tuned on these tasks, so real use will do worse. Left: two weeks of daily use, more real tasks from them, and then a tagged release with the archive attached.

The full task list at 80% or better, two weeks of daily use, a Home Manager module, a plain binary with a systemd user service, and user documentation. MIT licence.

### M7: The overlay

Decided 2026-12-25: v1 should not depend on the terminal. Hotrod gets a graphical client that opens over everything else with a shortcut, like a launcher.

- **Toolkit:** GTK 4 with libadwaita, in Rust. The minimum is what Debian 13 has (libadwaita 1.7).
- **Overlay:** layer shell, through `gtk4-layer-shell`. GNOME does not offer it, so there Hotrod opens as a small borderless window.
- **Behaviour:** the client keeps running hidden, so that it opens at once. Esc hides it and the task goes on, with a notification when it ends or needs an answer. It gets out of the way of password prompts and of apps it opens.

1. **One chat with bookmarks. Built 2026-12-25.** See [ADR 18](adr/0018-one-chat-with-bookmarks.md).
2. **The overlay. Built 2026-12-25**, tested in a sway without a screen and in a desktop without layer shell, to be tried by the user before going on. Chat, bookmarks, search, approvals with buttons, diffs, undo, stopping, and notifications. Its own look instead of GNOME's: monospace, one column with marks in the margin, no boxes, and one accent colour from the theme.
3. **The rest. Built 2026-12-25**, tested in a sway without a screen. A page with everything Hotrod did, settings, and help that comes up until something was said. The settings page changes the settings file through the API, keeps the comments in it, and restarts the service. Settings that come from NixOS or Home Manager are only shown, because a file of one's own would replace all of them.
4. **Installing:** a menu entry, the NixOS and Home Manager modules, and other distributions. Tested on sway, KDE and GNOME.

The two weeks of daily use from M6 start after this.

## After v1, in order

1. **Quickshell integration.** At first only opening the overlay, and showing in a bar whether Hotrod is working or waiting. Needs a small bridge command to reach the API.
2. **Delegation** to Claude or another configured model. By default the outside model only sees approved material and returns advice, a plan or a diff, which Hotrod carries out under its own rules. Running a full outside agent is a separate, clearly labelled approval, because it sends files as it goes and cannot be fully previewed.
3. **API tools**, the second rung.
4. **Voice**, local, as a Python add-on.
5. **Keyboard and mouse control**, the third rung.
6. **3D models.**

## To check during the build

- **Polkit agent:** settled in M2. The terminal client offers the system's text prompt where the desktop has none.
- **Reading approvals:** settled in M1. The first rules let 4 of 56 unclear or negative replies through on a list they had not been tuned on. After a redesign it was 1 of 54 on a new list ("sure sure", since fixed), while about 5 of 26 clear yeses were asked about again. New wordings that go wrong belong in `crates/hotrod-core/tests`.
- **Unprivileged sandboxing:** some distros restrict the user namespaces the sandbox relies on. Hotrod refuses to run shell commands rather than run them unsandboxed, and the installer checks this first. Ubuntu needs a setting changed.
- **GPU sharing:** settled in M0. `gemma4:12b` and `nomic-embed-text` fit together, peaking at about 12 GB at 32k context.
- **New tasks:** M0's tools were shaped around its own five tasks. The M2 task list is the first test on tasks the model has not been tuned for.
