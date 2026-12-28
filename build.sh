#!/usr/bin/env bash
# Build in a fresh, caller-selected Linux directory. No system install.
set -euo pipefail
umask 077
root=$(cd -- "$(dirname -- "$0")" && pwd -P)
out=$(realpath -m -- "${1:?usage: build.sh NEW-DIRECTORY}")
mkdir -- "$out"
mkdir -- "$out/src" "$out/tmp"
export CARGO_TARGET_DIR="$out/target" TMPDIR="$out/tmp"
rev=7af90281f5cc61d2e2a7f2f8a3def1389ac00710
sha=23ae711e50382fe60d6848c1d45d210d1d3b2120d73919e87c25b5d247186023
if [[ -n ${FLOWLATCH_ARCHIVE:-} ]]; then
  cp -- "$FLOWLATCH_ARCHIVE" "$out/helper.tar.gz"
else
  curl --fail --location --proto '=https' --proto-redir '=https' \
    "https://codeload.github.com/wispr-flow-linux/helper/tar.gz/$rev" -o "$out/helper.tar.gz"
fi
cd "$out"
printf '%s  helper.tar.gz\n' "$sha" | sha256sum --check -
tar -xzf helper.tar.gz -C src --strip-components=1 --no-same-owner
cp "$root/backend/"{wayland,wl_clipboard}.rs src/src/backend/
cd src
cargo test --locked
cargo test --locked --no-run --message-format=json > "$out/tests.jsonl"
testbin=$(jq -er 'select(.reason=="compiler-artifact" and .profile.test and .executable) | .executable' "$out/tests.jsonl")
test -x "$testbin"
bash "$root/tests/verify.sh" "$testbin" "${FLOWLATCH_TEST_ELECTRON:-}"
cargo build --locked --release
sha256sum "$out/target/release/wispr-flow-linux-helper"
