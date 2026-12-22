//! File and flash formats of the JieLi AC79 (WL82) devices: CRCs, the ENC
//! cipher, the boot area and its file table, the app area, BANKCB bootloader
//! containers and M-VAVE's .fwsc firmware packages.
//!
//! Flash layout (FM-1 and SMK-37, 1 MiB):
//!
//! ```text
//! 0x00000  boot area, 16 KiB: flash header (32 bytes) and file table
//!          (32-byte entries from 0x20), the bootloader (uboot.boot) at 0xA0,
//!          isd_config.ini after it (0x38D0, or 0x3938 in FM-1 016); the
//!          header, table and bootloader are ENC with key 0xFFFF
//! 0x04000  app area: its own file table (app.bin, cfg_tool.bin and the region
//!          descriptors VM, BTIF, USR, ...), ENC per 32-byte block with the chip
//!          key XOR (offset in the area >> 2)
//! ...      the regions the app's table declares
//! 0xFF000  key_mac: Bluetooth MAC and the flash efuse page
//! ```
//!
//! All CRCs are CRC16/XMODEM.

use std::collections::BTreeMap;
use std::fmt;

pub const SECTOR: usize = 0x1000;
pub const BOOT_AREA: usize = 0x4000;
pub const BOOT_AT: usize = 0xA0;

#[derive(Debug, Clone, PartialEq)]
pub struct FormatError(pub String);

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn err<T>(s: impl Into<String>) -> Result<T, FormatError> {
    Err(FormatError(s.into()))
}

pub fn crc16_update(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

pub fn crc16(data: &[u8]) -> u16 {
    crc16_update(0, data)
}

/// CRC32 (IEEE, as zlib), the check our loader computes on the chip.
pub fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    !data.iter().fold(!0u32, |c, &b| table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

/// JieLi's ENC cipher (its own inverse).
pub fn enc(data: &[u8], mut key: u16) -> Vec<u8> {
    data.iter()
        .map(|&b| {
            let o = b ^ key as u8;
            key = (key << 1) ^ if key & 0x8000 != 0 { 0x1021 } else { 0 };
            o
        })
        .collect()
}

fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    b[..end].iter().map(|&c| c as char).collect()
}

// ---- file tables ----

/// A 32-byte file table entry: head CRC, data CRC, address, length, attribute,
/// index, name.
#[derive(Debug, Clone)]
pub struct Entry {
    pub raw: [u8; 32],
    pub data_crc: u16,
    pub addr: u32,
    pub len: u32,
    pub attr: u8,
    pub name: String,
    pub valid: bool,
}

impl Entry {
    pub fn parse(raw: &[u8]) -> Entry {
        let mut r = [0u8; 32];
        r.copy_from_slice(&raw[..32]);
        Entry {
            raw: r,
            data_crc: u16le(&r, 2),
            addr: u32le(&r, 4),
            len: u32le(&r, 8),
            attr: r[12],
            name: cstr(&r[16..32]),
            valid: crc16(&r[2..]) == u16le(&r, 0),
        }
    }
}

pub fn flash_header_valid(flash: &[u8]) -> bool {
    let h = enc(&flash[..32], 0xFFFF);
    crc16(&h[2..]) == u16le(&h, 0)
}

/// The boot area's file table (uboot.boot, isd_config.ini, app_dir_head,
/// key_mac), or empty if the flash header is damaged.
pub fn boot_table(flash: &[u8]) -> Vec<Entry> {
    if flash.len() < BOOT_AREA || !flash_header_valid(flash) {
        return vec![];
    }
    let mut out = vec![];
    for a in (0x20..BOOT_AT).step_by(0x20) {
        let e = Entry::parse(&enc(&flash[a..a + 32], 0xFFFF));
        if !e.valid {
            break;
        }
        out.push(e);
    }
    out
}

/// n plain bytes at offset off of the app area at base.
pub fn app_read(flash: &[u8], base: usize, off: usize, n: usize, key: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(n + 64);
    let mut a = off - off % 32;
    while a < off + n {
        let start = base + a;
        if start + 32 > flash.len() {
            break;
        }
        out.extend(enc(&flash[start..start + 32], key ^ ((a >> 2) as u16)));
        a += 32;
    }
    let s = off % 32;
    out.into_iter().skip(s).take(n).collect()
}

/// The app area's file table: files (app.bin, cfg_tool.bin; addresses in the
/// area) and region descriptors (VM, BTIF, ...; absolute addresses).
pub fn app_table(flash: &[u8], key: u16) -> Vec<Entry> {
    let mut out = vec![];
    for i in 0..16 {
        let raw = app_read(flash, BOOT_AREA, 32 * i, 32, key);
        if raw.len() < 32 {
            break;
        }
        let e = Entry::parse(&raw);
        if !e.valid {
            break;
        }
        out.push(e);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AppStatus {
    Ok,
    Unverified,
    BadCrc,
    Incomplete,
    NotFound,
}

impl AppStatus {
    pub fn text(self) -> &'static str {
        match self {
            AppStatus::Ok => "OK",
            AppStatus::Unverified => "UNVERIFIED (write interrupted)",
            AppStatus::BadCrc => "DAMAGED (checksum fails; it may still start)",
            AppStatus::Incomplete => "INCOMPLETE (partly erased: an interrupted write)",
            AppStatus::NotFound => "none installed",
        }
    }
}

/// As the bootloader's menu reports it: a damaged file with erased sectors in
/// it is an interrupted write.
pub fn app_files_status(flash: &[u8], key: u16) -> AppStatus {
    let table = app_table(flash, key);
    let files: Vec<&Entry> = table.iter().filter(|e| e.attr == 0x82).collect();
    if files.is_empty() {
        return AppStatus::NotFound;
    }
    for e in files {
        let start = BOOT_AREA.saturating_add(e.addr as usize);
        let end = start.saturating_add(e.len as usize);
        if end > flash.len() {
            return AppStatus::BadCrc;
        }
        if crc16(&app_read(flash, BOOT_AREA, e.addr as usize, e.len as usize, key)) != e.data_crc {
            let mut s = start - start % SECTOR;
            while s < end {
                if flash[s..s + SECTOR].iter().all(|&b| b == 0xFF) {
                    return AppStatus::Incomplete;
                }
                s += SECTOR;
            }
            return AppStatus::BadCrc;
        }
    }
    AppStatus::Ok
}

// ---- bootloader (BANKCB container) ----

/// The payload of a valid BANKCB container.
pub fn bankcb_check(boot: &[u8]) -> Result<&[u8], FormatError> {
    if boot.len() < 16 {
        return err("bootloader file too short");
    }
    let (bank, size, offset, pcrc, hcrc) =
        (u16le(boot, 0), u16le(boot, 2) as usize, u32le(boot, 8) as usize, u16le(boot, 12), u16le(boot, 14));
    let ok = bank == 1 && crc16(&boot[..14]) == hcrc && offset.saturating_add(size) <= boot.len();
    if !ok || crc16(&boot[offset..offset + size]) != pcrc {
        return err("not a valid bootloader container (BANKCB)");
    }
    Ok(&boot[offset..offset + size])
}

/// (board, version) of one of our bootloaders; None for stock or other.
pub fn bootloader_identity(boot: &[u8]) -> Option<(String, String)> {
    let p = bankcb_check(boot).ok()?;
    if p.len() < 0x70 || &p[0x40..0x48] != b"AC79BLID" {
        return None;
    }
    Some((cstr(&p[0x48..0x50]), cstr(&p[0x50..0x70])))
}

/// The system clock the unit's own boot configuration asks for, in Hz.
pub fn config_sys_clk(flash: &[u8]) -> Option<u32> {
    let t = boot_table(flash);
    let e = t.iter().find(|e| e.name == "isd_config.ini")?;
    let c = flash.get(e.addr as usize..(e.addr as usize).saturating_add(e.len as usize))?;
    const KEY: &[u8] = b"SYS_CLK\0";
    let at = c.windows(KEY.len()).position(|w| w == KEY)? + KEY.len();
    (at + 4 <= c.len()).then(|| u32le(c, at))
}

/// What m-bootloader 1.4 and newer leave of the configuration, which they do not
/// read: the chip-key record firmware installers need, then the settings 1.3 and
/// older require, so that those still start if installed later.
pub const CONFIG_AT: usize = 0x3FA0;
pub const CONFIG_KEY: usize = 34;
pub const CONFIG_SIZE: usize = BOOT_AREA - CONFIG_AT;
const CONFIG_SETTINGS: [u8; CONFIG_SIZE - CONFIG_KEY] = *b"\x04OSC\0OSC0\
    \x04OSC_FREQ\0\x00\x36\x6E\x01\
    \x04SYS_CLK\0\x00\x2A\x75\x15\
    \x04HSB_DIV\0\x01\0\0\0\
    \x04LSB_DIV\0\x02\0\0\0";

/// Whether the configuration is one of those, or m-bootloader 2.0's shorter one,
/// rather than what the stock bootloader needs.
pub fn config_cut_short(flash: &[u8]) -> bool {
    boot_table(flash).iter().find(|e| e.name == "isd_config.ini").is_none_or(|e| e.len as usize <= CONFIG_SIZE)
}

/// Whether this bootloader reads the unit's configuration: anything but
/// m-bootloader 1.4 or newer.
pub fn reads_config(boot: &[u8]) -> bool {
    let Some((_, version)) = bootloader_identity(boot) else { return true };
    let number = version.split('-').next().unwrap_or("");
    let Some((major, minor)) = number.split_once('.') else { return true };
    match (major.parse::<u32>(), minor.parse::<u32>()) {
        (Ok(major), Ok(minor)) => (major, minor) < (1, 4),
        _ => true,
    }
}

/// flash's boot area for a bootloader that does not read the configuration: the
/// bootloader, then erased flash up to what is left of the configuration, at
/// CONFIG_AT. Keeps the flash header and the file table. Refuses if the record
/// is damaged, as it is the only part kept and firmware installers need it.
pub fn build_short_boot_area(flash: &[u8], boot: &[u8]) -> Result<Vec<u8>, FormatError> {
    bankcb_check(boot)?;
    if flash.len() < BOOT_AREA {
        return err("the boot area is incomplete");
    }
    if boot.len() > CONFIG_AT - BOOT_AT {
        return err(format!("bootloader too large: {} bytes, room for {}", boot.len(), CONFIG_AT - BOOT_AT));
    }
    let t = boot_table(flash);
    if t.len() < 3 || t[0].name != "uboot.boot" || t[0].addr as usize != BOOT_AT {
        return err("the boot area has no valid file table");
    }
    let (isd_at, isd_len) = (t[1].addr as usize, t[1].len as usize);
    if t[1].name != "isd_config.ini" || isd_at < 0x38D0 || isd_at > BOOT_AREA || isd_len < CONFIG_KEY
        || isd_len > BOOT_AREA - isd_at {
        return err("isd_config is not safely contained in the boot area");
    }
    if t[2..].iter().any(|e| (e.addr as usize) < BOOT_AREA) {
        return err("other data in the boot area would be overwritten");
    }
    let key = &flash[isd_at..isd_at + CONFIG_KEY];
    if crc16(&key[..32]) != u16le(key, 32) {
        return err("the unit's chip-key record is damaged");
    }
    let blob = [key, &CONFIG_SETTINGS[..]].concat();
    let mut area = vec![0xFF; BOOT_AREA];
    area[..BOOT_AT].copy_from_slice(&flash[..BOOT_AT]);
    let mut e = t[0].raw;
    put16(&mut e, 2, crc16(boot));
    put32(&mut e, 8, boot.len() as u32);
    let hc = crc16(&e[2..]);
    put16(&mut e, 0, hc);
    area[0x20..0x40].copy_from_slice(&enc(&e, 0xFFFF));
    let mut e = t[1].raw;
    put16(&mut e, 2, crc16(&blob));
    put32(&mut e, 4, CONFIG_AT as u32);
    put32(&mut e, 8, CONFIG_SIZE as u32);
    let hc = crc16(&e[2..]);
    put16(&mut e, 0, hc);
    area[0x40..0x60].copy_from_slice(&enc(&e, 0xFFFF));
    area[BOOT_AT..BOOT_AT + 16].copy_from_slice(&enc(&boot[..16], 0xFFFF));
    area[BOOT_AT + 16..BOOT_AT + boot.len()].copy_from_slice(&enc(&boot[16..], 0xFFFF));
    area[CONFIG_AT..].copy_from_slice(&blob);
    Ok(area)
}

/// The uboot.boot container stored in a boot area.
pub fn stored_bootloader(flash: &[u8]) -> Option<Vec<u8>> {
    let t = boot_table(flash);
    let e = t.first()?;
    if e.name != "uboot.boot" || e.addr as usize != BOOT_AT || BOOT_AT.saturating_add(e.len as usize) > flash.len() {
        return None;
    }
    let s = &flash[BOOT_AT..BOOT_AT + e.len as usize];
    if s.len() < 16 {
        return None;
    }
    let mut boot = enc(&s[..16], 0xFFFF);
    boot.extend(enc(&s[16..], 0xFFFF));
    (crc16(&boot) == e.data_crc).then_some(boot)
}

/// Whether a package's boot area can start a unit once written in place of the
/// unit's: a bootloader that passes its checksum, and the configuration it reads,
/// whole, after it in the boot area and with the chip-key record intact.
/// Custom firmware packages may carry only a stand-in here, which their own
/// installers never write: Felucca's builder puts JieLi's SDK bootloader there
/// with a checksum that fails and a configuration of only the chip key. A unit
/// given that boot area does not start, and only download mode can repair it.
pub fn check_boot_area(flash: &[u8]) -> Result<(), FormatError> {
    let boot = stored_bootloader(flash).ok_or_else(|| FormatError("its bootloader is damaged or missing".into()))?;
    let t = boot_table(flash);
    let Some(e) = t.iter().find(|e| e.name == "isd_config.ini") else {
        return err("it has no boot configuration");
    };
    let (at, len) = (e.addr as usize, e.len as usize);
    if at < BOOT_AT + boot.len() || len < CONFIG_KEY || len > BOOT_AREA.saturating_sub(at) {
        return err("its boot configuration is not where the bootloader can read it");
    }
    let config = &flash[at..at + len];
    if crc16(config) != e.data_crc {
        return err("its boot configuration is damaged");
    }
    if crc16(&config[..32]) != u16le(config, 32) {
        return err("its chip-key record is damaged");
    }
    if reads_config(&boot) && config_cut_short(flash) {
        return err("its boot configuration is incomplete for its bootloader");
    }
    Ok(())
}

/// flash's boot area with its bootloader replaced. Keeps the flash header, the
/// file table and isd_config (the unit's own); the bootloader's entry gets the
/// new length and CRC, the space up to isd_config is filled with 0xFF. If a
/// larger bootloader needs the space, moves the unit's configuration further
/// into the boot area and updates its entry. Stored as JieLi's packager writes
/// it: the 16-byte header and the payload each ENC 0xFFFF on their own.
pub fn build_boot_area(flash: &[u8], boot: &[u8]) -> Result<Vec<u8>, FormatError> {
    bankcb_check(boot)?;
    if flash.len() < BOOT_AREA {
        return err("the boot area is incomplete");
    }
    let mut area = flash[..BOOT_AREA].to_vec();
    let t = boot_table(&area);
    if t.len() < 3 || t[0].name != "uboot.boot" || t[0].addr as usize != BOOT_AT {
        return err("the boot area has no valid file table");
    }
    let (isd_at, isd_len) = (t[1].addr as usize, t[1].len as usize);
    if t[1].name != "isd_config.ini" || isd_at < BOOT_AT || isd_at > BOOT_AREA
        || isd_len == 0 || isd_len > BOOT_AREA - isd_at || t[0].len as usize > isd_at - BOOT_AT {
        return err("isd_config is not safely contained in the boot area");
    }
    if boot.len() > BOOT_AREA - BOOT_AT - isd_len {
        return err(format!("bootloader too large: {} bytes, room for {}", boot.len(), BOOT_AREA - BOOT_AT - isd_len));
    }
    let boot_end = BOOT_AT + boot.len();
    let new_isd_at = if boot_end > isd_at { boot_end.next_multiple_of(4) } else { isd_at };
    if new_isd_at + isd_len > BOOT_AREA {
        return err("no room for the bootloader and the unit's configuration in the boot area");
    }
    if new_isd_at != isd_at {
        if area[isd_at + isd_len..new_isd_at + isd_len].iter().any(|&b| b != 0xFF) {
            return err("moving isd_config would overwrite other boot-area data");
        }
        let config = area[isd_at..isd_at + isd_len].to_vec();
        area[isd_at..isd_at + isd_len].fill(0xFF);
        area[new_isd_at..new_isd_at + isd_len].copy_from_slice(&config);
        let mut e = t[1].raw;
        put32(&mut e, 4, new_isd_at as u32);
        let hc = crc16(&e[2..]);
        put16(&mut e, 0, hc);
        area[0x40..0x60].copy_from_slice(&enc(&e, 0xFFFF));
    }
    let mut e = t[0].raw;
    put16(&mut e, 2, crc16(boot));
    put32(&mut e, 4, BOOT_AT as u32);
    put32(&mut e, 8, boot.len() as u32);
    let hc = crc16(&e[2..]);
    put16(&mut e, 0, hc);
    area[0x20..0x40].copy_from_slice(&enc(&e, 0xFFFF));
    let mut stored = enc(&boot[..16], 0xFFFF);
    stored.extend(enc(&boot[16..], 0xFFFF));
    stored.resize(new_isd_at - BOOT_AT, 0xFF);
    area[BOOT_AT..new_isd_at].copy_from_slice(&stored);
    Ok(area)
}

// ---- .fwsc packages ----

const FWSC_BLOCK: usize = 0x30;
const FWSC_KEEP: usize = 0x2F;

/// An M-VAVE firmware package (.fwsc): a JieLi UFW image with the product
/// identity woven into the first 20 or more 48-byte blocks. Byte 47 of block i
/// holds identity character i as (char + i + 1) & 0xFF, 0x7D once the identity
/// has ended. Without those bytes: a 64-byte header (CRC16 of bytes 2..63,
/// CRC16 of the file list, total size, file count) and the file list (80 bytes
/// per file: type, index, data CRC16, offset, size, name at 0x40), both ENC
/// 0xFFFF. flash.bin (type 0) is the flash image from address 0: the boot area
/// as stored in flash, then the app area, already encrypted with the chip key
/// the package was made for.
pub struct Package {
    pub identity: String,
    #[allow(dead_code)] // the other files (ota.bin, USR, ...): not used yet
    pub files: BTreeMap<String, (u16, u16, Vec<u8>)>,
    pub flash: Vec<u8>,
    /// The package's resource entries (type 101), checked against their CRCs.
    pub resources: Vec<Resource>,
}

/// UFW entry type of a resource: data a firmware reads in place (Shrub's wavetables,
/// Melodee's factory sounds), which its own loader writes in an update.
pub const RESOURCE_TYPE: u16 = 101;

/// A resource entry. fm1-base's loader (Shrub, LOOM-8, Polly) writes it where the
/// entry's word at 0x14 says ("flashing UFW type 101 resource entries at the
/// address in header byte 0x14", #78), whole sectors; Melodee's has 0 there: its
/// loader knows.
pub struct Resource {
    pub name: String,
    /// Where in flash, if the entry says.
    pub addr: Option<usize>,
    pub data: Vec<u8>,
}

impl Package {
    pub fn parse(raw: &[u8]) -> Result<Package, FormatError> {
        let bad = || FormatError("not a firmware package (.fwsc)".into());
        if raw.len() < 0x1000 {
            return Err(bad());
        }
        // Only the first marker interrupts the 64-byte header. Its image size
        // excludes all markers. At block 21 we could still be reading the
        // identity (#95), or 0x7D could already be part of the image.
        let head = enc(&[&raw[..FWSC_KEEP], &raw[FWSC_BLOCK..0x41]].concat(), 0xFFFF);
        if crc16(&head[2..]) != u16le(&head, 0) {
            return err("not a firmware package, or a damaged one (header CRC)");
        }
        let size = u32le(&head, 4) as usize;
        let n = raw.len().checked_sub(size).ok_or_else(bad)?;
        if n < 20 || n > raw.len() / FWSC_BLOCK {
            return Err(bad());
        }
        let mut identity = String::new();
        for i in 0..n {
            let m = raw[i * FWSC_BLOCK + FWSC_KEEP];
            if m == 0x7D {
                break;
            }
            identity.push(m.wrapping_sub((i + 1) as u8) as char);
        }
        let mut image = Vec::with_capacity(size);
        for i in 0..n {
            image.extend_from_slice(&raw[i * FWSC_BLOCK..i * FWSC_BLOCK + FWSC_KEEP]);
        }
        image.extend_from_slice(&raw[n * FWSC_BLOCK..]);
        let count = u16le(&head, 8) as usize;
        if 0x40 + 0x50 * count > image.len() {
            return err("damaged firmware package (file list)");
        }
        let list = &image[0x40..0x40 + 0x50 * count];
        if crc16(list) != u16le(&head, 2) {
            return err("damaged firmware package (file list CRC)");
        }
        let mut files = BTreeMap::new();
        let mut resources = vec![];
        for i in 0..count {
            let e = enc(&list[i * 0x50..(i + 1) * 0x50], 0xFFFF);
            let (typ, dcrc, off, size) = (u16le(&e, 0), u16le(&e, 4), u32le(&e, 8) as usize, u32le(&e, 12) as usize);
            if off.checked_add(size).is_none_or(|end| end > image.len()) {
                return err("damaged firmware package (file outside the image)");
            }
            let data = image[off..off + size].to_vec();
            if typ == RESOURCE_TYPE {
                // shown in plans and on the terminal: printable only
                let name: String = cstr(&e[0x40..]).chars().map(|c| if c.is_ascii_graphic() { c } else { '?' }).collect();
                let name = if name.is_empty() { "resource".into() } else { name };
                if crc16(&data) != dcrc {
                    return err(format!("damaged firmware package ({name} CRC)"));
                }
                let addr = u32le(&e, 0x14) as usize;
                resources.push(Resource { name, addr: (addr != 0).then_some(addr), data: data.clone() });
            }
            // another file named flash.bin doesn't take the flash image's place
            let name = cstr(&e[0x40..]);
            if typ == 0 || !files.contains_key(&name) {
                files.insert(name, (typ, dcrc, data));
            }
        }
        let flash = match files.get("flash.bin") {
            Some((0, dcrc, data)) => {
                if crc16(data) != *dcrc {
                    return err("damaged firmware package (flash.bin CRC)");
                }
                data.clone()
            }
            _ => return err("the package has no flash image (flash.bin)"),
        };
        if flash.len() <= BOOT_AREA || flash.len() % SECTOR != 0 {
            return err(format!("unexpected flash image size {}", flash.len()));
        }
        Ok(Package { identity, files, flash, resources })
    }

    /// "FM-1", "SMK-37 Pro", ... (the identity without its version).
    pub fn model(&self) -> &str {
        self.identity.rsplit_once('_').map(|(m, _)| m).unwrap_or(&self.identity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_enc() {
        assert_eq!(crc16(b"123456789"), 0x31C3); // CRC16/XMODEM check value
        let x = enc(b"hello world", 0xFFFF);
        assert_eq!(enc(&x, 0xFFFF), b"hello world");
    }

    fn boot_container(len: usize) -> Vec<u8> {
        let mut boot = vec![0xA5; len];
        put16(&mut boot, 0, 1);
        put16(&mut boot, 2, (len - 16) as u16);
        put32(&mut boot, 8, 16);
        let crc = crc16(&boot[16..]);
        put16(&mut boot, 12, crc);
        let crc = crc16(&boot[..14]);
        put16(&mut boot, 14, crc);
        boot
    }

    fn boot_entry(name: &str, addr: usize, len: usize, crc: u16) -> Vec<u8> {
        let mut e = [0u8; 32];
        put16(&mut e, 2, crc);
        put32(&mut e, 4, addr as u32);
        put32(&mut e, 8, len as u32);
        e[16..16 + name.len()].copy_from_slice(name.as_bytes());
        let crc = crc16(&e[2..]);
        put16(&mut e, 0, crc);
        enc(&e, 0xFFFF)
    }

    fn boot_image(boot: &[u8], isd_at: usize) -> Vec<u8> {
        let mut flash = vec![0xFF; BOOT_AREA];
        let mut header = [0u8; 32];
        let crc = crc16(&header[2..]);
        put16(&mut header, 0, crc);
        flash[..32].copy_from_slice(&enc(&header, 0xFFFF));
        flash[0x20..0x40].copy_from_slice(&boot_entry("uboot.boot", BOOT_AT, boot.len(), crc16(boot)));
        let config: Vec<u8> = (0..0x2BB).map(|i| i as u8).collect();
        flash[0x40..0x60].copy_from_slice(&boot_entry("isd_config.ini", isd_at, config.len(), crc16(&config)));
        flash[0x60..0x80].copy_from_slice(&boot_entry("app_dir_head", BOOT_AREA, 0, 0));
        flash[BOOT_AT..BOOT_AT + 16].copy_from_slice(&enc(&boot[..16], 0xFFFF));
        flash[BOOT_AT + 16..BOOT_AT + boot.len()].copy_from_slice(&enc(&boot[16..], 0xFFFF));
        flash[isd_at..isd_at + config.len()].copy_from_slice(&config);
        flash
    }

    #[test]
    fn boot_area_uses_the_config_address_in_the_table() {
        for (boot_len, isd_at) in [(0x3830, 0x38D0), (0x3898, 0x3938), (0x3899, 0x3939)] {
            let boot = boot_container(boot_len);
            let flash = boot_image(&boot, isd_at);
            assert_eq!(build_boot_area(&flash, &boot).unwrap(), flash);
            let smaller = boot_container(0x3300);
            let replaced = build_boot_area(&flash, &smaller).unwrap();
            assert_eq!(stored_bootloader(&replaced).unwrap(), smaller);
            assert_eq!(&replaced[isd_at..], &flash[isd_at..]);
            assert_eq!(boot_table(&replaced)[1].addr as usize, isd_at);
        }
    }

    #[test]
    fn larger_bootloader_moves_and_preserves_the_units_config() {
        let flash = boot_image(&boot_container(0x3830), 0x38D0);
        let boot = boot_container(0x3898);
        let replaced = build_boot_area(&flash, &boot).unwrap();
        let config = &boot_table(&replaced)[1];
        assert_eq!(config.addr, 0x3938);
        assert_eq!(config.data_crc, boot_table(&flash)[1].data_crc);
        assert_eq!(&replaced[0x3938..0x3938 + config.len as usize], &flash[0x38D0..0x38D0 + config.len as usize]);
        assert_eq!(stored_bootloader(&replaced).unwrap(), boot);
        assert_eq!(&replaced[..0x20], &flash[..0x20]);
        assert_eq!(&replaced[0x60..BOOT_AT], &flash[0x60..BOOT_AT]);
        assert_eq!(&replaced[0x3938 + config.len as usize..], &flash[0x3938 + config.len as usize..]);
    }

    /// boot_image, with the configuration starting with a good chip-key record.
    fn keyed_image(boot: &[u8], isd_at: usize) -> Vec<u8> {
        let mut flash = boot_image(boot, isd_at);
        let crc = crc16(&flash[isd_at..isd_at + 32]);
        put16(&mut flash, isd_at + 32, crc);
        let config = flash[isd_at..isd_at + 0x2BB].to_vec();
        flash[0x40..0x60].copy_from_slice(&boot_entry("isd_config.ini", isd_at, config.len(), crc16(&config)));
        flash
    }

    #[test]
    fn short_boot_area_keeps_only_the_chip_key_record() {
        for isd_at in [0x38D0, 0x3938] {
            let flash = keyed_image(&boot_container(0x3830), isd_at);
            let key = flash[isd_at..isd_at + CONFIG_KEY].to_vec();
            for size in [0x3300, CONFIG_AT - BOOT_AT] {
                let boot = boot_container(size);
                let area = build_short_boot_area(&flash, &boot).unwrap();
                assert_eq!(area.len(), BOOT_AREA);
                assert_eq!(stored_bootloader(&area).unwrap(), boot);
                assert_eq!(&area[..0x20], &flash[..0x20]);
                assert_eq!(&area[0x60..BOOT_AT], &flash[0x60..BOOT_AT]);
                assert_eq!(&area[CONFIG_AT..CONFIG_AT + CONFIG_KEY], &key[..]);
                assert!(area[BOOT_AT + size..CONFIG_AT].iter().all(|&b| b == 0xFF));
                assert_eq!(config_sys_clk(&area), Some(360_000_000));
                let t = boot_table(&area);
                assert_eq!((t[1].addr as usize, t[1].len as usize), (CONFIG_AT, CONFIG_SIZE));
                assert_eq!(t[1].data_crc, crc16(&area[CONFIG_AT..]));
                // and again, over its own result
                let mut again = flash.clone();
                again[..BOOT_AREA].copy_from_slice(&area);
                assert_eq!(build_short_boot_area(&again, &boot).unwrap(), area);
            }
        }
    }

    #[test]
    fn short_boot_area_refuses_what_it_cannot_keep() {
        let flash = keyed_image(&boot_container(0x3830), 0x38D0);
        assert!(build_short_boot_area(&flash, &boot_container(CONFIG_AT - BOOT_AT + 1)).is_err());
        let mut damaged = flash.clone();
        damaged[0x38D0] ^= 1;
        assert!(build_short_boot_area(&damaged, &boot_container(0x3300)).is_err(), "the chip key would be lost");
        for (at, len) in [(0x38D0, 33), (0x2000, 0x2BB), (0x3FE0, 34)] {
            let mut bad = flash.clone();
            bad[0x40..0x60].copy_from_slice(&boot_entry("isd_config.ini", at, len, 0));
            assert!(build_short_boot_area(&bad, &boot_container(0x3300)).is_err(), "config at 0x{at:X}");
        }
        let mut other = flash.clone();
        other[0x60..0x80].copy_from_slice(&boot_entry("something", 0x3000, 16, 0));
        assert!(build_short_boot_area(&other, &boot_container(0x3300)).is_err(), "it would be overwritten");
    }

    #[test]
    fn boot_area_refuses_unsafe_config_locations() {
        let boot = boot_container(0x3830);
        for (at, len) in [(BOOT_AT - 1, 1), (0x38CF, 0x2BB), (0x38D0, 0), (BOOT_AREA, 1), (0xFFFF_FFFF, 0xFFFF_FFFF)] {
            let mut flash = boot_image(&boot, 0x38D0);
            flash[0x40..0x60].copy_from_slice(&boot_entry("isd_config.ini", at, len, 0));
            assert!(build_boot_area(&flash, &boot).is_err(), "config at 0x{at:X}, length 0x{len:X}");
        }
        assert!(build_boot_area(&[], &boot).is_err());
    }

    #[test]
    fn bootloader_and_config_must_fit_without_overwriting_other_data() {
        let mut flash = boot_image(&boot_container(0x3830), 0x38D0);
        assert!(build_boot_area(&flash, &boot_container(BOOT_AREA - BOOT_AT)).is_err());
        flash[0x3B90] = 0;
        assert!(build_boot_area(&flash, &boot_container(0x3898)).is_err());
    }
}
