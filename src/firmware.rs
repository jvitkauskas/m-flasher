//! Installed firmware labels. Only the product identity can provide a model
//! for upgrade warnings. Screen text is for display only. See web/lib/firmware.js.
use std::collections::{BTreeMap, HashSet};

type Words<'a> = HashSet<&'a str>;

fn valid_name(s: &str) -> bool {
    (2..=32).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && !s.ends_with(' ')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || b" ._+-".contains(&c))
}

fn version(s: &str) -> bool {
    let v = s.strip_prefix(['v', 'V']).unwrap_or(s);
    (1..=3).contains(&v.matches('.').count())
        && v.split('.').all(|n| (1..=5).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit()))
}

// A release banner may end with a build variant, e.g. "1.2.3 USB".
fn banner(s: &str) -> Option<(&str, &str)> {
    let (prefix, last) = s.rsplit_once(' ')?;
    if version(last) || last == "DEV" {
        return Some((prefix, last));
    }
    // Effect parameters such as "DELAY 0.5 MS" are not build variants.
    if matches!(last.to_ascii_uppercase().as_str(), "MS" | "S" | "HZ" | "KHZ" | "DB") {
        return None;
    }
    let (name, v) = prefix.rsplit_once(' ')?;
    (version(v) && (1..=16).contains(&last.len()) && last.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
        .then(|| (name, &s[name.len() + 1..]))
}

fn identity(s: &str) -> Option<(&str, &str)> {
    let (model, number) = s.rsplit_once('_')?;
    if !valid_name(model) || number.is_empty() || !number.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    ["FM-1", "MiniFM", "SMK-37", "MKE-P37"]
        .iter()
        .any(|base| model.strip_prefix(base).is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', '+'])))
        .then_some((model, number))
}

// A numeric product code alone is common to many unrelated applications.
fn stock(id: &str, vm: Option<u32>) -> bool {
    matches!(
        (id, vm),
        ("FM-1_009" | "FM-1_014", Some(0x94000))
            | ("FM-1_015", Some(0x93000))
            | ("FM-1_016" | "MiniFM_016", Some(0xba000))
            | ("SMK-37 Pro_016" | "SMK-37 Elite_016", Some(0x9d000))
    )
}

// A rescue screen can confirm the second name in "BASE APP 1.2".
fn titles(s: &str) -> impl Iterator<Item = &str> {
    std::iter::once(s).chain(s.split_once(' ').map(|(_, tail)| tail))
}

// A name repeated in a banner or a crash message is weaker evidence than
// a pair of startup messages. Ignore common protocol, library and drum labels.
fn plausible(s: &str) -> bool {
    valid_name(s)
        && s.bytes().any(|b| b.is_ascii_alphabetic())
        && !matches!(
            s.to_ascii_uppercase().as_str(),
            "USB" | "MIDI" | "BLE" | "LUA" | "REV" | "CYM" | "CYMBAL" | "RIDE" | "SPLASH" | "CRASH"
        )
}

// Return the strongest matching names and whether they can override a
// known factory identity. A fork may have kept its parent's version banner.
fn names<'a>(words: &Words<'a>, product: Option<&str>) -> (Words<'a>, bool) {
    let banners: Words = words.iter().filter_map(|s| banner(s).map(|(n, _)| n)).collect();
    let titles: Words = banners.iter().flat_map(|s| titles(s)).collect();
    for suffix in [" SAFE MODE", " USB RESCUE", " CRASH"] {
        let names: Words = words
            .iter()
            .filter_map(|s| s.strip_suffix(suffix))
            .filter(|&n| {
                valid_name(n)
                    && match suffix {
                        " SAFE MODE" => words.contains(format!("STARTING {n}...").as_str()),
                        " USB RESCUE" => titles.contains(n) || words.contains(format!("{n} CRASH").as_str()),
                        // A numbered component like "CORE 2 CRASH" isn't an app name.
                        _ => {
                            words.contains(n)
                                && plausible(n)
                                && !n.rsplit_once(' ').is_some_and(|(_, tail)| tail.bytes().all(|c| c.is_ascii_digit()))
                        }
                    }
            })
            .collect();
        if !names.is_empty() {
            return (names, suffix != " CRASH");
        }
    }
    let in_model = product.and_then(|m| m.split_once(' ')).map(|(_, tail)| tail);
    let matches = banners.into_iter().filter(|&n| plausible(n) && (words.contains(n) || in_model == Some(n))).collect();
    (matches, false)
}

fn label(words: &Words, name: &str) -> String {
    let rescue = words.contains(format!("{name} USB RESCUE").as_str());
    let fork = rescue && words.contains(format!("{name} CRASH").as_str());
    let mut versions = Words::new();
    let parents: Words =
        if fork { words.iter().filter_map(|s| s.split_once(' ').map(|(_, tail)| tail)).collect() } else { Words::new() };
    for &s in words {
        if let Some((title, v)) = banner(s)
            && (title == name || (rescue && titles(title).any(|n| n == name)))
        {
            versions.insert(v);
        }
        // "2.6.1 (BASE 2.6)" gives the fork's own release. Require a
        // matching parent banner before interpreting that extra number.
        if fork
            && let Some((v, base)) = s.strip_suffix(')').and_then(|s| s.split_once(" ("))
            && version(v)
            && banner(base).is_some()
            && parents.contains(base)
        {
            versions.insert(v);
        }
    }
    // A precise release beats a development label or the same version
    // without its build variant. Conflicting versions yield the name alone.
    if versions.len() > 1 {
        versions.remove("DEV");
        for v in versions.clone() {
            if let Some((base, _)) = v.split_once(' ') {
                versions.remove(base);
            }
        }
    }
    if versions.len() == 1 { format!("{name} {}", versions.into_iter().next().unwrap()) } else { name.to_owned() }
}

// Identity, product, complete numeric suffix.
type Code<'a> = (&'a str, &'a str, &'a str);

fn rank<'a>(&(_, model, v): &Code<'a>) -> (bool, usize, &'a str, &'a str) {
    (v != "000", v.len(), v, model)
}

// An OTA title can contain spaces. Skip through its numeric release, then
// resume scanning any other text packed into the same printable run.
fn outside_ota(run: &str) -> impl Iterator<Item = &str> {
    let mut parts = run.split("ota-");
    let prefix = parts.next().unwrap();
    std::iter::once(prefix).chain(parts.filter_map(|part| {
        let at = part.as_bytes().windows(2).position(|w| w[0] == b'_' && w[1].is_ascii_digit())?;
        Some(part[at + 1..].trim_start_matches(|c: char| c.is_ascii_digit()))
    }))
}

// Keep one code per product for warnings. Track distinct releases before
// deduplicating, since only a single release can qualify as stock.
fn known_codes<'a>(text: &'a [u8], ids: &[Code<'a>]) -> (BTreeMap<&'a str, Code<'a>>, bool) {
    let mut codes = BTreeMap::new();
    let mut single_release = true;
    let mut record = |code: Code<'a>| {
        if let Some(old) = codes.get(code.1) {
            single_release &= old == &code;
            if rank(&code) <= rank(old) {
                return;
            }
        }
        codes.insert(code.1, code);
    };
    for &code in ids {
        if crate::boards::BOARDS.iter().any(|b| b.models.contains(&code.1)) {
            record(code);
        }
    }
    // Compilers can pack codes next to other text without a NUL, even
    // when another code is present as a standalone string.
    let runs = text.split(|b| !(32..=126).contains(b)).filter(|s| s.len() >= 8);
    for s in runs.flat_map(|run| outside_ota(std::str::from_utf8(run).unwrap())) {
        for &model in crate::boards::BOARDS.iter().flat_map(|b| b.models) {
            for (at, _) in s.match_indices(model) {
                let Some(tail) = s[at + model.len()..].strip_prefix('_') else { continue };
                let n = tail.bytes().take_while(u8::is_ascii_digit).count();
                if n >= 3 && model.len() + 1 + n <= 96 {
                    record((&s[at..at + model.len() + 1 + n], model, &tail[..n]));
                }
            }
        }
    }
    single_release &= codes.len() == 1;
    if codes.values().any(|code| code.2 != "000") {
        codes.retain(|_, code| code.2 != "000");
    }
    (codes, single_release)
}

pub fn identify(text: &[u8], vm: Option<u32>) -> (String, Vec<String>) {
    // Collect only bounded printable strings ending at a NUL in app.bin.
    let words: Words = text
        .split_inclusive(|&b| b == 0)
        .filter_map(|part| {
            let bytes = part.strip_suffix(&[0])?;
            let start = bytes.iter().rposition(|b| !(32..=126).contains(b)).map_or(0, |i| i + 1);
            let s = &bytes[start..];
            (2..=96).contains(&s.len()).then(|| std::str::from_utf8(s).unwrap())
        })
        .collect();

    let parse = |s| identity(s).map(|(model, number)| (s, model, number));
    let mut ids: Vec<_> = words.iter().copied().filter_map(parse).collect();
    let standalone = ids.len() == 1;
    if ids.is_empty() {
        // A title can end in a product code. Update targets are not identities.
        ids = words
            .iter()
            .filter(|w| !w.contains("ota-"))
            .filter_map(|w| w.split_once(' ').map(|(_, tail)| tail))
            .filter_map(parse)
            .collect();
    }
    let (known, single_release) = known_codes(text, &ids);
    let primary = ids.into_iter().max_by_key(rank);
    let best = primary.filter(|code| code.2 != "000").or_else(|| known.values().copied().max_by_key(rank)).or(primary);
    let (candidates, strong) = names(&words, best.map(|(_, m, _)| m));
    let factory = standalone && single_release && primary.is_some_and(|(id, _, _)| stock(id, vm));
    let display = if candidates.len() == 1 && (strong || !factory) {
        label(&words, candidates.into_iter().next().unwrap())
    } else if let Some((id, m, version)) = best {
        if candidates.is_empty() && factory && !text.windows(4).any(|w| w == b"ota-") {
            format!("{m} {version} (stock)")
        } else {
            id.to_owned()
        }
    } else {
        "unknown".into()
    };
    (display, known.into_keys().map(str::to_owned).collect())
}

#[test]
fn ota_references_outside_bounded_strings_prevent_stock_labels() {
    for tail in ["ota-MiniFM_016".to_owned(), format!("{}ota-MiniFM_016\0", "x".repeat(97))] {
        let (display, models) = identify(format!("FM-1_016\0{tail}").as_bytes(), Some(0xba000));
        assert_eq!(display, "FM-1_016");
        assert_eq!(models, ["FM-1"]);
    }
}

#[test]
fn desktop_and_web_labels() {
    for case in include_str!("../web/test/firmware.tsv").lines().filter(|s| !s.starts_with('#')) {
        let mut fields = case.split('\t');
        let vm = u32::from_str_radix(fields.next().unwrap(), 16).unwrap();
        let display = fields.next().unwrap();
        let product = fields.next().unwrap();
        let text = fields.collect::<Vec<_>>().join("\0").replace(r"\r\n", "\r\n") + "\0";
        let (actual, models) = identify(text.as_bytes(), Some(vm));
        assert_eq!(actual, display, "{case}");
        let expected = if product == "-" { "" } else { product };
        assert_eq!(models.join(","), expected, "{case}");
    }
}
