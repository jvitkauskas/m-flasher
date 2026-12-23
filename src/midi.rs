//! Download mode over USB MIDI: the soft key.
//!
//! The firmwares answer the SysEx `F0 22 24 35 7D F7` on their first MIDI port
//! by restarting into the chip's USB download mode: M-VAVE's stock firmware on
//! the FM-1 (015), the SMK-37 Pro (016) and the SMK-37 Elite (016), and
//! Felucca; the same handler is in the Fame MiniFM's 016. So a unit that is
//! running normally, even with the stock bootloader, can be reached without
//! holding any keys.
//!
//! Linux sends through the kernel's ALSA sequencer interface (`/dev/snd/seq`),
//! which shares the port with PipeWire, browsers and DAWs, with libc only, so
//! that the program needs no ALSA library; without a sequencer, to the raw-MIDI
//! device (`/dev/snd/midiC<card>D0`, port 0). Windows and macOS go through
//! midir (WinMM, CoreMIDI).
//!
//! A firmware that names its port otherwise is not recognised by its name: the
//! user can choose its port (the window's list of other MIDI ports, or
//! `download-mode --port NAME`), and only the unit showing up in download mode
//! afterwards says that it was one. A port chosen that way is taken for a unit
//! until the program ends.

pub const SOFT_KEY: [u8; 6] = [0xF0, 0x22, 0x24, 0x35, 0x7D, 0xF7];

/// Names under which the units appear on USB MIDI, each unit with the
/// spellings its name may take. Nothing else is sent the soft key unless the
/// user chooses the port.
const NAMES: [(&str, &[&str]); 3] =
    [("FM-1", &["FM-1", "FM1", "MiniFM"]), ("SMK-37", &["SMK-37", "SMK37"]), ("Felucca", &["Felucca"])];

/// Ports the user chose that then showed up in download mode (lowercase):
/// taken for units, under their own names, until the program ends.
static CHOSEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A unit found on USB MIDI, or a port the user may choose as one.
pub struct MidiUnit {
    /// As the system names it: "SMK-37 Elite", "FM-1", ...
    pub name: String,
    port: sys::Port,
}

/// Which unit a MIDI name is, if any: one of NAMES, or a port chosen before
/// (its own name).
fn unit_of(name: &str) -> Option<String> {
    let n = name.to_ascii_lowercase();
    NAMES
        .iter()
        .find(|(_, spellings)| spellings.iter().any(|k| n.contains(&k.to_ascii_lowercase())))
        .map(|(unit, _)| unit.to_string())
        .or_else(|| CHOSEN.lock().unwrap_or_else(|e| e.into_inner()).contains(&n).then_some(n))
}

fn known(name: &str) -> bool {
    unit_of(name).is_some()
}

/// Ports that are never a unit: the systems' own synthesizers and virtual
/// buses, and on Windows a device's other ports ("MIDIOUT2 (...)"), listed
/// with its first.
fn not_a_unit(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["microsoft gs wavetable", "iac driver", "network session", "midi through"].iter().any(|k| n.contains(k))
        || n.strip_prefix("midiout").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()) && r.contains(" ("))
}

/// The units on USB MIDI, each by its first port.
pub fn find_units() -> Vec<MidiUnit> {
    let all = sys::ports();
    let names: Vec<String> = all.iter().map(|(n, _)| n.clone()).collect();
    // Linux lists each sound card once, by its name: every card is a unit of its own
    let units: Vec<usize> = if cfg!(target_os = "linux") {
        (0..names.len()).filter(|&i| known(&names[i])).collect()
    } else {
        first_ports(&names)
    };
    all.into_iter()
        .enumerate()
        .filter(|(i, _)| units.contains(i))
        .map(|(_, (name, port))| MidiUnit { name, port })
        .collect()
}

/// The MIDI output ports not taken for a unit, which the user may choose as
/// one: a firmware that names its port otherwise.
pub fn other_ports() -> Vec<MidiUnit> {
    sys::ports()
        .into_iter()
        .filter(|(name, _)| !known(name) && !not_a_unit(name))
        .map(|(name, port)| MidiUnit { name, port })
        .collect()
}

/// The port the user named: the one called exactly that (letter case
/// aside), else, unless `exact`, the only one whose name contains it. Refused
/// when two ports are called the same: which device each is can't be told.
pub fn port_named(name: &str, exact: bool) -> Result<MidiUnit, String> {
    if name.trim().is_empty() {
        return Err("no MIDI port named: give its name".into());
    }
    let mut all: Vec<MidiUnit> = sys::ports().into_iter().map(|(name, port)| MidiUnit { name, port }).collect();
    let listed = |all: &[MidiUnit]| all.iter().map(|u| format!("\"{}\"", u.name)).collect::<Vec<_>>().join(", ");
    let (same, found) = named(&all.iter().map(|u| u.name.clone()).collect::<Vec<_>>(), name, exact);
    match found.as_slice() {
        [i] => Ok(all.swap_remove(*i)),
        [] if all.is_empty() => Err("no MIDI output port found".into()),
        [] if exact => Err(format!("the MIDI port \"{name}\" is no longer connected")),
        [] => Err(format!("no MIDI output port is called \"{name}\"; the ports: {}", listed(&all))),
        _ if !same.is_empty() => Err(format!("{} MIDI output ports are called \"{name}\": connect only the unit", found.len())),
        _ => Err(format!("more than one MIDI output port matches \"{name}\": give its whole name; the ports: {}", listed(&all))),
    }
}

/// Which of `names` are called exactly `name` (letter case aside), and which
/// match it: those, else, unless `exact`, the ones whose name contains it.
/// The name is compared as given, spaces included, as a port's name can begin
/// or end with one.
fn named(names: &[String], name: &str, exact: bool) -> (Vec<usize>, Vec<usize>) {
    let want = name.to_ascii_lowercase();
    let same: Vec<usize> = (0..names.len()).filter(|&i| names[i].to_ascii_lowercase() == want).collect();
    let found = if same.is_empty() && !exact {
        (0..names.len()).filter(|&i| names[i].to_ascii_lowercase().contains(&want)).collect()
    } else {
        same.clone()
    };
    (same, found)
}

/// Take this port for a unit from now on (it showed up in download mode when
/// sent the soft key).
pub fn remember(name: &str) {
    let n = name.to_ascii_lowercase();
    let mut chosen = CHOSEN.lock().unwrap_or_else(|e| e.into_inner());
    if !chosen.contains(&n) {
        chosen.push(n);
    }
}

impl MidiUnit {
    /// Send the soft key. The unit then leaves USB MIDI and comes back, a few
    /// seconds later, as the download-mode disk.
    pub fn soft_key(&self) -> Result<(), String> {
        sys::send(&self.port, &SOFT_KEY).map_err(|e| format!("cannot send to {} over USB MIDI: {e}", self.name))
    }
}

/// The first port of each unit among the system's MIDI output ports (by
/// name). A unit with several ports lists them under one name: the first is
/// its own ("... Private" on the SMK-37; Windows names the others
/// "MIDIOUT2 (...)", ...), and only that one answers the soft key.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn first_ports(names: &[String]) -> Vec<usize> {
    let mut chosen: Vec<(String, usize, u8)> = vec![];
    for (i, name) in names.iter().enumerate() {
        let Some(unit) = unit_of(name) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let rank = if lower.contains("private") {
            0
        } else if !lower.starts_with("midiout") {
            1
        } else {
            2
        };
        match chosen.iter_mut().find(|c| c.0 == unit) {
            Some(c) if rank < c.2 => *c = (unit, i, rank),
            Some(_) => {}
            None => chosen.push((unit, i, rank)),
        }
    }
    chosen.into_iter().map(|c| c.1).collect()
}

/// The USB sound cards in /proc/asound/cards: (number, name). The units are
/// USB devices: the computer's own sound and virtual MIDI are left out.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn asound_cards(text: &str) -> Vec<(u32, String)> {
    // " 3 [SMK37Elite     ]: USB-Audio - SMK-37 Elite"
    text.lines()
        .filter_map(|l| {
            let (num, rest) = l.trim_start().split_once(' ')?;
            let n = num.parse().ok()?;
            let (driver, name) = rest.split_once("]: ")?.1.split_once(" - ")?;
            (driver.trim() == "USB-Audio").then(|| (n, name.trim().to_string()))
        })
        .collect()
}

#[cfg(target_os = "linux")]
mod sys {
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;

    pub struct Port {
        card: i32,
        name: String,
    }

    /// The USB sound cards with MIDI, each by its first port.
    pub fn ports() -> Vec<(String, Port)> {
        let cards = std::fs::read_to_string("/proc/asound/cards").unwrap_or_default();
        super::asound_cards(&cards)
            .into_iter()
            .filter(|(n, _)| std::path::Path::new(&format!("/dev/snd/midiC{n}D0")).exists())
            .map(|(card, name)| (name.clone(), Port { card: card as i32, name }))
            .collect()
    }

    /// Through the ALSA sequencer, which shares the port with everything else
    /// using it (PipeWire's MIDI bridge, browsers, DAWs); the raw-MIDI device
    /// gives the port to one program at a time. Raw MIDI only without it.
    pub fn send(p: &Port, msg: &[u8]) -> Result<(), String> {
        match seq::send(p.card, &p.name, msg) {
            Err(seq::Error::Unavailable) => raw_send(p.card, msg),
            other => other.map_err(|e| e.to_string()),
        }
    }

    // _IOW('U', 0x42, int): which subdevice (port) this process's next open
    // of the card's raw-MIDI device gets, as `amidi -p hw:N,0,0` sets it
    const PREFER_SUBDEVICE: libc::c_ulong = 0x4004_5542;

    fn raw_send(card: i32, msg: &[u8]) -> Result<(), String> {
        let control = OpenOptions::new().read(true).write(true).open(format!("/dev/snd/controlC{card}"));
        if let Ok(c) = &control {
            let port: libc::c_int = 0;
            // SAFETY: an ioctl taking a pointer to an int, on an open control device
            unsafe { libc::ioctl(c.as_raw_fd(), PREFER_SUBDEVICE as _, &port) };
        }
        // non-blocking: a port another program holds is refused at once
        // (blocking, the open would wait until it lets go)
        let mut midi = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(format!("/dev/snd/midiC{card}D0"))
            .map_err(|e| match e.raw_os_error() {
                Some(libc::EBUSY) => "its MIDI port is in use by another program: close it and try again".to_string(),
                _ => e.to_string(),
            })?;
        midi.write_all(msg).map_err(|e| e.to_string())?;
        drop(control);
        Ok(())
    }

    /// The kernel's sequencer interface (/dev/snd/seq): the layouts and
    /// requests of <sound/asequencer.h>.
    pub(super) mod seq {
        use super::*;
        use std::mem::size_of;

        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Addr {
            client: u8,
            port: u8,
        }

        #[repr(C)]
        struct ClientInfo {
            client: i32,
            kind: i32,
            name: [u8; 64],
            filter: u32,
            multicast_filter: [u8; 8],
            event_filter: [u8; 32],
            num_ports: i32,
            event_lost: i32,
            card: i32,
            pid: i32,
            midi_version: u32,
            group_filter: u32,
            reserved: [u8; 48],
        }

        #[repr(C)]
        struct PortInfo {
            addr: Addr,
            name: [u8; 64],
            capability: u32,
            kind: u32,
            midi_channels: i32,
            midi_voices: i32,
            synth_voices: i32,
            read_use: i32,
            write_use: i32,
            kernel: *mut libc::c_void,
            flags: u32,
            time_queue: u8,
            direction: u8,
            ump_group: u8,
            reserved: [u8; 57],
        }

        #[repr(C)]
        struct Subscribe {
            sender: Addr,
            dest: Addr,
            voices: u32,
            flags: u32,
            queue: u8,
            pad: [u8; 3],
            reserved: [u8; 64],
        }

        const _: () = assert!(size_of::<ClientInfo>() == 188 && size_of::<PortInfo>() == if cfg!(target_pointer_width = "64") { 168 } else { 164 } && size_of::<Subscribe>() == 80);

        const fn ioc(dir: libc::c_ulong, nr: libc::c_ulong, size: usize) -> libc::c_ulong {
            (dir << 30) | ((size as libc::c_ulong) << 16) | (0x53 << 8) | nr
        }
        const W: libc::c_ulong = 1;
        const R: libc::c_ulong = 2;
        const CLIENT_ID: libc::c_ulong = ioc(R, 0x01, size_of::<libc::c_int>());
        const SET_CLIENT_INFO: libc::c_ulong = ioc(W, 0x11, size_of::<ClientInfo>());
        const CREATE_PORT: libc::c_ulong = ioc(R | W, 0x20, size_of::<PortInfo>());
        const SUBSCRIBE_PORT: libc::c_ulong = ioc(W, 0x30, size_of::<Subscribe>());
        const QUERY_NEXT_CLIENT: libc::c_ulong = ioc(R | W, 0x51, size_of::<ClientInfo>());
        const QUERY_NEXT_PORT: libc::c_ulong = ioc(R | W, 0x52, size_of::<PortInfo>());

        const KERNEL_CLIENT: i32 = 2;
        const CAP_READ: u32 = 1 << 0;
        const CAP_WRITE: u32 = 1 << 1;
        const CAP_SUBS_READ: u32 = 1 << 5;
        const CAP_SUBS_WRITE: u32 = 1 << 6;
        const TYPE_MIDI_GENERIC: u32 = 1 << 1;
        const TYPE_APPLICATION: u32 = 1 << 20;
        const EVENT_SYSEX: u8 = 130;
        const LENGTH_VARIABLE: u8 = 1 << 2;
        const QUEUE_DIRECT: u8 = 253;
        const SUBSCRIBERS: u8 = 254;

        pub enum Error {
            /// No sequencer, or no sequencer port for the card.
            Unavailable,
            Failed(String),
        }

        impl std::fmt::Display for Error {
            fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                match self {
                    Error::Unavailable => f.write_str("no ALSA sequencer port"),
                    Error::Failed(s) => f.write_str(s),
                }
            }
        }

        fn zeroed<T>() -> T {
            // SAFETY: plain C structs of integers, arrays and a null pointer
            unsafe { std::mem::zeroed() }
        }

        fn ioctl<T>(f: &File, request: libc::c_ulong, arg: &mut T) -> std::io::Result<()> {
            // SAFETY: arg is the struct the request is defined with
            match unsafe { libc::ioctl(f.as_raw_fd(), request as _, arg as *mut T) } {
                0.. => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        }

        fn text(b: &[u8]) -> String {
            String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).into_owned()
        }

        /// The first writable port of the card's kernel client: the unit's
        /// first MIDI port.
        fn unit_port(f: &File, card: i32, name: &str) -> Option<Addr> {
            let mut c: ClientInfo = zeroed();
            c.client = -1;
            while ioctl(f, QUERY_NEXT_CLIENT, &mut c).is_ok() {
                // (kernels before 4.6 report no card)
                if c.kind == KERNEL_CLIENT && (c.card == card || (c.card < 0 && text(&c.name) == name)) {
                    let mut p: PortInfo = zeroed();
                    p.addr = Addr { client: c.client as u8, port: 255 }; // the next after 255 is 0
                    while ioctl(f, QUERY_NEXT_PORT, &mut p).is_ok() {
                        if p.capability & (CAP_WRITE | CAP_SUBS_WRITE) == CAP_WRITE | CAP_SUBS_WRITE {
                            return Some(p.addr);
                        }
                    }
                }
            }
            None
        }

        fn open() -> Result<File, Error> {
            OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_CLOEXEC)
                .open("/dev/snd/seq")
                .map_err(|_| Error::Unavailable)
        }

        pub fn send(card: i32, name: &str, msg: &[u8]) -> Result<(), Error> {
            let f = open()?;
            let dest = unit_port(&f, card, name).ok_or(Error::Unavailable)?;
            send_to(&f, dest, msg)
        }

        /// Send msg to the sequencer port client:port (for the loopback test).
        #[cfg(test)]
        pub fn send_to_port(client: u8, port: u8, msg: &[u8]) -> Result<(), Error> {
            send_to(&open()?, Addr { client, port }, msg)
        }

        fn send_to(f: &File, dest: Addr, msg: &[u8]) -> Result<(), Error> {
            let failed = |what: &str, e: std::io::Error| Error::Failed(format!("{what}: {e}"));
            let mut me: libc::c_int = 0;
            ioctl(f, CLIENT_ID, &mut me).map_err(|e| failed("sequencer client", e))?;
            let mut info: ClientInfo = zeroed();
            info.client = me;
            info.name[..9].copy_from_slice(b"M-Flasher");
            let _ = ioctl(f, SET_CLIENT_INFO, &mut info); // only a name for others to see
            let mut port: PortInfo = zeroed();
            port.addr = Addr { client: me as u8, port: 0 };
            port.name[..9].copy_from_slice(b"M-Flasher");
            port.capability = CAP_READ | CAP_SUBS_READ;
            port.kind = TYPE_MIDI_GENERIC | TYPE_APPLICATION;
            ioctl(f, CREATE_PORT, &mut port).map_err(|e| failed("sequencer port", e))?;
            // subscribing opens the unit's port for output, or joins those
            // already sending to it
            let mut sub: Subscribe = zeroed();
            sub.sender = port.addr;
            sub.dest = dest;
            ioctl(f, SUBSCRIBE_PORT, &mut sub).map_err(|e| match e.raw_os_error() {
                Some(libc::EBUSY) => {
                    Error::Failed("its MIDI port is in use by another program: close it and try again".into())
                }
                _ => failed("connecting to its MIDI port", e),
            })?;
            // the event (struct snd_seq_event, 28 bytes) and its data after it
            let mut ev = vec![0u8; 28];
            ev[0] = EVENT_SYSEX;
            ev[1] = LENGTH_VARIABLE;
            ev[3] = QUEUE_DIRECT;
            ev[12] = me as u8;
            ev[13] = port.addr.port;
            ev[14] = SUBSCRIBERS;
            ev[16..20].copy_from_slice(&(msg.len() as u32).to_ne_bytes());
            ev.extend_from_slice(msg);
            (&*f).write_all(&ev).map_err(|e| failed("sending", e))?;
            // closing unsubscribes; the kernel sends what is left first
            Ok(())
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod sys {
    use midir::{MidiOutput, MidiOutputPort};

    pub struct Port(MidiOutputPort);

    /// CoreMIDI keeps the process's list of devices up to date through
    /// notifications on the run loop of the thread that first made a MIDI
    /// client: the window's scan thread, which runs no run loop. Without this,
    /// the list stays as it was at the first scan, and a unit connected later is
    /// never seen.
    #[cfg(target_os = "macos")]
    fn refresh() {
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            static kCFRunLoopDefaultMode: *const std::ffi::c_void;
            fn CFRunLoopRunInMode(mode: *const std::ffi::c_void, seconds: f64, after_one: u8) -> i32;
        }
        // SAFETY: runs this thread's run loop until nothing is pending; the
        // mode is CoreFoundation's own constant
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, 0) };
    }

    #[cfg(windows)]
    fn refresh() {}

    thread_local! {
        /// The client that lists the ports, kept by the thread that scans:
        /// a new one every scan is a new client registered with the system's
        /// MIDI service every second and a half.
        static LISTER: std::cell::RefCell<Option<MidiOutput>> = const { std::cell::RefCell::new(None) };
    }

    /// Every MIDI output port.
    pub fn ports() -> Vec<(String, Port)> {
        LISTER.with_borrow_mut(|lister| {
            if lister.is_none() {
                *lister = MidiOutput::new("M-Flasher").ok();
            }
            let Some(out) = lister.as_ref() else { return vec![] };
            refresh();
            out.ports().into_iter().map(|p| (out.port_name(&p).unwrap_or_default(), Port(p))).collect()
        })
    }

    pub fn send(p: &Port, msg: &[u8]) -> Result<(), String> {
        let out = MidiOutput::new("M-Flasher").map_err(|e| e.to_string())?;
        let mut conn = out.connect(&p.0, "soft key").map_err(|e| e.to_string())?;
        conn.send(msg).map_err(|e| e.to_string())?;
        conn.close();
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod sys {
    pub struct Port;
    pub fn ports() -> Vec<(String, Port)> {
        vec![]
    }
    pub fn send(_: &Port, _: &[u8]) -> Result<(), String> {
        Err("USB MIDI is not supported on this system".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn one_port_per_unit() {
        // Windows: the first port bears the device's name
        let w = names(&["Microsoft GS Wavetable Synth", "MIDIOUT2 (SMK-37 Elite)", "SMK-37 Elite", "MIDIOUT3 (SMK-37 Elite)"]);
        assert_eq!(first_ports(&w), vec![2]);
        // ALSA-style names: the Private port
        let l = names(&["SMK-37 Pro-Master", "SMK-37 Pro-Private", "SMK-37 Pro-MCP", "FM-1 MIDI 1"]);
        assert_eq!(first_ports(&l), vec![1, 3]);
        assert!(first_ports(&names(&["Launchpad", "MIDI Through Port-0"])).is_empty());
        // spelled without the dash, still one port per unit
        let d = names(&["SMK37 Elite", "MIDIOUT2 (SMK37 Elite)", "FM1_MONITOR", "MIDIMON FM-1"]);
        assert_eq!(first_ports(&d).len(), 2);
        // the Fame MiniFM, the FM-1 under another name
        let m = names(&["MIDIOUT2 (MiniFM Midi)", "MiniFM Midi"]);
        assert_eq!(first_ports(&m), vec![1]);
    }

    #[test]
    fn proc_asound_cards() {
        let t = " 0 [PCH            ]: HDA-Intel - HDA Intel PCH\n                      HDA Intel PCH at 0xf7f10000 irq 32\n \
                 3 [SMK37Elite     ]: USB-Audio - SMK-37 Elite\n                      M-VAVE SMK-37 Elite at usb-0000:00:14.0-2, full speed\n";
        assert_eq!(asound_cards(t), vec![(3, "SMK-37 Elite".to_string())], "USB cards only");
        assert!(known("SMK-37 Elite") && known("FM-1") && known("Felucca Update") && !known("HDA Intel PCH"));
        assert!(known("SMK37 Pro") && known("FM1_MONITOR") && known("MIDIMON FM-1"));
        assert!(known("MiniFM") && known("MiniFM Midi"));
    }

    /// On Linux with a sequencer: `aseqdump` (from alsa-utils) shows its port,
    /// then `MIDI_TEST_PORT=client:port cargo test --release -- --ignored
    /// sequencer_loopback`; aseqdump prints the system exclusive F0 22 24 35 7D F7.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn sequencer_loopback() {
        let port = std::env::var("MIDI_TEST_PORT").expect("MIDI_TEST_PORT=client:port");
        let (c, p) = port.split_once(':').expect("client:port");
        match sys::seq::send_to_port(c.parse().unwrap(), p.parse().unwrap(), &SOFT_KEY) {
            Ok(()) => {}
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn other_ports_leave_out_the_systems_own() {
        assert!(not_a_unit("Microsoft GS Wavetable Synth") && not_a_unit("IAC Driver Bus 1"));
        assert!(not_a_unit("Network Session 1") && not_a_unit("Midi Through Port-0"));
        assert!(not_a_unit("MIDIOUT2 (Caravel)") && !not_a_unit("Caravel") && !not_a_unit("MIDIOUT Box"));
    }

    #[test]
    fn a_port_chosen_and_seen_in_download_mode_is_a_unit() {
        assert!(!known("Some Firmware MIDI 1"));
        remember("Some Firmware MIDI 1");
        assert!(known("some firmware midi 1") && !known("Some Firmware MIDI 2"));
        // two chosen ports stay two units, each by its own name
        remember("Other Firmware");
        assert_eq!(first_ports(&names(&["Some Firmware MIDI 1", "Launchpad", "Other Firmware"])), vec![0, 2]);
    }

    #[test]
    fn a_port_is_named_by_something() {
        assert!(port_named("", false).is_err() && port_named("  ", true).is_err());
    }

    #[test]
    fn a_port_name_is_compared_as_given() {
        let p = names(&["Caravel ", "Caravel", "Caravel Pro"]);
        assert_eq!(named(&p, "Caravel ", true).1, vec![0], "the trailing space is part of the name");
        assert_eq!(named(&p, "caravel", true).1, vec![1]);
        assert!(named(&p, " Caravel", true).1.is_empty());
        assert!(named(&p, "Caravel P", true).1.is_empty(), "the window takes whole names only");
        assert_eq!(named(&p, "Pro", false).1, vec![2], "the command line takes a part of one");
    }

    #[test]
    fn soft_key_bytes() {
        assert_eq!(SOFT_KEY, [0xF0, 0x22, 0x24, 0x35, 0x7D, 0xF7]);
    }
}
