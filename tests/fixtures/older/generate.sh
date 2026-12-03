#!/bin/sh
# Generate the upgrade fixture of one published release: what that release wrote, through its
# own test helpers. Run from the repository root:
#
#     tests/fixtures/older/generate.sh 0.13.0
#
# It downloads ikigai-layers-<version>.crate from crates.io (the release each git tag
# v<version> published), unpacks it in a temporary directory, adds `generate_fixture.rs` to
# its tests and runs it, writing tests/fixtures/older/v<version>/: `state.key` (a throwaway
# X25519 identity the release's helper minted, never a real key; absent for 0.2.x, which wrote
# plaintext and had no key) and `state/` (the layers' files, without the lock).
# CARGO_TARGET_DIR is honored, so several versions can share one. 0.2.x has no git tags, but
# its releases are on crates.io, so the same command makes their fixtures:
#
#     for v in 0.2.0 0.2.2 0.2.4 0.2.5 0.2.6 0.2.7 0.2.8 0.2.9 0.2.10; do
#         tests/fixtures/older/generate.sh "$v"
#     done
set -eu
version="$1"
here="$(cd "$(dirname "$0")" && pwd)"
out="$here/v$version"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -sSfL -A "ikigai-layers-fixtures" \
    "https://static.crates.io/crates/ikigai-layers/ikigai-layers-$version.crate" \
    -o "$work/crate.tgz"
tar -xzf "$work/crate.tgz" -C "$work"
src="$work/ikigai-layers-$version"
cp "$here/generate_fixture.rs" "$src/tests/generate_fixture.rs"
# Releases before 0.2.10 have no `host` feature: the whole crate is the host
# there, so the generator's gate on it goes.
if ! grep -q '^host *=' "$src/Cargo.toml"; then
    sed -i.orig '/^#!\[cfg(feature = "host")\]$/d' "$src/tests/generate_fixture.rs"
fi
printf '\n[[test]]\nname = "generate_fixture"\npath = "tests/generate_fixture.rs"\n' \
    >> "$src/Cargo.toml"
rm -rf "$out"
(cd "$src" && FIXTURE_OUT="$out" cargo test --quiet --test generate_fixture -- --exact generate)
# A run that compiled the generator out writes nothing: never report that as a fixture.
if [ ! -d "$out/state" ]; then
    echo "generate.sh: release $version wrote no fixture at $out" >&2
    exit 1
fi
echo "wrote $out"
