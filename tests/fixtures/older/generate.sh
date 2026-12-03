#!/bin/sh
# Generate the upgrade fixture of one published release: what that release wrote, through its
# own test helpers. Run from the repository root:
#
#     tests/fixtures/older/generate.sh 0.13.0
#
# It downloads ikigai-layers-<version>.crate from crates.io (the release each git tag
# v<version> published), unpacks it in a temporary directory, adds `generate_fixture.rs` to
# its tests and runs it, writing tests/fixtures/older/v<version>/: `state.key` (a throwaway
# X25519 identity the release's helper minted, never a real key) and `state/` (the layers'
# files, without the lock). CARGO_TARGET_DIR is honored, so several versions can share one.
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
printf '\n[[test]]\nname = "generate_fixture"\npath = "tests/generate_fixture.rs"\n' \
    >> "$src/Cargo.toml"
rm -rf "$out"
(cd "$src" && FIXTURE_OUT="$out" cargo test --quiet --test generate_fixture -- --exact generate)
echo "wrote $out"
