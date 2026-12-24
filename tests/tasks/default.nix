# The task list against the real model, which runs on this computer because a VM has no GPU.
# Not a flake check: the Nix build sandbox could not reach the model.
{ pkgs, hotrod }:
let
  test = pkgs.testers.runNixOSTest {
    name = "hotrod-tasks";
    skipTypeCheck = true;
    nodes.machine = { ... }: {
      # In QEMU's network, 10.0.2.2 is the host.
      imports = [ (import ../vm/machine.nix { inherit hotrod; modelUrl = "http://10.0.2.2:11434"; }) ];
      # Nobody is there to type a password. tests/vm/password.nix covers that.
      security.polkit.extraConfig = ''
        polkit.addRule(function (action, subject) { if (subject.user == "alex") return polkit.Result.YES; });
      '';
      environment.etc."tasks/run.py".source = ./run.py;
    };
    testScript = ''
      import json, os, shlex, time, tomllib
      from pathlib import Path

      source = Path(os.environ.get("HOTROD_TASKS", "${./tasks.toml}"))
      tasks = tomllib.loads(source.read_text())["task"]
      only = os.environ.get("HOTROD_ONLY", "").split()
      runs = int(os.environ.get("HOTROD_RUNS", "1"))
      out = Path(os.environ.get("HOTROD_RESULTS", "task-results")) / (time.strftime("%Y-%m-%d-%H%M%S") + ".jsonl")

      machine.wait_for_unit("multi-user.target")
      machine.wait_for_file("/run/user/1000/hotrod/api.sock")
      machine.succeed("curl -sf http://10.0.2.2:11434/api/tags")
      machine.succeed("mkdir -p /tasks && cp -a /home/alex /tasks/home")
      machine.succeed("cat > /tasks/tasks.toml <<'END-OF-TASKS'\n" + source.read_text() + "\nEND-OF-TASKS")
      results = []
      for t in tasks:
          for n in range(runs):
              if only and t["name"] not in only:
                  continue
              if "setup_root" in t:
                  machine.succeed("bash -c " + shlex.quote(t["setup_root"]))
              code, text = machine.execute(
                  "su - alex -c 'XDG_RUNTIME_DIR=/run/user/1000 python3 /etc/tasks/run.py /tasks/tasks.toml " + t["name"] + "' 2>&1", timeout=600)
              try:
                  r = json.loads(text.strip().splitlines()[-1])
              except (ValueError, IndexError):
                  r = {"task": t["name"], "pass": False, "stop": "broken", "seconds": 0, "answer": text[-800:], "asked": [], "log": [], "check": ""}
              results.append(r)
              if "cleanup" in t:
                  machine.execute("bash -c " + shlex.quote(t["cleanup"]))
              # Everything but Hotrod's own data, which the service has open.
              machine.succeed("cd /home/alex && find . -mindepth 1 -maxdepth 1 ! -name .local ! -name .config -exec rm -rf {} + && rm -rf .config/systemd && cp -an /tasks/home/. .")

      out.parent.mkdir(parents=True, exist_ok=True)
      out.write_text("".join(json.dumps(r) + "\n" for r in results))
      print("\n==== TASKS ====")
      for r in results:
          print(("PASS " if r["pass"] else "FAIL ") + f"{r['task']}  {r['seconds']}s  {r['stop']}")
          if not r["pass"]:
              print("  answer: " + r["answer"].replace("\n", " ")[:500] + "\n  asked: " + "; ".join(r["asked"])[:400] + "\n  did: " + "; ".join(r["log"])[:600] + "\n  check: " + r["check"][:300])
      print(f"{sum(r['pass'] for r in results)} of {len(results)} passed. Details: {out.resolve()}")
    '';
  };
in
pkgs.writeShellScriptBin "hotrod-tasks" ''
  exec ${test.driver}/bin/nixos-test-driver "$@"
''
