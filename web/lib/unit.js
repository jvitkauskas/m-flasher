// SPDX-License-Identifier: MIT
// The devices, what a flash image says about a unit, and what may be written, as in M-Flasher's
// src/boards.rs and src/ops.rs. The web tool writes through MIDI mode, which can't touch the boot
// area or the key area, and on the SMK-37 keeps Bluetooth and calibration.
import {
  AppStatus, BOOT_AREA, FLASH_SIZE, SECTOR, appFilesStatus, appRead, appStatusText, appTable, bootTable,
  bootloaderIdentity, hex, packageFlash, parsePackage, rangesText, storedBootloader,
} from "./formats.js";

export const CHIP_KEY = 0x980f;
const KEY_MAC = [0xff000, FLASH_SIZE];

export const FM1 = {
  key: "fm1", name: "FM-1", tag: "fm1", models: ["FM-1", "MiniFM"], flashId: 0x856014, otherFlash: [0xb36014],
  factory: [KEY_MAC], keep: [], marked: false,
};
export const SMK37 = {
  key: "smk37", name: "SMK-37 Pro / Elite", tag: "smk37", models: ["SMK-37 Pro", "SMK-37 Elite"], flashId: 0xeb6014, otherFlash: [0xb36014],
  // marked: every unit carries a factory marker found in its flash (the calibration)
  factory: [[0xc1000, 0xc2000], KEY_MAC], keep: [[0xc0000, 0xc2000]], marked: true,
};
export const BOARDS = [FM1, SMK37];

export const flashTested = (id) => BOARDS.some((b) => b.flashId === id || b.otherFlash.includes(id));

// The flash chip's ID as shown, with whether it is a model's first chip or the newer one (now in
// both): firmware written before the newer one came may not work on it (not save, say).
export const flashText = (id) =>
  hex(id, 6) + (BOARDS.some((b) => b.otherFlash.includes(id)) ? " (new)" : BOARDS.some((b) => b.flashId === id) ? " (old)" : "");

/** The models a flash chip has been seen in. */
const boardsWithFlash = (id) => (id == null ? [] : BOARDS.filter((b) => id === b.flashId || b.otherFlash.includes(id)));

const matches = (flash, at, text) => {
  const bytes = new TextEncoder().encode(text);
  return flash.length >= at + bytes.length && bytes.every((b, i) => flash[at + i] === b);
};

function findAscii(hay, text, from = 0) {
  const needle = new TextEncoder().encode(text);
  outer: for (let i = from; i + needle.length <= hay.length; i++) {
    if (hay[i] !== needle[0]) continue;
    for (let j = 1; j < needle.length; j++) if (hay[i + j] !== needle[j]) continue outer;
    return i;
  }
  return -1;
}

function findIdentities(text) {
  const out = [];
  for (const m of ["FM-1", "MiniFM", "SMK-37 Pro", "SMK-37 Elite", "SMK-37+VA"]) {
    const prefix = m + "_";
    for (let i = findAscii(text, prefix); i >= 0; i = findAscii(text, prefix, i + 1)) {
      const d = text.subarray(i + prefix.length, i + prefix.length + 3);
      if (d.length === 3 && d.every((c) => c >= 0x30 && c <= 0x39)) out.push([m, String.fromCharCode(...d)]);
    }
  }
  return out;
}

function slopVersion(text) {
  const prefix = "SLOOP ";
  for (let i = findAscii(text, prefix); i >= 0; i = findAscii(text, prefix, i + 1)) {
    let e = i + prefix.length;
    let v = "";
    while (e < text.length && ((text[e] >= 0x30 && text[e] <= 0x39) || text[e] === 0x2e)) v += String.fromCharCode(text[e++]);
    if (/^\d/.test(v) && v.includes(".")) return v.replace(/\.+$/, "");
  }
  return null;
}

/** What a flash image says: the model and how sure, the bootloader and the installed firmware. */
export function analyse(flash, flashId, key) {
  const evidence = [];
  const boot = storedBootloader(flash);
  const identity = boot && bootloaderIdentity(boot);
  if (identity) for (const b of BOARDS) if (b.tag === identity[0]) evidence.push([b, true, `the installed bootloader is built for the ${b.name}`]);
  if (matches(flash, 0xc1224, "trimdat\0")) evidence.push([SMK37, true, "SMK-37 factory calibration found"]);
  if (matches(flash, 0xff000, "TRIMCOPY")) evidence.push([SMK37, true, "copy of the SMK-37 calibration found"]);
  const table = appTable(flash, key);
  const region = (n) => table.find((e) => (e.attr === 0x12 || e.attr === 0x92) && e.name === n)?.addr;
  if (region("USRTRIM") === 0xc1000) evidence.push([SMK37, false, "the firmware has the SMK-37 calibration area"]);
  else if (((region("VM") === 0x93000 || region("BTIF") === 0xe9000) && region("USR") === 0xea000)
    || (region("VM") === 0xba000 && region("SEQ64") === 0xda000 && region("BTIF") === 0xec000)) {
    evidence.push([FM1, false, "the firmware uses the FM-1 flash layout"]);
  }
  // a flash chip seen in more than one model fits each of them, and is shown once (as src/boards.rs)
  const chip = boardsWithFlash(flashId);
  const chipText = `flash chip ${flashText(flashId ?? 0)}`;
  if (chip.length === 1) evidence.push([chip[0], false, chipText]);
  const shared = chip.length > 1 ? chip : null;
  const fits = (b) => !shared || shared.some((o) => o.key === b.key);
  const keys = (strong) => [...new Set(evidence.filter((e) => e[1] === strong).map((e) => e[0].key))];
  const strong = keys(true);
  const weak = keys(false);
  let board = null;
  let certain = false;
  if (strong.length === 1) {
    // what the unit carries decides; the firmware's layout doesn't outweigh it, only a flash chip
    // never seen in this model does
    board = BOARDS.find((b) => b.key === strong[0]);
    certain = !chip.length || chip.some((b) => b.key === strong[0]);
  } else if (!strong.length && weak.length === 1) {
    // two independent signals that agree (layout and flash chip), nothing against. A chip of more
    // than one model is the second only for a model without a marker of its own (the FM-1)
    board = BOARDS.find((b) => b.key === weak[0]);
    const signals = evidence.filter((e) => e[0].key === weak[0]).length + (shared && !board.marked ? 1 : 0);
    certain = fits(board) && signals >= 2;
  }
  if (shared) evidence.push([board && fits(board) ? board : shared[0], false, chipText]);

  let bootloaderKind;
  let bootloaderText;
  if (!boot) {
    bootloaderKind = bootTable(flash).length ? "unknown" : "damaged";
    bootloaderText = bootTable(flash).length ? "unreadable" : "damaged or missing";
  } else if (identity) {
    bootloaderKind = "open";
    const named = /^\d/.test(identity[1]) && identity[1].includes(".") ? "m-bootloader" : "earlier open bootloader";
    bootloaderText = `${named} ${identity[1]} (${identity[0]})`;
  } else {
    bootloaderKind = "stock";
    bootloaderText = "stock (M-VAVE)";
  }

  const appStatus = appFilesStatus(flash, key);
  let firmwareText = "none";
  let modelName = null;
  if (appStatus !== AppStatus.NOT_FOUND) {
    firmwareText = "unknown";
    const app = table.find((e) => e.name === "app.bin");
    if (app && BOOT_AREA + app.addr + app.len <= flash.length) {
      const text = appRead(flash, BOOT_AREA, app.addr, app.len, key);
      const idents = findIdentities(text).sort((a, b) => (a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0));
      const unique = [...new Map(idents.map((i) => [i.join("_"), i])).values()];
      const last = unique[unique.length - 1];
      if (last) modelName = last[0];
      const baudGirl = table.some((e) => e.name === "VM" && e.addr === 0xd9000);
      const sloop = slopVersion(text);
      if (sloop) firmwareText = `SLOOP ${sloop}${modelName?.startsWith("SMK") ? " (Snoop37)" : ""}`;
      else if (findAscii(text, "Felucca") >= 0) firmwareText = "Felucca";
      else if (last) {
        firmwareText = `${last[0]} ${last[1]}`;
        if (last[0] === "SMK-37+VA" || baudGirl) firmwareText += " (Baud Girl)";
        else if (last[1] !== "900" && last[1] !== "000" && unique.length === 1) firmwareText += " (stock)";
      }
    }
  }
  const modelText = board ? (certain ? board.name : `${board.name} (probably)`) : "unknown";
  return { evidence, board, certain, modelText, bootloaderKind, bootloaderText, appStatus, appStatusText: appStatusText(appStatus), firmwareText, modelName };
}

const refuse = (message) => {
  const e = new Error(message);
  e.refused = true;
  return e;
};

const inAny = (ranges, a) => ranges.some(([s, e]) => a < e && a + SECTOR > s);

/** The change: sectors that differ, inside what MIDI mode can write, or a refusal. */
function makePlan(title, current, target, board, notes, warnings) {
  const sectors = [];
  const factory = factoryRanges(current, board);
  for (let a = 0; a < current.length; a += SECTOR) {
    let same = true;
    for (let i = 0; i < SECTOR; i++) if (current[a + i] !== target[a + i]) { same = false; break; }
    if (same) continue;
    if (a < BOOT_AREA || a >= 0xff000 || inAny(board.keep, a) || inAny(factory, a)) throw refuse(`internal error: the change at ${hex(a, 5)} can't be written over MIDI`);
    sectors.push(a);
  }
  const runs = [];
  for (const a of sectors) {
    const last = runs[runs.length - 1];
    if (last && last[1] === a) last[1] = a + SECTOR;
    else runs.push([a, a + SECTOR]);
  }
  return { title, target, notes, warnings, sectors, runs, size: sectors.length ? sectors[sectors.length - 1] + SECTOR : 0 };
}

export function describePlan(plan) {
  const lines = [plan.title];
  if (!plan.sectors.length) lines.push("Nothing to write: the flash already holds this.");
  else lines.push(`Writes ${plan.sectors.length} sectors (${plan.sectors.length * 4} KiB): ${rangesText(plan.runs)}`);
  return lines.concat(plan.notes).join("\n");
}

// What the installed firmware keeps in each sector, as src/sectormap.rs: for naming what a write replaces.
const REGION_OF = { VM: "settings", BTIF: "pairings", USRTRIM: "calibration", USRFLASH: "presets", SEQ64: "sequences", USR: "sounds" };
const STOCK_REGIONS = {
  smk37: [["firmware", 0x04000, 0x9d000], ["settings", 0x9d000, 0xc0000], ["pairings", 0xc0000, 0xc1000],
    ["calibration", 0xc1000, 0xc2000], ["presets", 0xc2000, 0xeb000], ["sounds", 0xf4000, 0xfe000]],
  fm1: [["firmware", 0x04000, 0x93000], ["settings", 0x93000, 0xe9000], ["pairings", 0xe9000, 0xea000], ["sounds", 0xea000, 0xfc000]],
};

/** Per sector, the region's name ("settings", "sounds", ...), or null where nothing is declared. */
export function sectorRegions(flash, key, board) {
  const n = flash.length / SECTOR;
  const out = new Array(n).fill(null);
  const mark = (r, start, end) => {
    for (let s = Math.floor(start / SECTOR); s < Math.min(Math.ceil(end / SECTOR), n); s++) out[s] = r;
  };
  const table = appTable(flash, key);
  const files = table.filter((e) => e.attr === 0x82);
  if (files.length) {
    let end = BOOT_AREA + Math.max(...files.map((e) => e.addr + e.len));
    // PRCT: the code area the firmware protects
    for (const e of table) if (e.name === "PRCT" && e.addr === 0 && e.len <= flash.length) end = Math.max(end, e.len);
    mark("firmware", BOOT_AREA, end);
    for (const e of table) {
      if ((e.attr === 0x12 || e.attr === 0x92) && REGION_OF[e.name] && e.len > 0 && e.addr + e.len <= flash.length) mark(REGION_OF[e.name], e.addr, e.addr + e.len);
    }
  } else if (board) {
    for (const [r, a, b] of STOCK_REGIONS[board.key] ?? []) mark(r, a, b);
  }
  if (board?.key === SMK37.key) mark("calibration", 0xc1000, 0xc2000); // factory data, whatever the firmware declares
  mark("boot", 0, BOOT_AREA);
  mark("mac", KEY_MAC[0], KEY_MAC[1]);
  return out;
}

/** The ranges with this unit's factory data: its board's, and an SMK-37 calibration wherever it
 * is found, so that a unit set to the wrong model keeps it too (as src/boards.rs). */
export function factoryRanges(flash, board) {
  const ranges = board.factory.slice();
  const marker = new TextEncoder().encode("trimdat\0");
  if (equal(flash.subarray(0xc1224, 0xc1224 + marker.length), marker) && !ranges.some(([a, b]) => a === 0xc1000 && b === 0xc2000)) ranges.push([0xc1000, 0xc2000]);
  return ranges;
}

const overlaps = (ranges, at, to) => ranges.some(([a, b]) => at < b && a < to);

const equal = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);

/** Restoring a backup: everything MIDI mode can reach. */
export function planRestore(session, data, backupUnit) {
  if (data.length !== FLASH_SIZE) throw refuse(`not a full backup: ${data.length} bytes, ${FLASH_SIZE} expected`);
  const { flash, analysis, unitId, key } = session;
  const board = analysis.board;
  if (!board) throw refuse("the model of this unit is not certain, so nothing can be written from here");
  const backup = analyse(data, null, CHIP_KEY);
  if (backup.board && backup.board.key !== board.key) throw refuse(`this backup is from a ${backup.board.name}, the connected unit is a ${board.name}`);
  if (appFilesStatus(data, key) === AppStatus.NOT_FOUND) throw refuse("this backup holds no firmware for this unit's chip key, so MIDI mode would refuse it");
  const notes = [];
  const warnings = [];
  const target = flash.slice();
  target.set(data.subarray(BOOT_AREA, 0xff000), BOOT_AREA);
  for (const [a, b] of [...board.keep, ...factoryRanges(flash, board)]) target.set(flash.subarray(a, b), a);
  notes.push("Restores firmware, settings and presets. The bootloader and the key area stay as they are.");
  if (!equal(data.subarray(0, BOOT_AREA), flash.subarray(0, BOOT_AREA))) {
    warnings.push("The backup's bootloader differs from this unit's. It isn't restored from here: use M-Flasher on a computer for that.");
  }
  for (const [a, b] of board.keep) {
    if (!equal(data.subarray(a, b), flash.subarray(a, b))) warnings.push(`This unit's Bluetooth pairing and calibration at ${rangesText([[a, b]])} differ from the backup's, and stay as they are.`);
  }
  if (backupUnit && unitId && backupUnit !== unitId) warnings.push("This backup is from another unit. Its factory data isn't restored: this unit keeps its own.");
  return makePlan("Restore a backup", flash, target, board, notes, warnings);
}

/** Installing firmware from a package, as M-Flasher's window does. */
export function planFirmware(session, raw) {
  const { flash, analysis, key } = session;
  const board = analysis.board;
  if (!board) throw refuse("the model of this unit is not certain, so nothing can be written from here");
  const pkg = parsePackage(raw);
  if (!board.models.includes(pkg.model)) throw refuse(`this package is for the ${pkg.model}, the connected unit is a ${board.name}`);
  const pkgFlash = packageFlash(pkg);
  if (pkgFlash.length > FLASH_SIZE) throw refuse("the package is larger than the flash");
  const padded = new Uint8Array(FLASH_SIZE).fill(0xff);
  padded.set(pkgFlash);
  if (appFilesStatus(padded, key) !== AppStatus.OK) throw refuse(`the package's firmware does not decrypt with this unit's chip key (${hex(key, 4)}): writing it would not start`);
  // the firmware is all in the package's image: past it, only data (resources) is written (as src/ops.rs)
  const firmwareEnd = Math.max(0, ...appTable(padded, key).map((e) => (e.attr === 0x82 ? BOOT_AREA + e.addr + e.len : e.name === "PRCT" ? e.addr + e.len : 0)));
  if (firmwareEnd > pkgFlash.length) throw refuse(`the package's firmware reaches past its flash image (to ${hex(firmwareEnd - 1, 5)}, the image ends at ${hex(pkgFlash.length - 1, 5)})`);
  const notes = [];
  const warnings = [];
  if (analysis.modelName && analysis.modelName !== "SMK-37+VA" && analysis.modelName !== pkg.model) {
    warnings.push(`The unit runs ${analysis.modelName} firmware; this package is for the ${pkg.model}. The unit will then report itself as that model, and M-UPGRADE will only take that model's packages.`);
  }
  const regions = (img) => appTable(img, key).filter((e) => e.attr === 0x12 || e.attr === 0x92).map((e) => `${e.name}:${e.addr}:${e.len}`).sort().join();
  const old = regions(flash);
  if (old && old !== regions(padded)) {
    warnings.push(`The installed firmware (${analysis.firmwareText}) keeps its data in other places than ${pkg.identity}; what it leaves behind can confuse the new firmware (wrong presets, no sound). To go back to a firmware cleanly, restore a backup made while it was installed.`);
  }
  const end = pkgFlash.length;
  const factory = factoryRanges(flash, board);
  if (overlaps(factory, BOOT_AREA, end)) throw refuse(`the package's firmware (${rangesText([[BOOT_AREA, end]])}) reaches this unit's factory data`);
  if (overlaps(board.keep, BOOT_AREA, end)) throw refuse(`the package's firmware (${rangesText([[BOOT_AREA, end]])}) reaches what MIDI mode can't write: use M-Flasher on a computer`);
  const target = flash.slice();
  target.set(pkgFlash.subarray(BOOT_AREA), BOOT_AREA);
  notes.push(`Installs ${pkg.identity} (${rangesText([[BOOT_AREA, end]])}). The bootloader stays as it is.`);
  // resources that say where they go, as their own loader writes them (as src/ops.rs)
  const declared = appTable(padded, key).filter((e) => (e.attr === 0x12 || e.attr === 0x92) && e.addr >= end).map((e) => [e.addr, e.addr + e.len]);
  const map = sectorRegions(flash, key, board);
  const written = [];
  for (const r of pkg.resources) {
    const len = r.data.length;
    const at = r.addr;
    const to = at === null ? 0 : at + len;
    let why = null;
    if (at === null) why = "it doesn't say where it goes, and only the firmware's own installer knows. If the firmware reports missing data, finish with its installer";
    else if (len === 0 || len % SECTOR) why = `its size (${hex(len)} bytes) is not whole sectors`;
    else if (to > FLASH_SIZE) why = `from its address ${hex(at, 5)} it runs past the flash`;
    else if (at < BOOT_AREA) why = `its address ${hex(at, 5)} is in the boot area`;
    else if (at < end) why = `its address ${hex(at, 5)} is inside the firmware`;
    else if (at % SECTOR) why = `its address ${hex(at, 5)} is not on a sector boundary`;
    else if (!declared.some(([a, b]) => a <= at && to <= b)) why = `${rangesText([[at, to]])} is not inside one data region the firmware declares`;
    else if (overlaps(factory, at, to)) why = `${rangesText([[at, to]])} holds this unit's factory data`;
    else if (overlaps(board.keep, at, to)) why = `${rangesText([[at, to]])} can't be written over MIDI: use M-Flasher on a computer`;
    else {
      const other = written.find(([, a, b]) => at < b && a < to);
      if (other) why = `it overlaps the package's ${other[0]}`;
    }
    if (why) {
      warnings.push(`The package's ${r.name} is not written: ${why}.`);
      continue;
    }
    written.push([r.name, at, to]);
    if (equal(flash.subarray(at, to), r.data)) {
      notes.push(`The package's ${r.name} is already in place (${rangesText([[at, to]])}).`);
      continue;
    }
    // the sectors whose data it replaces
    const replaced = [];
    const what = [];
    for (let s = at; s < to; s += SECTOR) {
      const now = flash.subarray(s, s + SECTOR);
      if (equal(now, r.data.subarray(s - at, s - at + SECTOR)) || now.every((b) => b === 0xff)) continue;
      const last = replaced[replaced.length - 1];
      if (last && last[1] === s) last[1] = s + SECTOR;
      else replaced.push([s, s + SECTOR]);
      const name = map[s / SECTOR];
      if (name && !what.includes(name)) what.push(name);
    }
    if (replaced.length) warnings.push(`The package's ${r.name} replaces what this unit holds at ${rangesText(replaced)}${what.length ? ` (${what.join(", ")})` : ""}. That comes back only from a backup.`);
    target.set(r.data, at);
    notes.push(`Writes the package's ${r.name} (${rangesText([[at, to]])}).`);
  }
  return makePlan(`Install firmware ${pkg.identity}`, flash, target, board, notes, warnings);
}
