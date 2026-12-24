# Commands ask for the access they need, and the sandbox grants no more

A command that must do more than read says which folders it has to change and whether it needs the network. Risk is set from that request, the user sees it, and the sandbox enforces it. A command that asks for too little fails harmlessly, so nothing depends on Hotrod understanding what the command does.

A short list of destructive words only makes the label stronger. It can never turn a question off.

## Consequences

- Hidden files stay covered whatever is granted, and a folder that contains any cannot be made writable.
- Commands with the network never see the whole home folder, only one folder or none.
- Commands cannot open Unix sockets at all, because a read-only mount does not stop a connection. Audio, D-Bus and the like each need their own tool.
- Commands that change files are approved one at a time, because they could change code without showing a diff. The M3 overlay will replace this.
