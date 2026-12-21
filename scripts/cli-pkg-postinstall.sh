#!/bin/sh
set -eu
volume="${3:-/}"
volume="${volume%/}"
root="$volume/usr/local/lib/astrea-cli"
test -d "$root" && test ! -L "$root" || exit 1
test ! -L "$root/bin"
for program in astrea astrea-proxy; do
  test -f "$root/bin/$program" && test ! -L "$root/bin/$program" && test -x "$root/bin/$program" || exit 1
done
mkdir -p "$volume/usr/local/bin"
ln -sfn "/usr/local/lib/astrea-cli/bin/astrea" "$volume/usr/local/bin/astreaai"
ln -sfn "/usr/local/lib/astrea-cli/bin/astrea" "$volume/usr/local/bin/astrea"
ln -sfn "/usr/local/lib/astrea-cli/bin/astrea" "$volume/usr/local/bin/axiomcli"
ln -sfn "/usr/local/lib/astrea-cli/bin/astrea-proxy" "$volume/usr/local/bin/astrea-proxy"
ln -sfn "/usr/local/lib/astrea-cli/bin/astrea-proxy" "$volume/usr/local/bin/axiom-proxy"

# Retire the verified pre-rename PKG within Installer's authorization. Both
# generations ship the same version-independent installation marker.
legacy="$volume/usr/local/lib/axiom-cli"
if [ -d "$legacy" ] && [ ! -L "$legacy" ] && [ ! -L "$legacy/bin" ] &&
   [ -f "$legacy/axiom-install.json" ] && [ ! -L "$legacy/axiom-install.json" ] &&
   [ -f "$root/axiom-install.json" ] && [ ! -L "$root/axiom-install.json" ] &&
   /usr/bin/cmp -s "$root/axiom-install.json" "$legacy/axiom-install.json" &&
   [ -x "$legacy/bin/axiomcli" ] && [ -x "$legacy/bin/axiom-proxy" ]; then
  /bin/rm -rf -- "$legacy/bin" "$legacy/licenses" "$legacy/direct" "$legacy/chutes"
  /bin/rm -f -- "$legacy/axiom-install.json" "$legacy/uninstall.sh"
  rmdir -- "$legacy"
fi

if [ -d "$root" ] && [ ! -L "$root" ]; then
  owner="$(stat -f '%Su' /dev/console 2>/dev/null || true)"
  if [ -n "$owner" ] && [ "$owner" != "root" ] && id -Gn "$owner" 2>/dev/null | tr ' ' '\n' | grep -qx admin; then
    chown -Rh "$owner:admin" "$root"
  else
    chgrp -Rh admin "$root"
  fi
  find "$root" -type d -exec chmod g+rwx {} +
fi
