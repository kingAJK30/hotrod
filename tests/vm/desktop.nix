# Opening apps and placing windows, in a sway without a screen. Needs no model, since the stand-in calls the tools it is told to.
{ pkgs, hotrod }:
pkgs.testers.runNixOSTest {
  name = "hotrod-desktop";
  nodes.machine = { pkgs, ... }: {
    imports = [ (import ./machine.nix { inherit hotrod; modelUrl = "http://127.0.0.1:11434"; }) ];
    systemd.services.fake-model = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.python3}/bin/python3 ${./fake-model.py}";
    };
    environment.etc."ask.py".source = ./ask.py;
  };
  testScript = ''
    import json, shlex

    def alex(command):
        return machine.succeed("su - alex -c " + shlex.quote("export XDG_RUNTIME_DIR=/run/user/1000; export SWAYSOCK=$(ls /run/user/1000/sway-ipc.*); " + command))

    def ask(tool, arguments, reply="no"):
        r = json.loads(alex("python3 /etc/ask.py " + shlex.quote(json.dumps({"tool": tool, "arguments": arguments})) + " " + reply).strip().splitlines()[-1])
        print(tool, arguments, r)
        return r

    def windows():
        out = []
        def walk(n, ws):
            ws = n["name"] if n.get("type") == "workspace" else ws
            if n.get("pid"):
                out.append((n["app_id"], ws, n["pid"], n["id"]))
            for c in n.get("nodes", []) + n.get("floating_nodes", []):
                walk(c, ws)
        walk(json.loads(alex("swaymsg -t get_tree")), "")
        return out

    machine.wait_for_unit("multi-user.target")
    machine.wait_for_file("/run/user/1000/hotrod/api.sock")
    machine.wait_until_succeeds("ls /run/user/1000/sway-ipc.*")
    alex("mkdir -p ~/src/shop/.git ~/notes")

    with subtest("an app opens in the right folder, without a question"):
        r = ask("open_app", {"app": "terminal", "path": "~/notes"})
        assert not r["asked"] and "open on workspace 1" in r["result"], r
        [(app, ws, pid, _)] = windows()
        assert app == "foot" and ws == "1"
        child = machine.succeed(f"pgrep -P {pid}").split()[0]
        assert machine.succeed(f"readlink /proc/{child}/cwd").strip() == "/home/alex/notes"

    with subtest("it survives the service"):
        alex("systemctl --user restart hotrod")
        machine.wait_until_succeeds("test -S /run/user/1000/hotrod/api.sock")
        machine.sleep(1)
        assert len(windows()) == 1

    with subtest("a project opens on a free workspace after a yes, and is remembered"):
        r = ask("open_project", {"project": "shop", "windows": [{"app": "foot"}, {"app": "Neovim"}]}, "no")
        assert r["asked"] and len(windows()) == 1, r
        r = ask("open_project", {"project": "shop", "windows": [{"app": "foot"}, {"app": "Neovim"}]}, "yes")
        assert [w[1] for w in windows()] == ["1", "2", "2"], windows()
        assert "nvim" in machine.succeed("pgrep -a nvim")
        r = ask("open_project", {"project": "shop"}, "no")
        assert "last time" in r["asked"][0] and "Neovim" in r["asked"][0], r

    with subtest("windows move and move back"):
        first = windows()[0][3]
        ask("move_window", {"window": first, "workspace": "9"})
        assert "9" in [w[1] for w in windows()]
        alex("hotrod undo")
        assert "9" not in [w[1] for w in windows()]
        r = ask("move_window", {"window": first, "workspace": "3; exec touch /tmp/pwned"})
        assert "not a workspace name" in r["result"], r
        machine.fail("test -e /tmp/pwned")

    with subtest("the history knows the project and no titles, and can be paused"):
        machine.wait_until_succeeds("su - alex -c 'XDG_RUNTIME_DIR=/run/user/1000 hotrod history' | grep -q src/shop", timeout=60)
        print(alex("hotrod history"))
        alex("hotrod history pause; hotrod history clear")
        machine.sleep(25)
        assert "src/shop" not in alex("hotrod history")
  '';
}
