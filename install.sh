#!/bin/sh
set -eu

[ "$(uname -s)" = Linux ] || { echo "rustpm requires Linux with systemd" >&2; exit 1; }
case "$(uname -m)" in
    x86_64|aarch64) arch=$(uname -m) ;;
    *) echo "Unsupported CPU architecture: $(uname -m)" >&2; exit 1 ;;
esac

repo=${RUSTPM_REPO:?Set RUSTPM_REPO to the GitHub owner/repository publishing rustpm}
version=${RUSTPM_VERSION:-latest}
asset=rustpm-$arch-unknown-linux-musl
case "$version" in
    latest) base="https://github.com/$repo/releases/latest/download" ;;
    *) base="https://github.com/$repo/releases/download/$version" ;;
esac

tmp=$(mktemp -d)
trap 'rm -f "$tmp/$asset" "$tmp/$asset.sha256"; rmdir "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
curl -fsSL "$base/$asset" -o "$tmp/$asset"
curl -fsSL "$base/$asset.sha256" -o "$tmp/$asset.sha256"
(cd "$tmp" && sha256sum -c "$asset.sha256")

if [ "$(id -u)" -eq 0 ]; then
    install -m 755 "$tmp/$asset" /usr/local/bin/rustpm
else
    sudo install -m 755 "$tmp/$asset" /usr/local/bin/rustpm
fi
/usr/local/bin/rustpm --version
