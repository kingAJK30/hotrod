# Root commands run through systemd rather than pkexec

[ADR 8](0008-root-through-polkit.md) still holds: each root command is approved and then confirmed with the user's password. `pkexec` needs a setuid wrapper that NixOS does not always install, so Hotrod uses `systemd-run`, which asks through the same polkit prompt. Where the desktop has no prompt, the terminal client offers the system's own text one.

## Consequences

- systemd would accept the same password again for a few minutes, so Hotrod asks polkit to forget it after every command.
- systemd gives up on a password after 25 seconds, so Hotrod asks polkit itself first, for the one process that then becomes `systemd-run`. The prompt stays open for five minutes. Closing it counts as a no.
- The password prompt describes managing services in general. The exact command is what Hotrod shows just before it.
- Root commands run outside the sandbox. Stopping the task does not stop one that has started; it ends by itself after 10 minutes at most.
