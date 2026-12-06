# RoLauncher 3.0.0

Upcoming development release. Changes are relative to [RoLauncher 2.0.4](https://github.com/oangsa/RoLauncher/releases/tag/v2.0.4).

## Roblox Bootstrapper & Account Manager

- Added a native Roblox bootstrapper with verified downloads, Managed updates, repair, and a download cache.
- Added Official, Managed, and verified External launch modes. Fresh profiles start in Managed, and upgrades retain their prior selection.
- Added Roblox browser registration to fresh setup with an option to restore the previous registration.
- Verify directly launched Players sooner and show when they are still connecting.
- Show all verified Players in Resource Monitor, including unlinked Players and browser sessions.
- Show recognized browser accounts online in Accounts and prevent duplicate launches while those sessions are monitored.
- Added graphics presets and allowlisted FastFlag controls, including Gray Sky and Pause Voxel Lighting.
- Added FastFlag search, validated JSON import and export, and quarantine for unsupported flags.
- Added opt-in ClientSettings sync with backups, external-edit detection, and restoration.
- Added opt-in cursor, font, emoji, and sound customization with previews, package import and export, and original-file restoration.
- Added searchable saved-game lookup and an inline Edit account action.
- Added an optional movable startup window for each Roblox launch.
- Fit the Accounts list to the window and add horizontal navigation on narrow windows.
- Improved settings layout and wheel scrolling, and animated dropdowns with Windows reduced-motion support.
- Added progress and cancellation controls for Roblox client operations.
- Require evidence of a failed startup before automatic background cleanup closes a client.
- Added Discord Rich Presence for Roblox playtime, enabled by default.

## Upgrade from 2.0.4

1. Keep your existing data directory. Accounts, preferences, and encrypted backups use the same storage.
2. Check **Settings → Roblox → Client**. Saved modes stay selected, and profiles without a saved mode use Official. Choose Managed or a verified External installation when you want to switch.
3. Review **Register RoLauncher for Roblox browser links** during setup. Fresh interactive setup preselects this task. Windows Default apps controls the effective handler.
4. Review **Settings → Discord**. Rich Presence defaults on and shares a Roblox activity label and elapsed time from the oldest detected Player in the Windows session.

A stable 3.0.0 release can update a 3.0.0 development build when published. See the [acceptance matrix](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#rolauncher-300-release-readiness) and [launch evidence](LAUNCH-RELIABILITY-REPORT.md).
