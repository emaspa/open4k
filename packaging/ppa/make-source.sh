#!/bin/sh
# Signed Ubuntu source packages for the PPA (ppa:sparvoli/open4k).
#
# Launchpad builds with no network, so the crates the build needs are
# vendored into the source tarball under vendor/, where debian/rules
# builds from them offline. The Windows import libraries in that tree are
# pruned. The sources come from <git-ref>, the debian/ directory from
# HEAD, and one source package is produced per series, versioned
# <upstream>~<series>1 (the source format is native).
#
# Usage:  packaging/ppa/make-source.sh <git-ref> <series>...
#         packaging/ppa/make-source.sh v0.1.0 noble resolute
#         dput ppa:sparvoli/open4k dist/ppa/open4k_*_source.changes
#
# Launchpad refuses a version it has already seen, so a rebuild of the
# same upstream version needs a higher series suffix: PPA_SUFFIX=2 makes
# the packages X.Y.Z~noble2.
#
# Needs git, cargo, python3, devscripts, debhelper and the maintainer's
# GPG key (DEBSIGN_KEYID overrides the key picked from the changelog).
set -eu

ref=${1:?usage: $0 <git-ref> <series>...}
shift
[ $# -gt 0 ] || { echo "usage: $0 <git-ref> <series>..." >&2; exit 1; }

suffix=${PPA_SUFFIX:-1}
repo=$(cd "$(dirname "$0")/../.." && pwd)
out=${OUT:-$repo/dist/ppa}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Clean exports; nothing from the working tree goes in.
tree=$work/export
mkdir -p "$tree"
git -C "$repo" archive --format=tar "$ref" | tar -x -C "$tree"
rm -rf "$tree/debian"
git -C "$repo" archive --format=tar HEAD debian | tar -x -C "$tree"
version=$(dpkg-parsechangelog -l "$tree/debian/changelog" -S Version)
maint=$(dpkg-parsechangelog -l "$tree/debian/changelog" -S Maintainer)

(cd "$tree" && cargo vendor --locked vendor >/dev/null)
python3 "$repo/packaging/ppa/prune-cargo-vendor.py" "$tree/vendor"

mkdir -p "$out"
for series in "$@"; do
    build=$work/open4k-$series
    cp -a "$tree" "$build"
    (
        cd "$build"
        DEBEMAIL=$maint dch --newversion "$version~${series}$suffix" \
            --distribution "$series" --force-distribution \
            --force-bad-version \
            "Source package for the PPA, built for $series."
        # -d: the source builder needs no build dependencies.
        dpkg-buildpackage -S -d ${DEBSIGN_KEYID:+--sign-key="$DEBSIGN_KEYID"}
    )
    mv "$work"/open4k_"$version~${series}$suffix"* "$out/"
done

ls -l "$out"
echo "Upload with: dput ppa:sparvoli/open4k $out/open4k_<version>_source.changes"
