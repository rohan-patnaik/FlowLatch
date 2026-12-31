# FlowLatch

**Copy a link, dictate a sentence, then paste the link.**

FlowLatch is a Wayland clipboard patch for the [community Wispr Flow Linux helper](https://github.com/wispr-flow-linux/helper). It borrows the regular clipboard to insert speech and restores what you copied. If you copy something new during insertion, that newer copy takes priority.

Already using [official Wispr Flow for Linux](https://docs.wisprflow.ai/articles/6059562140-install-wispr-flow-on-linux)? Stay with the official installer for that app. FlowLatch targets a specific community package. It includes no Wispr binaries, speech service, accounts or API credentials.

[Firefox image test and trial data](benchmarks/firefox-image.md)

[See the clipboard benchmarks](benchmarks/README.md) for the timing chart, test setup and raw trial data. The comparison measures text insertion and clipboard restoration with synthetic text on one Linux PC.

## Try it

You need a working **community** installation at `/opt/wispr-flow-appimage` (tested with package `1.0.5+wispr1.6.1337-1` on Omarchy x86-64), Wayland with `ext-data-control-v1`, and the input permissions already required by that helper. The launcher checks the package before running. A different build will be refused. Do not downgrade your installation to use this patch.

Use Rust and Cargo, a Linux build toolchain, Python 3.11+, Bash, curl, tar, coreutils, jq, Sway, wl-clipboard and wtype. Build as your desktop user on a Linux filesystem. Choose a fresh directory with space for the Rust build.

```bash
git clone https://github.com/rohan-patnaik/FlowLatch.git
cd FlowLatch
build="$HOME/.local/share/flowlatch-build"
./build.sh "$build"
./run.py "$build" --check
```

The build verifies the upstream archive, replaces two backend files, runs the locked Rust tests and checks the clipboard in a private headless compositor. The check command stages a disposable launcher and prints the helper digest without starting Flow.

Finish any dictation and quit the community app normally. Then run the following in the same terminal, keeping it open while you use Flow.

```bash
./run.py "$build"
```

Try copying a harmless URL. Dictate in an empty editor, wait for insertion to finish, then press Ctrl+V. The sentence should appear once, followed by the URL. To return to the packaged helper, quit Flow and open the original launcher. This wrapper leaves the package, shortcuts and autostart files alone. It runs the existing app with its usual profile, network behavior, logging and permissions.

## Dictate after copying a sensitive item

By default, FlowLatch skips insertion when a clipboard item carries a KDE password-manager hint or a KeePassXC marker. Speech recognition can succeed while the text box stays empty.

To prioritize dictation for one session, quit Flow and launch your updated build with the flag below.

```bash
./run.py "$build" --allow-sensitive
```

**Restored items can outlive a password manager's auto-clear timer.** When insertion uses the clipboard, FlowLatch reads the marked item into memory and restores it with its markers unless you copied something newer. This can also defeat a one-time paste limit. Copy something else to replace the restored item. Quit Flow and relaunch without the flag to return to the default.

## How it works

- For a single line of up to 4,096 printable ASCII characters with at most 13 distinct characters and a Firefox image offering both PNG and Mozilla HTML context, leave the clipboard with Firefox. Send plain text over stdin to `/usr/bin/wtype`. This requires Wayland virtual keyboard support. Keep the editor focused until insertion finishes. A shortcut or focus change can interrupt typing. No automatic retry follows an attempted delivery.
- Otherwise, save the regular clipboard's distinct payload formats in memory, skipping the X11 `SAVE_TARGETS` control request. Leave the primary selection alone. Use accessibility for selected text, avoiding a synthesized Ctrl+C in terminals.
- Paste Unicode, lines with 14 or more distinct characters and multiline dictation in one operation so paragraph breaks and tabs stay in the text. This avoids virtual key codes that Electron may interpret as Backspace, Tab or Enter.
- When Firefox offers Mozilla HTML context, HTML info, PNG and all three GTK bitmap aliases, keep the lossless PNG, HTML, page metadata and unrelated formats. Skip the known BMP, icon, JPEG, AVIF, TIFF and WebP conversions. Generating them can exhaust the transfer budget. After a clipboard insertion an app that accepts only a skipped encoding may need you to copy the image again.
- For Firefox images, save the PNG and other required formats first. After checking the PNG header and end marker, allow 150 ms each for Mozilla HTML context and any remaining TIFF to start. Firefox sometimes advertises these formats without delivering any bytes. A format that never starts within that window is omitted from the restored selection. If it starts and stalls, cancel the paste.
- Offer plain text and optional HTML with a sensitive-content hint. Some clipboard managers ignore this hint.
- Send the paste shortcut. Allow at least 380 ms for a delayed reader, then require 160 ms of quiet after the last read, up to 1.6 seconds. Report a timeout if nothing reads the offer.
- Restore the saved formats only while still owning the clipboard. Even a new copy of the same text can replace the temporary offer.

Both modes reject offers with more than 64 formats. Clipboard-based insertion also refuses unreadable required payloads, more than 32 MiB of combined data or reads taking over 800 ms. It adds no clipboard history. Other apps with clipboard access may still see temporary text. Wayland has no atomic clipboard swap or reliable editor acknowledgement. A competing clipboard manager, one-shot source, stalled editor or immediate paste can race restoration. The restored offer lasts until another copy or helper exit.

## Regression tests

The headless suite checks PNG and HTML restoration with stalled Firefox conversions, preservation of responsive formats, refusal on partial transfers, a watcher reading before a delayed editor, rich text, Unicode, repeated dictation, concurrent copies, failed keystrokes, protected content, empty and binary selections, and primary selection isolation.

For the optional end-to-end editor check, put [editor.cjs](tests/editor.cjs) in a **disposable** unpacked Electron runtime as `resources/app/main.js` with a minimal `resources/app/package.json` containing `{"name":"paste-test","version":"1.0.0","main":"main.js"}`. Set `FLOWLATCH_TEST_ELECTRON` to the absolute path of that runtime's executable before building. Never modify your installed editor. The fixture checks that short printable ASCII input leaves a Firefox-style image with its owner, then verifies a multiline paste with a blank line, Unicode, exact PNG restoration and no Enter, Tab or Backspace key events. It also checks that a manual paste 600 ms after the final dictation shortcut inserts the original sensitivity-marked link. It checks the exact final text without a microphone or cloud account.

## Provenance

Based on [helper v0.1.4](https://github.com/wispr-flow-linux/helper/tree/7af90281f5cc61d2e2a7f2f8a3def1389ac00710). See [the upstream dedication](UPSTREAM-UNLICENSE). This independent project is unaffiliated with Wispr.
