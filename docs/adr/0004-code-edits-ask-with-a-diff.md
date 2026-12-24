# Code and config edits ask with an exact diff, even though they can be undone

Reversible actions normally run without asking. Code and config are a deliberate exception: a bad edit can go unnoticed long after undo would help. Hotrod shows the exact diff and waits, unless the user has made the directory a free-edit directory, where it shows the diff and applies it straight away. This is separate from trusting a project to run its own commands.
