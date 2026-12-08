# M-Flasher

<p>
  <a href="https://jvitkauskas.github.io/m-apps/flasher/"><img src="docs/download-button.svg" alt="Download M-Flasher" width="320" height="64"></a>
</p>

**Free for Windows, macOS and Linux.** New to it? Read the
[step-by-step guide](https://jvitkauskas.github.io/m-apps/flasher/guide/).

Back up, restore and reinstall the firmware of an **M-VAVE FM-1** (or its
rebranded twin, the **Fame MiniFM**) or **SMK-37 Pro / Elite** over USB, and
install
[m-bootloader](https://github.com/jvitkauskas/m-bootloader). It talks to
the chip's built-in USB download mode, so it also works when the firmware on
the unit is broken. For Windows, macOS and Linux.

> Unofficial: not affiliated with M-VAVE or JieLi. It saves a backup before it
> writes anything and checks every write, but use it at your own risk.

![M-Flasher connected to an FM-1 in download mode, with m-bootloader installed: the device panel, the operations and the flash map](docs/screenshot.jpg)

## What it does

- **Back up** the whole flash, and **restore** a backup.
- **Install firmware** from M-VAVE's `.fwsc` packages, as downloaded.
- **Install m-bootloader**, or put the stock one back.
- A **flash map** shows what each part of the flash holds and, before a
  write, exactly what will change.
- Checks the package is for this model, writes only what changes, and
  verifies everything written: see [Safety](docs/safety.md).
- A command line as well as the window.

## Getting started

1. Download M-Flasher from the
   [download page](https://jvitkauskas.github.io/m-apps/flasher/), which picks
   the file for your system (all files are in the [releases](../../releases)),
   and follow its short instructions. The Windows app is not signed yet, so
   its first start needs one extra confirmation ([why](#support)).
2. Put the unit in **download mode** and connect it with a USB data cable:
   - with the unit running normally (M-VAVE's firmware or Felucca), just
     connect it: M-Flasher finds it on USB MIDI and its **DOWNLOAD MODE**
     button switches it over. Another firmware that knows the same message
     but names its port differently: **CHOOSE ITS MIDI PORT**;
   - with m-bootloader: hold **REC** (SMK-37: **SEQ REC**) while
     switching it on;
   - with Felucca, SLOOP or Snoop37 running: hold **OCT-** and **OCT+** for 5 s.
3. M-Flasher finds the unit and shows what is on it. Start with a backup.

A unit with the stock bootloader and stock firmware cannot enter download mode
from its keys, but **DOWNLOAD MODE** works on it. Installing
[m-bootloader](https://github.com/jvitkauskas/m-bootloader) adds the keys and
a recovery menu for when the firmware does not start.

## More

- [Using M-Flasher](docs/usage.md): each system, download mode, the actions,
  the command line
- [Safety](docs/safety.md): what is checked before and after every write
- [How it works](docs/development.md): the protocol, the source, building

## Support

M-Flasher is free. The macOS app is signed and notarized through Apple's
developer program, $99 every year: donations go to that first, and what's left
after a year's signing goes to the next. The Windows app isn't signed yet:
that's why Windows asks for an extra confirmation the first time, and partly
why Microsoft Defender sometimes takes a new release for a threat. Signing for
Windows is on its way, free of charge ([code signing policy](#code-signing-policy)).

[Sponsor on GitHub](https://github.com/sponsors/jvitkauskas) ·
[Donate on Ko-fi](https://ko-fi.com/jvitkauskas)

## Code signing policy

Free code signing for Windows provided by [SignPath.io](https://about.signpath.io/),
certificate by [SignPath Foundation](https://signpath.org/).

- The signed program is built from this repository by its
  [GitHub Actions workflow](.github/workflows/build.yml), and nothing else is
  signed.
- Committers, reviewers and approvers:
  [Julius Vitkauskas](https://github.com/jvitkauskas). Changes from anyone
  else are reviewed before they are merged, and every release is approved for
  signing by hand.
- Privacy: this program will not transfer any information to other networked
  systems unless specifically requested by the user or the person installing
  or operating it. It has no network code: it talks to the unit over USB.

## Credits and license

MIT ([LICENSE](LICENSE)). Bundled files and their licenses:
[data/NOTICE.md](data/NOTICE.md) and
[assets/README.md](assets/README.md). The protocol follows
[jl-uboot-tool](https://github.com/kagaimiq/jl-uboot-tool) by kagaimiq, and the
safety rules those of
[MvaveFM1Unbricker](https://github.com/Quixotic7/MvaveFM1Unbricker) and
[FM-1 Transporter](https://github.com/kurogedelic/FM-1-transporter).
