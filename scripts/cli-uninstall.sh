#!/bin/sh
set -eu
[ "${1:-}" = --yes ] && [ "$#" = 1 ] || { echo 'Usage: uninstall.sh --yes (keeps account data)'; exit 1; }
payload=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
[ -f "$payload/axiom-install.json" ] || { echo 'Missing installation identity' >&2; exit 1; }
case "$payload" in
  /usr/local/lib/astrea-cli|/usr/local/lib/axiom-cli)
    for name in astreaai astrea axiomcli astrea-proxy axiom-proxy; do
      link="/usr/local/bin/$name"
      if [ -L "$link" ]; then
        case "$(readlink "$link" 2>/dev/null || true)" in
          "$payload/bin/"*) rm -- "$link" ;;
        esac
      fi
    done
    # The legacy runtime directory remains after upgrades from releases through 0.1.20.
    rm -rf -- "$payload/bin" "$payload/licenses" "$payload/chutes" "$payload/direct"
    rm -f -- "$payload/axiom-install.json" "$payload/uninstall.sh"
    rmdir -- "$payload" 2>/dev/null || true
    /usr/sbin/pkgutil --forget stream.axiom.cli
    ;;
  */versions/*)
    prefix=$(dirname -- "$(dirname -- "$payload")")
    [ "$(readlink -f "$prefix/current")" = "$payload" ] || { echo 'Run the current installation uninstaller' >&2; exit 1; }
    bin_dir="${XDG_BIN_HOME:-$HOME/.local/bin}"
    for name in astreaai astrea axiomcli astrea-proxy axiom-proxy; do
      link="$bin_dir/$name"
      if [ -L "$link" ]; then
        target=$(readlink "$link")
        # A launcher may spell a symlinked home differently from pwd -P.
        if [ "${target##*/}" = "$name" ] && [ "${target%/*}" -ef "$prefix/bin" ]; then
          rm -- "$link"
        fi
      fi
    done
    for version in "$prefix"/versions/*; do
      [ ! -L "$version" ] && [ -d "$version" ] && [ -f "$version/axiom-install.json" ] || continue
      # Versions through 0.1.20 also installed the retired provider runtime.
      rm -rf -- "$version/bin" "$version/licenses" "$version/chutes" "$version/direct"
      rm -f -- "$version/axiom-install.json" "$version/uninstall.sh"
      rmdir -- "$version" 2>/dev/null || true
    done
    rm -f -- "$prefix/bin/astreaai" "$prefix/bin/astrea" "$prefix/bin/axiomcli" "$prefix/bin/astrea-proxy" "$prefix/bin/axiom-proxy" "$prefix/current"
    rmdir -- "$prefix/bin" "$prefix/versions" "$prefix" 2>/dev/null || true
    ;;
  *) echo 'Unknown installation root' >&2; exit 1;;
esac
printf 'Removed AstreaAI CLI and its proxy. Account data was kept.\n'
