//! Tests against a simulated unit with NOR flash behaviour. The tests with real
//! flash images and M-VAVE packages need FLASHER_TEST_DATA (a folder with
//! smk37-stock.bin, smk37-snoop37.bin, smk37-baudgirl.bin, fm1-stock.bin,
//! smk37-016.fwsc, fm1-015.fwsc, fm1-016.fwsc, minifm-016.fwsc); they are
//! skipped without it.

use crate::boards::{Analysis, CHIP_KEY, FLASH_SIZE, FM1, SMK37, flash_text};
use crate::formats::{AppStatus, BOOT_AREA, BOOT_AT, CONFIG_AT, CONFIG_KEY, CONFIG_SIZE, Package, RESOURCE_TYPE, app_files_status, app_table, bankcb_check, boot_table, bootloader_identity,
                     build_boot_area, config_sys_clk, crc16, enc, stored_bootloader};
use crate::jl::Flash;
use crate::ops::{Error, Plan, Session, bundled_bootloader};
use crate::scsi::ScsiError;
use crate::sectormap::{Region, region_ranges, sector_map};

fn data(name: &str) -> Option<Vec<u8>> {
    let dir = std::env::var("FLASHER_TEST_DATA").ok()?;
    std::fs::read(std::path::Path::new(&dir).join(name)).ok()
}

macro_rules! need {
    ($name:expr) => {
        match data($name) {
            Some(d) => d,
            None => {
                eprintln!("skipped: {} not in FLASHER_TEST_DATA", $name);
                return;
            }
        }
    };
}

/// NOR flash: erase sets to 0xFF, programming ANDs bits in. fail_writes:
/// corrupt that many programs, optionally only at a particular address.
pub struct FakeFlash {
    pub mem: Vec<u8>,
    pub key: u16,
    pub id: u32,
    pub fail_writes: usize,
    pub fail_at: Option<usize>,
    pub disconnect_on_program: bool,
    pub programmed: usize,
    /// Behave like our loader: on-chip CRC32 and a unique ID.
    pub own: Option<String>,
    pub reads: usize,
}

impl FakeFlash {
    pub fn new(mem: Vec<u8>) -> Self {
        FakeFlash { mem, key: 0x980F, id: 0xEB6014, fail_writes: 0, fail_at: None,
                    disconnect_on_program: false, programmed: 0, own: None, reads: 0 }
    }
}

impl Flash for FakeFlash {
    fn path(&self) -> &str {
        "/dev/fake"
    }
    fn chip_key(&self) -> u16 {
        self.key
    }
    fn flash_id(&self) -> u32 {
        self.id
    }
    fn read(&mut self, addr: usize, n: usize, progress: &mut dyn FnMut(usize)) -> Result<Vec<u8>, ScsiError> {
        self.reads += 1;
        progress(n);
        Ok(self.mem[addr..addr + n].to_vec())
    }
    fn crc32(&mut self, addr: usize, n: usize) -> Result<Option<u32>, ScsiError> {
        Ok(self.own.as_ref().map(|_| crate::formats::crc32(&self.mem[addr..addr + n])))
    }
    fn unique_id(&mut self) -> Option<String> {
        self.own.clone()
    }
    fn erase(&mut self, addr: usize, n: usize) -> Result<(), ScsiError> {
        assert!(addr % 0x1000 == 0 && n % 0x1000 == 0);
        self.mem[addr..addr + n].fill(0xFF);
        Ok(())
    }
    fn program(&mut self, addr: usize, data: &[u8], progress: &mut dyn FnMut(usize)) -> Result<(), ScsiError> {
        if self.disconnect_on_program {
            return Err(ScsiError::Failed("device disconnected".into()));
        }
        self.programmed += 1;
        let mut d = data.to_vec();
        if self.fail_writes > 0 && self.fail_at.is_none_or(|at| at == addr) {
            self.fail_writes -= 1;
            let m = d.len() / 2;
            d[m] ^= 1;
        }
        for (i, b) in d.iter().enumerate() {
            self.mem[addr + i] &= b;
        }
        progress(data.len());
        Ok(())
    }
}

fn session(mem: Vec<u8>) -> Session<FakeFlash> {
    session_with(FakeFlash::new(mem))
}

fn session_with(f: FakeFlash) -> Session<FakeFlash> {
    static NEXT_SESSION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let id = NEXT_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("mflasher-test-{}-{id}", std::process::id()));
    Session::open(f, dir, &mut |_| {}, &mut |_, _| {}).ok().unwrap()
}

fn apply(s: &mut Session<FakeFlash>, p: &Plan) -> Result<(), Error> {
    s.apply(p, &mut |_| {}, &mut |_| {})
}

#[test]
fn plan_refuses_changes_outside_allowed() {
    let cur = vec![0xFF; 0x100000];
    let mut tgt = cur.clone();
    tgt[0x5000] = 0;
    assert!(matches!(Plan::new("x".into(), &cur, tgt, vec![(0, 0x4000)], vec![], vec![]), Err(Error::Refused(_))));
}

#[test]
fn plan_runs() {
    let cur = vec![0xFF; 0x100000];
    let mut tgt = cur.clone();
    for a in [0x4000, 0x5000, 0x9000] {
        tgt[a] = 0;
    }
    let p = Plan::new("x".into(), &cur, tgt, vec![(0, 0x100000)], vec![], vec![]).unwrap();
    assert_eq!(p.runs(), vec![(0x4000, 0x6000), (0x9000, 0xA000)]);
}

#[test]
fn bundled_bootloaders() {
    for b in [&FM1, &SMK37] {
        let (boot, _) = bundled_bootloader(b).unwrap();
        assert_eq!(bootloader_identity(boot).unwrap().0, b.tag);
        assert!(BOOT_AT + boot.len() <= CONFIG_AT);
    }
}

/// The FM-1 016 directory, with small synthetic files, so its layout and all
/// three file CRCs are exercised even without the vendor's package.
fn fm1_016_image() -> Vec<u8> {
    image_016(b"FM-1_016\0")
}

/// The same directory, with the firmware calling itself `identity`.
fn image_016(identity: &[u8]) -> Vec<u8> {
    image_016_vm(identity, 0xBA000)
}

/// The same again, declaring its settings (VM) at `vm_at`.
fn image_016_vm(identity: &[u8], vm_at: usize) -> Vec<u8> {
    image_016_with(identity, vm_at, &[])
}

/// The same again, with `more` regions (name, attribute, address, length).
fn image_016_with(identity: &[u8], vm_at: usize, more: &[(&'static str, u8, usize, usize)]) -> Vec<u8> {
    let mut flash = vec![0xFF; FLASH_SIZE];
    let mut app = vec![0xFF; 0x1C0];
    let files: [(&str, usize, &[u8]); 3] = [
        ("app.bin", 0x140, identity), ("cfg_tool.bin", 0x160, b"config"), ("DX7.bin", 0x180, &[0x5A; 64]),
    ];
    let mut entries = vec![("app_area_head", 0x83, 0x02000140, app.len(), 0)];
    for &(name, at, data) in &files {
        app[at..at + data.len()].copy_from_slice(data);
        entries.push((name, 0x82, at, data.len(), crc16(data)));
    }
    entries.extend([
        ("VM", 0x12, vm_at, 0x20000, 0xFFFF), ("PRCT", 0x92, 0, 0xA9000, 0xFFFF),
        ("SEQ64", 0x92, 0xDA000, 0x12000, 0xFFFF), ("BTIF", 0x92, 0xEC000, 0x1000, 0xFFFF),
    ]);
    entries.extend(more.iter().map(|&(name, attr, addr, len)| (name, attr, addr, len, 0xFFFF)));
    for (i, (name, attr, addr, len, dcrc)) in entries.iter().enumerate() {
        let mut e = [0u8; 32];
        e[2..4].copy_from_slice(&dcrc.to_le_bytes());
        e[4..8].copy_from_slice(&(*addr as u32).to_le_bytes());
        e[8..12].copy_from_slice(&(*len as u32).to_le_bytes());
        e[12] = *attr;
        e[16..16 + name.len()].copy_from_slice(name.as_bytes());
        let crc = crc16(&e[2..]);
        e[..2].copy_from_slice(&crc.to_le_bytes());
        app[i * 32..(i + 1) * 32].copy_from_slice(&e);
    }
    for (i, block) in app.chunks(32).enumerate() {
        flash[BOOT_AREA + i * 32..BOOT_AREA + (i + 1) * 32].copy_from_slice(&enc(block, CHIP_KEY ^ (i * 8) as u16));
    }
    flash
}

#[test]
fn fm1_016_identification_map_and_dx7_checksum() {
    let mut flash = fm1_016_image();
    let a = Analysis::new(&flash, Some(FM1.flash_id), CHIP_KEY);
    assert_eq!(a.board, Some(&FM1));
    assert!(a.certain);
    assert_eq!(a.firmware_text, "FM-1 016 (stock)");
    assert_eq!(a.app_status, AppStatus::Ok);
    assert_eq!(Analysis::new(&flash, None, CHIP_KEY).board, Some(&FM1), "backups have no flash chip ID");
    assert!(!Analysis::new(&flash, Some(SMK37.flash_id), CHIP_KEY).certain);
    let map = sector_map(&flash, CHIP_KEY, Some(&FM1));
    assert_eq!(region_ranges(&map, Region::Firmware), "04-A8");
    assert_eq!(region_ranges(&map, Region::Settings), "BA-D9");
    assert_eq!(region_ranges(&map, Region::Sequences), "DA-EB");
    assert_eq!(region_ranges(&map, Region::Pairings), "EC");
    assert_eq!(region_ranges(&map, Region::Sounds), "");
    assert_eq!(region_ranges(&map, Region::Free), "A9-B9, ED-FE");
    flash[BOOT_AREA + 0x180] ^= 1;
    assert_eq!(app_files_status(&flash, CHIP_KEY), AppStatus::BadCrc, "DX7.bin is checked along with app.bin and cfg_tool.bin");
}

/// A .fwsc with `flash` as its flash.bin and `identity` woven in, as
/// `Package::parse` documents the format.
fn package(identity: &str, flash: &[u8]) -> Vec<u8> {
    package_with(identity, flash, &[])
}

/// The same, with more entries after flash.bin: (type, word at 0x14, name, data).
fn package_with(identity: &str, flash: &[u8], more: &[(u16, u32, &str, &[u8])]) -> Vec<u8> {
    let files: Vec<(u16, u32, &str, &[u8])> = [(0, 0, "flash.bin", flash)].into_iter().chain(more.iter().copied()).collect();
    package_files(identity, &files)
}

/// A .fwsc with just these entries, in this order.
fn package_files(identity: &str, files: &[(u16, u32, &str, &[u8])]) -> Vec<u8> {
    let mut off = 0x40 + 0x50 * files.len();
    let mut list = vec![];
    for &(typ, word, name, data) in files {
        let mut entry = [0u8; 0x50];
        entry[0..2].copy_from_slice(&typ.to_le_bytes());
        entry[4..6].copy_from_slice(&crc16(data).to_le_bytes());
        entry[8..12].copy_from_slice(&(off as u32).to_le_bytes());
        entry[12..16].copy_from_slice(&(data.len() as u32).to_le_bytes());
        entry[0x14..0x18].copy_from_slice(&word.to_le_bytes());
        entry[0x40..0x40 + name.len()].copy_from_slice(name.as_bytes());
        list.extend_from_slice(&enc(&entry, 0xFFFF));
        off += data.len();
    }
    let mut head = [0u8; 0x40];
    head[2..4].copy_from_slice(&crc16(&list).to_le_bytes());
    head[4..8].copy_from_slice(&(off as u32).to_le_bytes());
    head[8..10].copy_from_slice(&(files.len() as u16).to_le_bytes());
    let crc = crc16(&head[2..]);
    head[..2].copy_from_slice(&crc.to_le_bytes());
    let mut image = enc(&head, 0xFFFF);
    image.extend_from_slice(&list);
    for &(_, _, _, data) in files {
        image.extend_from_slice(data);
    }
    let mut raw = vec![];
    let blocks = if identity.len() > 20 { 36 } else { 20 };
    for i in 0..blocks {
        raw.extend_from_slice(&image[i * 47..(i + 1) * 47]);
        raw.push(identity.as_bytes().get(i).map_or(0x7D, |c| c + i as u8 + 1));
    }
    raw.extend_from_slice(&image[blocks * 47..]);
    raw
}

#[test]
fn package_marker_count_comes_from_the_image_size() {
    // InfeKt (#95) still has an identity character at marker 21. In a
    // shorter package the same byte can be 0x7D in the flash image itself.
    for identity in ["SMK-37 Elite_49010004", "FM-1_015"] {
        let flash = vec![0x7D; 0x5000];
        let mut raw = package(identity, &flash);
        let pkg = Package::parse(&raw).unwrap();
        assert_eq!(pkg.identity, identity);
        assert_eq!(pkg.flash, flash);
        *raw.last_mut().unwrap() ^= 1;
        assert!(matches!(Package::parse(&raw), Err(e) if e.0.contains("flash.bin CRC")));
    }
}

/// A session on a unit holding `flash`, with the FM-1's flash chip.
fn fm1_session(flash: Vec<u8>, name: &str) -> Session<FakeFlash> {
    let mut f = own(flash, name);
    f.id = FM1.flash_id;
    session_with(f)
}

#[test]
fn smk37_markers_outweigh_the_firmware_layout() {
    // Shrub's SMK-37 build declares the FM-1's layout: the unit stays an SMK-37
    let mut flash = need!("smk37-stock.bin");
    let fm1_layout = image_016_with(b"SMK-37 Elite_901\0", 0x93000, &[("USR", 0x92, 0xEA000, 0x12000)]);
    flash[BOOT_AREA..BOOT_AREA + 0x1C0].copy_from_slice(&fm1_layout[BOOT_AREA..BOOT_AREA + 0x1C0]);
    let a = Analysis::new(&flash, Some(SMK37.flash_id), CHIP_KEY);
    assert!(a.evidence.iter().any(|e| e.2.contains("FM-1 flash layout")), "{:?}", a.evidence);
    assert_eq!(a.board, Some(&SMK37));
    assert!(a.certain, "{:?}", a.evidence);
    assert!(Analysis::new(&flash, None, CHIP_KEY).certain);
    assert!(Analysis::new(&flash, Some(0xB36014), CHIP_KEY).certain, "the newer chip is in both models");
    // a flash chip only the FM-1 has is hardware against it: asked
    let a = Analysis::new(&flash, Some(FM1.flash_id), CHIP_KEY);
    assert_eq!(a.board, Some(&SMK37));
    assert!(!a.certain);
}

#[test]
fn minifm_is_identified_as_an_fm1() {
    let flash = image_016(b"MiniFM_016\0");
    let a = Analysis::new(&flash, Some(FM1.flash_id), CHIP_KEY);
    assert_eq!(a.board, Some(&FM1));
    assert!(a.certain);
    assert_eq!(a.firmware_models, ["MiniFM"]);
    assert_eq!(a.firmware_text, "MiniFM 016 (stock)");
    assert_eq!(a.app_status, AppStatus::Ok);
}

#[test]
fn minifm_and_fm1_cross_flash_both_ways() {
    let fm1 = fm1_016_image();
    let mini = image_016(b"MiniFM_016\0");
    let fm1_pkg = package("FM-1_016", &fm1[..0xA9000]);
    let mini_pkg = package("MiniFM_016", &mini[..0xA9000]);

    let mut s = fm1_session(mini.clone(), "minifm-to-fm1");
    let p = s.plan_firmware(&fm1_pkg).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("This package targets")), "{:?}", p.warnings);
    assert_eq!(p.warnings.len(), 1, "the layouts are the same: {:?}", p.warnings);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.analysis.firmware_text, "FM-1 016 (stock)");
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    assert_eq!(std::fs::read(s.recovery_path().unwrap()).unwrap(), mini, "the MiniFM firmware can be restored");

    let p = s.plan_firmware(&mini_pkg).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("This package targets")), "{:?}", p.warnings);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.analysis.firmware_text, "MiniFM 016 (stock)");
    assert_eq!(s.analysis.app_status, AppStatus::Ok);

    // the model's own package: nothing to warn about
    assert!(s.plan_firmware(&mini_pkg).unwrap().warnings.is_empty());
    assert!(fm1_session(fm1, "fm1-to-fm1").plan_firmware(&fm1_pkg).unwrap().warnings.is_empty());
}

#[test]
fn product_change_warning_uses_the_installed_model_even_with_a_custom_label() {
    let pkg = package("FM-1_016", &fm1_016_image()[..0xA9000]);
    for (text, warn) in [
        ("MiniFM_900packed", true),
        ("MiniFM_016\0FM-1 Variant_9999\0", true),
        ("FM-1_000\0?MiniFM_016\0", true),
        ("MiniFM_000\0?FM-1_900\0", false),
        ("ota-FM-1_016?MiniFM_016\0", true),
        ("ota-Title MiniFM_016\0", false),
        ("FM-1_016\0", false),
    ] {
        let s = fm1_session(image_016(text.as_bytes()), "warning");
        let p = s.plan_firmware(&pkg).unwrap();
        assert_eq!(p.warnings.iter().any(|w| w.contains("This package targets")), warn, "{text:?}");
    }
}

#[test]
fn conflicting_model_codes_warn_for_either_package() {
    let s = fm1_session(image_016(b"MiniFM_016\0FM-1_0150\0"), "conflict");
    for model in ["FM-1", "MiniFM"] {
        let id = format!("{model}_016");
        let pkg = package(&id, &image_016(format!("{id}\0").as_bytes())[..0xA9000]);
        let p = s.plan_firmware(&pkg).unwrap();
        assert!(p.warnings.iter().any(|w| w.contains("conflicting model codes (FM-1, MiniFM)")
            && w.contains(&format!("This package targets {model}.")) && w.contains("M-UPGRADE")));
    }
}

#[test]
fn minifm_package_is_refused_on_an_smk37() {
    let mut s = fm1_session(image_016(b"MiniFM_016\0"), "minifm-on-smk37");
    s.board_override = Some(&SMK37);
    let mini_pkg = package("MiniFM_016", &image_016(b"MiniFM_016\0")[..0xA9000]);
    assert!(matches!(s.plan_firmware(&mini_pkg), Err(Error::Refused(_))));
}

#[test]
fn minifm_016_vendor_package() {
    let raw = need!("minifm-016.fwsc");
    let fm1_raw = need!("fm1-016.fwsc");
    let pkg = Package::parse(&raw).unwrap();
    assert_eq!(pkg.identity, "MiniFM_016");
    assert_eq!(pkg.model(), "MiniFM");
    assert_eq!(pkg.flash.len(), 0xA9000);
    assert_eq!(app_files_status(&pkg.flash, CHIP_KEY), AppStatus::Ok);
    let fm1 = Package::parse(&fm1_raw).unwrap();
    assert_eq!(pkg.flash[..BOOT_AREA], fm1.flash[..BOOT_AREA], "the same boot area");
    let mut padded = pkg.flash.clone();
    padded.resize(FLASH_SIZE, 0xFF);
    let a = Analysis::new(&padded, Some(FM1.flash_id), CHIP_KEY);
    assert_eq!(a.board, Some(&FM1));
    assert!(a.certain);
    assert_eq!(a.firmware_text, "MiniFM 016 (stock)");

    let mut s = fm1_session(padded.clone(), "minifm-016-vendor");
    let p = s.plan_firmware(&fm1_raw).unwrap();
    assert_eq!(p.warnings.len(), 1, "only the changed name: {:?}", p.warnings);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.analysis.firmware_text, "FM-1 016 (stock)");
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    let p = s.plan_firmware(&raw).unwrap();
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.mem, padded, "back to the MiniFM firmware, byte for byte");
}

#[test]
fn declared_settings_are_never_erased() {
    let s = fm1_session(fm1_016_image(), "declared-settings");
    // a package may declare its settings anywhere: over the boot area, or over its own files
    // (0xA8000: above its files, inside the code area it protects); only its image is written
    for vm_at in [0, BOOT_AREA, 0xA8000] {
        let raw = package("FM-1_016", &image_016_vm(b"FM-1_016\0", vm_at)[..0xA9000]);
        let p = s.plan_firmware(&raw).unwrap();
        assert_eq!(p.allowed, vec![(BOOT_AREA, 0xA9000)], "settings at 0x{vm_at:05X}");
        assert_eq!(&p.target[..BOOT_AREA], &s.flash[..BOOT_AREA]);
        assert_eq!(&p.target[0xA9000..], &s.flash[0xA9000..]);
    }
}

#[test]
fn a_backup_that_no_longer_matches_its_checksum_is_refused() {
    let dir = std::env::temp_dir().join(format!("mflasher-sha-{}", std::process::id()));
    let s = session(vec![0xFF; 0x100000]);
    let path = s.save_backup(Some(&dir)).unwrap();
    let mut data = std::fs::read(&path).unwrap();
    crate::ops::check_backup_file(&path, &data).unwrap();
    data[0x1234] ^= 1;
    match crate::ops::check_backup_file(&path, &data) {
        Err(Error::Refused(t)) => assert!(t.contains("SHA-256"), "{t}"),
        _ => panic!("a changed backup must be refused"),
    }
    // the checksum is found however the .json is spaced
    let json = std::fs::read_to_string(path.with_extension("json")).unwrap();
    std::fs::write(path.with_extension("json"), json.replace("\": \"", "\":\"").replace('\n', "")).unwrap();
    assert!(matches!(crate::ops::check_backup_file(&path, &data), Err(Error::Refused(_))));
    assert_eq!(crate::ops::backup_unit_id(&path), crate::ops::backup_unit_id(&path).filter(|i| i.len() == 16));
    data[0x1234] ^= 1;
    crate::ops::check_backup_file(&path, &data).unwrap();
    data[0x1234] ^= 1;
    // one that is there but isn't a checksum: refused, not skipped
    std::fs::write(path.with_extension("json"), "{\"sha256\": \"12345\"}").unwrap();
    match crate::ops::check_backup_file(&path, &data) {
        Err(Error::Refused(t)) => assert!(t.contains("not readable"), "{t}"),
        _ => panic!("a checksum that isn't one must not pass"),
    }
    // a backup without a .json (from elsewhere), or one without a checksum: nothing to check
    std::fs::write(path.with_extension("json"), "{\n  \"model\": \"FM-1\"\n}\n").unwrap();
    crate::ops::check_backup_file(&path, &data).unwrap();
    std::fs::remove_file(path.with_extension("json")).unwrap();
    crate::ops::check_backup_file(&path, &data).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A flash whose boot area holds `boot`.
fn with_boot_area(mut flash: Vec<u8>, boot: &[u8]) -> Vec<u8> {
    let mut head = [0u8; 32];
    let crc = crc16(&head[2..]);
    head[..2].copy_from_slice(&crc.to_le_bytes());
    flash[..32].copy_from_slice(&enc(&head, 0xFFFF));
    let table: [(&str, u32, u32); 3] = [("uboot.boot", BOOT_AT as u32, 16), ("isd_config.ini", 0x3938, 0x100), ("app_dir_head", 0x4000, 0)];
    for (i, (name, addr, len)) in table.iter().enumerate() {
        let mut e = [0u8; 32];
        e[4..8].copy_from_slice(&addr.to_le_bytes());
        e[8..12].copy_from_slice(&len.to_le_bytes());
        e[16..16 + name.len()].copy_from_slice(name.as_bytes());
        let crc = crc16(&e[2..]);
        e[..2].copy_from_slice(&crc.to_le_bytes());
        flash[0x20 + i * 32..0x40 + i * 32].copy_from_slice(&enc(&e, 0xFFFF));
    }
    // a good chip-key record, then the rest of the configuration
    let key: Vec<u8> = (0..32u8).collect();
    flash[0x3938..0x3958].copy_from_slice(&key);
    flash[0x3958..0x395A].copy_from_slice(&crc16(&key).to_le_bytes());
    let area = build_boot_area(&flash, boot).unwrap();
    flash[..BOOT_AREA].copy_from_slice(&area);
    set_config_crc(&mut flash);
    flash
}

/// The boot configuration's checksum in its file table entry, after its data changed.
fn set_config_crc(flash: &mut [u8]) {
    let mut e = enc(&flash[0x40..0x60], 0xFFFF);
    let (at, len) = (u32::from_le_bytes(e[4..8].try_into().unwrap()) as usize, u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize);
    let crc = crc16(&flash[at..at + len]);
    e[2..4].copy_from_slice(&crc.to_le_bytes());
    let crc = crc16(&e[2..]);
    e[..2].copy_from_slice(&crc.to_le_bytes());
    flash[0x40..0x60].copy_from_slice(&enc(&e, 0xFFFF));
}

#[test]
fn the_newer_fm1_flash_chip_identifies_the_model() {
    let a = Analysis::new(&fm1_016_image(), Some(0xB36014), CHIP_KEY);
    assert_eq!(a.board, Some(&FM1));
    assert!(a.certain, "the layout and the chip agree");
    assert!(!Analysis::new(&fm1_016_image(), Some(0xEF4014), CHIP_KEY).certain);
}

/// An SMK-37 as in #73: an SMK-37 Elite with m-bootloader, its calibration and
/// the copy of it, on the FM-1's newer flash chip.
#[test]
fn the_newer_flash_chip_on_an_smk37_leaves_it_certain() {
    let (boot, _) = bundled_bootloader(&SMK37).unwrap();
    let mut flash = with_boot_area(vec![0xFF; FLASH_SIZE], boot);
    flash[0xC1224..0xC122C].copy_from_slice(b"trimdat\0");
    flash[0xFF000..0xFF008].copy_from_slice(b"TRIMCOPY");
    for id in [SMK37.flash_id, 0xB36014] {
        let a = Analysis::new(&flash, Some(id), CHIP_KEY);
        assert_eq!(a.board, Some(&SMK37), "0x{id:06X}");
        assert!(a.certain, "0x{id:06X}: {:?}", a.evidence);
    }
    let a = Analysis::new(&flash, Some(0xB36014), CHIP_KEY);
    let chip: Vec<_> = a.evidence.iter().filter(|e| e.2.starts_with("flash chip")).collect();
    assert_eq!(chip.len(), 1, "shown once: {:?}", a.evidence);
    assert_eq!((chip[0].0, chip[0].2.as_str()), (&SMK37, "flash chip 0xB36014 (new)"));
    assert!(!Analysis::new(&flash, Some(FM1.flash_id), CHIP_KEY).certain, "the FM-1's older chip is against it");
}

/// From review: a newer FM-1 with the SMK-37's firmware has only that firmware's
/// layout for the SMK-37, and the chip both models have does not confirm it. The
/// FM-1, without a marker of its own, is still confirmed by it, as before.
#[test]
fn a_flash_chip_of_both_models_confirms_only_an_unmarked_one() {
    let smk_layout = image_016_with(b"SMK-37 Pro_016\0", 0xBA000, &[("USRTRIM", 0x12, 0xC1000, 0x1000)]);
    let a = Analysis::new(&smk_layout, Some(0xB36014), CHIP_KEY);
    assert!(a.evidence.iter().any(|e| e.2 == "the firmware has the SMK-37 calibration area"), "{:?}", a.evidence);
    assert_eq!((a.board, a.certain), (Some(&SMK37), false), "{:?}", a.evidence);
    assert!(Analysis::new(&smk_layout, Some(SMK37.flash_id), CHIP_KEY).certain, "a chip only the SMK-37 has");
    let a = Analysis::new(&fm1_016_image(), Some(0xB36014), CHIP_KEY);
    assert_eq!((a.board, a.certain), (Some(&FM1), true));
}

#[test]
fn a_flash_chip_of_both_models_alone_says_neither() {
    let blank = vec![0xFF; FLASH_SIZE];
    assert_eq!(Analysis::new(&blank, Some(0xB36014), CHIP_KEY).board, None);
    let a = Analysis::new(&blank, Some(FM1.flash_id), CHIP_KEY);
    assert_eq!((a.board, a.certain), (Some(&FM1), false), "a chip of one model only points to it");
}

#[test]
fn the_old_and_new_flash_chips_are_told_apart() {
    assert_eq!(flash_text(0x856014), "0x856014 (old)");
    assert_eq!(flash_text(0xB36014), "0xB36014 (new)");
    assert_eq!(flash_text(0xEB6014), "0xEB6014 (old)", "the SMK-37's first");
    assert_eq!(flash_text(0xEF4014), "0xEF4014");
    let a = Analysis::new(&fm1_016_image(), Some(0xB36014), CHIP_KEY);
    assert!(a.evidence.iter().any(|e| e.2 == "flash chip 0xB36014 (new)"), "{:?}", a.evidence);
}

#[test]
fn m_bootloader_is_recommended_over_the_stock_bootloader() {
    let with_chip = |flash: Vec<u8>, id: u32| {
        let mut f = own(flash, "suggest");
        f.id = id;
        session_with(f)
    };
    let stock = with_boot_area(fm1_016_image(), &stock_boot());
    assert_eq!(with_chip(stock.clone(), FM1.flash_id).bootloader_suggestion(), Some("PLAY"));
    assert_eq!(with_chip(stock.clone(), 0xB36014).bootloader_suggestion(), Some("PLAY"), "the newer chip too");
    let mut unknown = with_chip(stock.clone(), 0xEF4014);
    assert_eq!(unknown.bootloader_suggestion(), None, "the model isn't certain");
    unknown.board_override = Some(&FM1);
    assert_eq!(unknown.bootloader_suggestion(), None, "a chip m-bootloader isn't known to run on");
    let (boot, _) = bundled_bootloader(&FM1).unwrap();
    assert_eq!(with_chip(with_boot_area(stock, boot), FM1.flash_id).bootloader_suggestion(), None, "already installed");
}

#[test]
fn installing_m_bootloader_warns_about_an_untested_flash_chip() {
    let (boot, _) = bundled_bootloader(&FM1).unwrap();
    let flash = with_boot_area(fm1_016_image(), boot);
    let with_chip = |id: u32, name: &str| {
        let mut f = own(flash.clone(), name);
        f.id = id;
        session_with(f)
    };
    let mut untested = with_chip(0xEF4014, "untested-chip");
    untested.board_override = Some(&FM1); // an unknown chip leaves the model uncertain
    let p = untested.plan_bootloader(None, None).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("0xEF4014")), "{:?}", p.warnings);
    let p = untested.plan_bootloader(Some(boot), None).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("0xEF4014")), "a given file is no safer: {:?}", p.warnings);
    // the stock bootloader is what the unit came with
    let pkg = package("FM-1_016", &flash[..0xA9000]);
    assert!(untested.plan_bootloader(None, Some(&pkg)).unwrap().warnings.is_empty());
    // the FM-1's newer chip too, on owners' reports
    for id in [FM1.flash_id, 0xB36014, SMK37.flash_id] {
        assert!(with_chip(id, "tested-chip").plan_bootloader(None, None).unwrap().warnings.is_empty());
    }
}

/// `boot` with its version text replaced, its checksums made good again.
/// A bootloader of the size older versions were, which ends before stock's
/// configuration. The bundled one has outgrown that: 2.x moves the configuration.
fn older_size(boot: &[u8]) -> Vec<u8> {
    let offset = u32::from_le_bytes(boot[8..12].try_into().unwrap()) as usize;
    const SIZE: usize = 0x3000;
    assert!(BOOT_AT + offset + SIZE <= 0x3938);
    let mut b = boot[..offset + SIZE].to_vec();
    b[2..4].copy_from_slice(&(SIZE as u16).to_le_bytes());
    with_version(&b, "older")
}

fn with_version(boot: &[u8], version: &str) -> Vec<u8> {
    let mut b = boot.to_vec();
    let offset = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let size = u16::from_le_bytes(b[2..4].try_into().unwrap()) as usize;
    b[offset + 0x50..offset + 0x70].fill(0);
    b[offset + 0x50..offset + 0x50 + version.len()].copy_from_slice(version.as_bytes());
    let crc = crc16(&b[offset..offset + size]);
    b[12..14].copy_from_slice(&crc.to_le_bytes());
    let crc = crc16(&b[..14]);
    b[14..16].copy_from_slice(&crc.to_le_bytes());
    b
}

#[test]
fn an_older_bootloader_warns_on_fm1_016s_configuration() {
    let (boot, version) = bundled_bootloader(&FM1).unwrap();
    assert!(!crate::formats::reads_config(boot), "the bundled build reads no configuration: {version}");
    assert!(!crate::formats::reads_config(&with_version(boot, "2.0-abc1234")), "newer majors read none either");
    assert!(crate::formats::reads_config(&with_version(boot, "1.3-6c321e9")));
    let older = older_size(boot);
    let flash_with = |hz: u32| {
        let mut flash = with_boot_area(fm1_016_image(), &older);
        flash[0x3938 + 40..0x3938 + 48].copy_from_slice(b"SYS_CLK\0");
        flash[0x3938 + 48..0x3938 + 52].copy_from_slice(&hz.to_le_bytes());
        flash
    };
    assert_eq!(crate::formats::config_sys_clk(&flash_with(320_000_000)), Some(320_000_000));
    let warned = |hz: u32, b: Option<&[u8]>| {
        let mut f = own(flash_with(hz), "boot-config");
        f.id = FM1.flash_id;
        session_with(f).plan_bootloader(b, None).unwrap().warnings.iter().any(|w| w.contains("BAD CONFIG"))
    };
    let old = with_version(&older, "1.2-22e2559");
    assert!(warned(320_000_000, Some(&old)));
    assert!(warned(320_000_000, Some(&with_version(&older, "abc1234"))), "the earlier bootloader's bare hashes");
    assert!(!warned(360_000_000, Some(&old)), "015's configuration is fine");
    assert!(!warned(320_000_000, Some(&with_version(&older, "1.3-6c321e9"))), "1.3 takes 320 MHz");
    assert!(!warned(320_000_000, Some(&with_version(&older, "1.4-ac26c70"))));
    assert!(!warned(320_000_000, Some(&with_version(boot, "2.0-abc1234"))));
    assert!(!warned(320_000_000, Some(boot)));
    assert!(!warned(320_000_000, None), "the bundled build");
}

/// An FM-1 session on `flash`.
fn fm1_on(flash: Vec<u8>) -> Session<FakeFlash> {
    fm1_session(flash, "short-config")
}

#[test]
fn installing_m_bootloader_cuts_the_configuration_short() {
    let (boot, _) = bundled_bootloader(&FM1).unwrap();
    let older = older_size(boot);
    let old = with_version(&older, "1.3-6c321e9");
    let flash = with_boot_area(fm1_016_image(), &old);
    let key = flash[0x3938..0x3938 + CONFIG_KEY].to_vec();
    let mut s = fm1_on(flash.clone());
    let p = s.plan_bootloader(None, None).unwrap();
    assert_eq!(p.allowed, vec![(0, BOOT_AREA)]);
    assert_eq!(&p.target[BOOT_AREA..], &flash[BOOT_AREA..], "nothing else");
    apply(&mut s, &p).unwrap();
    assert_eq!(stored_bootloader(&s.dev.mem).unwrap(), boot);
    let config = &boot_table(&s.dev.mem)[1];
    assert_eq!((config.addr as usize, config.len as usize), (CONFIG_AT, CONFIG_SIZE));
    assert_eq!(&s.dev.mem[CONFIG_AT..CONFIG_AT + CONFIG_KEY], &key[..]);
    assert_eq!(crate::formats::config_sys_clk(&s.dev.mem), Some(360_000_000));
    // the same again writes nothing
    assert!(s.plan_bootloader(None, None).unwrap().sectors.is_empty());
    // an older bootloader over it: its settings are there, so no warning
    for v in ["1.3-6c321e9", "1.2-22e2559"] {
        let p = s.plan_bootloader(Some(&with_version(&older, v)), None).unwrap();
        assert!(!p.warnings.iter().any(|w| w.contains("BAD CONFIG")), "{v}: {:?}", p.warnings);
        assert_eq!(boot_table(&p.target)[1].addr as usize, CONFIG_AT, "it can only keep what is there");
    }
    // 2.0's shorter configuration has no settings: warned
    let mut shorter = s.dev.mem.clone();
    shorter[CONFIG_AT + CONFIG_KEY..BOOT_AREA].fill(0xFF);
    let p = fm1_on(shorter).plan_bootloader(Some(&old), None).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("BAD CONFIG")), "{:?}", p.warnings);
    // a damaged chip key: refused, and nothing is planned
    let mut damaged = flash.clone();
    damaged[0x3938] ^= 1;
    assert!(matches!(fm1_on(damaged).plan_bootloader(None, None), Err(Error::Refused(_))));
}

/// A stock bootloader: the bundled one without its identity, at the size older
/// versions were.
fn stock_boot() -> Vec<u8> {
    let (boot, _) = bundled_bootloader(&FM1).unwrap();
    let mut b = with_version(&older_size(boot), "x");
    let offset = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let size = u16::from_le_bytes(b[2..4].try_into().unwrap()) as usize;
    b[offset + 0x40..offset + 0x48].fill(0);
    let crc = crc16(&b[offset..offset + size]);
    b[12..14].copy_from_slice(&crc.to_le_bytes());
    let crc = crc16(&b[..14]);
    b[14..16].copy_from_slice(&crc.to_le_bytes());
    assert!(bootloader_identity(&b).is_none());
    b
}

/// Whether a plan was refused because the package's boot area can't start the unit.
fn refused_boot_area(r: Result<Plan, Error>) -> bool {
    matches!(&r, Err(Error::Refused(m)) if m.contains("can't start the unit"))
}

#[test]
fn a_package_boot_area_that_cannot_start_the_unit_is_not_written() {
    // a unit with the stock bootloader and its full configuration
    let unit = with_boot_area(fm1_016_image(), &stock_boot());
    let good = package("FM-1_016", &unit[..0xA9000]);
    let s = fm1_on(unit.clone());
    assert!(s.plan_bootloader(None, Some(&good)).is_ok());

    let broken = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut img = unit[..0xA9000].to_vec();
        change(&mut img);
        package("FM-1_016", &img)
    };
    // as Felucca's builder leaves it: the bootloader's checksum fails
    let bad_boot = broken(&|img| img[BOOT_AT + 0x100] ^= 0xFF);
    // a configuration of only the chip key, for a bootloader that reads all of it
    let key_only = broken(&|img| {
        let mut e = enc(&img[0x40..0x60], 0xFFFF);
        e[8..12].copy_from_slice(&(CONFIG_KEY as u32).to_le_bytes());
        let crc = crc16(&e[2..]);
        e[..2].copy_from_slice(&crc.to_le_bytes());
        img[0x40..0x60].copy_from_slice(&enc(&e, 0xFFFF));
        set_config_crc(img);
    });
    // a configuration that fails its checksum, or a damaged chip-key record
    let bad_config = broken(&|img| img[0x3938 + 0x80] ^= 0xFF);
    let bad_key = broken(&|img| {
        img[0x3938] ^= 0xFF;
        set_config_crc(img);
    });
    for pkg in [&bad_boot, &key_only, &bad_config, &bad_key] {
        assert!(refused_boot_area(s.plan_bootloader(None, Some(pkg))));
        // the firmware alone still installs, the unit's boot area kept
        let p = s.plan_firmware(pkg).unwrap();
        assert_eq!(p.target[..BOOT_AREA], unit[..BOOT_AREA]);
    }
    // a real Felucca-family package, if given
    if let Some(raw) = data("fm1-felucca.fwsc") {
        let s = fm1_session(need!("fm1-stock.bin"), "felucca");
        assert!(refused_boot_area(s.plan_bootloader(None, Some(&raw))));
        assert!(s.plan_firmware(&raw).is_ok());
    }
}

#[test]
fn the_stock_bootloader_comes_with_the_packages_whole_boot_area() {
    // a stock bootloader; a package with its own full configuration
    let stock = stock_boot();
    let mut with_config = with_boot_area(fm1_016_image(), &stock);
    with_config[0x3938 + 40..0x3938 + 48].copy_from_slice(b"SYS_CLK\0");
    with_config[0x3938 + 48..0x3938 + 52].copy_from_slice(&360_000_000u32.to_le_bytes());
    set_config_crc(&mut with_config);
    let pkg = package("FM-1_016", &with_config[..0xA9000]);

    let mut s = fm1_on(with_config.clone());
    let p = s.plan_bootloader(None, None).unwrap();
    apply(&mut s, &p).unwrap();
    assert!(crate::formats::config_cut_short(&s.dev.mem));
    let p = s.plan_bootloader(None, Some(&pkg)).unwrap();
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.mem[..BOOT_AREA], with_config[..BOOT_AREA], "the whole configuration is back");
    assert_eq!(crate::formats::config_sys_clk(&s.dev.mem), Some(360_000_000));
    // a package for another chip key: its boot area isn't written
    s.dev.key = 0x1234;
    let r = s.plan_bootloader(None, Some(&pkg));
    assert!(matches!(&r, Err(Error::Refused(m)) if m.contains("chip key")), "{:?}", r.err());
    s.dev.key = 0x980F;
    // a stock bootloader from a file, over a short configuration: warned
    let p = s.plan_bootloader(None, None).unwrap();
    apply(&mut s, &p).unwrap();
    let p = s.plan_bootloader(Some(&stock), None).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("cut short")), "{:?}", p.warnings);
}

#[test]
fn the_flash_chip_is_logged_before_the_read() {
    let mut log = vec![];
    Session::open(FakeFlash::new(fm1_016_image()), std::env::temp_dir(), &mut |m| log.push(m), &mut |_, _| {}).ok().unwrap();
    let chip = log.iter().position(|l| l == "Flash chip 0xEB6014 (old)").expect("logged");
    assert!(chip < log.iter().position(|l| l == "Reading the flash").unwrap(), "{log:?}");
}

#[test]
fn reads_must_match() {
    struct Flaky(FakeFlash, usize);
    impl Flash for Flaky {
        fn path(&self) -> &str { "x" }
        fn chip_key(&self) -> u16 { 0x980F }
        fn flash_id(&self) -> u32 { 0 }
        fn read(&mut self, a: usize, n: usize, p: &mut dyn FnMut(usize)) -> Result<Vec<u8>, ScsiError> {
            self.1 += 1;
            let mut v = self.0.read(a, n, p)?;
            if self.1 == 2 { v[100] ^= 1; }
            Ok(v)
        }
        fn erase(&mut self, a: usize, n: usize) -> Result<(), ScsiError> { self.0.erase(a, n) }
        fn program(&mut self, a: usize, d: &[u8], p: &mut dyn FnMut(usize)) -> Result<(), ScsiError> { self.0.program(a, d, p) }
    }
    let r = Session::open(Flaky(FakeFlash::new(vec![0xFF; 0x100000]), 0), std::env::temp_dir(), &mut |_| {}, &mut |_, _| {});
    assert!(matches!(r, Err(Error::Refused(_))));
}

#[test]
fn analysis_identifies_the_known_images() {
    let a = Analysis::new(&need!("smk37-stock.bin"), Some(0xEB6014), 0x980F);
    assert_eq!(a.board.unwrap().key, "smk37");
    assert!(a.certain);
    assert!(Analysis::new(&need!("smk37-stock.bin"), Some(0xB36014), 0x980F).certain, "the newer chip too (#73)");
    assert_eq!(a.bootloader_text, "stock (M-VAVE)");
    assert_eq!(a.firmware_text, "SMK-37 Pro 016 (stock)");
    let a = Analysis::new(&need!("fm1-stock.bin"), Some(0x856014), 0x980F);
    assert_eq!(a.board.unwrap().key, "fm1");
    assert!(a.certain);
    assert!(Analysis::new(&need!("fm1-stock.bin"), Some(0xB36014), 0x980F).certain, "the newer chip too");
    assert_eq!(a.firmware_text, "FM-1 015 (stock)");
    let a = Analysis::new(&need!("smk37-snoop37.bin"), None, 0x980F);
    assert_eq!(a.firmware_text, "SNOOP37 2.6.1");
    let a = Analysis::new(&need!("smk37-baudgirl.bin"), None, 0x980F);
    assert_eq!(a.firmware_text, "SMK-37+VA_101");
    assert_eq!(a.board.unwrap().key, "smk37");
}

#[test]
fn unknown_fm1_release_keeps_its_identity() {
    let a = Analysis::new(&need!("fm1-baudgirl.bin"), Some(0x856014), 0x980F);
    assert_eq!(a.board.unwrap().key, "fm1");
    assert!(a.certain);
    assert_eq!(a.firmware_text, "FM-1_101");
}

#[test]
fn sector_maps_of_the_known_images() {
    let m = sector_map(&need!("smk37-stock.bin"), 0x980F, Some(&SMK37));
    assert_eq!(region_ranges(&m, Region::Firmware), "04-9C");
    assert_eq!(region_ranges(&m, Region::Free), "EB-F3, FE");
    assert_eq!(region_ranges(&m, Region::Calibration), "C1");
    let m = sector_map(&need!("smk37-baudgirl.bin"), 0x980F, Some(&SMK37));
    assert_eq!(region_ranges(&m, Region::Firmware), "04-BF");
    assert_eq!(region_ranges(&m, Region::Settings), "D9-E8");
    let m = sector_map(&need!("fm1-stock.bin"), 0x980F, Some(&FM1));
    assert_eq!(region_ranges(&m, Region::Settings), "93-E8");
    assert_eq!(region_ranges(&m, Region::Sounds), "EA-FB");
}

#[test]
fn package_boot_area_round_trip() {
    let pkg = Package::parse(&need!("smk37-016.fwsc")).unwrap();
    assert_eq!(pkg.identity, "SMK-37 Pro_016");
    let boot = stored_bootloader(&pkg.flash).unwrap();
    assert_eq!(build_boot_area(&pkg.flash, &boot).unwrap(), pkg.flash[..BOOT_AREA]);
    let fm = Package::parse(&need!("fm1-015.fwsc")).unwrap();
    assert_eq!(fm.model(), "FM-1");
}

#[test]
fn fm1_016_vendor_package() {
    let pkg = Package::parse(&need!("fm1-016.fwsc")).unwrap();
    assert_eq!(pkg.identity, "FM-1_016");
    assert_eq!(pkg.model(), "FM-1");
    assert_eq!(pkg.flash.len(), 0xA9000);
    assert_eq!(app_table(&pkg.flash, CHIP_KEY).iter().filter(|e| e.attr == 0x82).count(), 3);
    assert_eq!(app_files_status(&pkg.flash, CHIP_KEY), AppStatus::Ok);
    let a = Analysis::new(&pkg.flash, Some(FM1.flash_id), CHIP_KEY);
    assert_eq!(a.board, Some(&FM1));
    assert!(a.certain);
    assert_eq!(a.firmware_text, "FM-1 016 (stock)");
    let table = boot_table(&pkg.flash);
    assert_eq!(table[1].addr, 0x3938);
    let boot = stored_bootloader(&pkg.flash).unwrap();
    assert_eq!(boot.len(), 0x3898);
    assert_eq!(build_boot_area(&pkg.flash, &boot).unwrap(), pkg.flash[..BOOT_AREA]);
}

#[test]
fn fm1_016_upgrade_reinstall_and_downgrade() {
    let raw = need!("fm1-016.fwsc");
    let old_raw = need!("fm1-015.fwsc");
    let old = need!("fm1-stock.bin");
    let mut f = own(old.clone(), "fm1-016-upgrade");
    f.id = FM1.flash_id;
    let mut s = session_with(f);
    let p = s.plan_firmware(&raw).unwrap();
    assert_eq!(p.allowed, vec![(BOOT_AREA, 0xA9000)]);
    assert!(!p.warnings.is_empty(), "the changed settings layout is reported");
    assert_eq!(&p.target[..BOOT_AREA], &old[..BOOT_AREA]);
    assert_eq!(&p.target[0xA9000..], &old[0xA9000..]);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.analysis.firmware_text, "FM-1 016 (stock)");
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    assert_eq!(std::fs::read(s.recovery_path().unwrap()).unwrap(), old);

    // reinstalling it over data of its own changes nothing past the package
    s.dev.mem[0xBA000..0xBB000].fill(0x5A);
    s.dev.mem[0xEC000..0xED000].fill(0xA5);
    s.flash = s.dev.mem.clone();
    let before = s.flash.clone();
    let p = s.plan_firmware(&raw).unwrap();
    assert_eq!(p.allowed, vec![(BOOT_AREA, 0xA9000)]);
    assert!(p.sectors.is_empty(), "the same firmware: nothing to write");
    assert_eq!(&p.target[0xA9000..], &before[0xA9000..], "settings, pairings and sequences are kept");

    let p = s.plan_firmware(&old_raw).unwrap();
    assert!(!p.warnings.is_empty());
    apply(&mut s, &p).unwrap();
    assert_eq!(s.analysis.firmware_text, "FM-1 015 (stock)");
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    assert_eq!(&s.dev.mem[BOOT_AREA..0x93000], &old[BOOT_AREA..0x93000]);

    let smk = session(need!("smk37-stock.bin"));
    assert!(matches!(smk.plan_firmware(&raw), Err(Error::Refused(_))));
    s.dev.key = 0x1234;
    assert!(matches!(s.plan_firmware(&raw), Err(Error::Refused(_))));
}

#[test]
fn fm1_016_bootloader_replacement_on_both_layouts() {
    let raw = need!("fm1-016.fwsc");
    let pkg = Package::parse(&raw).unwrap();
    let stock_boot = stored_bootloader(&pkg.flash).unwrap();
    let mut new = pkg.flash.clone();
    new.resize(FLASH_SIZE, 0xFF);
    for original in [need!("fm1-stock.bin"), new] {
        let mut f = own(original.clone(), "fm1-016-bootloader");
        f.id = FM1.flash_id;
        let mut s = session_with(f);
        let p = s.plan_bootloader(None, Some(&raw)).unwrap();
        assert_eq!(p.allowed, vec![(0, BOOT_AREA)]);
        assert_eq!(&p.target[BOOT_AREA..], &original[BOOT_AREA..]);
        assert_eq!(p.target[..BOOT_AREA], pkg.flash[..BOOT_AREA], "the package's whole boot area");
        apply(&mut s, &p).unwrap();
        assert_eq!(stored_bootloader(&s.dev.mem).unwrap(), stock_boot);
        let stock = s.dev.mem.clone();

        let p = s.plan_bootloader(None, None).unwrap();
        apply(&mut s, &p).unwrap();
        assert_eq!(bootloader_identity(&stored_bootloader(&s.dev.mem).unwrap()).unwrap().0, "fm1");
        assert_eq!(&s.dev.mem[BOOT_AREA..], &stock[BOOT_AREA..]);
        assert_eq!(boot_table(&s.dev.mem)[1].addr as usize, CONFIG_AT);
        let p = s.plan_bootloader(None, Some(&raw)).unwrap();
        apply(&mut s, &p).unwrap();
        assert_eq!(s.dev.mem, stock);
    }
}

#[test]
fn firmware_over_snoop37() {
    let mut s = session(need!("smk37-snoop37.bin"));
    let p = s.plan_firmware(&need!("smk37-016.fwsc")).unwrap();
    assert_eq!(p.sectors.len(), 153);
    assert!(p.sectors.iter().all(|&a| (BOOT_AREA..0x9D000).contains(&a)));
    assert!(p.warnings.is_empty());
    apply(&mut s, &p).unwrap();
    let stock = need!("smk37-stock.bin");
    assert_eq!(s.dev.mem[BOOT_AREA..0x9D000], stock[BOOT_AREA..0x9D000]);
    assert_eq!(app_files_status(&s.dev.mem, 0x980F), AppStatus::Ok);
    assert!(s.recovery_path().unwrap().exists());
}

#[test]
fn firmware_refusals_and_warnings() {
    let s = session(need!("smk37-stock.bin"));
    assert!(matches!(s.plan_firmware(&need!("fm1-015.fwsc")), Err(Error::Refused(_))));
    let mut f = FakeFlash::new(need!("smk37-stock.bin"));
    f.key = 0x1234;
    let s = session_with(f);
    assert!(matches!(s.plan_firmware(&need!("smk37-016.fwsc")), Err(Error::Refused(_))));
    let s = session(need!("smk37-baudgirl.bin"));
    assert!(!s.plan_firmware(&need!("smk37-016.fwsc")).unwrap().warnings.is_empty());
}

#[test]
fn firmware_writes_only_the_package() {
    let s = session(need!("smk37-snoop37.bin"));
    let raw = need!("smk37-016.fwsc");
    let end = Package::parse(&raw).unwrap().flash.len();
    let p = s.plan_firmware(&raw).unwrap();
    assert_eq!(p.allowed, vec![(BOOT_AREA, end)]);
    assert!(p.sectors.iter().all(|&a| (BOOT_AREA..end).contains(&a)));
    assert_eq!(&p.target[end..], &s.flash[end..], "settings, pairings and calibration are kept");
}

/// The 016 image with a USR region in its free sectors (0xED000-0xFEFFF), and more.
fn image_with_usr(more: &[(&'static str, u8, usize, usize)]) -> Vec<u8> {
    let regions: Vec<_> = [("USR", 0x92, 0xED000, 0x12000)].into_iter().chain(more.iter().copied()).collect();
    image_016_with(b"FM-1_016\0", 0xBA000, &regions)
}

#[test]
fn package_resources_with_an_address_are_written() {
    let image = image_with_usr(&[]);
    let res: Vec<u8> = (0..0x11000).map(|i| (i % 251) as u8).collect();
    let raw = package_with("FM-1_016", &image[..0xA9000],
                           &[(RESOURCE_TYPE, 0xED000, "res.bin", &res), (102, 0, "crcs.bin", &[1, 2, 3])]);
    let mut s = fm1_session(image.clone(), "resource-written");
    let p = s.plan_firmware(&raw).unwrap();
    assert!(p.warnings.is_empty(), "the area is blank: {:?}", p.warnings);
    assert_eq!(p.allowed, vec![(BOOT_AREA, 0xA9000), (0xED000, 0xFE000)]);
    assert!(p.notes.iter().any(|n| n == "Writes the package's res.bin (0xED000-0xFDFFF)."), "{:?}", p.notes);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.mem[0xED000..0xFE000], res[..]);
    assert_eq!(s.dev.mem[0xA9000..0xED000], image[0xA9000..0xED000]);
    assert_eq!(s.dev.mem[0xFE000..], image[0xFE000..]);
}

#[test]
fn package_resource_over_data_warns() {
    let image = image_with_usr(&[]);
    let raw = package_with("FM-1_016", &image[..0xA9000], &[(RESOURCE_TYPE, 0xED000, "res.bin", &[7; 0x3000])]);
    let mut flash = image.clone();
    flash[0xEE000..0xEF000].fill(0x55);
    let p = fm1_session(flash.clone(), "resource-over-data").plan_firmware(&raw).unwrap();
    assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
    assert!(p.warnings[0].contains("res.bin replaces what this unit holds at 0xEE000-0xEEFFF (sounds)"), "{:?}", p.warnings);
    assert_eq!(p.allowed[1], (0xED000, 0xF0000), "written all the same, as its installer would");
    // only what changes is named: a sector already holding the resource isn't
    flash[0xED000..0xEE000].fill(0x55);
    flash[0xEE000..0xEF000].fill(7);
    flash[0xEF000..0xF0000].fill(0x55);
    let p = fm1_session(flash.clone(), "resource-partly-there").plan_firmware(&raw).unwrap();
    assert!(p.warnings[0].contains("at 0xED000-0xEDFFF, 0xEF000-0xEFFFF (sounds)"), "{:?}", p.warnings);
    // nothing to say, or write, when it is all there
    flash[0xED000..0xF0000].fill(7);
    let p = fm1_session(flash, "resource-there").plan_firmware(&raw).unwrap();
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    assert!(p.notes.iter().any(|n| n == "The package's res.bin is already in place (0xED000-0xEFFFF)."), "{:?}", p.notes);
    assert_eq!(p.allowed, vec![(BOOT_AREA, 0xA9000)]);
}

#[test]
fn stock_015_layout_shrub_resource_replaces_the_sounds() {
    // Shrub's packages carry the stock 015 table; its wavetables go in USR, 0xEA000
    let mut stock = need!("fm1-stock.bin");
    stock[0xEA000..0xFC000].fill(0x55); // the test backup's sounds are blank
    let flash = Package::parse(&need!("fm1-015.fwsc")).unwrap().flash;
    let raw = package_with("FM-1_015", &flash, &[(RESOURCE_TYPE, 0xEA000, "res.bin", &[3; 0x12000])]);
    let p = fm1_session(stock, "shrub-on-stock").plan_firmware(&raw).unwrap();
    assert!(p.allowed.contains(&(0xEA000, 0xFC000)), "{:?}", p.allowed);
    assert!(p.warnings.iter().any(|w| w.contains("res.bin replaces") && w.contains("sounds")), "{:?}", p.warnings);
}

#[test]
fn shrub_on_a_stock_smk37_replaces_presets_and_sounds() {
    // Shrub's SMK-37 build: VM up to the calibration, BTIF 0xE9000, USR 0xEA000-0xFBFFF
    let stock = need!("smk37-stock.bin");
    let image = image_016_with(b"SMK-37 Pro_016\0", 0x9D000, &[("USR", 0x92, 0xEA000, 0x12000)]);
    let raw = package_with("SMK-37 Pro_016", &image[..0xA9000], &[(RESOURCE_TYPE, 0xEA000, "res.bin", &[3; 0x12000])]);
    let p = session(stock.clone()).plan_firmware(&raw).unwrap();
    assert!(p.allowed.contains(&(0xEA000, 0xFC000)), "{:?}", p.allowed);
    let w = p.warnings.iter().find(|w| w.contains("res.bin replaces")).unwrap();
    assert!(w.contains("(presets, sounds)"), "{w}");
    assert_eq!(p.target[0xC1000..0xC2000], stock[0xC1000..0xC2000], "the calibration stays");
    assert_eq!(p.target[0xFC000..], stock[0xFC000..]);
}

#[test]
fn package_resources_go_only_where_the_firmware_declares() {
    let image = image_with_usr(&[]);
    // USR, then a region reaching the key and MAC
    let split = image_016_with(b"FM-1_016\0", 0xBA000, &[("USR", 0x92, 0xED000, 0x6000), ("TAIL", 0x92, 0xF3000, 0xD000)]);
    let cases = [
        (&image, 0xA9000, None, 0x1000, "doesn't say where it goes"),
        (&image, 0xA9000, Some(0xED100), 0x1000, "not on a sector boundary"),
        (&image, 0xA9000, Some(0x1000), 0x1000, "in the boot area"),
        (&image, 0xA9000, Some(0xFE000), 0x3000, "runs past the flash"),
        (&image, 0xA9000, Some(0xED000), 0x800, "not whole sectors"),
        (&image, 0xA9000, Some(0xED000), 0, "not whole sectors"),
        (&image, 0xA9000, Some(0x10000), 0x1000, "inside the firmware"),
        (&image, 0xA9000, Some(0xFFFFF000), 0x1000, "runs past the flash"),
        (&image, 0xA9000, Some(0xA9000), 0x1000, "not inside one data region"),
        (&image, 0xA9000, Some(0xDA000), 0x14000, "not inside one data region"), // SEQ64 into BTIF
        (&split, 0xA9000, Some(0xF2000), 0x2000, "not inside one data region"),
        (&split, 0xA9000, Some(0xFE000), 0x2000, "holds this unit's factory data"),
    ];
    for (img, end, at, len, why) in cases {
        let s = fm1_session(img.to_vec(), "resource-refused");
        let raw = package_with("FM-1_016", &img[..end], &[(RESOURCE_TYPE, at.unwrap_or(0), "res.bin", &vec![0xA5; len])]);
        let p = s.plan_firmware(&raw).unwrap();
        assert!(p.warnings.iter().any(|w| w.starts_with("The package's res.bin is not written") && w.contains(why)),
                "{why}: {:?}", p.warnings);
        assert_eq!(p.allowed, vec![(BOOT_AREA, end)], "{why}");
        assert_eq!(p.target[end..], s.flash[end..], "{why}");
    }
}

#[test]
fn a_firmware_reaching_past_its_image_is_refused() {
    // PRCT, the firmware's own area, to 0xA8FFF: a flash image ending before it leaves the
    // rest to what the unit holds, and a resource could land there
    let image = image_with_usr(&[]);
    let s = fm1_session(image.clone(), "firmware-past-image");
    let raw = package_with("FM-1_016", &image[..0x50000], &[(RESOURCE_TYPE, 0x60000, "res.bin", &[1; 0x1000])]);
    match s.plan_firmware(&raw) {
        Err(Error::Refused(m)) => assert!(m.contains("reaches past its flash image (to 0xA8FFF, the image ends at 0x4FFFF)"), "{m}"),
        _ => panic!("not refused"),
    }
    assert!(s.plan_firmware(&package("FM-1_016", &image[..0xA9000])).is_ok());
}

#[test]
fn overlapping_package_resources_write_the_first() {
    let image = image_with_usr(&[]);
    let raw = package_with("FM-1_016", &image[..0xA9000], &[
        (RESOURCE_TYPE, 0xED000, "a.bin", &[1; 0x2000]), (RESOURCE_TYPE, 0xEE000, "b.bin", &[2; 0x1000]),
        (RESOURCE_TYPE, 0xF0000, "c.bin", &[3; 0x1000]),
    ]);
    let p = fm1_session(image, "resource-overlap").plan_firmware(&raw).unwrap();
    assert_eq!(p.warnings, vec!["The package's b.bin is not written: it overlaps the package's a.bin.".to_string()]);
    assert_eq!(p.allowed, vec![(BOOT_AREA, 0xA9000), (0xED000, 0xEF000), (0xF0000, 0xF1000)]);
    assert!(p.target[0xED000..0xEF000].iter().all(|&b| b == 1));
}

#[test]
fn factory_data_is_kept_whatever_the_model() {
    // an SMK-37 set to FM-1: its calibration is found and kept all the same
    let mut image = image_with_usr(&[]);
    image[0xC1224..0xC122C].copy_from_slice(b"trimdat\0");
    let mut s = fm1_session(image.clone(), "marked-as-fm1");
    s.board_override = Some(&FM1);
    let raw = package_with("FM-1_016", &image[..0xA9000], &[(RESOURCE_TYPE, 0xC0000, "res.bin", &[1; 0x2000])]);
    let p = s.plan_firmware(&raw).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("0xC0000-0xC1FFF holds this unit's factory data")), "{:?}", p.warnings);
    assert_eq!(p.target[0xC0000..0xC2000], image[0xC0000..0xC2000]);
    // and a flash image reaching it is refused, as one reaching the key and MAC
    assert!(matches!(s.plan_firmware(&package("FM-1_016", &image[..0xC2000])), Err(Error::Refused(_))));
    let s = fm1_session(image_with_usr(&[]), "fm1-key");
    assert!(matches!(s.plan_firmware(&package("FM-1_016", &image_with_usr(&[]))), Err(Error::Refused(_))));
    assert!(s.plan_firmware(&package("FM-1_016", &image_with_usr(&[])[..0xFF000])).is_ok());
}

#[test]
fn package_resource_names_and_crc() {
    let flash = fm1_016_image();
    let pkg = |name: &str| Package::parse(&package_with("FM-1_016", &flash[..0xA9000], &[(RESOURCE_TYPE, 0xED000, name, &[7; 0x1000])]));
    assert_eq!(pkg("res\x1b[31m\n").unwrap().resources[0].name, "res?[31m?", "printable only");
    assert_eq!(pkg("").unwrap().resources[0].name, "resource");
    assert_eq!(pkg("flash.bin").unwrap().flash.len(), 0xA9000, "a resource named flash.bin doesn't replace it");
    let first = package_files("FM-1_016", &[(RESOURCE_TYPE, 0xED000, "flash.bin", &[7; 0x1000]), (0, 0, "flash.bin", &flash[..0xA9000])]);
    assert_eq!(Package::parse(&first).unwrap().flash.len(), 0xA9000, "nor one before it");
    let mut raw = package_with("FM-1_016", &flash[..0xA9000], &[(RESOURCE_TYPE, 0xED000, "res.bin", &[7; 0x1000])]);
    *raw.last_mut().unwrap() ^= 1;
    assert!(Package::parse(&raw).is_err_and(|e| e.0.contains("res.bin CRC")));
}

#[test]
fn open_bootloader_and_back_to_stock() {
    let stock = need!("smk37-stock.bin");
    let mut s = session(stock.clone());
    let p = s.plan_bootloader(None, None).unwrap();
    assert!(!p.sectors.is_empty() && p.sectors.iter().all(|&a| a < BOOT_AREA));
    apply(&mut s, &p).unwrap();
    assert_eq!(bootloader_identity(&stored_bootloader(&s.dev.mem).unwrap()).unwrap().0, "smk37");
    assert_eq!(s.dev.mem[BOOT_AREA..], stock[BOOT_AREA..]);
    assert_eq!(boot_table(&s.dev.mem)[1].addr as usize, CONFIG_AT);
    let p = s.plan_bootloader(None, Some(&need!("smk37-016.fwsc"))).unwrap();
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.mem, stock);
    let (fm1, _) = bundled_bootloader(&FM1).unwrap();
    assert!(matches!(s.plan_bootloader(Some(fm1), None), Err(Error::Refused(_))));
}

#[test]
fn restore_same_unit_other_unit_other_model() {
    let stock = need!("smk37-stock.bin");
    let mut s = session(need!("smk37-snoop37.bin"));
    let p = s.plan_restore(&stock, None, false).unwrap();
    assert_eq!(p.allowed, vec![(0, 0x100000)]);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.mem, stock);
    let mut other = stock.clone();
    other[0xC1100] ^= 0xFF;
    other[0xFF800] ^= 0xFF;
    let s = session(stock.clone());
    let p = s.plan_restore(&other, None, false).unwrap();
    assert!(!p.warnings.is_empty() && p.sectors.is_empty());
    assert!(matches!(s.plan_restore(&need!("fm1-stock.bin"), None, false), Err(Error::Refused(_))));
}

#[test]
fn a_restore_can_keep_the_units_bootloader() {
    let (boot, _) = bundled_bootloader(&FM1).unwrap();
    let current = with_boot_area(fm1_016_image(), boot);
    // an older backup: an older bootloader, and other firmware data
    let mut backup = with_boot_area(fm1_016_image(), &older_size(boot));
    backup[0x80000] = 0x42;
    let mut s = fm1_session(current.clone(), "keep-boot");
    let whole = s.plan_restore(&backup, None, false).unwrap();
    assert!(whole.sectors.iter().any(|&a| a < BOOT_AREA), "the backup's bootloader goes back");
    let p = s.plan_restore(&backup, None, true).unwrap();
    assert!(p.allowed.iter().all(|&(a, _)| a >= BOOT_AREA), "{:?}", p.allowed);
    assert!(p.notes.iter().any(|n| n.contains("keeps its bootloader")), "{:?}", p.notes);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.mem[..BOOT_AREA], current[..BOOT_AREA]);
    assert_eq!(s.dev.mem[0x80000], 0x42);
    // a damaged bootloader is kept only with a warning
    let mut damaged = current;
    damaged[..BOOT_AREA].fill(0xFF);
    let p = fm1_session(damaged, "damaged-boot").plan_restore(&backup, None, true).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("may not start")), "{:?}", p.warnings);
}

#[test]
fn write_retried_then_refused() {
    let mut s = session(need!("smk37-snoop37.bin"));
    let p = s.plan_firmware(&need!("smk37-016.fwsc")).unwrap();
    s.dev.fail_writes = 1;
    apply(&mut s, &p).unwrap();
    let mut s = session(need!("smk37-snoop37.bin"));
    let p = s.plan_firmware(&need!("smk37-016.fwsc")).unwrap();
    s.dev.fail_writes = usize::MAX;
    assert!(matches!(apply(&mut s, &p), Err(Error::Refused(_))));
}

fn own(mem: Vec<u8>, id: &str) -> FakeFlash {
    let mut f = FakeFlash::new(mem);
    f.own = Some(id.into());
    f
}

#[test]
fn own_loader_reads_once_and_verifies_by_crc32() {
    let mut s = session_with(own(need!("smk37-snoop37.bin"), "1120050204010521"));
    assert_eq!(s.dev.reads, 1, "one read plus the chip's CRC32");
    assert_eq!(s.unit_id.as_deref(), Some("1120050204010521"));
    let p = s.plan_firmware(&need!("smk37-016.fwsc")).unwrap();
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.reads, 1, "verified by CRC32, not read back");
    let stock = need!("smk37-stock.bin");
    assert_eq!(s.dev.mem[BOOT_AREA..0x9D000], stock[BOOT_AREA..0x9D000]);
    // a corrupted program is caught by the CRC32 and rewritten
    let mut s = session_with(own(need!("smk37-snoop37.bin"), "x"));
    let p = s.plan_firmware(&need!("smk37-016.fwsc")).unwrap();
    s.dev.fail_writes = 1;
    apply(&mut s, &p).unwrap();
    assert_eq!(s.dev.mem[BOOT_AREA..0x9D000], stock[BOOT_AREA..0x9D000]);
}

#[test]
fn unit_id_decides_same_unit() {
    let stock = need!("smk37-stock.bin");
    let mut other = stock.clone();
    other[0xC1100] ^= 0xFF;             // factory data differs ...
    let s = session_with(own(stock.clone(), "aaaaaaaaaaaaaaaa"));
    let p = s.plan_restore(&other, Some("aaaaaaaaaaaaaaaa"), false).unwrap();
    assert_eq!(p.allowed, vec![(0, 0x100000)], "... but the IDs say it is this unit's backup");
    let p = s.plan_restore(&stock, Some("bbbbbbbbbbbbbbbb"), false).unwrap();
    assert!(!p.warnings.is_empty() && p.allowed != vec![(0, 0x100000)], "identical data, another unit's ID");
}

#[test]
fn backup_names_include_the_installed_firmware_when_known() {
    let mut s = fm1_session(image_016(b"FM-1_016\0"), "original");
    assert!(s.backup_stem().ends_with("-FM-1-016-stock"));
    for (text, suffix) in [
        ("SMK-37 Elite_49010004", "-SMK-37-Elite_49010004"),
        ("../Example: A + B?/1.5.", "-Example-A-+-B-1.5"),
        ("unknown", ""),
        ("none", ""),
    ] {
        s.analysis.firmware_text = text.into();
        let stem = s.backup_stem();
        assert!(stem.starts_with("fm1-"));
        assert_eq!(&stem["fm1-YYYYMMDD-HHMMSS".len()..], suffix);
    }
}

#[test]
fn backup_pairs_round_trip_beyond_windows_max_path() {
    let mut s = fm1_session(image_016(b"FM-1_901\0SHRUB\0SHRUB V2.55\0"), "0123456789ABCDEF");
    let root = s.backup_dir.clone();
    for _ in 0..6 {
        s.backup_dir.push("鍵盤-01234567890123456789012345678901234567890123456789");
    }
    let export = s.save_backup(Some(&s.backup_dir.join("exports"))).unwrap();
    assert!(export.to_string_lossy().encode_utf16().count() > 260);
    assert!(export.file_name().unwrap().to_string_lossy().ends_with("-SHRUB-V2.55.bin"));
    let manual = s.save_backup_as(s.backup_dir.join("my backup 1.0")).unwrap();
    let original = s.flash.clone();
    apply(&mut s, &one_sector_change(&original)).unwrap();
    let recovery = s.recovery_path().unwrap();
    assert!(recovery.file_name().unwrap().to_string_lossy().ends_with("-SHRUB-V2.55.bin"));
    for path in [export.as_path(), manual.as_path(), recovery] {
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(bytes, original);
        crate::ops::check_backup_file(path, &bytes).unwrap();
        let unit = crate::ops::backup_unit_id(path);
        assert_eq!(unit, s.unit_id);
        s.plan_restore(&bytes, unit.as_deref(), false).unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn save_as_keeps_the_name_folder_and_restore_metadata() {
    let s = session_with(own(vec![0x5A; FLASH_SIZE], "0123456789ABCDEF"));
    let dir = s.backup_dir.with_extension("custom");
    std::fs::create_dir_all(&dir).unwrap();
    for (chosen, expected) in [("My backup", "My backup.bin"), ("Before 1.0.4", "Before 1.0.4.bin"),
                               ("鍵盤.bin", "鍵盤.bin"), ("Original.BIN", "Original.BIN")] {
        let path = s.save_backup_as(dir.join(chosen)).unwrap();
        assert_eq!(path, dir.join(expected));
        assert!(s.recovery_path().is_none());
        let data = std::fs::read(&path).unwrap();
        assert_eq!(data, s.flash);
        assert_eq!(crate::ops::backup_unit_id(&path), s.unit_id);
        crate::ops::check_backup_file(&path, &data).unwrap();
        let mut changed = data;
        changed[0] ^= 1;
        assert!(crate::ops::check_backup_file(&path, &changed).is_err());
    }
    assert!(!s.backup_dir.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn save_as_never_replaces_either_file_or_claims_a_failed_backup() {
    let s = session(vec![0xFF; FLASH_SIZE]);
    let dir = s.backup_dir.clone();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mine.bin");
    let json = path.with_extension("json");
    for (taken, other) in [(&path, &json), (&json, &path)] {
        std::fs::write(taken, b"keep").unwrap();
        assert!(matches!(s.save_backup_as(path.clone()), Err(Error::Refused(_))));
        assert_eq!(std::fs::read(taken).unwrap(), b"keep");
        assert!(!other.exists());
        assert!(s.recovery_path().is_none());
        std::fs::remove_file(taken).unwrap();
    }
    assert_eq!(s.save_backup_as(path.clone()).unwrap(), path);
    assert!(s.save_backup_as(dir.join("missing/new.bin")).is_err());
    assert!(s.recovery_path().is_none());
    assert!(path.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

fn one_sector_change(original: &[u8]) -> Plan {
    let mut target = original.to_vec();
    target[0x5000] = 0;
    Plan::new("test".into(), original, target, vec![(0, FLASH_SIZE)], vec![], vec![]).unwrap()
}

#[test]
fn manual_export_cannot_be_the_only_backup_when_the_session_is_lost() {
    let original = vec![0x5A; FLASH_SIZE];
    let mut s = session(original.clone());
    let external = s.backup_dir.with_extension("removable");
    std::fs::create_dir_all(&external).unwrap();
    s.save_backup_as(external.join("before.bin")).unwrap();
    let plan = one_sector_change(&original);

    // Even a valid export must not allow an erase without the automatic copy.
    std::fs::write(&s.backup_dir, b"blocked").unwrap();
    assert!(matches!(apply(&mut s, &plan), Err(Error::Io(_))));
    assert!(s.recovery_path().is_none());
    assert!(!s.backup_stem().ends_with("-partial"));
    assert_eq!(s.dev.mem, original);
    std::fs::remove_file(&s.backup_dir).unwrap();

    // The external drive disappears at erase and USB fails on programming.
    s.dev.disconnect_on_program = true;
    let dir = s.backup_dir.clone();
    let result = s.apply(&plan, &mut |event| {
        if let crate::ops::Event::Erase(_) = event {
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            std::fs::remove_dir_all(&external).unwrap();
        }
    }, &mut |_| {});
    assert!(matches!(result, Err(Error::Usb(_))));
    assert!(s.backup_stem().ends_with("-partial"));
    assert_eq!(s.dev.mem[0x5000], 0xFF);
    let path = s.recovery_path().unwrap().to_owned();
    drop(s);
    assert_eq!(path.parent(), Some(dir.as_path()));
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(path.with_extension("json").is_file());
    crate::ops::check_backup_file(&path, &original).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn save_as_after_failed_verification_preserves_the_original_recovery_pair() {
    for changed in ["bin", "json"] {
        let original = image_016(b"FM-1_901\0SHRUB\0SHRUB V2.55\0");
        let mut s = fm1_session(original.clone(), "0123456789ABCDEF");
        let mut target = image_016(b"FM-1_902\0OTHER\0OTHER V9.99\0");
        // The app verifies, but a later range fails on both attempts.
        target[0x9000] = 0;
        let plan = Plan::new("test".into(), &original, target, vec![(0, FLASH_SIZE)], vec![], vec![]).unwrap();
        s.dev.fail_at = Some(0x9000);
        s.dev.fail_writes = 2;
        assert!(matches!(apply(&mut s, &plan), Err(Error::Refused(_))));
        assert_eq!(Analysis::new(&s.flash, Some(FM1.flash_id), CHIP_KEY).firmware_text, "OTHER V9.99");
        let path = s.recovery_path().unwrap().to_owned();
        assert!(path.file_stem().unwrap().to_string_lossy().ends_with("-SHRUB-V2.55"));
        let json = std::fs::read(path.with_extension("json")).unwrap();
        assert!(std::str::from_utf8(&json).unwrap().contains(r#""firmware": "SHRUB V2.55""#));

        assert!(s.backup_stem().ends_with("-partial"));
        let manual = s.save_backup_as(s.backup_dir.join("my export.bin")).unwrap();
        assert!(manual.ends_with("my export.bin"));
        assert_eq!(std::fs::read(&manual).unwrap(), s.flash);
        let metadata = std::fs::read_to_string(manual.with_extension("json")).unwrap();
        assert!(metadata.contains(r#""firmware": "partial""#));
        assert!(metadata.contains(r#""app": "UNVERIFIED (write interrupted)""#));
        crate::ops::check_backup_file(&manual, &s.flash).unwrap();
        assert_eq!(s.recovery_path(), Some(path.as_path()));

        let file = path.with_extension(changed);
        let mut bytes = std::fs::read(&file).unwrap();
        bytes[0] ^= 1;
        std::fs::write(&file, &bytes).unwrap();
        apply(&mut s, &plan).unwrap();
        assert!(s.backup_stem().ends_with("-OTHER-V9.99"));
        assert_eq!(s.analysis.app_status, AppStatus::Ok);
        let replacement = s.recovery_path().unwrap();
        assert_ne!(replacement, path);
        let stem = path.file_stem().unwrap().to_string_lossy();
        assert_eq!(replacement.file_name().unwrap().to_string_lossy(), format!("{stem}-2.bin"));
        assert_eq!(std::fs::read(replacement).unwrap(), original);
        assert_eq!(std::fs::read(replacement.with_extension("json")).unwrap(), json);
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        std::fs::remove_dir_all(&s.backup_dir).unwrap();
    }
}

#[test]
fn bootloader_write_does_not_clear_an_interrupted_firmware_export() {
    let original = with_boot_area(fm1_016_image(), &stock_boot());
    let mut s = fm1_on(original.clone());
    let mut target = image_016(b"FM-1_902\0OTHER\0OTHER V9.99\0");
    // Both sectors are in one run. Only the second needs a retry.
    target[0x8000] = 1;
    target[0x9000] = 2;
    let raw = package("FM-1_902", &target[..0xA9000]);
    let firmware = s.plan_firmware(&raw).unwrap();
    s.dev.fail_at = Some(0x9000);
    s.dev.fail_writes = 2;
    assert!(matches!(apply(&mut s, &firmware), Err(Error::Refused(_))));
    let recovery = s.recovery_path().unwrap().to_owned();

    let boot = s.plan_bootloader(None, None).unwrap();
    assert!(!boot.sectors.is_empty());
    apply(&mut s, &boot).unwrap();
    assert_eq!(stored_bootloader(&s.flash).unwrap(), bundled_bootloader(&FM1).unwrap().0);
    assert_eq!(s.analysis.app_status, AppStatus::Unverified);
    assert!(s.backup_stem().ends_with("-partial"));
    let export = s.save_backup(None).unwrap();
    let json = std::fs::read_to_string(export.with_extension("json")).unwrap();
    assert!(json.contains(r#""firmware": "partial""#));
    assert_eq!(std::fs::read(&recovery).unwrap(), original);

    let retry = s.plan_firmware(&raw).unwrap();
    assert_eq!(retry.sectors, [0x9000]);
    apply(&mut s, &retry).unwrap();
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    assert!(s.backup_stem().ends_with("-OTHER-V9.99"));
    std::fs::remove_dir_all(&s.backup_dir).unwrap();
}

#[test]
fn each_interrupted_range_needs_verification_or_restoration() {
    let original = fm1_016_image();
    let mut s = fm1_on(original.clone());
    for addr in [0x8000, 0x9000] {
        let mut target = s.flash.clone();
        target[addr] = 0;
        let plan = s.plan_restore(&target, None, false).unwrap();
        s.dev.fail_writes = 2;
        assert!(matches!(apply(&mut s, &plan), Err(Error::Refused(_))));
    }

    // Repairing just the last failure leaves the first one unresolved.
    let mut target = s.flash.clone();
    target[0x9000..0xA000].copy_from_slice(&original[0x9000..0xA000]);
    let repair = s.plan_restore(&target, None, false).unwrap();
    assert_eq!(repair.sectors, [0x9000]);
    apply(&mut s, &repair).unwrap();
    assert_eq!(s.analysis.app_status, AppStatus::Unverified);
    assert!(s.backup_stem().ends_with("-partial"));

    let restore = s.plan_restore(&original, None, false).unwrap();
    assert_eq!(restore.sectors, [0x8000]);
    apply(&mut s, &restore).unwrap();
    assert_eq!(s.flash, original);
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    assert!(s.backup_stem().ends_with("-FM-1-016-stock"));
    std::fs::remove_dir_all(&s.backup_dir).unwrap();
}

#[test]
fn failed_write_that_reads_back_as_the_original_needs_no_restore() {
    let original = fm1_016_image();
    let mut s = fm1_on(original.clone());
    let mut target = original.clone();
    // Both failed attempts flip the only changed bit back to its original value.
    target[0x9000 + crate::formats::SECTOR / 2] ^= 1;
    let plan = s.plan_restore(&target, None, false).unwrap();
    s.dev.fail_writes = 2;
    assert!(matches!(apply(&mut s, &plan), Err(Error::Refused(_))));
    assert_eq!(s.dev.programmed, 2);
    assert_eq!(s.dev.mem, original);
    assert_eq!(s.flash, original);
    assert!(s.plan_restore(&original, None, false).unwrap().sectors.is_empty());
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    assert!(s.backup_stem().ends_with("-FM-1-016-stock"));
    let export = s.save_backup(None).unwrap();
    let json = std::fs::read_to_string(export.with_extension("json")).unwrap();
    assert!(json.contains(r#""firmware": "FM-1 016 (stock)""#));
    assert!(json.contains(r#""app": "OK""#));

    // A later unrelated change must not bring back a stale sector warning.
    let mut other = original;
    other[0x8000] ^= 1;
    let change = s.plan_restore(&other, None, false).unwrap();
    apply(&mut s, &change).unwrap();
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    std::fs::remove_dir_all(&s.backup_dir).unwrap();
}

#[test]
fn restoring_the_original_image_can_skip_a_failed_sector_that_already_matches() {
    let original = fm1_016_image();
    let mut s = fm1_on(original.clone());
    let mut target = original.clone();
    target[0x8000] ^= 1;
    // FakeFlash flips exactly this bit back on both programming attempts.
    target[0x9000 + crate::formats::SECTOR / 2] ^= 1;
    let plan = s.plan_restore(&target, None, false).unwrap();
    s.dev.fail_at = Some(0x9000);
    s.dev.fail_writes = 2;
    assert!(matches!(apply(&mut s, &plan), Err(Error::Refused(_))));
    assert!(s.backup_stem().ends_with("-partial"));

    let restore = s.plan_restore(&original, None, false).unwrap();
    assert_eq!(restore.sectors, [0x8000]);
    apply(&mut s, &restore).unwrap();
    assert_eq!(s.flash, original);
    assert_eq!(s.analysis.app_status, AppStatus::Ok);
    std::fs::remove_dir_all(&s.backup_dir).unwrap();
}

#[test]
fn retry_rechecks_the_original_path_after_a_failed_replacement() {
    let original = vec![0x5A; FLASH_SIZE];
    let mut s = session(original.clone());
    let plan = one_sector_change(&original);
    s.dev.fail_writes = 2;
    assert!(matches!(apply(&mut s, &plan), Err(Error::Refused(_))));
    let path = s.recovery_path().unwrap().to_owned();
    let offline = s.backup_dir.with_extension("offline");
    std::fs::rename(&s.backup_dir, &offline).unwrap();
    std::fs::write(&s.backup_dir, b"blocked").unwrap();
    assert!(matches!(apply(&mut s, &plan), Err(Error::Io(_))));
    assert_eq!(s.dev.programmed, 2);
    assert_eq!(s.recovery_path(), Some(path.as_path()));

    std::fs::remove_file(&s.backup_dir).unwrap();
    std::fs::rename(offline, &s.backup_dir).unwrap();
    apply(&mut s, &plan).unwrap();
    assert_eq!(s.recovery_path(), Some(path.as_path()));
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(&s.backup_dir).unwrap().count(), 2);
    std::fs::remove_dir_all(&s.backup_dir).unwrap();
}

#[test]
fn backups_in_the_same_second_keep_both() {
    let dir = std::env::temp_dir().join(format!("mflasher-backups-{}", std::process::id()));
    let mut s = session(vec![0xFF; 0x100000]);
    let a = s.save_backup(Some(&dir)).unwrap();
    s.flash[0] = 0;
    let b = s.save_backup(Some(&dir)).unwrap();
    assert_ne!(a, b);
    assert_eq!(std::fs::read(&a).unwrap()[0], 0xFF);
    assert_eq!(std::fs::read(&b).unwrap()[0], 0);
    assert!(a.with_extension("json").exists() && b.with_extension("json").exists());
    // a name another M-Flasher took in the meantime is never written over
    let taken = std::fs::read(&a).unwrap();
    std::fs::remove_file(a.with_extension("json")).unwrap();
    let c = s.save_backup(Some(&dir)).unwrap();
    assert!(c != a && c != b);
    assert_eq!(std::fs::read(&a).unwrap(), taken);
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- run-ram ---

use crate::cli::RamJob;
use crate::jl::{Connection, crc_cipher};
use crate::scsi::{Data, Scsi};

/// A unit in download mode with a user program running: records every command
/// (CDB and OUT data) after the inquiry, echoes the opcode of every command
/// with a data-IN phase of 16 bytes, answers FD61 from a RAM that holds
/// `addr as u8 ^ 0x5A` everywhere.
#[derive(Default)]
pub struct MockRom {
    pub log: Vec<(Vec<u8>, Vec<u8>)>,
    /// A running M-Flasher loader: (version, address); answers FC40 as it does.
    pub loader: Option<(&'static str, u32)>,
    /// Fail this many FD61 commands (a transfer error), then work.
    pub fail_reads: usize,
    /// Send one byte less than asked for in FD61.
    pub short_reads: bool,
    /// Behave as the ROM and our loader do: without a loader the loader's
    /// commands are not answered, and a jump starts one.
    pub real_loader: bool,
    /// This many loader starts find no flash.
    pub no_flash_starts: usize,
    /// The running loader found no flash: FD05 is refused as out of range.
    pub no_flash: bool,
    /// What FC46 answers, then clears.
    pub last_error: u8,
    /// What the flash chip answers now (FC0A).
    pub flash_id: u32,
    /// The program never returns to the ROM: USB is gone before FB08's answer.
    pub lose_jump: bool,
    /// This many FB06 commands fail.
    pub fail_uploads: usize,
    /// This many FB08 commands fail before the unit gets them.
    pub fail_jumps: usize,
    /// This many FB08 commands start the loader, but their answer is lost.
    pub lose_jump_answers: usize,
    /// The inquiry's answer is this many bytes short (a transport out of step).
    pub short_inquiry: usize,
    /// This many inquiries fail (out of step, as on macOS after its disk driver).
    pub fail_inquiries: usize,
    /// This many FC40 commands fail (a transfer error).
    pub fail_identify: usize,
    /// This many FC0A commands fail (a transfer error).
    pub fail_online: usize,
    /// Commands the ROM doesn't know are answered without an echo, not refused.
    pub no_echo: bool,
}

/// The version in the bundled loader.
fn bundled_version() -> &'static str {
    let img: &'static [u8] = include_bytes!("../data/mflr-loader-a.bin");
    let at = img.windows(4).position(|w| w == b"MFLR").unwrap();
    std::str::from_utf8(&img[at + 4..at + 7]).unwrap()
}

impl Scsi for MockRom {
    fn execute(&mut self, cdb: &[u8], data: Data) -> Result<usize, ScsiError> {
        if cdb[0] == 0x12 {
            if self.fail_inquiries > 0 {
                self.fail_inquiries -= 1;
                return Err(ScsiError::Failed("command 0x1200: reading its status: Overflow".into()));
            }
            if let Data::In(b) = data {
                b[8..32].fill(b' ');
                b[8..12].copy_from_slice(b"WL82");
                b[16..25].copy_from_slice(b"UBOOT1.00");
            }
            return Ok(36 - self.short_inquiry);
        }
        let op = u16::from_be_bytes([cdb[0], cdb[1]]);
        match data {
            Data::Out(d) => {
                self.log.push((cdb.to_vec(), d.to_vec()));
                if self.fail_uploads > 0 {
                    self.fail_uploads -= 1;
                    return Err(ScsiError::Failed("transfer failed".into()));
                }
                Ok(d.len())
            }
            Data::None => unreachable!(),
            Data::In(b) => {
                self.log.push((cdb.to_vec(), vec![]));
                if op == 0xFB08 && self.lose_jump {
                    return Err(ScsiError::Failed("No such device".into()));
                }
                if op == 0xFB08 && self.fail_jumps > 0 {
                    self.fail_jumps -= 1;
                    return Err(ScsiError::Failed("transfer failed".into()));
                }
                if op == 0xFD61 {
                    if self.fail_reads > 0 {
                        self.fail_reads -= 1;
                        return Err(ScsiError::Failed("transfer failed".into()));
                    }
                    let a = u32::from_be_bytes(cdb[2..6].try_into().unwrap());
                    for (i, x) in b.iter_mut().enumerate() {
                        *x = (a as usize + i) as u8 ^ 0x5A;
                    }
                    return Ok(b.len() - self.short_reads as usize);
                }
                b.fill(0);
                if op == 0xFC40 && self.fail_identify > 0 {
                    self.fail_identify -= 1;
                    return Err(ScsiError::Failed("transfer failed".into()));
                }
                if op == 0xFC0A && self.fail_online > 0 {
                    self.fail_online -= 1;
                    return Err(ScsiError::Failed("transfer failed".into()));
                }
                if self.real_loader {
                    if self.loader.is_none() && op != 0xFB08 {
                        if self.no_echo {
                            return Ok(b.len());
                        }
                        // the ROM does not know the command, and says so
                        return Err(ScsiError::Refused(format!("command 0x{op:04x} failed (status 1)")));
                    }
                    match op {
                        0xFB08 => {
                            let at = u32::from_be_bytes(cdb[2..6].try_into().unwrap());
                            self.loader = Some((bundled_version(), at));
                            self.no_flash = self.no_flash_starts > 0;
                            self.no_flash_starts = self.no_flash_starts.saturating_sub(1);
                            if self.lose_jump_answers > 0 {
                                self.lose_jump_answers -= 1;
                                return Err(ScsiError::Failed("transfer failed".into()));
                            }
                        }
                        0xFD05 if self.no_flash => {
                            self.last_error = 3;
                            return Ok(16);
                        }
                        0xFD05 => return Ok(b.len()),
                        0xFC0A => {
                            b[2] = 3;
                            b[4..8].copy_from_slice(&self.flash_id.to_le_bytes());
                        }
                        0xFC46 => {
                            b[2] = self.last_error;
                            self.last_error = 0;
                        }
                        _ => {}
                    }
                }
                b[..2].copy_from_slice(&cdb[..2]);
                if let (0xFC40, Some((v, at))) = (op, self.loader) {
                    b[2..6].copy_from_slice(b"MFLR");
                    b[6..9].copy_from_slice(v.as_bytes());
                    b[10..14].copy_from_slice(&at.to_be_bytes());
                }
                Ok(b.len())
            }
        }
    }
}

/// `Connection::start` on a mock unit: the log and the connection, or the error.
fn start(rom: MockRom) -> (Vec<String>, Result<Connection<MockRom>, ScsiError>) {
    let mut log = vec![];
    let flash_id = if rom.flash_id == 0 { 0xB36014 } else { rom.flash_id };
    let c = Connection::start("/dev/fake", MockRom { real_loader: true, flash_id, ..rom }, &mut |m| log.push(m));
    (log, c)
}

fn jumps(c: &Connection<MockRom>) -> Vec<u32> {
    c.device().log.iter().filter(|(cdb, _)| cdb[..2] == [0xFB, 0x08])
        .map(|(cdb, _)| u32::from_be_bytes(cdb[2..6].try_into().unwrap())).collect()
}

const SLOT_A: u32 = 0x01C2_0000;
const SLOT_B: u32 = 0x01C2_8000;

#[test]
fn a_loader_that_has_the_flash_is_kept() {
    let (log, c) = start(MockRom::default());
    let c = c.ok().unwrap();
    assert_eq!(jumps(&c), vec![SLOT_A], "started once: {log:?}");
    assert_eq!(c.flash_id(), 0xB36014);

    let (log, c) = start(MockRom { loader: Some((bundled_version(), SLOT_B)), ..Default::default() });
    assert!(jumps(&c.ok().unwrap()).is_empty(), "reused: {log:?}");
    assert!(log[0].contains("already running"), "{log:?}");
}

#[test]
fn a_running_loader_without_flash_is_started_again_in_the_other_slot() {
    for (at, other) in [(SLOT_A, SLOT_B), (SLOT_B, SLOT_A)] {
        let (log, c) = start(MockRom { loader: Some((bundled_version(), at)), no_flash: true, ..Default::default() });
        let mut c = c.ok().unwrap();
        assert_eq!(jumps(&c), vec![other], "{log:?}");
        assert!(log.iter().any(|l| l.contains("found no flash chip")), "{log:?}");
        assert_eq!(c.flash_id(), 0xB36014);
        assert_eq!(c.read(0, 32, &mut |_| {}).unwrap().len(), 32);
    }
}

#[test]
fn a_loader_that_started_is_not_jumped_into_again() {
    // the jump's answer is lost, but the loader runs: asked, it answers from its slot
    let (log, c) = start(MockRom { lose_jump_answers: 1, ..Default::default() });
    let c = c.ok().unwrap();
    assert_eq!(jumps(&c), vec![SLOT_A], "one jump: {log:?}");
    assert_eq!(c.retries().0, 0);
    // the jump never reached the unit: no loader answers, and it is sent again
    let (log, c) = start(MockRom { fail_jumps: 2, ..Default::default() });
    let c = c.ok().unwrap();
    assert_eq!(jumps(&c), vec![SLOT_A; 3], "{log:?}");
    assert!(c.retries().1.starts_with("starting the loader"), "{:?}", c.retries());
    let (_, c) = start(MockRom { fail_jumps: 3, ..Default::default() });
    assert!(matches!(c, Err(ScsiError::Failed(t)) if t.contains("starting the loader")));
}

#[test]
fn an_inquiry_cut_short_is_a_failed_transfer() {
    // not the unit's names: tried again, as any failed transfer, then an error that says so
    match Connection::open("/dev/fake", MockRom { short_inquiry: 23, ..Default::default() }) {
        Err(ScsiError::Failed(t)) => assert!(t.contains("13 of 36 bytes"), "{t}"),
        _ => panic!("13 bytes are not an inquiry's answer"),
    }
}

#[test]
fn a_new_loader_without_flash_is_started_once_more() {
    let (log, c) = start(MockRom { no_flash_starts: 1, ..Default::default() });
    assert_eq!(jumps(&c.ok().unwrap()), vec![SLOT_A, SLOT_B], "{log:?}");
}

#[test]
fn a_flash_that_never_answers_is_a_clear_error() {
    let (log, c) = start(MockRom { no_flash_starts: 9, flash_id: 0xFFFFFF, ..Default::default() });
    let Err(ScsiError::Failed(e)) = c else { panic!("expected an error: {log:?}") };
    assert!(e.contains("0xFFFFFF") && e.contains("Nothing was written"), "{e}");
    assert_eq!(log.iter().filter(|l| l.starts_with("Starting")).count(), 2, "not tried for ever: {log:?}");
}

fn ram_unit(rom: MockRom) -> Connection<MockRom> {
    Connection::open("/dev/fake", rom).unwrap()
}

/// The commands that are not the loader probe (FC40).
fn sent(c: &Connection<MockRom>) -> Vec<&(Vec<u8>, Vec<u8>)> {
    c.device().log.iter().filter(|(cdb, _)| cdb[..2] != [0xFC, 0x40]).collect()
}

fn cdb16(head: &[u8]) -> Vec<u8> {
    let mut c = head.to_vec();
    c.resize(16, 0xFF);
    c
}

#[test]
fn run_ram_uploads_like_the_loader_and_jumps() {
    let image: Vec<u8> = (0..1300u32).map(|i| (i * 7 + 3) as u8).collect();
    let mut c = ram_unit(MockRom::default());
    c.run_ram(0x01C2_8000, &image).unwrap();
    let cmds = sent(&c);
    assert_eq!(cmds.len(), 4, "three blocks and the jump");
    for (i, (cdb, out)) in cmds[..3].iter().enumerate() {
        let plain = &image[i * 512..(i * 512 + 512).min(image.len())];
        // scrambled with the ROM's cipher: applying it again gives the image back
        assert_eq!(&crc_cipher(out, 0xFFFF_FFFF), plain);
        assert_ne!(out.as_slice(), plain);
        let mut head = vec![0xFB, 0x06];
        head.extend((0x01C2_8000u32 + 512 * i as u32).to_be_bytes());
        head.extend((plain.len() as u16).to_be_bytes());
        head.push(0);
        head.extend(crc16(out).to_le_bytes()); // over the transmitted (scrambled) block
        assert_eq!(cdb, &cdb16(&head), "block {i}");
    }
    assert_eq!(cmds[2].1.len(), 276);
    // FB08: entry address, target argument 1, a 16-byte answer
    assert_eq!(cmds[3].0, cdb16(&[0xFB, 0x08, 0x01, 0xC2, 0x80, 0x00, 0x00, 0x01]));
}

#[test]
fn run_ram_program_that_never_returns_is_not_a_failure() {
    let job = RamJob::new(&[0xAA; 600], Some("0x01C28000"), &[], None, None).unwrap();
    let mut c = ram_unit(MockRom { lose_jump: true, ..Default::default() });
    let mut log = vec![];
    job.run(&mut c, &mut |s| log.push(s)).unwrap();
    let ops: Vec<[u8; 2]> = sent(&c).iter().map(|(cdb, _)| [cdb[0], cdb[1]]).collect();
    assert_eq!(ops, vec![[0xFB, 6], [0xFB, 6], [0xFB, 8]], "the jump goes once");
    assert!(log.iter().any(|l| l.contains("can't be confirmed")), "{log:?}");
    assert!(!log.iter().any(|l| l.contains("still running")), "{log:?}");
}

#[test]
fn run_ram_calls_need_the_jump_answered() {
    let job = RamJob::new(&[0xAA; 16], Some("0x01C28000"), &["FC60".into()], None, None).unwrap();
    let mut c = ram_unit(MockRom { lose_jump: true, ..Default::default() });
    assert!(job.run(&mut c, &mut |_| {}).is_err());
    assert!(!sent(&c).iter().any(|(cdb, _)| cdb[0] == 0xFC), "the call is not sent");
}

#[test]
fn run_ram_upload_errors_are_still_errors() {
    let mut c = ram_unit(MockRom { fail_uploads: usize::MAX, ..Default::default() });
    assert!(c.run_ram(0x01C2_8000, &[1; 16]).is_err());
    assert!(!sent(&c).iter().any(|(cdb, _)| cdb[..2] == [0xFB, 0x08]), "no jump after a failed upload");
}

#[test]
fn run_ram_upload_sends_a_failed_block_again() {
    let mut c = ram_unit(MockRom { fail_uploads: 1, ..Default::default() });
    c.run_ram(0x01C2_8000, &[1; 16]).unwrap();
    let ops: Vec<[u8; 2]> = sent(&c).iter().map(|(cdb, _)| [cdb[0], cdb[1]]).collect();
    assert_eq!(ops, vec![[0xFB, 6], [0xFB, 6], [0xFB, 8]]);
    assert_eq!(sent(&c)[0], sent(&c)[1]);
}

#[test]
fn run_ram_upload_is_the_loaders_upload() {
    // the loader goes through the same blocks: the bundled loader's first
    // block, sent as the loader, is what run-ram sends for the same bytes
    let (addr, img) = (0x01C2_0000u32, include_bytes!("../data/mflr-loader-a.bin"));
    let mut c = ram_unit(MockRom::default());
    c.run_ram(addr, img).unwrap();
    let blocks: Vec<_> = sent(&c).iter().filter(|(cdb, _)| cdb[..2] == [0xFB, 0x06]).map(|(_, o)| o.clone()).collect();
    let expected: Vec<Vec<u8>> = img.chunks(512).map(|b| crc_cipher(b, 0xFFFF_FFFF)).collect();
    assert_eq!(blocks, expected);
}

#[test]
fn run_ram_address_checks() {
    use crate::jl::check_ram_range;
    assert!(check_ram_range(0x01C2_0000, 1).is_ok());
    assert!(check_ram_range(0x01C2_0000, 0x5FD80).is_ok(), "exactly fills it");
    assert!(check_ram_range(0x01C2_0000, 0x5FD81).is_err());
    assert!(check_ram_range(0x01C3_0000, 0x4FD80).is_ok(), "exactly fills the app slot");
    assert!(check_ram_range(0x01C3_0000, 0x4FD81).is_err());
    assert!(check_ram_range(0x01C7_FD7F, 1).is_ok());
    assert!(check_ram_range(0x01C7_FD7F, 2).is_err());
    assert!(check_ram_range(0x01C7_FD80, 1).is_err(), "the retained area is outside");
    assert!(check_ram_range(0x01C1_FFFF, 1).is_err());
    assert!(check_ram_range(0, 1).is_err());
    assert!(check_ram_range(0xFFFF_FFFF, 1).is_err());
    assert!(check_ram_range(0x01C2_0000, 0).is_err(), "empty image");
    // run_ram refuses before sending anything
    let mut c = ram_unit(MockRom::default());
    assert!(c.run_ram(0x01C1_0000, &[1; 16]).is_err());
    assert!(c.run_ram(0x01C7_FF00, &[1; 16]).is_err());
    assert!(c.run_ram(0x01C7_FC00, &[1; 0x181]).is_err());
    assert!(c.device().log.is_empty());
    // the command line says so before it connects
    let job = |addr: Option<&str>, len: usize| RamJob::new(&vec![0; len], addr, &[], None, None).map(|_| ());
    assert!(job(Some("0x01C28000"), 100).is_ok());
    assert!(job(Some("1c28000"), 100).is_ok());
    assert!(job(Some("0x01C30000"), 0x4FD80).is_ok());
    assert!(matches!(job(Some("0x01C30000"), 0x4FD81), Err(Error::Refused(_))));
    assert!(matches!(job(Some("0x01C7FD80"), 1), Err(Error::Refused(_))));
    assert!(matches!(job(Some("0x01C00000"), 1), Err(Error::Refused(_))));
    assert!(matches!(job(Some("zz"), 1), Err(Error::Refused(_))));
    assert!(matches!(job(None, 1), Err(Error::Refused(_))));
}

#[test]
fn run_ram_never_overwrites_the_running_loader() {
    let mut c = ram_unit(MockRom { loader: Some(("1.0", 0x01C2_0000)), ..Default::default() });
    assert!(c.run_ram(0x01C2_0000, &[1; 16]).is_err());
    assert!(c.run_ram(0x01C2_7F00, &[1; 512]).is_err(), "reaches into its slot");
    assert!(sent(&c).is_empty());
    c.run_ram(0x01C2_8000, &[1; 16]).unwrap();
    assert_eq!(sent(&c).len(), 2, "the other slot works while the loader runs");
    let mut c = ram_unit(MockRom { loader: Some(("1.0", 0x01C2_8000)), ..Default::default() });
    assert!(c.run_ram(0x01C2_C000, &[1; 16]).is_err());
    c.run_ram(0x01C2_0000, &[1; 0x8000]).unwrap();
}

#[test]
fn run_ram_call_sends_the_opcode_and_returns_the_answer() {
    let mut c = ram_unit(MockRom::default());
    let r = c.call_program(0xFC60).unwrap();
    assert_eq!(r[..2], [0xFC, 0x60]);
    assert_eq!(sent(&c)[0].0, cdb16(&[0xFC, 0x60]));
    c.call_program(0x0123).unwrap();
    assert_eq!(sent(&c)[1].0, cdb16(&[0x01, 0x23]));
    // flash erase / write, memory write and jump are not sent
    for op in [0xFB00, 0xFB01, 0xFB04, 0xFB06, 0xFB08] {
        assert!(c.call_program(op).is_err());
    }
    assert_eq!(sent(&c).len(), 2);
}

#[test]
fn run_ram_read_is_chunked_and_advances_the_address() {
    let mut c = ram_unit(MockRom::default());
    let mut seen = vec![];
    let data = c.read_ram(0x01C2_0010, 10000, &mut |d| seen.push(d)).unwrap();
    assert_eq!(data.len(), 10000);
    assert!(data.iter().enumerate().all(|(i, &b)| b == (0x01C2_0010usize + i) as u8 ^ 0x5A));
    assert_eq!(seen, vec![4096, 8192, 10000]);
    let cmds: Vec<_> = sent(&c).iter().map(|(cdb, _)| cdb.clone()).collect();
    assert_eq!(cmds, vec![
        cdb16(&[0xFD, 0x61, 0x01, 0xC2, 0x00, 0x10, 0x10, 0x00]),
        cdb16(&[0xFD, 0x61, 0x01, 0xC2, 0x10, 0x10, 0x10, 0x00]),
        cdb16(&[0xFD, 0x61, 0x01, 0xC2, 0x20, 0x10, 0x07, 0x10]),   // 1808 bytes
    ]);
    // exactly one chunk, and a length that is not a multiple of anything
    let mut c = ram_unit(MockRom::default());
    assert_eq!(c.read_ram(0x01C2_0000, 4096, &mut |_| {}).unwrap().len(), 4096);
    assert_eq!(sent(&c).len(), 1);
    assert_eq!(c.read_ram(0x01C2_0000, 1, &mut |_| {}).unwrap(), vec![0x5A]);
}

#[test]
fn run_ram_read_retries_a_failed_transfer_but_not_a_short_one_silently() {
    let mut c = ram_unit(MockRom { fail_reads: 1, ..Default::default() });
    assert_eq!(c.read_ram(0x01C2_0000, 100, &mut |_| {}).unwrap().len(), 100);
    assert_eq!(c.retries().0, 1);
    assert_eq!(sent(&c).len(), 2, "the same command twice");
    assert_eq!(sent(&c)[0], sent(&c)[1]);
    let mut c = ram_unit(MockRom { short_reads: true, ..Default::default() });
    let e = c.read_ram(0x01C2_0000, 100, &mut |_| {}).unwrap_err();
    assert!(e.to_string().contains("99 of 100"), "{e}");
}

#[test]
fn run_ram_command_line_job() {
    let dir = std::env::temp_dir().join(format!("mflasher-runram-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("ram.bin");
    let job = RamJob::new(&[0xAA; 600], Some("0x01C28000"), &["FC60".into(), "0xfc61".into()],
                          Some("0x01C28000:5000"), Some(out.to_str().unwrap())).unwrap();
    let mut c = ram_unit(MockRom::default());
    let mut log = vec![];
    job.run(&mut c, &mut |s| log.push(s)).unwrap();
    // 2 upload blocks, the jump, 2 calls, 2 read chunks, in this order
    let ops: Vec<[u8; 2]> = sent(&c).iter().map(|(cdb, _)| [cdb[0], cdb[1]]).collect();
    assert_eq!(ops, vec![[0xFB, 6], [0xFB, 6], [0xFB, 8], [0xFC, 0x60], [0xFC, 0x61], [0xFD, 0x61], [0xFD, 0x61]]);
    assert!(log.iter().any(|l| l.starts_with("0xFC60: fc 60 00")), "{log:?}");
    let got = std::fs::read(&out).unwrap();
    assert_eq!(got.len(), 5000);
    assert_eq!(got[0], (0x01C2_8000u32 as u8) ^ 0x5A);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_ram_command_line_checks() {
    let new = |calls: &[&str], read: Option<&str>, out: Option<&str>| {
        let calls: Vec<String> = calls.iter().map(|s| s.to_string()).collect();
        RamJob::new(&[1; 16], Some("0x01C20000"), &calls, read, out).map(|_| ())
    };
    assert!(new(&[], None, None).is_ok());
    assert!(new(&["FC60"], Some("01C20000:16"), Some("o.bin")).is_ok());
    assert!(new(&[], Some("0x01C20000:0x10"), Some("o.bin")).is_ok());
    assert!(new(&["10000"], None, None).is_err(), "more than 16 bits");
    assert!(new(&["xyz"], None, None).is_err());
    assert!(new(&["FB00"], None, None).is_err());
    assert!(new(&["fb08"], None, None).is_err());
    assert!(new(&[], Some("01C20000:16"), None).is_err(), "--read needs -o");
    assert!(new(&[], None, Some("o.bin")).is_err(), "-o needs --read");
    assert!(new(&[], Some("01C20000"), Some("o")).is_err(), "no length");
    assert!(new(&[], Some("01C20000:0"), Some("o")).is_err());
    assert!(new(&[], Some("01C20000:99999999999"), Some("o")).is_err());
    assert!(new(&[], Some("FFFFFFF0:32"), Some("o")).is_err(), "past the end of the address space");
}

#[test]
fn restart_uploads_the_reset_program_and_jumps_to_it() {
    let mut c = ram_unit(MockRom::default());
    assert_eq!(c.restart().unwrap(), 0x01C2_8000);
    let cmds = sent(&c);
    assert_eq!(cmds.len(), 2, "one block and the jump");
    assert_eq!(crc_cipher(&cmds[0].1, 0xFFFF_FFFF), crate::jl::RESTART);
    assert_eq!(cmds[1].0, cdb16(&[0xFB, 0x08, 0x01, 0xC2, 0x80, 0x00, 0x00, 0x01]));
    // the same upload as run-ram's
    let mut r = ram_unit(MockRom::default());
    r.run_ram(0x01C2_8000, &crate::jl::RESTART).unwrap();
    assert_eq!(sent(&r), cmds);
}

#[test]
fn restart_avoids_the_running_loader() {
    let mut c = ram_unit(MockRom { loader: Some(("1.0", 0x01C2_8000)), ..Default::default() });
    assert_eq!(c.restart().unwrap(), 0x01C2_0000);
    let mut c = ram_unit(MockRom { loader: Some(("1.0", 0x01C2_0000)), ..Default::default() });
    assert_eq!(c.restart().unwrap(), 0x01C2_8000);
}

#[test]
fn asks_for_the_sg_driver_only_when_a_unit_needs_it() {
    use crate::scsi::sg_missing_for_unit;
    let root = std::env::temp_dir().join(format!("mflasher-sg-{}", std::process::id()));
    let (class, usb) = (root.join("scsi_generic"), root.join("usb"));
    let device = |name: &str, vendor: &str, product: &str| {
        let d = usb.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("idVendor"), format!("{vendor}\n")).unwrap();
        std::fs::write(d.join("idProduct"), format!("{product}\n")).unwrap();
    };
    assert!(!sg_missing_for_unit(&class, &usb), "no USB at all");
    device("1-1", "4c4a", "c755");
    device("1-2", "05ac", "8057");
    std::fs::create_dir(usb.join("usb1")).unwrap();
    assert!(!sg_missing_for_unit(&class, &usb), "running firmware and other devices");
    device("1-3", "4c4a", "8057");
    assert!(sg_missing_for_unit(&class, &usb), "the unit in download mode, no driver");
    std::fs::create_dir(&class).unwrap();
    assert!(!sg_missing_for_unit(&class, &usb), "driver loaded");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn identifying_the_unit_is_tried_again() {
    let c = Connection::open("/dev/fake", MockRom { fail_inquiries: 2, ..Default::default() }).unwrap();
    let (n, last) = c.retries();
    assert_eq!(n, 2);
    assert!(last.starts_with("identifying the unit: command 0x1200"), "{last}");
    assert!(Connection::open("/dev/fake", MockRom { fail_inquiries: 3, ..Default::default() }).is_err());
}

#[test]
fn a_unit_without_a_loader_is_not_asked_again() {
    // the ROM refuses the loader's commands: an answer, not a USB problem
    let (_, c) = start(MockRom::default());
    let c = c.unwrap();
    assert_eq!(c.retries(), (0, String::new()));
    // a transfer that fails while asking is still sent again
    let (_, c) = start(MockRom { fail_identify: 1, ..Default::default() });
    let (n, last) = c.unwrap().retries();
    assert_eq!(n, 1);
    assert!(last.starts_with("command 0xfc40: transfer failed"), "{last}");
    // a ROM that answers what it doesn't know without an echo: no loader either
    let (_, c) = start(MockRom { no_echo: true, ..Default::default() });
    assert_eq!(c.unwrap().retries().0, 0);
    // asking for another tool's loader fails every time: not taken for "none"
    let (_, c) = start(MockRom { fail_online: 4, ..Default::default() });
    assert!(matches!(c, Err(ScsiError::Failed(e)) if e.contains("0xfc0a")));
}

// ------------------------------------- addresses and lengths near 2^32 ---

/// A 32-byte file table entry with a good head CRC and a data CRC of 0.
fn table_entry(name: &str, attr: u8, addr: u32, len: u32) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[4..8].copy_from_slice(&addr.to_le_bytes());
    e[8..12].copy_from_slice(&len.to_le_bytes());
    e[12] = attr;
    e[16..16 + name.len()].copy_from_slice(name.as_bytes());
    let crc = crc16(&e[2..]);
    e[..2].copy_from_slice(&crc.to_le_bytes());
    e
}

/// Erased flash whose app table is only app.bin, at `addr` with `len` bytes.
fn app_entry_image(addr: u32, len: u32) -> Vec<u8> {
    let mut flash = vec![0xFF; FLASH_SIZE];
    flash[BOOT_AREA..BOOT_AREA + 32].copy_from_slice(&enc(&table_entry("app.bin", 0x82, addr, len), CHIP_KEY));
    flash
}

/// Erased flash whose boot table is only `entry`.
fn boot_entry_image(entry: &[u8; 32]) -> Vec<u8> {
    let mut flash = vec![0xFF; FLASH_SIZE];
    flash[..32].copy_from_slice(&enc(&[0; 32], 0xFFFF)); // zeros: their CRC16 is 0
    flash[0x20..0x40].copy_from_slice(&enc(entry, 0xFFFF));
    flash
}

/// Each sum passes 2^32, where a 32-bit usize would wrap to a small end.
const PAST_4_GIB: [(u32, u32); 4] =
    [(0, 0xFFFF_C000), (0, 0xFFFF_FFFF), (0xFFFF_C000, 0x100), (0xFFFF_FF00, 0x100)];

#[test]
fn an_app_file_past_4_gib_is_damaged() {
    for (addr, len) in PAST_4_GIB {
        assert_eq!(app_files_status(&app_entry_image(addr, len), CHIP_KEY), AppStatus::BadCrc, "0x{addr:X}, 0x{len:X}");
    }
}

#[test]
fn an_app_file_past_4_gib_has_no_identity() {
    for (addr, len) in PAST_4_GIB {
        let a = Analysis::new(&app_entry_image(addr, len), None, CHIP_KEY);
        assert_eq!((a.app_status, a.firmware_text.as_str()), (AppStatus::BadCrc, "unknown"), "0x{addr:X}, 0x{len:X}");
    }
}

#[test]
fn an_app_file_past_4_gib_fills_the_sector_map() {
    for (addr, len) in PAST_4_GIB {
        let map = sector_map(&app_entry_image(addr, len), CHIP_KEY, None);
        assert_eq!(region_ranges(&map, Region::Firmware), "04-FE", "0x{addr:X}, 0x{len:X}");
    }
}

#[test]
fn a_stored_bootloader_past_4_gib_is_unreadable() {
    for len in [0xFFFF_FF70, 0xFFFF_FFFF] {
        assert_eq!(stored_bootloader(&boot_entry_image(&table_entry("uboot.boot", 0, BOOT_AT as u32, len))), None, "0x{len:X}");
    }
}

#[test]
fn a_bootloader_payload_past_4_gib_is_refused() {
    let mut boot = [0u8; 64];
    boot[0] = 1;
    boot[2] = 0x20;
    boot[8..12].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    let crc = crc16(&boot[..14]);
    boot[14..16].copy_from_slice(&crc.to_le_bytes());
    assert!(bankcb_check(&boot).is_err());
}

#[test]
fn a_boot_configuration_past_4_gib_has_no_clock() {
    for (addr, len) in PAST_4_GIB {
        let flash = boot_entry_image(&table_entry("isd_config.ini", 0, addr, len));
        assert_eq!(config_sys_clk(&flash), None, "0x{addr:X}, 0x{len:X}");
    }
}
