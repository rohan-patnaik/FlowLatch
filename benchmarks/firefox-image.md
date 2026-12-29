# Firefox image copy and dictation on Linux

On 29 December 2026, I used Firefox’s Copy Image on the [same 1800 × 1080 PNG](flowlatch-clipboard.png) before every trial. I inserted two paragraphs, then pressed Ctrl+V. Both helpers put the text in correctly. The difference appeared on that next paste.

- **FlowLatch** delivered the copied image in all nine paragraph trials. The restored PNG matched Firefox’s bytes every time.
- **Wispr Flow 1.6.1959** delivered the text again in all nine. Its Linux helper reported success on the initial insertion, and PNG was absent when I checked the clipboard.

[See each trial](firefox-image.csv). Five pairs used Firefox on Wayland and four used Firefox through XWayland. Two additional Wayland pairs covered an ASCII sentence and a single line with Ω. Both showed the same clipboard behavior. Earlier checks with a 1 × 1 PNG worked on both helpers. These results describe one image, editor and Linux environment. They give no estimate of how often this happens in everyday use.

## How to check it

1. Open the linked PNG in Firefox on Linux and choose Copy Image.
2. Focus an empty multiline editor. Insert `First line\n\nSecond Ω. ` with two real line breaks and a trailing space.
3. Allow several seconds for the text to appear. Check that the blank line is intact and press Ctrl+V once. Expect the image. Check for repeated text.

I used Firefox 162.0.2 and an isolated Electron contenteditable field under headless Sway. Each trial checked the initial PNG, the exact inserted text, clipboard formats and PNG bytes, and the next paste event’s contents. The editor intercepted pasted images after reading their type. The CSV records the delay before clipboard inspection, in seconds. Inspection preceded the second shortcut. Values of 1 and 0 mean observed and absent. Each Firefox backend has its own run order.

I sent synthetic text to the unmodified Linux helper bundled with the official x64 AppImage via PasteText. It selected its wtype clipboard route. For FlowLatch I called the Rust Wayland clipboard module with wtype sending the paste chord in place of the hardware driver. I tested the clipboard stage only. A signed-in application, microphone, transcription, other input methods and other desktops can behave differently.

## What changed in FlowLatch

The earlier build kept the PNG and failed to insert the paragraphs in six large-image trials. Firefox advertised three BMP conversions, icon encodings and AVIF alongside PNG. Reading them all exhausted the clipboard time budget. FlowLatch now recognizes that Firefox GTK format list and keeps the lossless PNG, HTML, page metadata and unrelated payloads. A program that needs one of the omitted conversions may require a fresh image copy. The size and time limits still apply.

A single-line control exposed a second failure. The virtual keyboard mapped the 14th distinct character to the physical Backspace key, so the editor could erase the preceding character. FlowLatch now decides whether to paste before typing begins. It pastes Unicode and larger character sets in one operation.
