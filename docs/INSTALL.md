# Installing Hotrod

You need:

- Linux 5.11 or later with systemd, on x86-64. ARM builds are not tested.
- [Ollama](https://ollama.com), and a GPU with about 12 GB of memory for the default model. A smaller model works with less, but makes more mistakes.
- About 9 GB of disk space for the models.

Hotrod itself takes about 12 MB, or 190 MB on NixOS with everything it needs.

## NixOS

Add Hotrod to your flake's inputs:

    hotrod = {
      url = "github:kingAJK30/hotrod";
      inputs.nixpkgs.follows = "nixpkgs";
    };

Then add the module and turn it on:

    imports = [ inputs.hotrod.nixosModules.default ];
    services.hotrod.enable = true;

This starts Hotrod when you log in, and also turns on Ollama and downloads the two models. If you list `services.ollama.loadModels` yourself, add `"gemma4:12b"` and `"nomic-embed-text"` to it; Hotrod warns you if they are missing. On an AMD or NVIDIA card, set `services.ollama.package` to `pkgs.ollama-rocm` or `pkgs.ollama-cuda`.

Set `services.hotrod.ollama = false` if you run the model server yourself, and put [settings](../README.md#settings) in `services.hotrod.settings`. A user's own `~/.config/hotrod/config.toml` replaces those.

## Home Manager

    imports = [ inputs.hotrod.homeModules.default ];
    services.hotrod.enable = true;

This does not install Ollama. Get the models with `ollama pull gemma4:12b` and `ollama pull nomic-embed-text`.

## Other distributions

You need bubblewrap 0.11 or later. Fedora 44 and Debian 13 have it. poppler-utils, unzip and git are optional, for reading PDFs, reading office files and making commits.

There is no ready-made download yet. Build one on any computer with Nix:

    nix build github:kingAJK30/hotrod#portable

Unpack the archive in `result/` and run `./install.sh` in it. This puts two programs in `~/.local/bin` and starts Hotrod when you log in. Run it again to update, or with `--remove` to uninstall.

**Ubuntu** restricts the user namespaces the sandbox needs. The installer checks this and stops, because Hotrod does not run commands without its sandbox.

## Check that it works

    hotrod status

Every line should say ready or working. Then try `hotrod "what's eating my RAM?"`.

If Hotrod does not answer, `journalctl --user -u hotrod` says why.

## Removing it

Hotrod keeps its log, memory, file index and backups in `~/.local/share/hotrod`. Delete that folder after uninstalling if you want nothing left. That also ends the chance to undo changes.
