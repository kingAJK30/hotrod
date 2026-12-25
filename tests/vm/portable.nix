# The download for other Linux systems: the installer, the service it sets up, and removal.
{ pkgs, portable }:
pkgs.testers.runNixOSTest {
  name = "hotrod-portable";
  nodes.machine = { pkgs, ... }: {
    users.users.alex = { isNormalUser = true; linger = true; };
    environment.systemPackages = [ pkgs.bubblewrap pkgs.git pkgs.python3 ];
    systemd.services.fake-model = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.python3}/bin/python3 ${./fake-model.py}";
    };
    environment.etc."ask.py".source = ./ask.py;
  };
  testScript = ''
    import json, shlex

    def alex(command):
        return machine.succeed("su - alex -c " + shlex.quote("export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus; " + command))

    def shell(command):
        call = json.dumps({"tool": "shell", "arguments": {"command": command}})
        return json.loads(alex("python3 /etc/ask.py " + shlex.quote(call) + " no").strip().splitlines()[-1])["result"]

    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("fake-model")
    with subtest("it installs and starts"):
        print(alex("tar xzf ${portable}/*.tar.gz && cd hotrod-* && ./install.sh"))
        machine.wait_for_file("/run/user/1000/hotrod/api.sock")
        status = alex("~/.local/bin/hotrod status")
        print(status)
        assert "Sandbox  working" in status and "by meaning" in status
    with subtest("commands run in the sandbox"):
        assert "RESULT hello" in shell("echo hello")
        machine.succeed("install -o alex -m 600 -D /etc/hostname /home/alex/.ssh/id_rsa")
        assert "machine" not in shell("cat ~/.ssh/id_rsa")
    with subtest("it comes back after a crash, and an update keeps the data"):
        machine.succeed("pkill -9 hotrod-daemon")
        machine.wait_until_succeeds("su - alex -c 'XDG_RUNTIME_DIR=/run/user/1000 ~/.local/bin/hotrod status'", timeout=30)
        alex("cd hotrod-* && ./install.sh")
        machine.wait_until_succeeds("su - alex -c 'XDG_RUNTIME_DIR=/run/user/1000 ~/.local/bin/hotrod log' | grep -q 'echo hello'", timeout=30)
    with subtest("it can be removed"):
        alex("cd hotrod-* && ./install.sh --remove")
        machine.fail("pgrep hotrod-daemon")
        machine.succeed("test ! -e /home/alex/.local/bin/hotrod && test -e /home/alex/.local/share/hotrod/hotrod.db")
  '';
}
