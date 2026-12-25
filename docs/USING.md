# Using Hotrod

Type `hotrod` for a conversation, or `hotrod "your request"` for one thing. Write the way you would to a person. Ctrl-C stops the current task, and Ctrl-D leaves.

## What to ask

| For | Try |
|---|---|
| Problems | "There's no sound from my headset." "Did anything fail today?" "Why does my computer take so long to start?" |
| Files | "Where's the essay about bees?" "Rename the photos in ~/Pictures/trip by date." |
| Projects | "Open my shop project." "The tests in ~/shop fail. Fix them." "Commit my changes, grouped sensibly." |
| Your computer | "Close Firefox." "Turn the volume down to 30%." "Move this window to workspace 3." |
| Looking things up | "What's the latest PipeWire version?" "Will it rain in Bergen tomorrow?" "Which headphones are good for under 100 dollars?" |
| Later | "Remember that my shop project uses pnpm." "What was I working on yesterday?" |

## When it asks

Hotrod shows what it wants to do and waits. Answer in your own words:

- **"yes"** allows this one thing.
- **"yes for this conversation"** or **"always"** stops the question, where that is offered. It says what a wider yes would cover.
- **"no"** ends it. Hotrod does not try another way.
- **"yes, but use the other folder"** changes the plan, and it asks again.

If it is not sure you meant yes, it asks again. `hotrod rules` lists what you always allow, and removes it.

Some things are always asked: root commands, pushing, changes in dotted folders such as `.config`, and deleting whole folders you did not name.

## When something goes wrong

- `hotrod undo` reverses the latest change, and `hotrod undo 12` a certain one. File changes can be undone for 30 days.
- `hotrod log` lists everything it did and how it read your answers. `hotrod log 12` shows one action in full.

## What it keeps

| | See | Remove |
|---|---|---|
| Facts you asked it to remember | `hotrod memory` | `hotrod memory remove 3` |
| How your projects open | `hotrod projects` | `hotrod projects remove 3` |
| Apps and project folders you used, for 14 days | `hotrod history` | `hotrod history clear`, or `pause` to stop |
| Everything it did | `hotrod log` | `hotrod log clear`, which also ends undo |

All of it stays on your computer, in `~/.local/share/hotrod`.

## What it cannot do

- Read keys, passwords and browser data. It can only list their names if you ask about them.
- Search the whole web. It searches a list of good sites, and reads any address you give it. For Reddit it opens your browser.
- Place windows outside sway. Apps still open on other desktops.
- Commit parts of a file, or sign commits.
- Use your keyboard and mouse.

A local model makes mistakes. Read the diffs, and be most careful with root commands, which cannot be undone.
