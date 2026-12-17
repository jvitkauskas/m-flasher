M-Flasher
=========

Back up, restore and reinstall the firmware of an M-VAVE FM-1 or SMK-37
Pro / Elite, and install m-bootloader.

1. Extract this zip and run M-Flasher.exe.
   The first time, Windows may say "Windows protected your PC": choose
   "More info", then "Run anyway".
   If Microsoft Defender deletes M-Flasher.exe or says it found a threat,
   that is a false alarm on a new, unsigned program: see "Microsoft
   Defender" at the end.
2. Put the unit in download mode and connect it with a USB data cable:
   - with m-bootloader: hold REC (SMK-37: SEQ REC) while switching on;
   - Felucca, SLOOP, Snoop37: hold OCT- and OCT+ for 5 s while it runs.
   When M-Flasher finds it, Windows asks to let M-Flasher make changes:
   it needs administrator rights to send the unit commands.
3. Choose "Back up the whole flash", then "Save full backup" to pick a
   folder and filename. Keep the .bin and .json together. Automatic
   backups go to Documents\M-Flasher\backups.

If Direct3D 12 returns an error at startup, M-Flasher tries Windows' software
renderer (WARP), then OpenGL. To use only WARP, set the environment
variable MFLASHER_SOFTWARE_DRAWING to 1. Remove it or set it to 0 to
restore automatic selection.

If a fallback opens the window, the operation log shows what failed and
which renderer worked. Use COPY to share the log. If the graphics library
panics during startup, M-Flasher shows the error and exits without trying
another renderer. Press Ctrl+C in the error dialog to copy the details.

To check whether wgpu's indirect call validation prevents startup, run
this once in Command Prompt from the extracted folder:

    cmd /c "set WGPU_VALIDATION_INDIRECT_CALL=0&& M-Flasher.exe"

Compare the operation log or error dialog with a normal start. This
changes graphics validation for that launch only.

Microsoft Defender
------------------
New versions are reported to Microsoft as false alarms when they are
released, which usually takes a few days to reach Defender. Until then:

- The safest: wait a day or two, update Defender (Windows Update) and
  download the zip again.
- Or, if the zip came from
  https://github.com/jvitkauskas/m-flasher/releases, open Windows
  Security > Virus & threat protection > Protection history and pick the
  M-Flasher entry:
  - "Threat quarantined": Actions > Restore. Defender finds it again: in
    the new "Threat found - action needed" entry choose Allow on device.
  - "Threat blocked": Actions > Allow, then download the zip again.

Please tell us the name Defender gave the threat (for example
"Trojan:Win32/Wacatac.B!ml") in an issue, so it can be reported.

M-Flasher is free. To support it:
https://ko-fi.com/jvitkauskas or https://github.com/sponsors/jvitkauskas

More: https://github.com/jvitkauskas/m-flasher
