# The portable download on a distribution that is not NixOS. Not a flake check, because it downloads whole systems.
#   nix build .#other-linux.x86_64-linux.debian13x86_64 -L
{ pkgs, portable }:
pkgs.lib.genAttrs [ "debian13x86_64" "fedora44x86_64" "ubuntu2604x86_64" ] (name:
  pkgs.vmTools.runInLinuxImage (pkgs.runCommand "hotrod-on-${name}" {
    diskImage = pkgs.vmTools.diskImageFuns.${name} { extraPackages = [ "bubblewrap" "python3" "git" "ca-certificates" ] ++ pkgs.lib.optionals (pkgs.lib.hasPrefix "fedora" name) [ "shadow-utils" "util-linux" ]; };
    memSize = 2048;
  } ''
    export PATH=/usr/bin:/bin:/usr/sbin:/sbin
    cat /etc/os-release | head -2; bwrap --version
    update-ca-certificates 2>/dev/null || true
    useradd -m alex
    mkdir -p /run/user/1; chown alex /run/user/1; chmod 700 /run/user/1
    cp ${./fake-model.py} /tmp/fake-model.py; cp ${./ask.py} /tmp/ask.py; cp ${portable}/*.tar.gz /tmp/h.tgz; chmod 644 /tmp/*.py /tmp/h.tgz
    cat > /tmp/try.sh <<'END'
    trap "kill \$(jobs -p) 2>/dev/null" EXIT; set -e
    # The Nix build points these at nothing, to keep builds off the internet.
    unset SSL_CERT_FILE NIX_SSL_CERT_FILE
    export HOME=/home/alex USER=alex XDG_RUNTIME_DIR=/run/user/1
    cd ~; tar xzf /tmp/h.tgz; cd hotrod-*
    python3 /tmp/fake-model.py & sleep 1
    sed -i "s|/run/user/{os.getuid()}|/run/user/1|" /tmp/ask.py 2>/dev/null || sed "s|/run/user/{os.getuid()}|/run/user/1|" /tmp/ask.py > ~/ask.py
    [ -e ~/ask.py ] || cp /tmp/ask.py ~/ask.py
    ./hotrod-daemon & sleep 3
    ./hotrod status || true
    mkdir -p ~/shop; echo old > ~/shop/a.txt; echo '{}' > ~/shop/package.json; echo 'x = 1' > ~/shop/a.py
    call() { python3 ~/ask.py "$1" "$2" | tail -1; }
    call '{"tool":"shell","arguments":{"command":"uname -s; python3 -c \"print(6*7)\"; ls ~/shop"}}' no | tee ~/out1
    grep -q 42 ~/out1
    call '{"tool":"run_command","arguments":{"command":"sed -i s/1/2/ a.py; mkdir -p node_modules; echo b > node_modules/b","folder":"~/shop","write":["~/shop"],"reason":""}}' yes | tee ~/out2
    grep -q '= 2' ~/shop/a.py; grep -q 'a.py' ~/out2; test -e ~/shop/node_modules/b
    echo ALL-WORKS
    END
    timeout 90 setpriv --reuid alex --regid alex --clear-groups bash /tmp/try.sh 2>&1 | tee /tmp/log
    grep -q ALL-WORKS /tmp/log
    mkdir -p $out; cp /tmp/log $out/
  ''))
