#!/bin/sh
# Installs Hotrod for the current user, from the folder this script is in. Run it again to update.
# To remove Hotrod: ./install.sh --remove
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
bin="$HOME/.local/bin"
units="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"

if [ "$(id -u)" = 0 ]; then
    echo "Run this as yourself, not as root." >&2
    exit 1
fi

if [ "${1:-}" = "--remove" ]; then
    systemctl --user disable --now hotrod.service 2>/dev/null || true
    rm -f "$bin/hotrod" "$bin/hotrod-daemon" "$units/hotrod.service"
    systemctl --user daemon-reload
    echo "Hotrod is removed. Its log, memory and backups are still in ~/.local/share/hotrod."
    exit 0
fi

for p in bwrap systemctl bash; do
    command -v "$p" >/dev/null || { echo "Hotrod needs $p. Install it first (bwrap is in the package bubblewrap)." >&2; exit 1; }
done
if ! bwrap --unshare-all --unshare-user --ro-bind / / true 2>/dev/null; then
    echo "The sandbox does not work here, because this system restricts user namespaces. Hotrod would not run any commands." >&2
    exit 1
fi
if ! bwrap --help 2>&1 | grep -q -- --overlay-src; then
    echo "bubblewrap 0.11 or later is needed, and this is $(bwrap --version)." >&2
    exit 1
fi
missing() { command -v "$1" >/dev/null || echo "Note: without $1, $2 will not work."; }
missing git "commits"
missing pdftotext "reading PDFs (it is in poppler-utils)"
missing unzip "reading Word and OpenDocument files"

mkdir -p "$bin" "$units"
for f in hotrod hotrod-daemon; do
    install -m 755 "$here/$f" "$bin/$f.new"
    mv "$bin/$f.new" "$bin/$f"
done
install -m 644 "$here/hotrod.service" "$units/hotrod.service"
systemctl --user daemon-reload
systemctl --user enable hotrod.service
systemctl --user restart hotrod.service

echo "Hotrod is installed and starts when you log in."
command -v ollama >/dev/null || echo "Next, install Ollama from https://ollama.com"
echo "Get the models with: ollama pull gemma4:12b && ollama pull nomic-embed-text"
case ":$PATH:" in
    *":$bin:"*) echo "Then try: hotrod status" ;;
    *) echo "Then try: $bin/hotrod status   (add $bin to your PATH to type just hotrod)" ;;
esac
