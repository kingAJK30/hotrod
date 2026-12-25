# Using Hotrod

Type `hotrod` to talk, or `hotrod "your request"` for one thing. Both are the same chat. Write the way you would to a person. Ctrl-C stops the current task, and Ctrl-D leaves.

## The overlay

`hotrod-overlay` puts Hotrod over everything else on the screen, and starting it again hides it. Bind it to a key. For sway:

    exec hotrod-overlay --background
    bindsym $mod+a exec hotrod-overlay

The first line starts it hidden, so that it opens at once later. It takes its colours from your GTK theme if that sets any, such as with Stylix.

On GNOME, which does not let programs lie over others, it is a small window instead.

| Key | |
|---|---|
| Enter | send; Shift+Enter starts a new line |
| Esc | hide it. What it is doing goes on, and a notification comes when it is done or needs an answer |
| Tab | to the buttons of an open question, where y, s, a and n press them. You can also just type your answer |
| Ctrl+B | bookmarks and search |
| Ctrl+L | everything Hotrod did, with your answers. Undo it or look at the details there |
| Ctrl+, | settings, and what Hotrod keeps: what you always allow, what it remembers, and which apps you used |
| F1 | help. It also comes up by itself until you have said something |
| Page Up, or Up in the empty bar | read what was said before |

The settings page changes `~/.config/hotrod/config.toml`, and Hotrod restarts to use it. If your settings come from NixOS or Home Manager, the page only shows them.

It hides itself when it opens something for you, and when the system asks for your password.

## What to ask

| For | Try |
|---|---|
| Problems | "There's no sound from my headset." "Did anything fail today?" "Why does my computer take so long to start?" |
| Files | "Where's the essay about bees?" "Rename the photos in ~/Pictures/trip by date." |
| Projects | "Open my shop project." "The tests in ~/shop fail. Fix them." "Commit my changes, grouped sensibly." |
| Your computer | "Close Firefox." "Turn the volume down to 30%." "Move this window to workspace 3." |
| Looking things up | "What's the latest PipeWire version?" "Will it rain in Bergen tomorrow?" "Which headphones are good for under 100 dollars?" |
| Later | "Remember that my shop project uses pnpm." "What was I working on yesterday?" |

## One chat, with bookmarks

Everything you say is part of one chat. When you turn to something else, Hotrod sets a bookmark and starts there with a clear head. It can still look up what was said before: "What did we do about the sound last week?"

| | |
|---|---|
| `hotrod bookmarks` | what you talked about, latest first |
| `hotrod bookmarks 3` | read that part again |
| `hotrod bookmarks continue 3` | go on with it, at the end of the chat |
| `hotrod bookmarks add` | it missed that your latest message was about something new |
| `hotrod bookmarks remove 3` | it was wrong about that. What was said joins the part before |
| `hotrod bookmarks rename 3 Quiet speakers` | |
| `hotrod chat search bees` | find something you or Hotrod said |

## When it asks

Hotrod shows what it wants to do and waits. Answer in your own words:

- **"yes"** allows this one thing.
- **"yes for this subject"** or **"always"** stops the question, where that is offered. It says what a wider yes would cover. A yes for the subject ends when you turn to something else, or after an hour of quiet.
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
| Everything you said | `hotrod bookmarks` | `hotrod bookmarks delete 3`, or `hotrod chat clear` for all of it. The log of it goes too, and with it undo |

All of it stays on your computer, in `~/.local/share/hotrod`.

## What it cannot do

- Read keys, passwords and browser data. It can only list their names if you ask about them.
- Search the whole web. It searches a list of good sites, and reads any address you give it. For Reddit it opens your browser.
- Place windows outside sway. Apps still open on other desktops.
- Commit parts of a file, or sign commits.
- Use your keyboard and mouse.

A local model makes mistakes. Read the diffs, and be most careful with root commands, which cannot be undone.
