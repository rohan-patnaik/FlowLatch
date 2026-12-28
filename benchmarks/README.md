# FlowLatch clipboard benchmarks

On one Omarchy PC, I copied a link, inserted synthetic text in Electron, then requested Ctrl+V. When I requested that paste 600 ms after starting insertion, FlowLatch pasted the original link in all 20 trials. The official Wispr Flow helper pasted the inserted text again in all 20. At 1,500 ms, both pasted the link in all 10 trials.

![Each dot marks a clipboard restoration. All 20 FlowLatch restorations occurred before 600 ms, and all 20 native Wispr Flow restorations occurred after it.](flowlatch-clipboard.png)

[Download the trial data](trials.csv) · [Inspect the FlowLatch module](https://github.com/rohan-patnaik/FlowLatch/blob/7680bcca8133a83f1ed6dd2f3af3406e6f2494c6/backend/wl_clipboard.rs)

## Timing across 30 pairs

| Median from insertion request | Native Wispr Flow helper | FlowLatch module | Reduction |
|---|---:|---:|---:|
| First editor input | 122 ms | 65 ms | 47% |
| Original clipboard restored | 625 ms | 428 ms | 31% |

Both paths inserted the supplied text correctly and eventually restored the original link in all 30 main trials. A second paste could still arrive before the link was back.

## What I measured

On 28 December 2026, I ran the two clipboard paths in isolated headless Sway on one x86-64 Omarchy PC, with software rendering and a blank Electron contenteditable field. The official helper came from the signed Wispr Flow 1.6.1959 Linux x64 AppImage. The FlowLatch path used the Rust clipboard module at commit 7680bcc in a small release build with a JSON input loop. Both used wtype to send the paste shortcut. The native helper does more work than the isolated module. This comparison covers clipboard integration only. Speech recognition, microphone input, network time and end-to-end dictation were outside the test.

I alternated which helper went first and cycled through five synthetic strings. Each trial started with an empty editor and a freshly copied, verified URL. A monotonic clock measured elapsed time from the insertion request. The paste target was when the driver requested Ctrl+V. Editor input events recorded the actual text. A passive observer timed the second clipboard selection change, and a final read confirmed the original URL. Background load was uncontrolled.

## Check the numbers

Filter [trials.csv](trials.csv) to `phase = main`, then group by `helper`. Take the median of `first_input_ms` and `selection_restored_ms` across the 30 rows per helper. Compute reductions as 100 × (1 − FlowLatch median / native median) before rounding. For the chart, filter to `paste_target_ms = 600`, plot `selection_restored_ms` and count `exact_final = True`. The expected text is one copy of the inserted string followed by the original URL.

The CSV also includes three pilot pairs recorded separately before the main run. FlowLatch missed one quick paste in the pilot. The chart and medians exclude all pilot trials.
