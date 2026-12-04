# macOS bundle layout (Task 7 result)

**Chosen: layout 1, with one identifier for the bundle and the sidecar.**

```
Vaire.app/Contents/MacOS/vaire-menubar   main executable (Tauri GUI)
Vaire.app/Contents/MacOS/vaire           sidecar (the CLI), run by the GUI and by the LaunchAgent
```

- Bundle `CFBundleIdentifier`: `com.ignotietquasiocculti.vaire`
- Sidecar code-signing identifier: `com.ignotietquasiocculti.vaire`
- Same Developer ID team as the v0.1.0 Vaire.app.

The spec suggested giving the GUI its own identifier (`com.ignotietquasiocculti.vaire.menubar`).
That split was not tested (see "Not tested" below), so the build keeps one identifier, the
configuration both tests passed.

## Signing commands, in order

```bash
codesign --force --sign "$ID" --identifier com.ignotietquasiocculti.vaire \
  --options runtime --timestamp --entitlements macos/entitlements.plist \
  Vaire.app/Contents/MacOS/vaire
codesign --force --sign "$ID" --options runtime --timestamp \
  --entitlements macos/entitlements.plist Vaire.app
codesign --verify --deep --strict Vaire.app
```

Sign the sidecar first, then the bundle, never with `--deep`. `codesign -dv` then shows
`Identifier=com.ignotietquasiocculti.vaire` for both `Contents/MacOS/vaire` and the bundle.

## What each test showed

1. **Fresh grant.** A copy with bundle ID and sidecar identifier
   `com.ignotietquasiocculti.vaire.spike`. The GUI spawned `vaire auth calendar` from its tray
   menu. macOS showed the Calendar prompt and it was allowed; the sidecar printed
   `Calendar: access granted`. A temporary LaunchAgent then ran the same sidecar's
   `auth calendar` with no GUI running: exit 0, `Calendar: access granted`, no prompt.
   So a grant made through the GUI reaches the scheduled job.
2. **Inherited grant and keychain.** A copy with the real IDs, run from a temporary
   LaunchAgent as `vaire doctor --json` against this Mac's existing config, keychain items and
   Calendar grant (all made by the v0.1.0 CLI bundle). `calendar`, `granola token`,
   `google token` and `google client file` were `ok`. No keychain or Calendar prompt appeared:
   the job finished in about 3 seconds. The only failure was `claude` not found on PATH, because
   the test agent set no PATH. Real schedules set it (`schedule::launchd_path_env`).

Layouts 2 and 3 were not needed.

## Not tested

- **Split identifiers** (GUI `….menubar`, sidecar `…`). The open question is whether a Calendar
  grant requested by the GUI-spawned sidecar is filed under the GUI's identifier, which would
  leave the scheduled sidecar without it. The attempt failed before testing: local `codesign`
  began failing with `errSecInternalComponent` ("unable to build chain"). The cause appears to be
  that the login keychain could not be unlocked from the agent's shell; it was not a layout
  problem. Revisit only if a separate GUI identifier is ever needed.

## Signing note for local builds

Local signing needs Apple's Developer ID G2 intermediate on the keychain search list
(`macos/DeveloperIDG2CA.cer` in a throwaway keychain), plus an unlocked login keychain. If the
login keychain is locked and macOS cannot show a prompt, `codesign` fails right away with
`errSecInternalComponent` instead of asking. CI is not affected, because it imports the `.p12`
into its own keychain.
