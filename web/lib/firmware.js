// SPDX-License-Identifier: MIT
// Installed firmware labels, as in src/firmware.rs. Screen text is for
// display only. Only a product identity can provide the model.
function strings(text) {
  const words = new Set();
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] >= 32 && text[i] <= 126) continue;
    if (text[i] === 0 && i - start >= 2 && i - start <= 96) {
      words.add(String.fromCharCode(...text.subarray(start, i)));
    }
    start = i + 1;
  }
  return words;
}

const validName = (s) => /^[A-Za-z0-9][A-Za-z0-9 ._+-]{1,31}$/.test(s) && !s.endsWith(" ");
const version = /^[vV]?\d{1,5}(?:\.\d{1,5}){1,3}$/;

// A release banner may end with a build variant, e.g. "1.2.3 USB".
function banner(s) {
  const i = s.lastIndexOf(" ");
  if (i < 0) return null;
  const last = s.slice(i + 1);
  if (version.test(last) || last === "DEV") return [s.slice(0, i), last];
  if (/^(?:MS|S|HZ|KHZ|DB)$/i.test(last)) return null;
  const j = s.lastIndexOf(" ", i - 1);
  if (j < 0 || !version.test(s.slice(j + 1, i)) || !/^[A-Za-z0-9_]{1,16}$/.test(last)) return null;
  return [s.slice(0, j), s.slice(j + 1)];
}

function stock(id, vm) {
  switch (id) {
    case "FM-1_009": case "FM-1_014": return vm === 0x94000;
    case "FM-1_015": return vm === 0x93000;
    case "FM-1_016": case "MiniFM_016": return vm === 0xba000;
    case "SMK-37 Pro_016": case "SMK-37 Elite_016": return vm === 0x9d000;
    default: return false;
  }
}

const tail = (s) => s.includes(" ") ? s.slice(s.indexOf(" ") + 1) : null;

// Only used for weak matches. These terms also appear in protocol,
// library and drum labels.
const plausible = (s) => validName(s) && /[A-Za-z]/.test(s)
  && !/^(?:USB|MIDI|BLE|LUA|REV|CYM|CYMBAL|RIDE|SPLASH|CRASH)$/i.test(s);

// Prefer matching startup messages, then USB rescue, then a crash
// screen with a separate name. Forks often inherit their parent's banner.
function names(words, product) {
  const banners = new Set();
  for (const s of words) {
    const b = banner(s);
    if (b) banners.add(b[0]);
  }
  const titles = new Set([...banners].flatMap((n) => [n, tail(n)]));
  const found = new Set();
  for (const suffix of [" SAFE MODE", " USB RESCUE", " CRASH"]) {
    for (const s of words) {
      if (!s.endsWith(suffix)) continue;
      const n = s.slice(0, -suffix.length);
      if (!validName(n)) continue;
      if (suffix === " SAFE MODE") {
        if (words.has(`STARTING ${n}...`)) found.add(n);
      } else if (suffix === " USB RESCUE") {
        if (titles.has(n) || words.has(`${n} CRASH`)) found.add(n);
      } else if (words.has(n) && plausible(n) && !/ \d+$/.test(n)) found.add(n);
    }
    if (found.size) return { found, strong: suffix !== " CRASH" };
  }
  const inModel = product && tail(product);
  for (const n of banners) {
    if (plausible(n) && (words.has(n) || inModel === n)) found.add(n);
  }
  return { found, strong: false };
}

function label(words, name) {
  const rescue = words.has(`${name} USB RESCUE`);
  const fork = rescue && words.has(`${name} CRASH`);
  const versions = new Set();
  const parents = fork && new Set([...words].map(tail));
  for (const s of words) {
    const b = banner(s);
    if (b && (b[0] === name || (rescue && tail(b[0]) === name))) versions.add(b[1]);
    // "2.6.1 (BASE 2.6)" gives the fork's own release.
    if (fork && s.endsWith(")")) {
      const i = s.indexOf(" (");
      const base = s.slice(i + 2, -1);
      if (i > 0 && version.test(s.slice(0, i)) && banner(base) && parents.has(base)) {
        versions.add(s.slice(0, i));
      }
    }
  }
  if (versions.size > 1) {
    versions.delete("DEV");
    for (const v of versions) if (v.includes(" ")) versions.delete(v.split(" ")[0]);
  }
  return versions.size === 1 ? `${name} ${[...versions][0]}` : name;
}

function identity(id) {
  const match = /^((?:FM-1|MiniFM|SMK-37|MKE-P37)(?:[ +].*)?)_(\d+)$/.exec(id);
  return match && validName(match[1]) ? { id, product: match[1], number: match[2] } : null;
}

const compare = (a, b) => a === b ? 0 : a < b ? -1 : 1;
const rank = (a, b) => compare(a.number !== "000", b.number !== "000")
  || compare(a.number.length, b.number.length) || compare(a.number, b.number) || compare(a.product, b.product);

// Skip the OTA title through its numeric release, keeping later packed text.
function* outsideOta(ascii) {
  for (const [run] of ascii.matchAll(/[ -~]{8,}/g)) {
    const [prefix, ...targets] = run.split("ota-");
    yield prefix;
    for (const target of targets) {
      const release = /_\d+/.exec(target);
      if (release) yield target.slice(release.index + release[0].length);
    }
  }
}

// Track distinct releases before deduplicating products for warnings.
function knownCodes(ascii, ids, models) {
  const codes = new Map();
  let singleRelease = true;
  function record(code) {
    const old = codes.get(code.product);
    if (old && old.id !== code.id) singleRelease = false;
    if (!old || rank(code, old) > 0) codes.set(code.product, code);
  }
  for (const code of ids) if (models.includes(code.product)) record(code);
  // Packed codes can coexist with standalone strings.
  for (const s of outsideOta(ascii)) {
    for (const product of models) {
      const prefix = product + "_";
      for (let i = s.indexOf(prefix); i >= 0; i = s.indexOf(prefix, i + prefix.length)) {
        const start = i + prefix.length;
        let end = start;
        while (end < s.length && s[end] >= "0" && s[end] <= "9") end++;
        if (end - start < 3 || end - i > 96) continue;
        record({ id: s.slice(i, end), product, number: s.slice(start, end) });
      }
    }
  }
  const known = [...codes.values()];
  const active = known.filter((code) => code.number !== "000");
  return { known: active.length ? active : known, singleRelease: singleRelease && codes.size === 1 };
}

export function identify(text, vm, models) {
  const words = strings(text);
  let ids = [...words].map(identity).filter(Boolean);
  const standalone = ids.length === 1;
  if (!ids.length) {
    ids = [...words].filter((s) => !s.includes("ota-")).map(tail).filter(Boolean).map(identity).filter(Boolean);
  }
  const ascii = new TextDecoder("latin1").decode(text);
  const { known, singleRelease } = knownCodes(ascii, ids, models);
  const firmwareModels = known.map((code) => code.product).sort();
  const primary = ids.sort(rank).at(-1);
  const best = primary && primary.number !== "000" ? primary : known.sort(rank).at(-1) ?? primary;
  const { id, product, number } = best ?? {};
  const { found, strong } = names(words, product);
  const factory = standalone && singleRelease && stock(primary.id, vm);
  let firmwareText = id ?? "unknown";
  if (found.size === 1 && (strong || !factory)) firmwareText = label(words, [...found][0]);
  else if (!found.size && factory && !ascii.includes("ota-")) {
    firmwareText = `${product} ${number} (stock)`;
  }
  return { firmwareText, firmwareModels };
}
