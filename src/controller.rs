//! The window's logic, apart from the drawing: finds the unit, connects, plans
//! the selected operation and writes it with progress per sector, in
//! background threads. Everything the window shows is in `Shared`, which the
//! window copies each frame; the threads change it and ask for a repaint.

use crate::boards::{BOARDS, CHIP_KEY, flash_text};
use crate::cli::default_backup_dir;
use crate::formats::{AppStatus, SECTOR};
use crate::jl::{Connection, Flash};
use crate::ops::{Error, Event, Plan, Session, bundled_bootloader};
use crate::scsi::{Device, ScsiError, find_devices};
use crate::sectormap::{Region, sector_map};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Unit = Session<Connection<Device>>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Waiting,
    Connecting,
    Ready,
    Working,
    Done,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Backup,
    Restore,
    Firmware,
    Bootloader,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BootSource {
    Open,
    Stock,
    File,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Change,
    Now,
    Written,
    Verified,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stage {
    Idle,
    Active,
    Done,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FileKind {
    Restore,
    Firmware,
    Stock,
    BootFile,
}

#[derive(Clone, PartialEq, Debug)]
pub enum PlanKind {
    Backup,
    Write,
    /// Something to choose first (the text says what).
    Need,
    Refused,
}

#[derive(Clone, Debug)]
pub struct PlanView {
    pub kind: PlanKind,
    pub title: String,
    pub count: usize,
    pub ranges: String,
    pub short: String,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub ready: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AlertKind {
    Done,
    Warning,
    Refused,
    Error,
}

#[derive(Clone, Debug)]
pub struct DeviceView {
    pub model: String,
    pub certain: bool,
    pub firmware: String,
    pub app: AppStatus,
    pub bootloader: String,
    pub flash: String,
    pub chip_key: String,
    pub chip_key_ok: bool,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub name: String,
    pub time: String,
    pub firmware: String,
}

/// Everything the window shows.
#[derive(Clone)]
pub struct Shared {
    pub phase: Phase,
    pub busy: bool,
    /// A file dialog is open (set by `snapshot`, from the picker's claim).
    pub picking: bool,
    pub multiple: bool,
    pub device: Option<DeviceView>,
    pub map: Vec<Region>,
    pub marks: HashMap<usize, Mark>,
    pub stage: [Stage; 4], // read, backup, write, verify
    pub pct: f32,
    pub cur: Option<usize>,
    pub plan: Option<PlanView>,
    pub alert: Option<(AlertKind, String)>,
    pub log: Vec<String>,
    pub backups: Vec<BackupInfo>,
    pub backup_dir: PathBuf,
    /// Last Save As destination for the completion message and Restore.
    pub manual_backup: Option<PathBuf>,
    /// Automatic backup checked before the last write attempt.
    pub recovery_name: Option<String>,
    pub open_version: String,
    // the user's choices
    pub mode: Mode,
    pub files: HashMap<&'static str, PathBuf>,
    /// Restore: the unit keeps its own bootloader.
    pub keep_boot: bool,
    pub boot_source: BootSource,
    /// A unit running normally, found on USB MIDI (its name), while none is in
    /// download mode: the soft key can switch it.
    pub midi: Option<String>,
    /// With no unit found, in download mode or on USB MIDI: the MIDI ports
    /// the user may choose as the unit's (a firmware that names its port
    /// otherwise).
    pub other_midi: Vec<String>,
    /// Recommend m-bootloader to the user (the unit has the stock bootloader):
    /// the key that opens its recovery menu.
    pub suggest_boot: Option<&'static str>,
}

fn file_key(k: FileKind) -> &'static str {
    match k {
        FileKind::Restore => "restore",
        FileKind::Firmware => "firmware",
        FileKind::Stock => "stock",
        FileKind::BootFile => "bootfile",
    }
}

impl Shared {
    pub fn manual_backup_name(&self) -> Option<String> {
        self.manual_backup.as_ref()?.file_name().map(|n| n.to_string_lossy().into_owned())
    }

    fn backup_stage(&self) -> Stage {
        let saved = if self.mode == Mode::Backup { self.manual_backup.is_some() } else { self.recovery_name.is_some() };
        if saved { Stage::Done } else { Stage::Idle }
    }

    pub fn file_path(&self, k: FileKind) -> Option<&Path> {
        self.files.get(file_key(k)).map(PathBuf::as_path)
    }

    pub fn file(&self, k: FileKind) -> Option<String> {
        self.file_path(k)?.file_name().map(|n| n.to_string_lossy().into_owned())
    }
}

#[derive(Clone)]
pub struct Controller {
    shared: Arc<Mutex<Shared>>,
    unit: Arc<Mutex<Option<Unit>>>,
    plan: Arc<Mutex<Option<Plan>>>,
    /// The unit M-Flasher had no rights to open (the system's dialog for
    /// administrator rights cancelled, Linux's udev rule missing), or on
    /// Windows could not open at all: not tried, nor asked about, again every
    /// scan, only once it is reconnected.
    declined: Arc<Mutex<Option<String>>>,
    /// The units m-bootloader was recommended for (unit ID, or path): once each.
    suggested: Arc<Mutex<Vec<String>>>,
    /// The unit that last failed to connect, and how many times in a row.
    failures: Arc<Mutex<(String, u32)>>,
    /// Linux: a unit is in download mode but the SCSI generic driver isn't
    /// loaded, and the window has said so (once, until it changes).
    sg_missing: Arc<AtomicBool>,
    /// Counts the user's choices (mode, files, options, model), and the count
    /// the plan was made from: a plan from older choices is never written.
    choices: Arc<AtomicU64>,
    planned: Arc<AtomicU64>,
    /// One while a file dialog is opening or open: no second picker or write.
    picking: Arc<AtomicU64>,
    ctx: egui::Context,
}

use eframe::egui;

/// Failed connections in a row before a unit is left alone until reconnected.
const CONNECT_TRIES: u32 = 3;

fn now() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

fn picker_directory(kind: FileKind, previous: Option<PathBuf>, backup_dir: PathBuf, home: Option<PathBuf>) -> Option<PathBuf> {
    previous.and_then(|p| p.parent().map(PathBuf::from)).filter(|p| p.is_dir())
        .or_else(|| (kind == FileKind::Restore).then_some(backup_dir).filter(|p| p.is_dir()))
        .or_else(|| home.as_ref().map(|p| p.join("Downloads")).filter(|p| p.is_dir()))
        .or(home)
}

impl Controller {
    pub fn new(ctx: egui::Context) -> Controller {
        let c = Self::idle(ctx);
        let open_version = c.snapshot().open_version;
        c.log(format!("M-Flasher {} started · m-bootloader {open_version} bundled", env!("CARGO_PKG_VERSION")));
        c.refresh_backups();
        let scanner = c.clone();
        std::thread::spawn(move || scanner.scan_loop());
        c
    }

    fn idle(ctx: egui::Context) -> Controller {
        let open_version = bundled_bootloader(BOARDS[1]).map(|(_, v)| v).unwrap_or_else(|_| "?".into());
        let backup_dir = default_backup_dir();
        Controller {
            shared: Arc::new(Mutex::new(Shared {
                phase: Phase::Waiting,
                busy: false,
                picking: false,
                multiple: false,
                device: None,
                map: vec![Region::Free; 256],
                marks: HashMap::new(),
                stage: [Stage::Idle; 4],
                pct: 0.0,
                cur: None,
                plan: None,
                alert: None,
                log: vec![],
                backups: vec![],
                backup_dir,
                manual_backup: None,
                recovery_name: None,
                open_version: open_version.clone(),
                mode: Mode::Firmware,
                files: HashMap::new(),
                keep_boot: false,
                boot_source: BootSource::Open,
                midi: None,
                other_midi: vec![],
                suggest_boot: None,
            })),
            unit: Arc::new(Mutex::new(None)),
            plan: Arc::new(Mutex::new(None)),
            declined: Arc::new(Mutex::new(None)),
            suggested: Arc::new(Mutex::new(vec![])),
            failures: Arc::new(Mutex::new((String::new(), 0))),
            sg_missing: Arc::new(AtomicBool::new(false)),
            choices: Arc::new(AtomicU64::new(0)),
            planned: Arc::new(AtomicU64::new(0)),
            picking: Arc::new(AtomicU64::new(0)),
            ctx,
        }
    }

    pub fn snapshot(&self) -> Shared {
        let s = self.shared.lock().unwrap();
        // Read under the lock the picker takes and gives back its claim under,
        // and planning is admitted under: the window never sees the claim given
        // back without the planning that was admitted before it.
        Shared { picking: self.picking.load(Ordering::SeqCst) != 0, ..s.clone() }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Shared) -> R) -> R {
        let r = f(&mut self.shared.lock().unwrap());
        self.ctx.request_repaint();
        r
    }

    pub fn log(&self, text: String) {
        self.with(|s| {
            s.log.push(format!("[{}] {text}", now()));
            let n = s.log.len();
            if n > 200 {
                s.log.drain(..n - 200);
            }
        });
    }

    /// Run f in a thread unless something is running; errors become alerts.
    fn work(&self, name: &'static str, f: impl FnOnce(&Controller) -> Result<(), Error> + Send + 'static) {
        self.work_if(name, |_| true, f);
    }

    /// As `work`, but only if `admit` agrees. It is asked with what the
    /// window shows locked, in the same step that marks the work as running:
    /// no choice can change between its answer and the start.
    fn work_if(&self, name: &'static str, admit: impl FnOnce(&Shared) -> bool,
               f: impl FnOnce(&Controller) -> Result<(), Error> + Send + 'static) {
        if !self.with(|s| !s.busy && admit(s) && { s.busy = true; true }) {
            return;
        }
        let c = self.clone();
        std::thread::spawn(move || {
            if let Err(e) = f(&c) {
                let (kind, text) = match &e {
                    Error::Refused(t) => (AlertKind::Refused, format!("Refused: {t}")),
                    Error::Usb(u) => (AlertKind::Error, format!("USB error during {name}: {u}")),
                    Error::Io(t) => (AlertKind::Error, t.clone()),
                };
                c.log(text.clone());
                c.with(|s| {
                    if matches!(s.phase, Phase::Working | Phase::Connecting) {
                        s.phase = if s.device.is_some() { Phase::Ready } else { Phase::Waiting };
                    }
                    s.alert = Some((kind, text));
                });
                if matches!(e, Error::Usb(_)) {
                    c.drop_unit();
                }
            }
            c.with(|s| s.busy = false);
            // a choice made while this ran was not planned (one thing runs at a time)
            if c.choices.load(Ordering::SeqCst) != c.planned.load(Ordering::SeqCst)
                && c.shared.lock().unwrap().phase == Phase::Ready {
                c.replan();
            }
        });
    }

    /// Changes the user's choices, and counts the change.
    fn choose<R>(&self, f: impl FnOnce(&mut Shared) -> R) -> R {
        self.with(|s| {
            self.choices.fetch_add(1, Ordering::SeqCst);
            f(s)
        })
    }

    // ---- connection ----

    fn scan_loop(&self) {
        loop {
            if !self.shared.lock().unwrap().busy {
                let devs = find_devices();
                let connected = self.unit.lock().unwrap().as_ref().map(|u| u.dev.path().to_string());
                let declined = {
                    let mut d = self.declined.lock().unwrap();
                    if d.as_ref().is_some_and(|p| !devs.iter().any(|x| &x.0 == p)) {
                        *d = None;
                    }
                    let mut f = self.failures.lock().unwrap();
                    if f.1 > 0 && !devs.iter().any(|x| x.0 == f.0) {
                        *f = (String::new(), 0);
                    }
                    d.clone()
                };
                match &connected {
                    Some(p) if !devs.iter().any(|d| &d.0 == p) => {
                        self.log("The unit is gone (unplugged or switched off)".into());
                        self.drop_unit();
                    }
                    None if devs.len() == 1 && declined.as_ref() != Some(&devs[0].0) => self.connect(devs[0].0.clone()),
                    _ => {}
                }
                self.check_sg_driver(connected.is_none() && devs.is_empty());
                let multiple = connected.is_none() && devs.len() > 1;
                if self.shared.lock().unwrap().multiple != multiple {
                    self.with(|s| s.multiple = multiple);
                }
                let midi = match (&connected, devs.is_empty()) {
                    (None, true) => crate::midi::find_units().into_iter().next().map(|u| u.name),
                    _ => None,
                };
                let others: Vec<String> = match (&connected, devs.is_empty(), &midi) {
                    (None, true, None) => crate::midi::other_ports().into_iter().map(|u| u.name).collect(),
                    _ => vec![],
                };
                // (a work may have started while the ports were listed: it has cleared them)
                let st = self.shared.lock().unwrap();
                let changed = !st.busy && (st.midi != midi || st.other_midi != others);
                drop(st);
                if changed {
                    self.with(|s| {
                        if !s.busy {
                            s.midi = midi;
                            s.other_midi = others;
                        }
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(1500));
        }
    }

    /// Linux: says once, while it lasts, that a unit is in download mode but
    /// can't be seen for want of the SCSI generic driver; the command line
    /// says it too.
    fn check_sg_driver(&self, none_found: bool) {
        let missing = none_found && crate::scsi::needs_sg_driver();
        if self.sg_missing.swap(missing, Ordering::SeqCst) == missing {
            return;
        }
        let text = format!("Refused: {}", crate::scsi::SG_DRIVER);
        if missing {
            self.log(text.clone());
            self.with(|s| s.alert = Some((AlertKind::Refused, text)));
        } else {
            self.with(|s| {
                if s.alert.as_ref().is_some_and(|(_, t)| *t == text) {
                    s.alert = None;
                }
            });
        }
    }

    /// Switch the unit found on USB MIDI to download mode (the soft key); the
    /// scan then finds and connects it.
    pub fn enter_download_mode(&self) {
        self.work("switching to download mode", |c| {
            let mut units = crate::midi::find_units();
            let unit = match units.len() {
                0 => return Err(Error::Refused("the unit is no longer on USB MIDI".into())),
                1 => units.remove(0),
                _ => return Err(Error::Refused("more than one unit on USB MIDI: connect only one".into())),
            };
            c.soft_key(unit, false)
        });
    }

    /// Send the soft key to a MIDI port the user chose as the unit's (its
    /// name isn't recognised). Only the unit showing up in download mode says
    /// that it was one: the port is then taken for a unit until M-Flasher closes.
    pub fn enter_download_mode_by(&self, port: String) {
        self.work("switching to download mode", move |c| {
            let unit = crate::midi::port_named(&port, true).map_err(Error::Refused)?;
            c.log(format!("The MIDI port \"{}\" was chosen as the unit's", unit.name));
            c.soft_key(unit, true)
        });
    }

    /// Send the soft key and wait up to 20 s for the unit in download mode.
    fn soft_key(&self, unit: crate::midi::MidiUnit, chosen: bool) -> Result<(), Error> {
        // (only a device that shows up after the message is this unit: one already in download mode is another)
        let before = find_devices();
        unit.soft_key().map_err(Error::Io)?;
        self.log(format!("Sent the {} the download-mode message over USB MIDI; waiting for it", unit.name));
        self.with(|s| {
            s.midi = None;
            s.other_midi.clear();
        });
        // (the scan is paused while this runs: it connects once we return)
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(500));
            if find_devices().iter().any(|d| !before.contains(d)) {
                if chosen {
                    crate::midi::remember(&unit.name);
                }
                return Ok(());
            }
            // back, but not to be seen without the driver
            if crate::scsi::needs_sg_driver() {
                self.sg_missing.store(true, Ordering::SeqCst);
                return Err(Error::Refused(crate::scsi::SG_DRIVER.into()));
            }
        }
        Err(Error::Refused(if chosen {
            format!("nothing came back in download mode within 20 s of sending \"{}\" the message: it may not be \
                     the unit, or its firmware may not know the message; use the unit's keys instead", unit.name)
        } else {
            format!("the {} did not come back in download mode within 20 s: its firmware may not know the message; \
                     use its keys instead", unit.name)
        }))
    }

    fn drop_unit(&self) {
        *self.unit.lock().unwrap() = None;
        *self.plan.lock().unwrap() = None;
        self.with(|s| {
            s.device = None;
            s.phase = Phase::Waiting;
            s.plan = None;
            s.marks.clear();
            s.map = vec![Region::Free; 256];
            s.stage = [Stage::Idle; 4];
            s.pct = 0.0;
            s.manual_backup = None;
            s.recovery_name = None;
            s.suggest_boot = None;
        });
    }

    /// Connects; a unit that fails to three times in a row is left alone until
    /// it is reconnected, rather than tried (its loader started, its flash
    /// read) every scan for as long as it stays plugged in.
    fn connect(&self, path: String) {
        self.work("connecting", move |c| {
            let r = c.connect_now(&path);
            let mut f = c.failures.lock().unwrap();
            match &r {
                Ok(()) => *f = (String::new(), 0),
                Err(_) => {
                    *f = if f.0 == path { (path.clone(), f.1 + 1) } else { (path.clone(), 1) };
                    if f.1 >= CONNECT_TRIES && c.declined.lock().unwrap().as_ref() != Some(&path) {
                        *c.declined.lock().unwrap() = Some(path.clone());
                        c.log(format!("Connecting failed {CONNECT_TRIES} times: not trying again until the unit is reconnected"));
                    }
                }
            }
            r
        });
    }

    fn connect_now(&self, path: &str) -> Result<(), Error> {
        let c = self;
        let path = path.to_string();
        c.with(|s| {
            s.phase = Phase::Connecting;
            s.stage = [Stage::Active, Stage::Idle, Stage::Idle, Stage::Idle];
            s.pct = 0.0;
            s.marks.clear();
        });
        c.log(format!("Unit found in download mode: {path}"));
        let mut log = |m: String| c.log(m);
        let dev = Device::open(&path).inspect_err(|e| {
            // Windows: any failure may have come after the system's dialog
            // (the helper not starting), which every scan would show again
            if cfg!(windows) || matches!(e, ScsiError::NeedsAdmin(_)) {
                *c.declined.lock().unwrap() = Some(path.clone());
            }
        })?;
        // an earlier failure to connect (rights refused, say) is over now
        c.with(|s| {
            if s.alert.as_ref().is_some_and(|(_, t)| t.starts_with("USB error during connecting")) {
                s.alert = None;
            }
        });
        let conn = Connection::start(&path, dev, &mut log)?;
        let backup_dir = c.shared.lock().unwrap().backup_dir.clone();
        let unit = Session::open(conn, backup_dir, &mut log, &mut |d, t| c.with(|s| s.pct = d as f32 / t as f32));
        let unit = match unit {
            Ok(u) => u,
            Err(e) => {
                c.with(|s| {
                    s.phase = Phase::Waiting;
                    s.stage[0] = Stage::Idle;
                });
                return Err(e);
            }
        };
        let view = device_view(&unit);
        c.log(format!("{} · {} · bootloader {} · flash read and checked", view.model, view.firmware, view.bootloader));
        c.log(format!("Loader: {}{}", unit.dev.loader(),
            unit.unit_id.as_ref().map(|u| format!(" · unit ID {u}")).unwrap_or_default()));
        let (n, last) = unit.dev.retries();
        if n > 0 {
            c.log(format!("{n} USB transfers had to be sent again (last: {last}): check the cable and port"));
        }
        if !view.certain {
            c.log("The model is not certain: check it under DEVICE INFO before writing".into());
        }
        let map = sector_map(&unit.flash, unit.dev.chip_key(), unit.board());
        let suggest = unit.bootloader_suggestion().filter(|_| {
            let id = unit.unit_id.clone().unwrap_or_else(|| path.clone());
            let mut asked = c.suggested.lock().unwrap();
            !asked.contains(&id) && { asked.push(id); true }
        });
        let mut unit = unit;
        unit.show_on_unit();
        *c.unit.lock().unwrap() = Some(unit);
        c.with(|s| {
            s.device = Some(view);
            s.map = map;
            s.phase = Phase::Ready;
            s.stage[0] = Stage::Done;
            s.pct = 0.0;
            s.suggest_boot = suggest;
        });
        c.replan_now();
        Ok(())
    }

    // ---- planning ----

    fn replan_now(&self) {
        let (mode, files, keep_boot, src) = {
            let s = self.shared.lock().unwrap();
            // (choices change under this lock)
            self.planned.store(self.choices.load(Ordering::SeqCst), Ordering::SeqCst);
            (s.mode, s.files.clone(), s.keep_boot, s.boot_source)
        };
        let guard = self.unit.lock().unwrap();
        let Some(unit) = guard.as_ref() else { return };
        let need = |c: &Controller, what: &str| {
            *c.plan.lock().unwrap() = None;
            c.with(|s| {
                s.marks.clear();
                s.plan = Some(PlanView { kind: PlanKind::Need, title: what.into(), count: 0, ranges: String::new(),
                                         short: String::new(), notes: vec![], warnings: vec![], ready: false });
            });
        };
        let read = |k: &str| -> Option<Result<Vec<u8>, Error>> {
            files.get(k).map(|p| std::fs::read(p).map_err(|e| Error::Io(format!("cannot read {}: {e}", p.display()))))
        };
        let result = match mode {
            Mode::Backup => {
                *self.plan.lock().unwrap() = None;
                self.with(|s| {
                    s.marks.clear();
                    s.plan = Some(PlanView { kind: PlanKind::Backup, title: "Save a full backup".into(), count: 0,
                        ranges: "0x00000-0xFFFFF".into(), short: String::new(),
                        notes: vec!["Choose a name and folder for all 256 sectors (1 MiB). Nothing is written to the unit.".into()],
                        warnings: vec![], ready: true });
                });
                return;
            }
            Mode::Restore => match read("restore") {
                None => return need(self, "Choose a backup file"),
                Some(d) => {
                    let id = files.get("restore").and_then(|p| crate::ops::backup_unit_id(p));
                    d.and_then(|d| {
                        crate::ops::check_backup_file(&files["restore"], &d)?;
                        unit.plan_restore(&d, id.as_deref(), keep_boot)
                    })
                }
            },
            Mode::Firmware => match read("firmware") {
                None => return need(self, "Choose a firmware package (.fwsc)"),
                Some(d) => d.and_then(|d| unit.plan_firmware(&d)),
            },
            Mode::Bootloader => match src {
                BootSource::Open => unit.plan_bootloader(None, None),
                BootSource::Stock => match read("stock") {
                    None => return need(self, "Choose an official package (.fwsc) for its stock bootloader"),
                    Some(d) => d.and_then(|d| unit.plan_bootloader(None, Some(&d))),
                },
                BootSource::File => match read("bootfile") {
                    None => return need(self, "Choose a bootloader file (uboot.boot)"),
                    Some(d) => d.and_then(|d| unit.plan_bootloader(Some(&d), None)),
                },
            },
        };
        drop(guard);
        match result {
            Ok(plan) => {
                let runs = plan.runs();
                let ranges = runs.iter().map(|(a, b)| format!("0x{a:05X}-0x{:05X}", b - 1)).collect::<Vec<_>>().join(", ");
                let short = match (runs.first(), runs.last()) {
                    (Some(f), Some(l)) => format!("0x{:05X}-0x{:05X}{}", f.0, l.1 - 1,
                        if runs.len() > 1 { format!(" IN {} RUNS", runs.len()) } else { String::new() }),
                    _ => "–".into(),
                };
                let view = PlanView { kind: PlanKind::Write, title: plan.title.clone(), count: plan.sectors.len(),
                    ranges, short, notes: plan.notes.clone(), warnings: plan.warnings.clone(), ready: !plan.sectors.is_empty() };
                let marks = plan.sectors.iter().map(|a| (a / SECTOR, Mark::Change)).collect();
                if !plan.sectors.is_empty() {
                    self.log(format!("Plan: {} · {} sectors · {}", plan.title, plan.sectors.len(), view.short));
                }
                *self.plan.lock().unwrap() = Some(plan);
                self.with(|s| {
                    s.marks = marks;
                    s.plan = Some(view);
                });
            }
            Err(e) => {
                *self.plan.lock().unwrap() = None;
                let text = e.to_string();
                self.log(format!("Refused: {text}"));
                self.with(|s| {
                    s.marks.clear();
                    s.plan = Some(PlanView { kind: PlanKind::Refused, title: text.clone(), count: 0, ranges: String::new(),
                                             short: String::new(), notes: vec![], warnings: vec![], ready: false });
                    s.alert = Some((AlertKind::Refused, text));
                });
            }
        }
    }

    fn replan(&self) {
        if self.unit.lock().map(|u| u.is_some()).unwrap_or(false) {
            self.work("planning", |c| {
                c.with(|s| {
                    if s.phase == Phase::Done { s.phase = Phase::Ready; }
                    s.stage[1] = s.backup_stage();
                });
                c.replan_now();
                Ok(())
            });
        }
    }

    // ---- the window's actions ----

    pub fn select_mode(&self, m: Mode) {
        if !self.choose(|s| { let ok = !s.busy; if ok { s.mode = m; } ok }) {
            return;
        }
        self.replan();
    }

    /// The answer to the m-bootloader recommendation: yes chooses installing
    /// it, to be reviewed as any write. Whether it was taken: a yes while the
    /// connection is still being planned leaves the question up, to be answered again.
    pub fn answer_boot_suggestion(&self, install: bool) -> bool {
        let taken = self.choose(|s| {
            if install && s.busy {
                return false;
            }
            s.suggest_boot = None;
            if install {
                s.mode = Mode::Bootloader;
                s.boot_source = BootSource::Open;
            }
            true
        });
        if taken && install {
            self.replan();
        }
        taken
    }

    pub fn set_keep_boot(&self, v: bool) {
        self.choose(|s| s.keep_boot = v);
        self.replan();
    }

    pub fn set_boot_source(&self, v: BootSource) {
        self.choose(|s| s.boot_source = v);
        self.replan();
    }

    pub fn set_model(&self, key: &str) {
        if let Some(b) = BOARDS.iter().copied().find(|b| b.key == key) {
            if let Some(u) = self.unit.lock().unwrap().as_mut() {
                u.board_override = Some(b);
                u.show_on_unit();
                let view = device_view(u);
                let map = sector_map(&u.flash, u.dev.chip_key(), u.board());
                self.choose(|s| {
                    s.device = Some(view);
                    s.map = map;
                });
            }
            self.log(format!("Model set to {}", b.name));
            self.replan();
        }
    }

    #[cfg(test)]
    fn picking(&self) -> bool {
        self.picking.load(Ordering::SeqCst) != 0
    }

    /// Opens an owned file dialog in a thread; the choice is planned when it returns.
    pub fn choose_file(&self, kind: FileKind, dialog: rfd::FileDialog) {
        self.pick_file_with(kind, dialog, |d| d.pick_file());
    }

    fn pick_file_with(&self, kind: FileKind, dialog: rfd::FileDialog,
                      pick: impl FnOnce(rfd::FileDialog) -> Option<PathBuf> + Send + 'static) {
        let c = self.clone();
        // Claim before spawning, under the lock used to admit writes. Rapid
        // clicks cannot queue more dialogs, including while the shell is loading.
        let choice = self.with(|s| {
            if s.busy || self.picking.swap(1, Ordering::SeqCst) != 0 {
                return None;
            }
            Some((s.files.get(file_key(kind)).cloned(), s.backup_dir.clone()))
        });
        let Some((previous, backup_dir)) = choice else { return };
        std::thread::spawn(move || {
            let mut claim = PickerClaim(Some(c.clone()));
            // Don't leave the shell to reopen its recent location (which can
            // be an unavailable removable drive or network share). Remember
            // our own selection, otherwise start in a useful existing folder.
            // All filesystem checks stay off the UI thread.
            let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
            let dir = picker_directory(kind, previous, backup_dir, home);
            let d = if let Some(dir) = dir { dialog.set_directory(dir) } else { dialog };
            let d = match kind {
                FileKind::Restore => d.set_title("Choose a backup").add_filter("Flash backups", &["bin"]),
                FileKind::Firmware => d.set_title("Choose a firmware package").add_filter("Firmware packages", &["fwsc"]),
                FileKind::Stock => d.set_title("Choose an official package (its stock bootloader is used)").add_filter("Firmware packages", &["fwsc"]),
                FileKind::BootFile => d.set_title("Choose a bootloader file").add_filter("Bootloaders", &["boot"]),
            };
            let picked = pick(d.add_filter("All files", &["*"]));
            if let Some(p) = &picked {
                c.log(format!("{} chosen", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            }
            let chosen = picked.is_some();
            c.with(|s| {
                if let Some(p) = picked {
                    c.choices.fetch_add(1, Ordering::SeqCst);
                    s.files.insert(file_key(kind), p);
                }
            });
            // Planning is admitted (busy) before the claim is given back, so the
            // window never shows the chooser enabled between the two: its focus
            // returns after the planning, not before it and then lost to it. (A
            // write can't be confirmed in between either: the claim, then busy,
            // or a choice newer than the plan, refuses it.)
            if chosen {
                c.replan();
            }
            c.with(|_| {
                claim.0 = None;
                c.picking.fetch_sub(1, Ordering::SeqCst);
            });
        });
    }

    pub fn pick_backup(&self, path: PathBuf) {
        self.choose(|s| {
            s.files.insert("restore", path);
            s.mode = Mode::Restore;
        });
        self.replan();
    }

    pub fn save_backup(&self, dialog: rfd::FileDialog) {
        self.save_backup_with(move |c| {
            let (dir, stem) = {
                let g = c.unit.lock().unwrap();
                let u = g.as_ref().ok_or_else(|| Error::Refused("no unit connected".into()))?;
                (u.backup_dir.clone(), u.backup_stem())
            };
            let mut dialog = dialog.set_title("Save full backup")
                .add_filter("Flash backups", &["bin"]).set_file_name(format!("{stem}.bin"));
            // A missing or unwritable default must not prevent choosing another folder.
            if crate::ops::create_dirs(&dir).is_ok() {
                dialog = dialog.set_directory(dir);
            }
            Ok(dialog.save_file())
        });
    }

    fn save_backup_with(&self, pick: impl FnOnce(&Controller) -> Result<Option<PathBuf>, Error> + Send + 'static) {
        // Keep this session busy through Save As. The scanner cannot replace
        // the unit behind the dialog, and no lock is held while the user types.
        let admit = |s: &Shared| s.mode == Mode::Backup && s.phase == Phase::Ready
            && self.picking.swap(1, Ordering::SeqCst) == 0;
        self.work_if("backup", admit, move |c| {
            let claim = PickerClaim(Some(c.clone()));
            // Return through work_if even if the native picker unwinds, so
            // both the picker claim and the session's busy flag are released.
            let picked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pick(c)))
                .map_err(|_| Error::Io("The backup dialog failed to open.".into()))??;
            drop(claim);
            let Some(path) = picked else { return Ok(()) };
            let g = c.unit.lock().unwrap();
            let u = g.as_ref().ok_or_else(|| Error::Refused("no unit connected".into()))?;
            c.with(|s| {
                s.phase = Phase::Working;
                s.stage[1] = Stage::Active;
            });
            let path = u.save_backup_as(path).inspect_err(|_| {
                c.with(|s| s.stage[1] = s.backup_stage());
            })?;
            drop(g);
            c.log(format!("Backup saved: {}", path.display()));
            c.with(|s| s.manual_backup = Some(path.clone()));
            c.refresh_backups();
            c.with(|s| {
                s.phase = Phase::Done;
                s.stage[1] = Stage::Done;
                s.alert = Some((AlertKind::Done, format!("Backup saved:\n{}", path.display())));
            });
            Ok(())
        });
    }

    /// Write the reviewed plan.
    pub fn confirm(&self) {
        // not a plan made before the latest choice: that one is planned first,
        // for the user to review
        // (Checked as the write is admitted: choices change with the same lock
        // held, so none slips in between, and once it runs nothing is planned.)
        let (mut stale, mut picking) = (false, false);
        let fresh = |_: &Shared| {
            // a file dialog still open may change the choice: it is closed first
            picking = self.picking.load(Ordering::SeqCst) != 0;
            stale = self.choices.load(Ordering::SeqCst) != self.planned.load(Ordering::SeqCst);
            !picking && !stale
        };
        self.work_if("writing", fresh, move |c| {
            let Some(plan) = c.plan.lock().unwrap().clone().filter(|p| !p.sectors.is_empty()) else { return Ok(()) };
            let total = plan.sectors.len();
            c.with(|s| {
                s.phase = Phase::Working;
                s.alert = None;
                s.stage = [Stage::Done, s.backup_stage(), Stage::Idle, Stage::Idle];
                s.pct = 0.0;
                s.cur = None;
            });
            let mut run = 0usize;
            let mut erase_started = false;
            let mut event = |e: Event| {
                c.with(|s| {
                    match e {
                        Event::Backup => {
                            s.recovery_name = None;
                            s.stage[1] = Stage::Active;
                        }
                        Event::Erase(a) => {
                            erase_started = true;
                            s.stage[1] = Stage::Done;
                            s.stage[2] = Stage::Active;
                            s.stage[3] = Stage::Idle;
                            run = a / SECTOR;
                            s.marks.insert(run, Mark::Now);
                            s.cur = Some(a);
                        }
                        Event::Write(a) => {
                            for sec in run..a / SECTOR {
                                if matches!(s.marks.get(&sec), Some(Mark::Change | Mark::Now)) {
                                    s.marks.insert(sec, Mark::Written);
                                }
                            }
                            if s.marks.get(&(a / SECTOR)) == Some(&Mark::Change) {
                                s.marks.insert(a / SECTOR, Mark::Now);
                            }
                            s.cur = Some(a);
                        }
                        Event::Verify(a) => {
                            s.stage[3] = Stage::Active;
                            for sec in run..a / SECTOR {
                                s.marks.insert(sec, Mark::Verified);
                            }
                            s.cur = Some(a);
                        }
                    }
                    let n = if matches!(e, Event::Verify(_)) {
                        s.marks.values().filter(|m| **m == Mark::Verified).count()
                    } else {
                        s.marks.values().filter(|m| matches!(m, Mark::Written | Mark::Verified)).count()
                    };
                    s.pct = n as f32 / total as f32;
                });
            };
            let mut log_lines = vec![];
            let result = {
                let mut g = c.unit.lock().unwrap();
                let u = g.as_mut().ok_or_else(|| Error::Refused("no unit connected".into()))?;
                let r = u.apply(&plan, &mut event, &mut |m| log_lines.push(m));
                let view = device_view(u);
                let map = sector_map(&u.flash, u.dev.chip_key(), u.board());
                c.with(|s| {
                    // A failed replacement retains the previous recovery path
                    // for retry, but that pair has not been verified this time.
                    if erase_started {
                        s.recovery_name = u.recovery_path().and_then(Path::file_name)
                            .map(|n| n.to_string_lossy().into_owned());
                    } else {
                        s.stage[1] = Stage::Idle;
                    }
                    s.device = Some(view);
                    s.map = map;
                });
                r
            };
            for m in log_lines {
                c.log(m);
            }
            c.log_retries();
            if result.is_err() && !erase_started {
                c.log("The recovery backup could not be saved. No sectors were erased in this attempt.".into());
            } else if result.is_err() {
                c.log("Check that you can access the backup. Choose the same operation again to finish writing \
                       the remaining sectors.".into());
            }
            c.refresh_backups();
            result?;
            c.with(|s| {
                s.phase = Phase::Done;
                s.stage = [Stage::Done; 4];
                s.pct = 1.0;
                s.cur = None;
                s.marks = plan.sectors.iter().map(|a| (a / SECTOR, Mark::Verified)).collect();
                if let Some(p) = s.plan.as_mut() {
                    p.ready = false;
                }
                s.alert = Some(if s.device.as_ref().is_some_and(|d| d.app == AppStatus::Unverified) {
                    (AlertKind::Warning, format!("{total} sectors verified in this operation. An earlier write is still \
                        incomplete. Keep the unit on and retry that write or restore the recovery backup."))
                } else {
                    (AlertKind::Done, format!("{total} sectors written, read back and verified. Unplug the unit \
                        and switch it off and on to start it, or choose another operation."))
                });
            });
            *c.plan.lock().unwrap() = None;
            Ok(())
        });
        if picking {
            self.log("A file is still being chosen: close its window first, nothing written".into());
        } else if stale {
            self.log("The choices changed after this plan was made: planning again, nothing written".into());
            self.replan();
        }
    }

    /// Log how many USB transfers were sent again (they hint at a poor cable or port).
    fn log_retries(&self) {
        let r = self.unit.lock().unwrap().as_ref().map(|u| u.dev.retries());
        if let Some((n, last)) = r {
            if n > 0 {
                self.log(format!("{n} USB transfers had to be sent again so far (last: {last}): check the cable and port"));
            }
        }
    }

    pub fn dismiss(&self) {
        let done = self.with(|s| {
            s.alert = None;
            let done = s.phase == Phase::Done;
            if done {
                s.stage[2] = Stage::Idle;
                s.stage[3] = Stage::Idle;
                s.pct = 0.0;
            }
            done
        });
        if done {
            self.replan();
        }
    }

    pub fn clear_log(&self) {
        self.with(|s| s.log.clear());
    }

    pub fn open_backups(&self) {
        let dir = self.shared.lock().unwrap().backup_dir.clone();
        let _ = crate::ops::create_dirs(&dir);
        shell_open(dir.as_os_str());
    }

    /// A web page, in the user's browser.
    pub fn open_link(&self, url: &str) {
        shell_open(std::ffi::OsStr::new(url));
    }

    fn refresh_backups(&self) {
        let (dir, saved) = {
            let s = self.shared.lock().unwrap();
            (s.backup_dir.clone(), s.manual_backup.clone())
        };
        let list = recent_backups(&dir, saved, 6);
        self.with(|s| s.backups = list);
    }
}

/// A folder or a web page, in the file manager or the browser. Through the
/// shell, not by running "explorer": Windows would look for that next to this
/// executable first, and start what it finds as administrator. On its own
/// thread, as the shell can take a while, and it wants COM there.
#[cfg(windows)]
fn shell_open(target: &std::ffi::OsStr) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    const SW_SHOWNORMAL: i32 = 1;
    let target: Vec<u16> = target.encode_wide().chain(std::iter::once(0)).collect();
    std::thread::spawn(move || {
        let open: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: both are valid NUL-terminated strings; the rest may be null.
        unsafe {
            let com = CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            ShellExecuteW(std::ptr::null_mut(), open.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
            if com >= 0 {
                CoUninitialize();
            }
        }
    });
}

#[cfg(not(windows))]
fn shell_open(target: &std::ffi::OsStr) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut cmd = match std::env::var("SUDO_USER") {
        // run with sudo: the file manager or browser opens as the user, not as root
        Ok(user) => {
            let mut c = std::process::Command::new("sudo");
            c.args(["-u", &user, opener]);
            c
        }
        _ => std::process::Command::new(opener),
    };
    let _ = cmd.arg(target).spawn();
}

fn device_view(u: &Unit) -> DeviceView {
    let a = &u.analysis;
    let model = u.board_override.map(|b| b.name.to_string()).unwrap_or_else(|| a.model_text());
    DeviceView {
        model,
        certain: a.certain || u.board_override.is_some(),
        firmware: a.firmware_text.clone(),
        app: a.app_status,
        // the model is shown next to it: no need for the build's board
        bootloader: match a.bootloader {
            crate::boards::BootKind::Open => a.bootloader_text.split(" (").next().unwrap_or_default().to_string(),
            _ => a.bootloader_text.clone(),
        },
        flash: flash_text(u.dev.flash_id()),
        chip_key: format!("0x{:04X}", u.dev.chip_key()),
        chip_key_ok: u.dev.chip_key() == CHIP_KEY,
        evidence: a.evidence.iter().map(|e| e.2.clone()).collect(),
    }
}

fn recent_backups(dir: &Path, saved: Option<PathBuf>, n: usize) -> Vec<BackupInfo> {
    let mut v = vec![];
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("bin"))
                && let Ok(time) = entry.metadata().and_then(|m| m.modified()) {
                v.push((time, path));
            }
        }
    }
    v.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    // Restore only shows two rows. A removable drive's clock may be behind,
    // so put this session's custom destination first regardless of its time.
    if let Some(path) = saved.filter(|p| p.parent() != Some(dir))
        && let Ok(time) = path.metadata().and_then(|m| m.modified()) {
        v.insert(0, (time, path));
    }
    v.into_iter().take(n).map(|(t, p)| {
        let json = std::fs::read_to_string(p.with_extension("json")).unwrap_or_default();
        let firmware = json.split("\"firmware\": \"").nth(1).and_then(|r| r.split('"').next()).unwrap_or("").to_string();
        let time: chrono::DateTime<chrono::Local> = t.into();
        BackupInfo { name: p.file_name().unwrap().to_string_lossy().into_owned(), path: p,
                     time: time.format("%Y-%m-%d %H:%M").to_string(), firmware }
    }).collect()
}

/// The picker's claim, given back if its thread ends without giving it back
/// itself (a panic in the file dialog): the window's controls would otherwise
/// stay disabled until M-Flasher is restarted. (Only where panics unwind:
/// release builds abort on a panic, so there a failing file dialog ends M-Flasher.)
struct PickerClaim(Option<Controller>);

impl Drop for PickerClaim {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() {
            c.picking.fetch_sub(1, Ordering::SeqCst);
            c.ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod picker_tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn missing_previous_restore_folder_falls_back_to_backups() {
        let root = std::env::temp_dir().join(format!("m-flasher-picker-{}", std::process::id()));
        let backups = root.join("backups");
        let downloads = root.join("Downloads");
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let directory = |kind, previous| picker_directory(kind, Some(previous), backups.clone(), Some(root.clone()));
        assert_eq!(directory(FileKind::Restore, root.join("removed-drive/old.bin")), Some(backups.clone()));
        assert_eq!(directory(FileKind::Restore, downloads.join("old.bin")), Some(downloads.clone()));
        assert_eq!(directory(FileKind::Firmware, root.join("removed-drive/old.fwsc")), Some(downloads));
        std::fs::remove_dir_all(root).unwrap();
    }

    fn wait_closed(c: &Controller) {
        let start = std::time::Instant::now();
        while c.picking() || c.snapshot().busy {
            assert!(start.elapsed() < Duration::from_secs(5), "picker did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn backup_progress_distinguishes_manual_exports_from_recovery() {
        let c = Controller::idle(egui::Context::default());
        let mut s = c.snapshot();
        s.mode = Mode::Backup;
        s.manual_backup = Some(PathBuf::from("export.bin"));
        assert_eq!(s.backup_stage(), Stage::Done);
        s.mode = Mode::Firmware;
        assert_eq!(s.backup_stage(), Stage::Idle);
        s.recovery_name = Some("original.bin".into());
        assert_eq!(s.backup_stage(), Stage::Done);
        assert_eq!(s.manual_backup_name().as_deref(), Some("export.bin"));
        s.manual_backup = None;
        s.mode = Mode::Backup;
        assert_eq!(s.backup_stage(), Stage::Idle);
    }

    #[test]
    fn cancelling_save_as_keeps_the_session_and_releases_the_picker() {
        let c = Controller::idle(egui::Context::default());
        c.with(|s| {
            s.mode = Mode::Backup;
            s.phase = Phase::Ready;
            s.manual_backup = Some(PathBuf::from("earlier.bin"));
            s.stage[1] = Stage::Done;
        });
        let (opened, wait) = mpsc::channel();
        let (cancel, close) = mpsc::channel();
        c.save_backup_with(move |_| {
            opened.send(()).unwrap();
            close.recv().unwrap();
            Ok(None)
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(c.snapshot().picking && c.snapshot().busy);
        let (duplicate, rx) = mpsc::channel();
        c.save_backup_with(move |_| {
            let _ = duplicate.send(());
            Ok(None)
        });
        assert!(matches!(rx.recv_timeout(Duration::from_secs(1)), Err(mpsc::RecvTimeoutError::Disconnected)));
        cancel.send(()).unwrap();
        wait_closed(&c);
        let s = c.snapshot();
        assert!(!s.picking && s.alert.is_none());
        assert_eq!(s.phase, Phase::Ready);
        assert_eq!(s.stage[1], Stage::Done);
        assert_eq!(s.manual_backup_name().as_deref(), Some("earlier.bin"));
    }

    #[test]
    fn a_failed_save_dialog_releases_the_session() {
        let c = Controller::idle(egui::Context::default());
        c.with(|s| {
            s.mode = Mode::Backup;
            s.phase = Phase::Ready;
        });
        c.save_backup_with(|_| panic!("file dialog failed"));
        wait_closed(&c);
        let s = c.snapshot();
        assert!(matches!(s.alert, Some((AlertKind::Error, _))));
        assert!(s.manual_backup.is_none());
    }

    #[test]
    fn recent_backups_include_the_selected_file_only_from_another_folder() {
        let root = std::env::temp_dir().join(format!("m-flasher-recent-{}", std::process::id()));
        let default = root.join("backups");
        std::fs::create_dir_all(&default).unwrap();
        let saved = root.join("custom.BIN");
        let automatic = default.join("auto.bin");
        for path in [&saved, &automatic, &default.join("another.bin"), &root.join("unrelated.bin")] {
            std::fs::write(path, []).unwrap();
        }
        std::fs::File::options().write(true).open(&saved).unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(946684800)).unwrap();
        let list = recent_backups(&default, Some(saved.clone()), 2);
        assert_eq!(list[0].path, saved);
        assert_eq!(list[1].path.parent(), Some(default.as_path()));
        assert_eq!(recent_backups(&default, Some(saved), 6).len(), 3);
        assert_eq!(recent_backups(&default, Some(automatic), 6).len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn slow_picker_rejects_repeat_clicks_then_allows_retry_after_cancel() {
        let c = Controller::idle(egui::Context::default());
        c.with(|s| s.files.insert(file_key(FileKind::Firmware), PathBuf::from("before.fwsc")));
        let (started_tx, started_rx) = mpsc::channel();
        let (close_tx, close_rx) = mpsc::channel();
        c.pick_file_with(FileKind::Firmware, rfd::FileDialog::new(), move |_| {
            started_tx.send(()).unwrap();
            close_rx.recv().unwrap();
            None
        });
        assert!(c.picking(), "disabled before the worker starts");
        assert!(c.snapshot().picking, "the window sees it");
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // (a panic in a picker's thread wouldn't fail the test: duplicates report instead)
        let (duplicate_tx, duplicate_rx) = mpsc::channel();
        for _ in 0..20 {
            let duplicate_tx = duplicate_tx.clone();
            c.pick_file_with(FileKind::Restore, rfd::FileDialog::new(), move |_| {
                duplicate_tx.send(()).unwrap();
                None
            });
        }
        assert_eq!(c.picking.load(Ordering::SeqCst), 1, "one claim");
        assert!(duplicate_rx.recv_timeout(Duration::from_millis(200)).is_err(), "duplicate picker");
        // Snapshotting and changing state still work while the picker waits.
        assert!(!c.snapshot().busy);
        assert_eq!(c.snapshot().file(FileKind::Firmware).as_deref(), Some("before.fwsc"));
        close_tx.send(()).unwrap();
        wait_closed(&c);
        assert_eq!(c.snapshot().file(FileKind::Firmware).as_deref(), Some("before.fwsc"), "cancel preserves the choice");
        c.pick_file_with(FileKind::Firmware, rfd::FileDialog::new(), |_| Some(PathBuf::from("test.fwsc")));
        wait_closed(&c);
        assert_eq!(c.snapshot().file(FileKind::Firmware).as_deref(), Some("test.fwsc"));
    }

    #[test]
    fn picker_cannot_open_during_device_work() {
        let c = Controller::idle(egui::Context::default());
        c.with(|s| s.busy = true);
        let (opened_tx, opened_rx) = mpsc::channel();
        c.pick_file_with(FileKind::Firmware, rfd::FileDialog::new(), move |_| {
            opened_tx.send(()).unwrap();
            None
        });
        assert!(!c.picking());
        assert!(opened_rx.recv_timeout(Duration::from_millis(200)).is_err(), "picker during work");
    }

    #[test]
    fn a_picker_that_panics_gives_its_claim_back() {
        let c = Controller::idle(egui::Context::default());
        c.pick_file_with(FileKind::Firmware, rfd::FileDialog::new(), |_| panic!("file dialog failed"));
        wait_closed(&c);
        // and another can open
        c.pick_file_with(FileKind::Firmware, rfd::FileDialog::new(), |_| Some(PathBuf::from("test.fwsc")));
        wait_closed(&c);
        assert_eq!(c.snapshot().file(FileKind::Firmware).as_deref(), Some("test.fwsc"));
    }
}
