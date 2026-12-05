#!/bin/sh
# Builds Open4K inside the Flatpak SDK, offline from the crates that
# cargo-sources.json unpacks under vendor/. DLSS is left out: its SDK
# cannot be distributed with GPL code.
set -eu
cargo --version
cargo build -p open4k --release --locked --offline --no-default-features \
    --config 'source.crates-io.replace-with="vendored"' \
    --config 'source.vendored.directory="vendor"'
install -Dm755 target/release/open4k /app/bin/open4k
install -Dm644 packaging/io.github.emaspa.open4k.metainfo.xml /app/share/metainfo/io.github.emaspa.open4k.metainfo.xml
install -Dm644 packaging/io.github.emaspa.open4k.desktop /app/share/applications/io.github.emaspa.open4k.desktop
sed -i 's/^Icon=open4k$/Icon=io.github.emaspa.open4k/' /app/share/applications/io.github.emaspa.open4k.desktop
for size in 16 32 48 64 128 256; do
    install -Dm644 "packaging/icons/open4k-$size.png" "/app/share/icons/hicolor/${size}x${size}/apps/io.github.emaspa.open4k.png"
done
install -Dm644 packaging/icons/open4k.svg /app/share/icons/hicolor/scalable/apps/io.github.emaspa.open4k.svg
# The host needs this rule for the Elgato vendor controls. A Flatpak
# cannot install it, so it ships for copying; the Device tab shows how.
install -Dm644 packaging/60-open4k-elgato.rules /app/share/open4k/60-open4k-elgato.rules
install -Dm644 LICENSE /app/share/licenses/io.github.emaspa.open4k/LICENSE
install -Dm644 THIRD_PARTY_NOTICES.md /app/share/licenses/io.github.emaspa.open4k/THIRD_PARTY_NOTICES.md
