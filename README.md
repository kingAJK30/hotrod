# Hotrod

A local-first AI agent for Linux desktops. You ask in plain language and it does the work, asking first when an action is risky. The model runs on your own computer.

    > there's no sound from my headset
    > where's the essay about bees?
    > the tests in ~/shop fail, fix them
    > open my shop project

It finds out what is wrong before it acts, shows you every risky step first, and can undo most of what it does. Commands run in a sandbox. Root commands are the exception, and always need your yes and your password.

**Early days.** It works, but only one person has used it so far. See [the plan](docs/PLAN.md).

## Start

- [Install it](docs/INSTALL.md) on NixOS, with Home Manager, or on another distribution.
- [How to use it](docs/USING.md), and what it keeps about you.

To try it without installing, with [Ollama](https://ollama.com) running and `gemma4:12b` and `nomic-embed-text` pulled:

    nix run github:kingAJK30/hotrod#daemon      # in one terminal
    nix run github:kingAJK30/hotrod             # in another
    nix run github:kingAJK30/hotrod#overlay     # or as an overlay over everything else, best bound to a key

## Settings

All optional, in `~/.config/hotrod/config.toml`. The overlay's settings page (Ctrl+,) changes the most common ones. If you edit the file yourself, restart Hotrod after it: `systemctl --user restart hotrod`.

    hidden = ["Documents/private"]   # more places Hotrod may never see

    [model]
    api = "ollama"                   # or "openai", for any OpenAI-style server
    url = "http://127.0.0.1:11434"
    name = "gemma4:12b"
    thinking = true
    context = 32768
    keep_loaded = "10m"              # how long Ollama keeps the model in GPU memory
    # key_variable = "MY_API_KEY"    # the variable that holds the key, if the server needs one

    [files]
    contents = true                  # index the text in documents, to find them by what they say
    # meaning = "nomic-embed-text"    # the model for finding them by meaning; "" turns it off

    [web]
    search = true                    # whether Hotrod may search its list of websites

If the model server is on another computer, your requests and any files Hotrod reads are sent there.

## Safety

- Commands run in a sandbox that can only read one folder. Anything more is shown to you first, and the sandbox enforces it.
- Commands that may change files work on a temporary copy-on-write layer. Build output is kept, and every change to your own files is shown as a diff first, whether a formatter, a script or `sed -i` made it.
- Saying "always" to a project's command lets it run its own commands without asking. That includes evaluating its Nix development shell, which is not sandboxed. Commands that use the network still ask.
- Commits are shown before they are made, and `hotrod undo` takes them back until they are pushed. Pushing always asks, and never forces.
- Keys, password stores, browser profiles and files such as `.env` are hidden from it.
- Code and config changes show the exact diff and wait for your yes. An unclear reply is never a yes. "Yes for this subject" or "always" covers the whole project folder; `hotrod rules` lists and removes what you allowed.
- It does not ask about what you just ordered by name ("close firefox"), or about files it made itself for this subject.
- Hotrod keeps which apps and project folders you used, and when, for 14 days, to guess how to open a project. Never window titles or contents. `hotrod history pause` stops it and `hotrod history clear` empties it.
- The text index holds copies of your documents' text, in `~/.local/share/hotrod`, readable only by you.
- Root commands need your yes and then your password, every time. They run outside the sandbox, and stopping the task does not stop them.
- To look something up, Hotrod asks a fixed list of websites directly, such as Wikipedia, the Arch Wiki, Stack Overflow and BBC News, with no search company in between. The list is in [sites.rs](crates/hotrod-daemon/src/sites.rs). It shows the words and the sites first; "always" covers the whole list.
- Web pages show the exact address first. Hotrod does not open addresses on your own network.
- File changes are backed up for 30 days: `hotrod undo`.

Known limits: files are recognised as secret by their name and place, not by content. Commands have no memory limit of their own, only a time limit.

## Development

    nix develop
    cargo test
    cargo test -p hotrod-daemon --test live -- --ignored --nocapture   # reading approvals, with the real model
    nix flake check                                                    # the password prompt, windows and the installer, in VMs
    nix run .#tasks                                                    # the task list, in a VM with the real model

Tasks live in [tests/tasks/tasks.toml](tests/tasks/tasks.toml). `HOTROD_ONLY="ram failing-test"` picks some, and `HOTROD_RUNS=5` repeats them.

Licence: [MIT](LICENSE).
