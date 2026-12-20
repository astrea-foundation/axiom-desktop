#!/usr/bin/env bash
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
temp=$(mktemp -d)
trap 'rm -rf -- "$temp"' EXIT
cd "$temp"
package=axiomai-fixture
doc=$package/share/doc/axiomcli
mkdir -p "$package/bin" "$doc/third-party/vendor"
touch "$doc"/{LICENSE,NOTICE,THIRD_PARTY.md,THIRD_PARTY-LICENSES.tsv,BUILD-METADATA,third-party/MANIFEST.tsv,third-party/vendor/LICENSE}
for program in axiomcli axiom-proxy; do
  printf '#!/bin/sh\nexit 0\n' > "$package/bin/$program"
  chmod +x "$package/bin/$program"
done
tar czf fixture.tar.gz "$package"
sha256sum fixture.tar.gz > fixture.tar.gz.sha256
prefix="$temp/prefix with spaces"
manifest=$prefix/share/axiomcli/install-manifest
for slash in '' '/'; do
  "$scripts/install-release" fixture.tar.gz "$prefix$slash"
  grep -Fxq "$prefix/bin/axiomcli" "$manifest"
  grep -Fxq "$prefix/bin/astrea" "$manifest"
  [[ $(readlink "$prefix/bin/axiomcli") == astrea ]]
  [[ $(readlink "$prefix/bin/axiom-proxy") == astrea-proxy ]]
  if [[ -n $slash ]]; then
    sed 's@/bin/@///bin/@;s@/share/@//share/@' "$manifest" > old
    mv old "$manifest"
    "$scripts/uninstall-release" "$prefix"
  else
    "$scripts/uninstall-release" "$prefix/"
  fi
  [[ ! -e $manifest && ! -e "$prefix/bin" ]]
done
"$scripts/install-release" fixture.tar.gz "$prefix/"
cp "$manifest" complete
# A valid first line is insufficient. Also reject interior gaps, duplicates
# and a missing terminator before touching any owned binary or alias.
for edit in '1q' '2d' '1p' '$d' 's@/bin/@/../bin/@'; do
  sed "$edit" complete > "$manifest"
  if "$scripts/uninstall-release" "$prefix"; then exit 1; fi
  [[ -s $manifest && -x "$prefix/bin/axiomcli" && -x "$prefix/bin/axiom-proxy" ]]
done
if [[ -L $prefix/bin/axiomcli ]]; then
  tail -n 3 complete > "$manifest"
  if "$scripts/uninstall-release" "$prefix"; then exit 1; fi
  [[ -x "$prefix/bin/astrea" && -x "$prefix/bin/astrea-proxy" ]]
fi
cp complete "$manifest"
rm "$prefix/bin/axiomcli"
mkdir "$prefix/bin/axiomcli"
if "$scripts/uninstall-release" "$prefix"; then exit 1; fi
[[ -f $manifest && -d "$prefix/bin/axiomcli" ]]
rmdir "$prefix/bin/axiomcli"
"$scripts/uninstall-release" "$prefix"
[[ ! -e $manifest && ! -e "$prefix/bin" ]]

# A real pre-rename install remains removable by either version.
mkdir -p "$prefix/bin" "$prefix/share/axiomcli"
cp "$package/bin/"* "$prefix/bin/"
tail -n 3 complete > "$manifest"
"$scripts/uninstall-release" "$prefix"
[[ ! -e $manifest && ! -e "$prefix/bin" ]]
