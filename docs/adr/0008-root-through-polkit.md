# Root commands go through polkit, one at a time

The service runs as the user and never as root. Each root command is shown, approved and confirmed through the system password prompt. A privileged helper with a fixed list of actions would be smoother, but it would be a security-critical component to maintain.
