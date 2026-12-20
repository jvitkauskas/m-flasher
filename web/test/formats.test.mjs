// SPDX-License-Identifier: MIT
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, existsSync } from "node:fs";
import { createHash } from "node:crypto";
import * as f from "../lib/formats.js";
import { hasOwnUpdater, loadPackage, sha256, variantOf } from "../lib/assets.js";
import { CHIP_KEY, FM1, SMK37, analyse, backupStem, flashText, planFirmware, planRestore } from "../lib/unit.js";

const DATA = process.env.FLASHER_TEST_DATA ?? "";
const need = (name) => {
  const p = `${DATA}/${name}`;
  return DATA && existsSync(p) ? new Uint8Array(readFileSync(p)) : null;
};

test("crc16, crc32 and enc match their check values", () => {
  const text = new TextEncoder().encode("123456789");
  assert.equal(f.crc16(text), 0x31c3);
  assert.equal(f.crc32(text), 0xcbf43926);
  assert.deepEqual(f.enc(f.enc(text, 0xffff), 0xffff), text);
});

test("a package from an image reads back as what MIDI mode expects", () => {
  const flash = new Uint8Array(0x100000).fill(0x5a);
  const image = f.packageImage(flash, 0x5000);
  const head = f.enc(image.subarray(0, 0x40), 0xffff);
  assert.equal(f.crc16(head.subarray(2)), head[0] | (head[1] << 8));
  assert.equal(head[8] | (head[9] << 8), 1);
  assert.equal(f.crc16(image.subarray(0x40, 0x90)), head[2] | (head[3] << 8));
  const entry = f.enc(image.subarray(0x40, 0x90), 0xffff);
  assert.equal(entry[0] | (entry[1] << 8), 0);
  assert.equal(entry[8] | (entry[9] << 8), 0x400);
  assert.equal(entry[12] | (entry[13] << 8), 0x5000);
  assert.equal(entry[4] | (entry[5] << 8), f.crc16(flash.subarray(0, 0x5000)));
  assert.equal(image.length, 0x5400);
});

for (const [name, identity] of [
  ["fm1-015.fwsc", "FM-1_015"],
  ["smk37-016.fwsc", "SMK-37 Pro_016"],
  ["smk37elite-016.fwsc", "SMK-37 Elite_016"],
]) {
  const raw = need(name);
  test(`real package ${name} parses`, { skip: !raw && "no test data" }, () => {
    const pkg = f.parsePackage(raw);
    assert.equal(pkg.identity, identity);
    const flash = f.packageFlash(pkg);
    const padded = new Uint8Array(f.FLASH_SIZE).fill(0xff);
    padded.set(flash);
    assert.equal(f.appFilesStatus(padded, CHIP_KEY), f.AppStatus.OK);
  });
}

// Against what M-Flasher itself said about the same dumps, kept beside them as .json.
const dumps = process.env.FLASHER_DUMPS ? JSON.parse(readFileSync(process.env.FLASHER_DUMPS, "utf8")) : [];
for (const d of dumps) {
  test(`analysis agrees with M-Flasher on ${d.file}`, () => {
    const flash = new Uint8Array(readFileSync(d.file));
    assert.equal(createHash("sha256").update(flash).digest("hex"), d.sha256);
    const a = analyse(flash, d.flash, CHIP_KEY);
    assert.equal(a.modelText, d.model);
    assert.equal(a.bootloaderText, d.bootloader);
    assert.equal(a.firmwareText, d.firmware);
    assert.equal(a.appStatusText, d.app);
  });
}

const session = (flash, board) => ({ flash, key: CHIP_KEY, unitId: "u1", analysis: { board, firmwareModels: [board.models[0]], firmwareText: "x" } });

test("a restore can't reach the boot area, key area, or the SMK-37's calibration", { skip: !need("smk37-016.fwsc") && "no test data" }, () => {
  const flash = new Uint8Array(f.FLASH_SIZE).fill(0xff);
  flash.set(f.packageFlash(f.parsePackage(need("smk37-016.fwsc"))));
  const data = flash.slice();
  data.fill(0x11, 0, 0x1000);
  data.fill(0x22, 0xc1000, 0xc2000);
  data.fill(0x33, 0xff000);
  data.fill(0x44, 0xe0000, 0xe1000);
  const plan = planRestore(session(flash, SMK37), data, "u1");
  assert.deepEqual(plan.sectors, [0xe0000]);
  assert.equal(plan.target[0], flash[0]);
  assert.equal(plan.target[0xc1000], flash[0xc1000]);
  assert.equal(plan.target[0xff000], flash[0xff000]);
  assert.ok(plan.warnings.some((w) => w.includes("bootloader")));
  assert.ok(plan.warnings.some((w) => w.includes("calibration")));
});

test("a firmware of another model or chip key is refused", { skip: !need("smk37-016.fwsc") && "no test data" }, () => {
  const flash = new Uint8Array(f.FLASH_SIZE).fill(0xff);
  assert.throws(() => planFirmware(session(flash, FM1), need("smk37-016.fwsc")), /for the SMK-37 Pro/);
  const other = session(flash, SMK37);
  other.key = 0x1234;
  assert.throws(() => planFirmware(other, need("smk37-016.fwsc")), /chip key/);
  const plan = planFirmware(session(flash, SMK37), need("smk37-016.fwsc"));
  assert.ok(plan.sectors.length > 0 && plan.sectors[0] >= 0x4000);
});

test("installing firmware writes only the package", { skip: !need("fm1-015.fwsc") && "no test data" }, () => {
  const flash = new Uint8Array(f.FLASH_SIZE).fill(0x77);
  const plan = planFirmware(session(flash, FM1), need("fm1-015.fwsc"));
  assert.ok(plan.target.subarray(0x93000).every((b) => b === 0x77), "settings, pairings and the rest are kept");
  assert.ok(plan.target.subarray(0, f.BOOT_AREA).every((b) => b === 0x77), "the bootloader stays");
  assert.ok(plan.sectors.every((a) => a >= f.BOOT_AREA && a < 0x93000));
});

test("the SMK-37's markers outweigh a firmware with the FM-1's layout", { skip: !(need("smk37-stock.bin") && need("fm1-015.fwsc")) && "no test data" }, () => {
  // Shrub's SMK-37 build declares the FM-1's layout: the unit stays an SMK-37
  const flash = need("smk37-stock.bin");
  flash.set(f.packageFlash(f.parsePackage(need("fm1-015.fwsc"))).subarray(0x4000, 0x4200), 0x4000);
  const a = analyse(flash, SMK37.flashId, CHIP_KEY);
  assert.ok(a.evidence.some((e) => e[2].includes("FM-1 flash layout")));
  assert.equal(a.board, SMK37);
  assert.ok(a.certain);
  assert.ok(analyse(flash, null, CHIP_KEY).certain);
  assert.ok(analyse(flash, 0xb36014, CHIP_KEY).certain, "the newer chip is in both models");
  // a flash chip only the FM-1 has is hardware against it: asked
  assert.ok(!analyse(flash, FM1.flashId, CHIP_KEY).certain);
});

/** A .fwsc with `flash` as its flash.bin and more entries ({ type, addr, name, data }) after it (and `before` it),
 * as parsePackage reads it. */
function fwsc(identity, flash, more = [], before = []) {
  const files = [...before, { type: 0, addr: 0, name: "flash.bin", data: flash }, ...more];
  const le = (b, at, v, n) => { for (let i = 0; i < n; i++) b[at + i] = (v >>> (8 * i)) & 0xff; };
  let off = 0x40 + 0x50 * files.length;
  const list = new Uint8Array(0x50 * files.length);
  files.forEach((file, i) => {
    const e = new Uint8Array(0x50);
    le(e, 0, file.type, 2);
    le(e, 4, f.crc16(file.data), 2);
    le(e, 8, off, 4);
    le(e, 12, file.data.length, 4);
    le(e, 0x14, file.addr, 4);
    e.set(new TextEncoder().encode(file.name), 0x40);
    list.set(f.enc(e, 0xffff), i * 0x50);
    off += file.data.length;
  });
  const head = new Uint8Array(0x40);
  le(head, 2, f.crc16(list), 2);
  le(head, 4, off, 4);
  le(head, 8, files.length, 2);
  le(head, 0, f.crc16(head.subarray(2)), 2);
  const image = new Uint8Array(off);
  image.set(f.enc(head, 0xffff));
  image.set(list, 0x40);
  let at = 0x40 + list.length;
  for (const file of files) { image.set(file.data, at); at += file.data.length; }
  const raw = [];
  const blocks = identity.length > 20 ? 36 : 20;
  for (let i = 0; i < blocks; i++) {
    raw.push(...image.subarray(i * 47, (i + 1) * 47));
    raw.push(i < identity.length ? (identity.charCodeAt(i) + i + 1) & 0xff : 0x7d);
  }
  const out = new Uint8Array(image.length + blocks);
  out.set(raw);
  out.set(image.subarray(blocks * 47), raw.length);
  return out;
}

// Wrap arbitrary app bytes in a small valid flash image. Exercise analyse()
// and the actual planner even when vendor fixtures are unavailable.
function firmwareImage(text, vm = 0x93000) {
  const flash = new Uint8Array(f.FLASH_SIZE).fill(0xff);
  const app = new TextEncoder().encode(text);
  const entry = (index, name, addr, length, attr, crc = 0xffff) => {
    const bytes = new Uint8Array(32);
    const view = new DataView(bytes.buffer);
    view.setUint16(2, crc, true);
    view.setUint32(4, addr, true);
    view.setUint32(8, length, true);
    bytes[12] = attr;
    bytes.set(new TextEncoder().encode(name), 16);
    view.setUint16(0, f.crc16(bytes.subarray(2)), true);
    flash.set(f.enc(bytes, CHIP_KEY ^ (index * 8)), f.BOOT_AREA + index * 32);
  };
  entry(0, "app.bin", 0x100, app.length, 0x82, f.crc16(app));
  entry(1, "VM", vm, 0x20000, 0x12);
  entry(2, "USR", 0xea000, 0x12000, 0x92);
  for (let i = 0; i < app.length; i += 32) {
    const offset = 0x100 + i;
    flash.set(f.enc(app.subarray(i, i + 32), CHIP_KEY ^ (offset >>> 2)), f.BOOT_AREA + offset);
  }
  return flash;
}

test("backup names include a portable firmware label when known", () => {
  const stamp = "20261220-143052";
  const name = (firmwareText) => backupStem({ board: FM1, firmwareText }, stamp);
  assert.equal(name("SHRUB V2.55"), "fm1-20261220-143052-SHRUB-V2.55");
  assert.equal(name("FM-1 016 (stock)"), "fm1-20261220-143052-FM-1-016-stock");
  assert.equal(name("../Example: A + B?/1.5."), "fm1-20261220-143052-Example-A-+-B-1.5");
  assert.equal(name("unknown"), "fm1-20261220-143052");
  assert.equal(name("none"), "fm1-20261220-143052");
});

test("desktop and web firmware labels", () => {
  const cases = readFileSync(new URL("./firmware.tsv", import.meta.url), "utf8");
  for (const line of cases.trim().split(/\r?\n/)) {
    if (line.startsWith("#")) continue;
    const [vm, display, model, ...words] = line.split("\t");
    const text = words.join("\0").replaceAll("\\r\\n", "\r\n") + "\0";
    const a = analyse(firmwareImage(text, parseInt(vm, 16)), FM1.flashId, CHIP_KEY);
    assert.equal(a.appStatus, f.AppStatus.OK, line);
    assert.equal(a.firmwareText, display, line);
    assert.equal(a.firmwareModels.join(",") || "-", model, line);
  }
});

test("OTA references outside bounded strings prevent stock labels", () => {
  for (const tail of ["ota-MiniFM_016", "x".repeat(97) + "ota-MiniFM_016\0"]) {
    const a = analyse(firmwareImage("FM-1_016\0" + tail, 0xba000), FM1.flashId, CHIP_KEY);
    assert.equal(a.firmwareText, "FM-1_016");
    assert.deepEqual(a.firmwareModels, ["FM-1"]);
  }
});

test("conflicting model codes warn for either package", () => {
  const flash = firmwareImage("MiniFM_016\0FM-1_0150\0");
  const analysis = analyse(flash, FM1.flashId, CHIP_KEY);
  for (const model of ["FM-1", "MiniFM"]) {
    const pkg = fwsc(`${model}_016`, firmwareImage(`${model}_016\0`).subarray(0, 0x5000));
    const plan = planFirmware({ flash, analysis, key: CHIP_KEY }, pkg);
    assert.ok(plan.warnings.some((w) => w.includes("conflicting model codes (FM-1, MiniFM)")
      && w.includes(`This package targets ${model}.`) && w.includes("M-UPGRADE")));
  }
});

test("firmware change warnings follow the installed model, ignoring OTA titles", () => {
  const pkg = fwsc("FM-1_015", firmwareImage("FM-1_015\0").subarray(0, 0x5000));
  for (const [text, warn] of [
    ["MiniFM_900packed", true], ["MiniFM_016\0FM-1 Variant_9999\0", true],
    ["FM-1_000\0?MiniFM_016\0", true], ["MiniFM_000\0?FM-1_900\0", false],
    ["ota-FM-1_016?MiniFM_016\0", true],
    ["ota-Title MiniFM_016\0", false], ["FM-1_015\0", false],
  ]) {
    const flash = firmwareImage(text);
    const analysis = analyse(flash, FM1.flashId, CHIP_KEY);
    const plan = planFirmware({ flash, analysis, key: CHIP_KEY }, pkg);
    assert.equal(plan.warnings.some((w) => w.includes("This package targets")), warn, text);
  }
});

test("the image size distinguishes a long identity (#95) from 0x7d in the flash image", () => {
  for (const identity of ["SMK-37 Elite_49010004", "FM-1_015"]) {
    const flash = new Uint8Array(0x5000).fill(0x7d);
    const raw = fwsc(identity, flash);
    const pkg = f.parsePackage(raw);
    assert.equal(pkg.identity, identity);
    assert.deepEqual(f.packageFlash(pkg), flash);
    raw[raw.length - 1] ^= 1;
    assert.throws(() => f.packageFlash(f.parsePackage(raw)), /flash.bin CRC/);
  }
});

test("a package's resources go where they say, only into declared data regions", { skip: !need("fm1-015.fwsc") && "no test data" }, () => {
  const pkgFlash = f.packageFlash(f.parsePackage(need("fm1-015.fwsc")));
  const flash = new Uint8Array(f.FLASH_SIZE).fill(0xff);
  flash.set(pkgFlash);
  flash.fill(0x55, 0xea000, 0xeb000);
  const res = (addr, size, name = "res.bin", fill = 7) => ({ type: f.RESOURCE_TYPE, addr, name, data: new Uint8Array(size).fill(fill) });
  const raw = fwsc("FM-1_015", pkgFlash, [res(0xea000, 0x12000), res(0xeb000, 0x1000, "b.bin"), res(0, 0x1000, "m.bin"),
    res(0x80000, 0x1000, "f.bin"), res(0xfc000, 0x1000, "u.bin"), res(0xfb000, 0x2000, "x\n")]);
  const plan = planFirmware(session(flash, FM1), raw);
  assert.ok(plan.notes.includes("Writes the package's res.bin (0xEA000-0xFBFFF)."), plan.notes.join("\n"));
  assert.ok(plan.target.subarray(0xea000, 0xfc000).every((b) => b === 7));
  assert.ok(plan.target.subarray(0xfc000).every((b) => b === 0xff), "nothing else is written");
  const why = (name) => plan.warnings.find((w) => w.startsWith(`The package's ${name} `)) ?? "";
  assert.match(why("res.bin"), /replaces what this unit holds at 0xEA000-0xEAFFF \(sounds\)\./);
  assert.match(why("b.bin"), /overlaps the package's res.bin/);
  assert.match(why("m.bin"), /doesn't say where it goes/);
  assert.match(why("f.bin"), /inside the firmware/);
  assert.match(why("u.bin"), /not inside one data region/);
  assert.match(why("x?"), /not inside one data region/);
  const one = (r, unit = flash) => {
    const plan = planFirmware(session(unit, FM1), fwsc("FM-1_015", pkgFlash, [r]));
    return [plan.warnings.join("\n"), plan];
  };
  assert.match(one(res(0xea000, 0x800))[0], /not whole sectors/);
  assert.match(one(res(0xea000, 0))[0], /not whole sectors/);
  assert.match(one(res(0xea100, 0x1000))[0], /not on a sector boundary/);
  assert.match(one(res(0x1000, 0x1000))[0], /in the boot area/);
  assert.match(one(res(0xfff000, 0x1000))[0], /runs past the flash/);
  assert.match(one(res(0xfffff000, 0x2000))[0], /runs past the flash/);
  // only the sectors that change are named; nothing is written when it is all there
  const there = flash.slice();
  there.fill(7, 0xea000, 0xeb000);
  there.fill(0x55, 0xeb000, 0xec000);
  assert.match(one(res(0xea000, 0x2000), there)[0], /holds at 0xEB000-0xEBFFF \(sounds\)\./);
  there.fill(7, 0xea000, 0xec000);
  const [quiet, plan2] = one(res(0xea000, 0x2000), there);
  assert.equal(quiet, "");
  assert.ok(plan2.notes.includes("The package's res.bin is already in place (0xEA000-0xEBFFF)."), plan2.notes.join("\n"));
  // a resource named flash.bin, before or after it, doesn't replace the flash image
  const first = fwsc("FM-1_015", pkgFlash, [], [res(0xea000, 0x1000, "flash.bin")]);
  for (const raw2 of [fwsc("FM-1_015", pkgFlash, [res(0xea000, 0x1000, "flash.bin")]), first]) assert.equal(f.packageFlash(f.parsePackage(raw2)).length, pkgFlash.length);
  const bad = fwsc("FM-1_015", pkgFlash, [res(0xea000, 0x1000)]);
  bad[bad.length - 1] ^= 1;
  assert.throws(() => f.parsePackage(bad), /res.bin CRC/);
  // an SMK-37 calibration is kept on a unit set to FM-1: no resource or firmware reaches it
  const marked = flash.slice();
  marked.set(new TextEncoder().encode("trimdat\0"), 0xc1224);
  assert.match(one(res(0xc1000, 0x1000), marked)[0], /0xC1000-0xC1FFF holds this unit's factory data/);
  assert.throws(() => planFirmware(session(marked, FM1), fwsc("FM-1_015", marked.subarray(0, 0xc2000))), /factory data/);
});

test("a firmware reaching past its flash image is refused", { skip: !need("fm1-015.fwsc") && "no test data" }, () => {
  // the 015 package with its firmware area (PRCT) one sector longer than its image
  const pkgFlash = f.packageFlash(f.parsePackage(need("fm1-015.fwsc"))).slice();
  const i = f.appTable(pkgFlash, CHIP_KEY).findIndex((e) => e.name === "PRCT");
  const at = f.BOOT_AREA + i * 32;
  const e = f.enc(pkgFlash.subarray(at, at + 32), CHIP_KEY ^ (i * 8));
  const len = e[8] | (e[9] << 8) | (e[10] << 16) | (e[11] << 24);
  for (let b = 0; b < 4; b++) e[8 + b] = ((len + f.SECTOR) >>> (8 * b)) & 0xff;
  const crc = f.crc16(e.subarray(2));
  e[0] = crc & 0xff;
  e[1] = crc >> 8;
  pkgFlash.set(f.enc(e, CHIP_KEY ^ (i * 8)), at);
  assert.equal(f.appTable(pkgFlash, CHIP_KEY)[i].len, len + f.SECTOR);
  const flash = new Uint8Array(f.FLASH_SIZE).fill(0xff);
  assert.throws(() => planFirmware(session(flash, FM1), fwsc("FM-1_015", pkgFlash)), /reaches past its flash image \(to 0x93FFF, the image ends at 0x92FFF\)/);
});

test("on the SMK-37, nothing reaches what MIDI mode can't write", { skip: !need("smk37-016.fwsc") && "no test data" }, () => {
  const pkgFlash = f.packageFlash(f.parsePackage(need("smk37-016.fwsc")));
  const flash = new Uint8Array(f.FLASH_SIZE).fill(0xff);
  flash.set(pkgFlash);
  // BTIF (0xC0000), which stock 016 declares, is kept over MIDI
  const plan = planFirmware(session(flash, SMK37), fwsc("SMK-37 Pro_016", pkgFlash, [{ type: f.RESOURCE_TYPE, addr: 0xc0000, name: "res.bin", data: new Uint8Array(0x1000) }]));
  assert.ok(plan.warnings.some((w) => /res.bin is not written: 0xC0000-0xC0FFF can't be written over MIDI/.test(w)), plan.warnings.join("\n"));
  // what it replaces is named from the installed firmware's layout: here the stock presets
  flash.fill(0x55, 0xc2000, 0xc3000);
  const presets = planFirmware(session(flash, SMK37), fwsc("SMK-37 Pro_016", pkgFlash, [{ type: f.RESOURCE_TYPE, addr: 0xc2000, name: "res.bin", data: new Uint8Array(0x2000) }]));
  assert.ok(presets.warnings.some((w) => w.includes("replaces what this unit holds at 0xC2000-0xC2FFF (presets).")), presets.warnings.join("\n"));
  // a firmware image reaching it is refused, not cut short
  const long = new Uint8Array(0xc1000).fill(0xff);
  long.set(pkgFlash);
  assert.throws(() => planFirmware(session(flash, SMK37), fwsc("SMK-37 Pro_016", long)), /MIDI mode can't write/);
});

test("the manifest names each package by its hash, and the bundled bootloader's version", async () => {
  const dir = new URL("../assets/", import.meta.url);
  const manifest = JSON.parse(readFileSync(new URL("manifest.json", dir), "utf8"));
  const named = new Set(["stage", "bootloader", "stageListed"].flatMap((k) => Object.values(manifest[k])));
  assert.deepEqual(new Set(Object.keys(manifest.sha256)), named);
  for (const file of named) {
    const bytes = new Uint8Array(readFileSync(new URL(file, dir)));
    const hash = createHash("sha256").update(bytes).digest("hex");
    assert.equal(manifest.sha256[file], hash, `${file}: update manifest.json's sha256`);
    assert.equal(await sha256(bytes), hash);
  }
  // the page installs the same build M-Flasher bundles
  for (const board of ["fm1", "smk37"]) {
    const boot = readFileSync(new URL(`../../data/bootloader-${board}.boot`, import.meta.url));
    assert.ok(boot.includes(Buffer.from(manifest.bootloaderVersion)), `data/bootloader-${board}.boot isn't ${manifest.bootloaderVersion}`);
  }
});

test("a page opened before the site was updated sends nothing, and loads the new manifest next time", async () => {
  const dir = new URL("../assets/", import.meta.url);
  const current = JSON.parse(readFileSync(new URL("manifest.json", dir), "utf8"));
  const stale = structuredClone(current);
  stale.bootloaderVersion = "2.4-395e6cc";
  stale.sha256["m-bootloader-fm1.fwsc"] = "0".repeat(64);
  const real = globalThis.fetch;
  let manifest = stale;
  globalThis.fetch = async (url) => {
    const name = new URL(url).pathname.split("/").pop();
    const body = name === "manifest.json" ? JSON.stringify(manifest) : readFileSync(new URL(name, dir));
    return new Response(body);
  };
  try {
    await assert.rejects(loadPackage("bootloader", "fm1"), /updated since it was opened: reload it.*Nothing was sent/);
    manifest = current;
    assert.equal((await loadPackage("bootloader", "fm1")).identity, "FM-1_099");
  } finally {
    globalThis.fetch = real;
  }
});

test("only firmware with its own updater is kept from the update route", () => {
  for (const id of ["SMK-37_930", "ota-SMK-37_930", "SMK-37_901"]) assert.ok(hasOwnUpdater(id), id);
  for (const id of ["SMK-37 Pro_016", "SMK-37 Pro_900", "SMK-37 Elite_920", "SMK-37+VA_102", "FM-1_918", "ota-SMK-37 Pro_900", null]) assert.ok(!hasOwnUpdater(id), id);
  assert.equal(variantOf("SMK-37"), null);
});

test("each model's first flash chip and the newer one in both are told apart", () => {
  assert.equal(flashText(0x856014), "0x856014 (old)");
  assert.equal(flashText(0xb36014), "0xB36014 (new)");
  assert.equal(flashText(0xeb6014), "0xEB6014 (old)");
  assert.equal(flashText(0xef4014), "0xEF4014");
});

test("the newer flash chip, in both models, confirms only one without a marker", { skip: !(need("smk37-stock.bin") && need("fm1-stock.bin")) && "no test data" }, () => {
  // the SMK-37 with its calibration, on the newer chip (#73)
  const smk = analyse(need("smk37-stock.bin"), 0xb36014, CHIP_KEY);
  assert.equal(smk.board, SMK37);
  assert.ok(smk.certain);
  assert.deepEqual(smk.evidence.filter((e) => e[2].startsWith("flash chip")).map((e) => [e[0], e[2]]), [[SMK37, "flash chip 0xB36014 (new)"]]);
  // the FM-1, without a marker of its own: its layout and the chip
  const fm1 = analyse(need("fm1-stock.bin"), 0xb36014, CHIP_KEY);
  assert.equal(fm1.board, FM1);
  assert.ok(fm1.certain);
  // an SMK-37 layout without the calibration, on that chip, may be an FM-1 with the SMK-37's firmware
  const unmarked = need("smk37-stock.bin");
  unmarked.fill(0xff, 0xc1000, 0xc2000);
  const a = analyse(unmarked, 0xb36014, CHIP_KEY);
  assert.equal(a.board, SMK37);
  assert.ok(!a.certain);
  assert.ok(analyse(unmarked, SMK37.flashId, CHIP_KEY).certain, "a chip only the SMK-37 has");
  // alone, it says neither
  assert.equal(analyse(new Uint8Array(f.FLASH_SIZE).fill(0xff), 0xb36014, CHIP_KEY).board, null);
});
