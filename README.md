# Hotrod

A local-first AI agent for Linux desktops. You ask in plain language and it does the work, asking first when an action is risky. The model runs on your own computer.

**Early days.** Hotrod can find files by name, text or meaning, change them, open apps and whole projects, arrange windows in sway, close programs, run sandboxed commands, look at memory, services, logs and sound, look things up on a list of good websites and in the manuals on your computer, remember facts, and run a project's tests and builds, make git commits, and act as root with your password. See [the plan](docs/PLAN.md).

## Try it

You need Linux with unprivileged user namespaces, [Ollama](https://ollama.com) with `ollama pull gemma4:12b` (and `nomic-embed-text` to find files by meaning), and Nix.

    nix build
    ./result/bin/hotrod-daemon        # in one terminal
    ./result/bin/hotrod "why do the tests in ~/proj fail?"

`hotrod` alone starts a conversation, and `hotrod --help` lists the rest. To run the service at login, install the package with `nix profile install .` and copy [contrib/hotrod.service](contrib/hotrod.service) to `~/.config/systemd/user/`.

## Settings

All optional, in `~/.config/hotrod/config.toml`:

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
- Code and config changes show the exact diff and wait for your yes. An unclear reply is never a yes. "Yes for this conversation" or "always" covers the whole project folder; `hotrod rules` lists and removes what you allowed.
- It does not ask about what you just ordered by name ("close firefox"), or about files it made itself in this conversation.
- Hotrod keeps which apps and project folders you used, and when, for 14 days, to guess how to open a project. Never window titles or contents. `hotrod history pause` stops it and `hotrod history clear` empties it.
- The text index holds copies of your documents' text, in `~/.local/share/hotrod`, readable only by you.
- Root commands need your yes and then your password, every time. They run outside the sandbox, and stopping the task does not stop them.
- To look something up, Hotrod asks a fixed list of websites directly, such as Wikipedia, the Arch Wiki, Stack Overflow and BBC News, with no search company in between. The list is in [sites.rs](crates/hotrod-daemon/src/sites.rs). It shows the words and the sites first; "always" covers the whole list.
- Web pages show the exact address first. Hotrod does not open addresses on your own network.
- File changes are backed up for 30 days: `hotrod undo`.

Known limits: files are recognised as secret by their name and place, not by content. Commands have no memory limit, only a time limit.

## Development

    nix develop
    cargo test
    cargo test -p hotrod-daemon --test live -- --ignored --nocapture   # reading approvals, with the real model
    nix flake check                                                    # the password prompt, in a VM
    nix run .#tasks                                                    # the task list, in a VM with the real model

Tasks live in [tests/tasks/tasks.toml](tests/tasks/tasks.toml). `HOTROD_ONLY="ram failing-test"` picks some, and `HOTROD_RUNS=5` repeats them.

Licence: [MIT](LICENSE).
