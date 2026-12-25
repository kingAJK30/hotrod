# Open apps as services, and check a project's setup before opening it

Apps come from the desktop entries every desktop has, and start through `systemd-run`, so they live on when Hotrod stops and work the same everywhere. Seeing and placing windows goes through an adapter ([ADR 7](0007-desktop-adapters.md)). The first one speaks to sway over its own socket.

A project opens the way it was opened last time. The first time is a guess, from the apps it was worked on with in the last two weeks or else an editor and a terminal. The user sees the list and can correct it in their own words, and the corrected list is what is remembered.

## Consequences

- Opening an app or moving a window never asks, since nothing is lost. Opening a project asks until the user says "always", because the choice is a guess.
- An app that already shows the project is brought forward instead of opened twice.
- **Activity history:** every 20 seconds Hotrod notes the app in front and the project folder its programs run in, summed up per hour and kept for 14 days. Titles and contents are never stored. `hotrod history` shows, pauses and clears it.
- Editors that run as one process for several projects cannot be told apart, so their time counts without a project.
- Time counts while a window is in front, even if the user is away.
