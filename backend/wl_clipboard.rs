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
}

impl State {
    fn sync(&mut self, q: &mut wayland_client::EventQueue<Self>) -> Result<()> {
        q.roundtrip(self).map_err(|_| "clipboard sync failed")?;
        if self.finished {
            return Err("clipboard seat unavailable".into());
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        if self.generation == 0 {
            return Err("missing initial clipboard event".into());
        }
        if self.selection.is_none() {
            return Ok(());
        }
        if self.formats.is_empty()
            || self.formats.len() > 64
            || self
                .formats
                .iter()
                .any(|m| m.eq_ignore_ascii_case(SECRET) || m == "application/x-keepassxc")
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
        let mut saved = vec![];
        for mime in &self.formats {
            // X11 control targets do not represent clipboard contents. Asking
            // for SAVE_TARGETS can stall XWayland indefinitely.
            if mime == "SAVE_TARGETS" || saved.iter().any(|(m, _)| m == mime) {
                continue;
            }
            let (mut input, output) = UnixStream::pair().map_err(|_| "clipboard socket")?;
            offer.receive(mime.clone(), output.as_fd());
            drop(output);
            conn.flush().map_err(|_| "clipboard receive failed")?;
            let mut bytes = vec![];
            let mut buf = [0; 16384];
            loop {
                let timeout = deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("clipboard timeout")?;
                input
                    .set_read_timeout(Some(timeout))
                    .map_err(|_| "clipboard timeout")?;
                let n = input.read(&mut buf).map_err(|_| "clipboard read failed")?;
                if n == 0 {
                    break;
                }
                remaining = remaining.checked_sub(n).ok_or("clipboard too large")?;
                bytes.extend_from_slice(&buf[..n]);
            }
            saved.push((mime.clone(), bytes));
        }
        if saved.is_empty() {
            return Err("no clipboard payload".into());
        }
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

// Firefox can advertise an empty _moz_htmlcontext and an unservable
// TIFF alongside a valid PNG. Preserve the entire live offer, including
// lazy formats, by leaving it with its owner. Never type Return or Tab.
fn direct_image_text(formats: &[String], text: &str) -> bool {
    formats.iter().any(|m| m == "image/png")
        && formats.iter().any(|m| m == "text/_moz_htmlcontext")
        && !text.is_empty()
        && text.len() <= 4096
        && !text.chars().any(char::is_control)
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
    state.validate()?;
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
        assert!(direct_image_text(&formats, "Hello, Ω!"));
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
        assert!(paste("spoken", None, || panic!()).is_err());
        assert_eq!(paste_bytes(&[]), b"protected");
        copy(&["--type", "image/png", "binary-placeholder"]);
        assert!(paste("test", None, || Ok(())).is_err());
        assert_eq!(paste_bytes(&["--type", "image/png"]), b"binary-placeholder");
        // Exercise a real multi-format source. SAVE_TARGETS is a control
        // target and must never be advertised by the restored source.
        let (mut owner, mut queue, manager, device) = test_offer(vec![
            ("text/plain".into(), b"link".to_vec()),
            ("SAVE_TARGETS".into(), vec![]),
        ]);
        let thread = std::thread::spawn(move || {
            let _keep = (manager, device);
            while owner.owner.is_some() && queue.blocking_dispatch(&mut owner).is_ok() {}
        });
        assert!(paste("test", None, || Err("chord".into())).is_err());
        assert_eq!(paste_bytes(&["-t", "text/plain"]), b"link");
        assert_eq!(paste_bytes(&["-l"]), b"text/plain\n");
        thread.join().unwrap();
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
fn test_editor() {
    use std::process::Command;
    assert!(std::env::var("XDG_RUNTIME_DIR")
        .unwrap()
        .contains("/wispr-test."));
    assert!(std::env::var("WAYLAND_DISPLAY")
        .unwrap()
        .starts_with("wayland-"));
    // No dispatch while pasting. Any snapshot attempt would time out.
    let image = vec![
        ("text/html".into(), b"<img>".to_vec()),
        ("text/_moz_htmlcontext".into(), vec![]),
        ("image/png".into(), b"fixture".to_vec()),
        ("image/tiff".into(), vec![]),
        ("SAVE_TARGETS".into(), vec![]),
    ];
    let mut protected = image.clone();
    protected.push((SECRET.into(), b"secret".to_vec()));
    let (_secret, _queue, _manager, _device) = test_offer(protected);
    assert!(paste("protected", None, || panic!()).is_err());
    let (mut owner, mut q, _manager, _device) = test_offer(image);
    paste("Dictation! Ω, 123. ", None, || {
        panic!("unexpected shortcut")
    })
    .unwrap();
    owner.sync(&mut q).unwrap();
    assert!(owner.owner.is_some(), "original image lost ownership");
    assert!(owner.last_read.is_none(), "original image was read");
    assert!(Command::new("wl-copy")
        .arg("https://example.org")
        .status()
        .unwrap()
        .success());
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
