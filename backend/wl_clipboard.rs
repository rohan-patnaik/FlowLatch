//! Borrow only the regular Wayland selection for a paste. No history, files,
//! subprocess arguments or logs containing clipboard data. Never infer ownership
//! from text equality. A second copy (even of identical bytes) wins.
use super::Result;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{event_created_child, Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{Event as DeviceEvent, ExtDataControlDeviceV1 as Device},
    ext_data_control_manager_v1::ExtDataControlManagerV1 as Manager,
    ext_data_control_offer_v1::{Event as OfferEvent, ExtDataControlOfferV1 as Offer},
    ext_data_control_source_v1::{Event as SourceEvent, ExtDataControlSourceV1 as Source},
};

const SECRET: &str = "x-kde-passwordManagerHint";
const LIMIT: usize = 32 * 1024 * 1024;
type Data = Vec<(String, Vec<u8>)>;

#[derive(Default)]
struct State {
    selection: Option<Offer>,
    formats: Vec<String>,
    incoming: Vec<String>,
    generation: u64,
    owner: Option<Source>,
    last_read: Option<Instant>,
    finished: bool,
    #[cfg(test)]
    stalled: Vec<std::os::fd::OwnedFd>,
}

impl State {
    fn sync(&mut self, q: &mut wayland_client::EventQueue<Self>) -> Result<()> {
        q.roundtrip(self).map_err(|_| "clipboard sync failed")?;
        if self.finished {
            return Err("clipboard seat unavailable".into());
        }
        Ok(())
    }

    fn validate(&self, allow_sensitive: bool) -> Result<()> {
        if self.generation == 0 {
            return Err("missing initial clipboard event".into());
        }
        if self.selection.is_none() {
            return Ok(());
        }
        if self.formats.is_empty()
            || self.formats.len() > 64
            || (!allow_sensitive
                && self.formats.iter().any(|m| {
                    m.eq_ignore_ascii_case(SECRET)
                        || m.eq_ignore_ascii_case("application/x-keepassxc")
                }))
        {
            return Err("protected or unsupported clipboard".into());
        }
        Ok(())
    }

    fn snapshot(&self, conn: &Connection) -> Result<Data> {
        let Some(offer) = &self.selection else {
            return Ok(vec![]);
        };
        let deadline = Instant::now() + Duration::from_millis(800);
        let mut remaining = LIMIT;
        let mut saved: Data = vec![];
        // Read the mandatory formats first. Firefox on XWayland sometimes
        // leaves two conversion pipes open without sending a single byte.
        let image = firefox_image(&self.formats);
        // GTK's Copy Image offer advertises a whole conversion menu. Three
        // full BMP reads and an AVIF encode can consume the entire deadline.
        // Only collapse this specific bundle. A missing or truncated PNG
        // must still abort the entire snapshot before changing ownership.
        let conversions = image && gtk_image_bundle(&self.formats);
        let optional = |m: &str| image && matches!(m, "text/_moz_htmlcontext" | "image/tiff");
        let mut formats: Vec<_> = self.formats.iter().collect();
        if conversions {
            formats.retain(|m| !gtk_image_conversion(m));
        }
        formats.sort_by_key(|m| optional(m));
        'format: for mime in formats {
            // X11 control targets do not represent clipboard contents. Asking
            // for SAVE_TARGETS can stall XWayland indefinitely.
            if mime == "SAVE_TARGETS" || saved.iter().any(|(m, _)| m == mime) {
                continue;
            }
            let (mut input, output) = UnixStream::pair().map_err(|_| "clipboard socket")?;
            offer.receive(mime.clone(), output.as_fd());
            drop(output);
            conn.flush().map_err(|_| "clipboard receive failed")?;
            let may_skip = optional(mime)
                && saved
                    .iter()
                    .any(|(name, data)| name == "image/png" && complete_png(data));
            let first_byte = Instant::now() + Duration::from_millis(150);
            let mut bytes = vec![];
            let mut buf = [0; 16384];
            loop {
                let can_skip = may_skip && bytes.is_empty() && first_byte < deadline;
                let until = if can_skip { first_byte } else { deadline };
                let timeout = until
                    .checked_duration_since(Instant::now())
                    .ok_or("clipboard timeout")?;
                input
                    .set_read_timeout(Some(timeout))
                    .map_err(|_| "clipboard timeout")?;
                let n = match input.read(&mut buf) {
                    Ok(n) => n,
                    Err(e)
                        if can_skip
                            && matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                    {
                        continue 'format
                    }
                    Err(_) => return Err("clipboard read failed".into()),
                };
                if n == 0 {
                    break;
                }
                remaining = remaining.checked_sub(n).ok_or("clipboard too large")?;
                bytes.extend_from_slice(&buf[..n]);
            }
            if image && mime == "image/png" && !complete_png(&bytes) {
                return Err("incomplete Firefox image".into());
            }
            saved.push((mime.clone(), bytes));
        }
        if saved.is_empty() {
            return Err("no clipboard payload".into());
        }
        // Preserve the source’s format preference order after probing.
        saved.sort_by_key(|(mime, _)| self.formats.iter().position(|m| m == mime));
        Ok(saved)
    }

    fn replace(&mut self, manager: &Manager, device: &Device, q: &QueueHandle<Self>, data: Data) {
        let previous = self.owner.take();
        self.owner = if data.is_empty() {
            None
        } else {
            let formats: Vec<_> = data.iter().map(|(name, _)| name.clone()).collect();
            let src = manager.create_data_source(q, data);
            for mime in formats {
                src.offer(mime);
            }
            Some(src)
        };
        device.set_selection(self.owner.as_ref());
        if let Some(old) = previous {
            old.destroy();
        }
    }
}

// Reject empty and truncated transfers before treating the PNG as the
// restorable image. This is a framing check, not an image decoder.
fn complete_png(bytes: &[u8]) -> bool {
    bytes.len() >= 57
        && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        && bytes.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82")
}

fn firefox_image(formats: &[String]) -> bool {
    formats.iter().any(|m| m == "image/png") && formats.iter().any(|m| m == "text/_moz_htmlcontext")
}

fn gtk_image_bundle(formats: &[String]) -> bool {
    [
        "text/_moz_htmlinfo",
        "image/bmp",
        "image/x-bmp",
        "image/x-MS-bmp",
    ]
    .iter()
    .all(|target| formats.iter().any(|m| m == target))
}

// Explicit allowlist of derived encodings. Preserve HTML, URLs, metadata,
// unknown payloads and the lossless PNG, including their preference order.
fn gtk_image_conversion(mime: &str) -> bool {
    matches!(
        mime,
        "image/bmp"
            | "image/x-bmp"
            | "image/x-MS-bmp"
            | "image/x-icon"
            | "image/x-ico"
            | "image/x-win-bitmap"
            | "image/vnd.microsoft.icon"
            | "application/ico"
            | "image/ico"
            | "image/icon"
            | "text/ico"
            | "image/avif"
            | "image/jpeg"
            | "image/tiff"
            | "image/webp"
    )
}

// Firefox can advertise an empty _moz_htmlcontext and an unservable
// TIFF alongside a valid PNG. Preserve the entire live offer, including
// lazy formats, by leaving it with its owner. Never type Return or Tab.
fn direct_image_text(formats: &[String], text: &str) -> bool {
    if !firefox_image(formats) || text.is_empty() || text.len() > 4096 {
        return false;
    }
    // wtype assigns successive physical codes to distinct characters.
    // The 14th maps to Backspace, the 15th to Tab. Electron can act on
    // the physical key even when the symbol is printable. Decide before
    // sending any keys so the alternative paste cannot duplicate input.
    let mut distinct = 0u128;
    for byte in text.bytes() {
        if !byte.is_ascii_graphic() && byte != b' ' {
            return false;
        }
        distinct |= 1u128 << byte;
        if distinct.count_ones() >= 14 {
            return false;
        }
    }
    true
}

fn type_literal(text: &str) -> Result<()> {
    use std::process::{Command, Stdio};
    // No shell, command-line text or diagnostics containing the dictation.
    let mut child = Command::new("/usr/bin/wtype")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "direct input unavailable")?;
    let sent = child
        .stdin
        .take()
        .ok_or("direct input pipe")?
        .write_all(text.as_bytes());
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() && sent.is_ok() => return Ok(()),
            Ok(Some(_)) => return Err("direct input failed".into()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("direct input interrupted".into());
            }
        }
    }
}

pub fn paste(text: &str, html: Option<&str>, chord: impl FnOnce() -> Result<()>) -> Result<()> {
    let conn = Connection::connect_to_env().map_err(|_| "Wayland unavailable")?;
    let (globals, mut q) = registry_queue_init::<State>(&conn).map_err(|_| "Wayland registry")?;
    let handle = q.handle();
    let manager: Manager = globals
        .bind(&handle, 1..=1, ())
        .map_err(|_| "missing ext-data-control")?;
    let seat: WlSeat = globals
        .bind(&handle, 1..=9, ())
        .map_err(|_| "missing seat")?;
    let device = manager.get_data_device(&seat, &handle, ());
    let mut state = State::default();
    state.sync(&mut q)?;
    state.validate(
        std::env::var_os("FLOWLATCH_ALLOW_SENSITIVE").as_deref() == Some(std::ffi::OsStr::new("1")),
    )?;
    if direct_image_text(&state.formats, text) {
        // Do not retry by pasting after a partial keyboard delivery.
        return type_literal(text);
    }
    let version = state.generation;
    let saved = state.snapshot(&conn)?;
    let mut data = vec![
        ("text/plain;charset=utf-8".into(), text.as_bytes().to_vec()),
        ("text/plain".into(), text.as_bytes().to_vec()),
        (SECRET.into(), b"secret".to_vec()),
    ];
    if let Some(rich) = html {
        data.push(("text/html".into(), rich.as_bytes().to_vec()));
    }
    state.sync(&mut q)?;
    if version != state.generation {
        return Err("clipboard changed before paste".into());
    }
    state.replace(&manager, &device, &handle, data);
    state.sync(&mut q)?;
    std::thread::sleep(Duration::from_millis(30));
    state.sync(&mut q)?;
    if state.owner.is_none() {
        return Err("clipboard replaced before paste".into());
    }
    state.last_read = None;
    let result = chord();
    let start = Instant::now();
    // Watchers can read before the editor. Allow a grace period for Chromium
    // to ask for several formats, and longer if no reader has appeared yet.
    while result.is_ok() && state.owner.is_some() && start.elapsed() < Duration::from_millis(1600) {
        std::thread::sleep(Duration::from_millis(12));
        state.sync(&mut q)?;
        // Chromium first probes for plain text, then asks for the actual
        // paste, sometimes much later than the original shortcut.
        // One early read can be a clipboard watcher, not the editor.
        if start.elapsed() >= Duration::from_millis(380)
            && state
                .last_read
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(160))
        {
            break;
        }
    }
    state.sync(&mut q)?;
    let unread = state.owner.is_some() && state.last_read.is_none();
    if state.owner.is_some() {
        state.replace(&manager, &device, &handle, saved);
        state.sync(&mut q)?;
        if state.owner.is_some() {
            std::thread::spawn(move || {
                while state.owner.is_some()
                    && !state.finished
                    && q.blocking_dispatch(&mut state).is_ok()
                {}
            });
        }
    }
    result?;
    if unread {
        return Err("paste timed out without a clipboard reader".into());
    }
    Ok(())
}

// Limit stalled clients and payload copies even if the recipient never reads.
fn send(fd: std::os::fd::OwnedFd, bytes: &[u8]) {
    use std::os::fd::AsRawFd;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static WRITERS: AtomicUsize = AtomicUsize::new(0);
    if WRITERS.fetch_add(1, Relaxed) >= 8 {
        WRITERS.fetch_sub(1, Relaxed);
        return;
    }
    struct Ticket;
    impl Drop for Ticket {
        fn drop(&mut self) {
            WRITERS.fetch_sub(1, Relaxed);
        }
    }
    let ticket = Ticket;
    let data = bytes.to_owned();
    let _ = std::thread::Builder::new().spawn(move || {
        let _ticket = ticket;
        let mut out = std::fs::File::from(fd);
        let raw = out.as_raw_fd();
        // SAFETY: out owns raw throughout both calls. No variadic argument
        // is needed for GETFL, SETFL takes an integer bitmask.
        unsafe {
            let flags = libc::fcntl(raw, libc::F_GETFL);
            if flags < 0 || libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut remaining = &data[..];
        while !remaining.is_empty() && Instant::now() < deadline {
            match out.write(remaining) {
                Ok(0) => return,
                Ok(n) => remaining = &remaining[n..],
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(_) => return,
            }
        }
    });
}
impl Dispatch<Source, Data> for State {
    fn event(
        state: &mut Self,
        src: &Source,
        event: SourceEvent,
        data: &Data,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            SourceEvent::Cancelled if state.owner.as_ref() == Some(src) => state.owner = None,
            SourceEvent::Send { mime_type, fd } => {
                if let Some((_, bytes)) = data.iter().find(|(m, _)| m == &mime_type) {
                    #[cfg(test)]
                    if bytes == b"stall-fixture" || bytes == b"partial-fixture" {
                        let mut pipe = std::fs::File::from(fd);
                        if bytes == b"partial-fixture" {
                            pipe.write_all(b"partial").unwrap();
                        }
                        state.stalled.push(pipe.into());
                        return;
                    }
                    // A client may not drain the pipe. Never stall keyboard input.
                    send(fd, bytes);
                    if mime_type != SECRET {
                        state.last_read = Some(Instant::now());
                    }
                }
            }
            _ => {}
        }
    }
}
impl Dispatch<Device, ()> for State {
    fn event(
        state: &mut Self,
        _: &Device,
        event: DeviceEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            DeviceEvent::Selection { id } => {
                if let Some(old) = state.selection.take() {
                    old.destroy();
                }
                state.selection = id;
                state.formats = std::mem::take(&mut state.incoming);
                state.generation += 1;
            }
            DeviceEvent::PrimarySelection { id } => {
                if let Some(o) = id {
                    o.destroy();
                }
                state.incoming.clear();
            }
            DeviceEvent::DataOffer { .. } => state.incoming.clear(),
            DeviceEvent::Finished => state.finished = true,
            _ => {}
        }
    }
    event_created_child!(State,Device,[0=>(Offer,())]);
}
impl Dispatch<Offer, ()> for State {
    fn event(
        state: &mut Self,
        _: &Offer,
        event: OfferEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let OfferEvent::Offer { mime_type } = event {
            state.incoming.push(mime_type);
        }
    }
}
impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
wayland_client::delegate_noop!(State:ignore Manager);
wayland_client::delegate_noop!(State:ignore WlSeat);

#[cfg(test)]
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 96, 96, 96, 0, 0, 0, 4, 0,
    1, 246, 23, 56, 85, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[cfg(test)]
fn firefox_offer(context: &[u8], tiff: &[u8]) -> Data {
    vec![
        ("text/html".into(), b"<img>".to_vec()),
        ("text/_moz_htmlcontext".into(), context.to_vec()),
        ("image/png".into(), PNG.to_vec()),
        ("image/tiff".into(), tiff.to_vec()),
        ("SAVE_TARGETS".into(), vec![]),
    ]
}

#[cfg(test)]
fn serve(data: Data) -> std::thread::JoinHandle<()> {
    let (mut owner, mut queue, manager, device) = test_offer(data);
    std::thread::spawn(move || {
        let _keep = (manager, device);
        while owner.owner.is_some() && queue.blocking_dispatch(&mut owner).is_ok() {}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    fn copy(args: &[&str]) {
        assert!(Command::new("wl-copy")
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    fn paste_bytes(args: &[&str]) -> Vec<u8> {
        let out = Command::new("wl-paste")
            .arg("-n")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        out.stdout
    }
    #[test]
    fn firefox_image_route() {
        let formats = vec!["image/png".into(), "text/_moz_htmlcontext".into()];
        assert!(direct_image_text(&formats, "Hello, world!"));
        assert!(!direct_image_text(&formats, "First line Second Ω. "));
        assert!(direct_image_text(&formats, "abcdefghijklmabcdefghijklm"));
        assert!(!direct_image_text(&formats, "abcdefghijklmn"));
        assert!(!direct_image_text(&formats, "First line Second. "));
        for input in [
            "",
            "Enter\n",
            "a\rb",
            "Select\t",
            "a\0b",
            "\x1b",
            &"x".repeat(4097),
        ] {
            assert!(!direct_image_text(&formats, input));
        }
        assert!(!direct_image_text(&formats[..1], "ordinary image"));
        assert!(!direct_image_text(&formats[1..], "html only"));
    }

    #[test]
    #[ignore = "requires private headless Sway"]
    fn isolated_wayland() {
        assert!(std::env::var("XDG_RUNTIME_DIR")
            .unwrap()
            .contains("/wispr-test."));
        assert!(std::env::var("WAYLAND_DISPLAY")
            .unwrap()
            .starts_with("wayland-"));
        let original = "https://example.org/p?a=1&b=2\nΩ\n";
        copy(&["--primary", "untouched"]);
        copy(&[original]);
        let types = paste_bytes(&["--list-types"]);
        for _ in 0..3 {
            let mut reader = None;
            paste("spoken", Some("<b>spoken</b>"), || {
                reader = Some(std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(45));
                    assert_eq!(paste_bytes(&["-t", "text/plain"]), b"spoken");
                    std::thread::sleep(Duration::from_millis(265));
                    assert_eq!(paste_bytes(&["-t", "text/plain"]), b"spoken");
                    std::thread::sleep(Duration::from_millis(60));
                    assert_eq!(paste_bytes(&["-t", "text/html"]), b"<b>spoken</b>");
                    assert_eq!(paste_bytes(&["-t", SECRET]), b"secret");
                }));
                Ok(())
            })
            .unwrap();
            reader.unwrap().join().unwrap();
            assert_eq!(paste_bytes(&[]), original.as_bytes());
            assert_eq!(paste_bytes(&["--list-types"]), types);
        }
        assert!(paste("oops", None, || Err("failed".into())).is_err());
        assert_eq!(paste_bytes(&[]), original.as_bytes());
        for replacement in ["different", "same"] {
            paste("same", None, || {
                copy(&[replacement]);
                Ok(())
            })
            .unwrap();
            assert_eq!(paste_bytes(&[]), replacement.as_bytes());
        }
        copy(&["--sensitive", "protected"]);
        let mut sensitive_reader = None;
        paste("spoken", None, || {
            sensitive_reader = Some(std::thread::spawn(|| {
                assert_eq!(paste_bytes(&["-t", "text/plain"]), b"spoken");
            }));
            Ok(())
        })
        .unwrap();
        sensitive_reader.unwrap().join().unwrap();
        assert_eq!(paste_bytes(&[]), b"protected");
        assert_eq!(paste_bytes(&["-t", SECRET]), b"secret");
        let owner = serve(vec![
            ("text/plain".into(), b"synthetic".to_vec()),
            ("application/x-keepassxc".into(), vec![0, 1, 2]),
        ]);
        assert!(paste("failed", None, || Err("chord".into())).is_err());
        owner.join().unwrap();
        assert_eq!(paste_bytes(&["-t", "application/x-keepassxc"]), [0, 1, 2]);
        assert_eq!(paste_bytes(&[]), b"synthetic");
        paste("spoken", None, || {
            copy(&["newer"]);
            Ok(())
        })
        .unwrap();
        assert_eq!(paste_bytes(&[]), b"newer");
        copy(&["--type", "image/png", "binary-placeholder"]);
        assert!(paste("test", None, || Ok(())).is_err());
        assert_eq!(paste_bytes(&["--type", "image/png"]), b"binary-placeholder");
        // Exercise a real multi-format source. SAVE_TARGETS is a control
        // target and must never be advertised by the restored source.
        let thread = serve(vec![
            ("text/plain".into(), b"link".to_vec()),
            ("SAVE_TARGETS".into(), vec![]),
        ]);
        assert!(paste("test", None, || Err("chord".into())).is_err());
        assert_eq!(paste_bytes(&["-t", "text/plain"]), b"link");
        assert_eq!(paste_bytes(&["-l"]), b"text/plain\n");
        thread.join().unwrap();
        for (context, tiff) in [
            (&b"stall-fixture"[..], &b"stall-fixture"[..]),
            (b"html context", b"tiff data"),
        ] {
            let owner = serve(firefox_offer(context, tiff));
            let mut reader = None;
            paste("first\n\nΩ\tsecond", None, || {
                reader = Some(std::thread::spawn(|| {
                    assert_eq!(
                        paste_bytes(&["-t", "text/plain"]),
                        "first\n\nΩ\tsecond".as_bytes()
                    )
                }));
                Ok(())
            })
            .unwrap();
            reader.unwrap().join().unwrap();
            owner.join().unwrap();
            assert_eq!(paste_bytes(&["-t", "image/png"]), PNG);
            assert_eq!(paste_bytes(&["-t", "text/html"]), b"<img>");
            if context == b"stall-fixture" {
                assert_eq!(paste_bytes(&["-l"]), b"text/html\nimage/png\n");
            } else {
                assert_eq!(paste_bytes(&["-t", "text/_moz_htmlcontext"]), context);
                assert_eq!(paste_bytes(&["-t", "image/tiff"]), tiff);
            }
        }
        // Firefox on GTK advertises many aliases, some twice on XWayland.
        // Simulate conversions that never answer, even before the PNG.
        let mut gtk = firefox_offer(b"context", b"stall-fixture");
        for target in [
            "image/bmp",
            "image/x-bmp",
            "image/x-MS-bmp",
            "image/x-icon",
            "image/avif",
            "image/jpeg",
            "image/webp",
            "image/bmp",
        ] {
            gtk.insert(0, (target.into(), b"stall-fixture".to_vec()));
        }
        gtk.push(("text/_moz_htmlinfo".into(), b"info".to_vec()));
        gtk.push(("application/x-note".into(), b"note".to_vec()));
        let owner = serve(gtk.clone());
        let mut gtk_reader = None;
        paste("first\nsecond", None, || {
            gtk_reader = Some(std::thread::spawn(|| {
                assert_eq!(paste_bytes(&["-t", "text/plain"]), b"first\nsecond")
            }));
            Ok(())
        })
        .unwrap();
        gtk_reader.unwrap().join().unwrap();
        owner.join().unwrap();
        assert_eq!(paste_bytes(&["-l"]), b"text/html\ntext/_moz_htmlcontext\nimage/png\ntext/_moz_htmlinfo\napplication/x-note\n");
        assert_eq!(paste_bytes(&["-t", "image/png"]), PNG);
        assert_eq!(paste_bytes(&["-t", "application/x-note"]), b"note");
        for target in ["image/png", "application/x-note", "text/_moz_htmlinfo"] {
            let mut broken = gtk.clone();
            broken.iter_mut().find(|(m, _)| m == target).unwrap().1 = if target == "image/png" {
                PNG[..40].to_vec()
            } else {
                b"stall-fixture".to_vec()
            };
            let owner = serve(broken);
            assert!(paste("first\nsecond", None, || panic!("unexpected shortcut")).is_err());
            assert!(!owner.is_finished());
            copy(&["next"]);
            owner.join().unwrap();
        }
        // Incomplete or unrelated transfers must leave the owner alone.
        for (index, bytes) in [
            (0, &b"stall-fixture"[..]),
            (2, &PNG[..40]),
            (3, b"partial-fixture"),
        ] {
            let mut image = firefox_offer(b"context", b"tiff");
            image[index].1 = bytes.to_vec();
            let owner = serve(image);
            assert!(paste("first\nsecond", None, || panic!("unexpected shortcut")).is_err());
            assert!(!owner.is_finished());
            copy(&["next"]);
            owner.join().unwrap();
        }
        copy(&["--clear"]);
        assert!(paste("test", None, || Ok(())).is_err());
        assert!(!Command::new("wl-paste").output().unwrap().status.success());
        assert_eq!(paste_bytes(&["--primary"]), b"untouched");
    }
}
#[cfg(test)]
fn test_offer(data: Data) -> (State, wayland_client::EventQueue<State>, Manager, Device) {
    let conn = Connection::connect_to_env().unwrap();
    let (globals, mut queue) = registry_queue_init::<State>(&conn).unwrap();
    let handle = queue.handle();
    let manager: Manager = globals.bind(&handle, 1..=1, ()).unwrap();
    let seat: WlSeat = globals.bind(&handle, 1..=9, ()).unwrap();
    let device = manager.get_data_device(&seat, &handle, ());
    let mut owner = State::default();
    owner.sync(&mut queue).unwrap();
    owner.replace(&manager, &device, &handle, data);
    owner.sync(&mut queue).unwrap();
    (owner, queue, manager, device)
}

#[test]
#[ignore]
fn test_sensitive_policy() {
    assert!(std::env::var("XDG_RUNTIME_DIR")
        .unwrap()
        .contains("/wispr-test."));
    assert!(std::env::var_os("FLOWLATCH_ALLOW_SENSITIVE").is_none());
    for mime in [SECRET, "application/x-keepassxc"] {
        let (_owner, _queue, _manager, _device) =
            test_offer(vec![(mime.into(), b"marker".to_vec())]);
        let err = paste("blocked", None, || panic!()).unwrap_err();
        assert_eq!(err.to_string(), "protected or unsupported clipboard");
    }
}

#[test]
#[ignore]
fn test_editor() {
    use std::process::Command;
    assert!(std::env::var("XDG_RUNTIME_DIR")
        .unwrap()
        .contains("/wispr-test."));
    assert!(std::env::var("WAYLAND_DISPLAY")
        .unwrap()
        .starts_with("wayland-"));
    // No dispatch while pasting. Any snapshot attempt would time out.
    let image = firefox_offer(b"stall-fixture", b"stall-fixture");
    let mut protected = image.clone();
    protected.push((SECRET.into(), b"secret".to_vec()));
    let (_secret, _queue, _manager, _device) = test_offer(protected);
    // An unreadable selection must remain untouched even with the opt-in.
    assert!(paste("protected\ntext", None, || panic!()).is_err());
    let (mut owner, mut q, _manager, _device) = test_offer(image);
    paste("Dictation! 123. ", None, || panic!("unexpected shortcut")).unwrap();
    owner.sync(&mut q).unwrap();
    assert!(owner.owner.is_some(), "original image lost ownership");
    assert!(owner.last_read.is_none(), "original image was read");
    let key = || {
        if Command::new("wtype")
            .args(["-M", "ctrl", "-k", "v", "-m", "ctrl"])
            .status()
            .unwrap()
            .success()
        {
            Ok(())
        } else {
            Err("chord".into())
        }
    };
    let image_owner = serve(firefox_offer(b"stall-fixture", b"stall-fixture"));
    paste("First line Second. ", None, key).unwrap();
    paste("First line Second Ω. ", None, key).unwrap();
    paste("First line\n\nSecond Ω. ", None, key).unwrap();
    image_owner.join().unwrap();
    let restored = Command::new("wl-paste")
        .args(["-n", "-t", "image/png"])
        .output()
        .unwrap();
    assert!(restored.status.success());
    assert_eq!(restored.stdout, PNG);
    assert!(Command::new("wl-copy")
        .args(["--sensitive", "https://example.org"])
        .status()
        .unwrap()
        .success());
    let mut started = None;
    paste("dictation ", None, || {
        started = Some(Instant::now());
        key()
    })
    .unwrap();
    let delay = Duration::from_millis(600);
    let start = started.unwrap();
    std::thread::sleep(delay.saturating_sub(start.elapsed()));
    assert!(
        start.elapsed() < Duration::from_millis(700),
        "missed manual paste window"
    );
    key().unwrap();
    std::thread::sleep(Duration::from_millis(750));
}
