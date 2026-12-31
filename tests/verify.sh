#!/usr/bin/env bash
# Usage: verify.sh /absolute/path/to/compiled-rust-test [private-electron-fixture]
set -euo pipefail
testbin=$(realpath -e "$1")
available=$("$testbin" --list --ignored)
for name in tests::isolated_wayland test_sensitive_policy test_editor; do
  grep -Fxq "backend::wl_clipboard::${name}: test" <<<"$available" || {
    echo "Expected ignored clipboard test missing: $name" >&2
    exit 1
  }
done
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
unset DISPLAY WAYLAND_DISPLAY SWAYSOCK ELECTRON_RUN_AS_NODE NODE_OPTIONS APPIMAGE APPDIR
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d "/run/user/$(id -u)/wispr-test.XXXXXX")
cleanup() {
  for child in "${editor:-}" "${keyboard:-}" "${pid:-}"; do
    [[ -n $child ]] || continue
    kill "$child" 2>/dev/null || :
    wait "$child" 2>/dev/null || :
  done
  rm -f -- "$XDG_RUNTIME_DIR/dconf/user"
  rmdir "$XDG_RUNTIME_DIR/dconf" 2>/dev/null || :
  rmdir "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
sway -c /dev/null & pid=$!
for i in {1..100}; do
  for socket in "$XDG_RUNTIME_DIR"/wayland-*; do
    if [[ -S $socket ]]; then export WAYLAND_DISPLAY=${socket##*/}; break 2; fi
  done
  sleep .05
done
test -S "$XDG_RUNTIME_DIR/${WAYLAND_DISPLAY:?missing private Wayland socket}"
unset FLOWLATCH_ALLOW_SENSITIVE
"$testbin" --ignored --exact backend::wl_clipboard::test_sensitive_policy
export FLOWLATCH_ALLOW_SENSITIVE=1
"$testbin" --ignored --exact backend::wl_clipboard::tests::isolated_wayland
if [[ -n ${2:-} ]]; then
  export HOME
  HOME=$(mktemp -d "${TMPDIR:?set artifact TMPDIR}/editor.XXXXXX")
  export XDG_CACHE_HOME="$HOME/cache" XDG_CONFIG_HOME="$HOME/config"
  wtype -s 240000 & keyboard=$!
  timeout 200 "$2" --ozone-platform=wayland --disable-gpu --disable-background-networking --no-first-run & editor=$!
  for i in {1..1650}; do
    [[ -f $HOME/ready ]] && break
    kill -0 "$editor"
    sleep .1
  done
  test -f "$HOME/ready"
  sleep 1.5
  "$testbin" --exact backend::wl_clipboard::test_editor --ignored
  wait "$editor"
  editor=
  echo "Verified dictate then paste in Electron"
fi
