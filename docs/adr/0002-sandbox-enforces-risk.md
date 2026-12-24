# The sandbox enforces risk, not the model or the rung

A model or a pattern list can misjudge a shell command, so neither decides whether one is safe. Commands start in a sandbox with read-only files, no network, no control sockets and hidden files out of view, and fixed rules decide on anything beyond that. The original idea of asking at every move up the ladder was dropped: a harmless API call sits above `rm -rf`, so the rung says little about the danger.

## Consequences

- PipeWire, systemd and D-Bus sockets stay outside the sandbox because they can change things as well as read them. Diagnosis uses built-in read-only probes instead, and each new area needs one written.
- Where the sandbox cannot be created, Hotrod refuses to run shell commands.
