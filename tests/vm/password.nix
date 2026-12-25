# Root needs both a yes and the user's password, typed into the system's own prompt.
{ pkgs, hotrod }:
pkgs.testers.runNixOSTest {
  name = "hotrod-password";
  nodes.machine = { pkgs, ... }: {
    imports = [ (import ./machine.nix { inherit hotrod; modelUrl = "http://127.0.0.1:11434"; }) ];
    systemd.services.fake-model = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.python3}/bin/python3 ${./fake-model.py}";
    };
  };
  testScript = ''
    def ask(command, *replies):
        machine.send_chars("clear; hotrod 'root: " + command + "'\n")
        for wait, text in replies:
            machine.wait_until_tty_matches("1", wait)
            machine.sleep(1)
            machine.send_chars(text + "\n")

    machine.wait_for_unit("multi-user.target")
    machine.wait_for_file("/run/user/1000/hotrod/api.sock")
    machine.wait_until_tty_matches("1", "login: ")
    machine.send_chars("alex\n")
    machine.wait_until_tty_matches("1", "Password: ")
    machine.send_chars("hunter2\n")
    machine.wait_until_tty_matches("1", r"\$ ")

    with subtest("a yes and the right password run the command as root"):
        ask("id -u > /root/one; echo $((40 + 2))", ("Your answer", "yes"), ("Password", "hunter2"))
        machine.wait_until_tty_matches("1", "RESULT 42")
        assert machine.succeed("cat /root/one").strip() == "0"

    with subtest("the next command needs the password again, and a wrong one runs nothing"):
        ask("touch /root/two", ("Your answer", "yes"), ("Password", "wrong"))
        machine.wait_until_tty_matches("1", "exit code [1-9]", timeout=120)
        machine.fail("test -e /root/two")

    with subtest("there is time to type the password"):
        ask("touch /root/slow", ("Your answer", "yes"))
        machine.wait_until_tty_matches("1", "Password")
        machine.sleep(45)
        machine.send_chars("hunter2\n")
        machine.wait_until_succeeds("test -e /root/slow", timeout=30)
        machine.sleep(3)

    with subtest("without a yes there is no password prompt"):
        ask("touch /root/three", ("Your answer", "no"))
        machine.wait_until_tty_matches("1", "RESULT The user was shown")
        machine.fail("test -e /root/three")

    with subtest("the terminal is in order afterwards"):
        machine.send_chars("clear; echo echo-is-$((1 + 1))\n")
        machine.wait_until_tty_matches("1", r"echo echo-is-\$")

    print(machine.succeed("su - alex -c 'XDG_RUNTIME_DIR=/run/user/1000 hotrod log'"))
  '';
}
