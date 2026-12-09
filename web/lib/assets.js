// SPDX-License-Identifier: MIT
// The packages this page carries: the stage, and m-bootloader itself.
import { parsePackage } from "./formats.js";

/** Which build a firmware's model takes. */
const VARIANTS = {
  "FM-1": "fm1", MiniFM: "fm1", "SMK-37 Pro": "smk37-pro", "SMK-37+VA": "smk37-pro", "SMK-37 Elite": "smk37-elite",
};

export const variantOf = (model) => VARIANTS[model] ?? null;

/** ChanceTheMaker's SMK firmware (Felucca SMK, Sloop SMK, Melodee SMK): an update request starts its
 * own updater, which only takes its own kind of package. Tested on SMK-37_930. */
export const hasOwnUpdater = (identity) => /^(ota-)?SMK-37_9\d\d$/.test(identity ?? "");

let manifest = null;

export async function loadManifest() {
  if (!manifest) {
    // Hosts cache for minutes: a stale list could name packages from an older version.
    const response = await fetch(new URL("../assets/manifest.json", import.meta.url), { cache: "no-cache" });
    if (!response.ok) throw new Error("this page is missing its manifest");
    manifest = await response.json();
  }
  return manifest;
}

/** The SHA-256 of `bytes`, in hex. */
export async function sha256(bytes) {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join("");
}

export async function loadPackage(kind, variant) {
  const m = await loadManifest();
  const file = m[kind]?.[variant];
  if (!file) throw new Error(`this page has no ${kind} for ${variant}`);
  const response = await fetch(new URL(`../assets/${file}`, import.meta.url), { cache: "no-cache" });
  if (!response.ok) throw new Error(`this page is missing ${file}`);
  const bytes = new Uint8Array(await response.arrayBuffer());
  // the package is the one the manifest names: a page open while the site was updated has the old
  // manifest (and shows its version) but would get the new packages
  if (await sha256(bytes) !== m.sha256?.[file]) {
    manifest = null;
    throw new Error("this page was updated since it was opened: reload it, then try again. Nothing was sent to the unit");
  }
  return parsePackage(bytes);
}
