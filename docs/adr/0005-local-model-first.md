# The local model leads, and outside models are asked for help

Nothing should leave the machine without the user's say-so, so the local model runs every task even though hosted models are more capable. For big jobs it can ask to delegate to Claude or another configured model. By default that model only sees approved material and returns advice, a plan or a diff that Hotrod carries out under its own rules. v1 ships without delegation, so that its task list measures the local model alone.

## Consequences

- Running a full outside agent is allowed, but as a separate, clearly labelled approval, because the files it sends cannot be previewed.
