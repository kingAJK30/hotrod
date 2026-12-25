# Commands change files only through a layer

A command that may change a folder gets an overlay on it, so its changes land beside the real files. Afterwards:

- **Build output** moves to the real folder: known build folders such as `target` and `node_modules` that git ignores, and new files that git ignores. Existing build folders are mounted directly, because copying them would be slow.
- **Everything else** is held back and shown as one diff. With a yes, the files are backed up and changed like any other edit, so it can be undone.

This applies to every command, not only in trusted projects. It is what lets trust be given at all: a trusted project runs its commands without a question, and still cannot change source without a diff.

## Consequences

- What counts as ignored is read before the command runs, so a command cannot widen it.
- Git's own data, links and files that look like secrets are never carried over. Commits have their own tool.
- Overwritten files that git ignores but that hold text count as source, since people keep settings there.
- Commands read the user's download caches but write to a copy per project, dropped after a month without use. A project cannot plant something in the user's cache.
- A project's Nix development shell is evaluated outside the sandbox, as the user would. Its `shellHook` is not run.
- Commits run in the sandbox with git's data writable but its settings and hooks not. The project's hooks run and can refuse. Commits are not signed, because keys are out of reach.
- Pushing runs outside the sandbox as the user, since it needs their keys. It sends exactly the commit that was shown.
- Linux 5.11 and bubblewrap 0.11 or later are needed.
