#!/bin/sh
# The release version lives in several files that different packagers read.
# They must all agree; CI runs this so a half-done bump fails before it is
# tagged. Prints every location and exits nonzero on a mismatch. Given a
# tag, as the release workflows do, the tag must name the same version.
#   tools/check-version.sh [vX.Y.Z]
set -eu
tag=${1-}
cd "$(dirname "$0")/.."
cargo=$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' crates/open4k/Cargo.toml | head -n1)
nix=$(sed -n 's/.*version = "\([0-9.]*\)".*/\1/p' packaging/nix/package.nix | head -n1)
spec=$(sed -n 's/^Version: *\([0-9.]*\).*/\1/p' packaging/rpm/open4k.spec)
deb=$(sed -n '1s/^open4k (\([0-9.]*\)).*/\1/p' debian/changelog)
meta=$(sed -n 's/.*<release version="\([0-9.]*\)".*/\1/p' packaging/io.github.emaspa.open4k.metainfo.xml | head -n1)
printf '%-44s %s\n' crates/open4k/Cargo.toml "$cargo" packaging/nix/package.nix "$nix" \
    packaging/rpm/open4k.spec "$spec" debian/changelog "$deb" \
    packaging/io.github.emaspa.open4k.metainfo.xml "$meta"
status=0
for v in "$nix" "$spec" "$deb" "$meta"; do
    [ "$v" = "$cargo" ] || status=1
done
[ -n "$cargo" ] || status=1
if [ $status -ne 0 ]; then echo "version mismatch: every file must say $cargo" >&2; fi
if [ -n "$tag" ]; then
    printf '%-44s %s\n' tag "$tag"
    if [ "$tag" != "v$cargo" ]; then
        echo "tag $tag does not name version $cargo" >&2
        status=1
    fi
fi
exit $status
