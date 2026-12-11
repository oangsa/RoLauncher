# Changelog

## [3.0.3] — 2026-12-12

- Fixed automatic launches selecting a previous Roblox version after a client update completes.
- Fixed Windows browser link registration losing effect across updates while preserving explicit opt-out and third-party handlers.
- Updated the browser launch prompt application name to `RoLauncher`.

## [3.0.2] — 2026-12-11

- Improved release package validation and installer file integrity checks.
- Strengthened archive path validation.
- Added additional third-party license notices to Windows packages.

## [3.0.1] — 2026-12-07

- Fixed Discord Rich Presence staying on RoLauncher when an active Roblox game's join was earlier in a large log.
- Fixed Reset defaults leaving local FastFlag overrides active when the saved list was empty.

## [3.0.0] — 2026-12-07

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
- Added Discord Rich Presence for the current Roblox experience, enabled by default.

## [2.0.4] — 2026-11-23

- Fixed process-exit reconciliation waiting up to 90 seconds or blocking on unrelated accounts' bootstrappers and metadata failures.
- Fixed manual Restart across unresolved trackers, pending-exit, pre-dispatch, paused, and launcher-reopen states without Stop then Start.
- Added read-only OS exit codes, process lifetimes, and final pre-exit log drains to diagnostics for early client exits.
- Fixed support export `exit_pending`, exited PID display, and lifecycle waiting labels in the Accounts view.

## [2.0.3] — 2026-11-22

- Mark published release dates in the in-app changelog and GitHub release notes instead of showing Unreleased.

## [2.0.2] — 2026-11-22

- Recheck startup conflicts after empty cleanup scans and clear resolved coordination warnings automatically.
- Resume recovery after temporary network or inspection outages and pace per-account API retries without burning retry budgets.
- Recover confirmed idle (278) disconnects, preserve cooldowns on restart, bound post-force teardown without false errors, and clarify waiting reasons.

## [2.0.1] — 2026-11-14

- Keep Accounts list scrolling inside the list and separate vertical and horizontal wheel input.
- Keep the background page still while scrolling in account settings.
- Make the per-account Resources table resize with the window.

## [2.0.0] — 2026-11-13

- Replaced the WinUI 3 desktop with a native Rust GPUI interface for faster startup and lower memory use.
- Added live system and per-account CPU, RAM, and optional GPU monitoring in **Workspace -> Resources**.
- Added Discord `/resources` snapshots and `/resources-register` live-updating monitor embeds.
- Added dark, light, and system themes, and keyboard shortcuts while preserving full feature parity.

## [1.9.2] — 2026-11-13

- Keep multiple accounts launching and attaching reliably without dropping into stuck Reconnecting states.
- Allow managed account close, restart, and recovery to proceed even when external Roblox processes are running.
- Free unsubmitted launch cancellations immediately so accounts can restart without waiting 90 seconds.
- Speed up queued launch dispatch by checking client discovery every second while waiting for process ambiguity to clear.

## [1.9.1] — 2026-11-10

- Close a verified Windows Home or tray client after a game ends, respecting the account’s Auto Rejoin setting.
- Show Needs attention when the launcher cannot verify which account owns a surviving client.
- Speed up verified Home cleanup and rejoining by retiring completed launch deadlines and reducing handoff waits.

## [1.9.0] — 2026-11-09

- Observe Windows clients independently of WMI and retain verified tracker evidence on exact process handles.
- Prepare up to four unrelated launches concurrently while preserving five-second protocol spacing.
- Show Stopping until owned clients and cancelled launches are resolved.
- Reject trackers hidden inside quoted payloads and client images outside the verified installation root.
- Keep explicit Stop pending through temporary verification outages and report partial Stop All failures.
- Rediscover Windows log ownership after file replacement.

## [1.8.0] — 2026-10-24

- Preserve unsaved client work by requiring current, verified close intent before managed session cleanup.
- Save detailed local launch and recovery logs, including pause reasons, process ownership, retry decisions, and recent events in support exports.
- Check for a surviving client before rejoining after a process exits, preventing replacement during a verified launch handoff.
- Retry temporary process-verification failures without permanently pausing automatic recovery.
- Keep brief redirects from repeating online alerts while an earlier retry is still counted.

## [1.7.8] — 2026-10-24

- Avoid permanently pausing automatic rejoin when a closing client disappears before fresh process verification.

## [1.7.7] — 2026-10-24

- Close disconnected clients gracefully before five-second force escalation; keep reconnect cancellation and verified exit before rejoin.
- Resume automatic rejoin after a failed client close once the managed process has exited.
- Recover saved accounts paused by this failure when RoLauncher restarts and no client remains.

## [1.7.6] — 2026-10-23

- Restore 30-second reconnect grace so redirects can finish without closing and reopening the client.
- Keep brief connection-loss redirects silent in Discord; retain prompt alerts for known errors.

## [1.7.5] — 2026-10-23

- Rejoin after verified disconnected clients exit, including tray clients; retain retry backoff.

## [1.7.4] — 2026-10-23

- Recover confirmed kicks without 267; limit retries, confirm exit before replacement.

## [1.7.3] — 2026-10-21

- Clean tray helpers; tolerate exited processes, keep visible games and verified managed clients.
- Retry opted-in cleanup when leftover Roblox blocks Start.
- Move all-client stop to Accounts; drop Dashboard Integration status.
- Separate Game joining settings from instance controls.
- Page history/activity: 10 entries, controls below lists.

## [1.7.2] — 2026-10-21

- Add Close all Roblox: stop rejoin, close current-session clients, including external/hidden/tray clients.
- Rejoin confirmed kicks (267); limit retries, confirm exit before replacement.
- Block unresolved duplicate launches; require discovery before expiring tracking.
- Honor Stop for late-discovered verified clients.

## [1.7.1] — 2026-10-20

### Fixed

- Pause recovery for update 280/ban 600; retain duplicate-session details.
- Reject oversized-output fake connections; detect spaced-HTTP-status join failures.
- Survive malformed JSON/empty refresh responses.
- Validate four imports concurrently; preserve order, extend large-batch timeouts.
- Recover confirmed disconnects immediately (including 273/279); confirm exit before replacement.
- Ignore RAM-only/unclear-transport/isolated-HTTP hints for healthy clients; pause recovery for bans/access restrictions/updates.
- Detect disconnects through log backlogs; maintain responsive exit checks during slow discovery.
- Search beyond 500 servers; check capacity, stop repeated pages.
- Add background cleanup (default Off); keep visible games and saved managed clients.
- Allow disabling multiple instances (default On); requires RoLauncher restart.

Newest first; local builds use unique dev suffixes.
1.0.0 was first public stable; earlier builds were local, and 1.1.0 was a Linux beta.
[Validation and limits](docs/VALIDATION.md).

## [1.7.0] — 2026-10-15

### Added

- Add Smart/Lowest/Highest public servers; ping guarantees neither region nor local latency.
- Add Friend joining: managed accounts, same saved game/destination; peer sessions support hidden presence, Random chooses independently.
- Persist game assignments across edits/presets/backups/restarts; existing accounts must reselect saved game.
- Save start/rejoin preferences; Job IDs/private links override, Roblox access/capacity apply, unavailable peers retry/need attention.

### Fixed

- Recover failed HTTP joins/timeouts/Join Error 529 at Unknown; retain reconnect grace, retry limits/settings.

## [1.6.0] — 2026-10-09

### Changed

- Add page transitions and sliding sidebar highlight; preserve current-page scroll and honor reduced motion.
- Refresh Mica workspace, layered cards, and dialogs; retain theme, transparency, and high-contrast support.
- Use native Windows typography and bundled Inter on Linux.

### Fixed

- Capture full physical client dimensions on scaled Windows displays; handle monitor moves and skip frames resized during capture.

## [1.5.0] — 2026-10-08

### Added

- Discord Stop/Restart, username autocomplete, and automatically refreshed status messages; restrict access to configured server/users.
- Separate bot Save from Start/Stop/Restart and show connection status; resume previously started bots unless explicitly stopped.
- Show current runs and saved longest streaks on accounts/Dashboard; automatic rejoins retain runs, Stop/manual Restart ends them.

### Changed

- Click account rows/game cards to edit; select bulk accounts with checkboxes.
- Suppress short-redirect and clean-exit alert noise; include error details, game links, and affected-window screenshots when available.

### Fixed

- Forward Sober HOME inside Flatpak and read verified logs across mount namespaces; native KDE validation remains pending.

## [1.4.0] — 2026-10-07

### Added

- Saved System/Light/Dark theme, game names with Place ID fallback, and per-row Start/Stop/Restart.
- Import multiple cookies beside sign-in; ignore blanks/duplicates.

### Changed

- Dedicated settings pages and Dashboard status/rejoin/connectivity/attention summaries.
- Separate preset use/creation with searchable account lookup, persistent filtered selection, and confirm/cancel.
- Move rejoin to individual/bulk editors; lock saved-game destinations until Custom destination is chosen.
- Fill wide windows, scroll narrow tables, and clear selection on empty-space clicks.

### Fixed

- After startup with Roblox already open, close those clients and retry Start without restarting RoLauncher.

## [1.3.0] — 2026-10-06

### Added

- Sidebar navigation and saved games with names, thumbnails, public/private/Job ID targets, individual/bulk selection, and encrypted backup support.
- Read-only Dashboard counts, 24-hour trends, persistent history, and recent activity; recovery actions remain in Accounts.
- Version-icon changelog showing two releases plus full-history link; saved tray/exit preference.

### Changed

- Rename Recovery & Access to Auto Rejoin; remove header Exit.

### Fixed

- Reset page scroll, target clicked-row actions correctly, and preserve text selection with Ctrl+A.
- Grant Sober input access on every isolated launch/retry; requires Flatpak 1.15.6+.

## [1.2.1] — 2026-10-06

### Fixed

- Center update-banner Download/Cancel download/Relaunch buttons on Windows and Linux.

## [1.2.0] — 2026-10-06

### Added

- Saved beta-update opt-in, off by default, with labeled banners and verified publisher/checksums.
- Built-in per-account Flatpak runtime/IPC isolation for launches/retries; no adapter needed.
- Linux preview alongside stable Windows; concurrent games and full parity remain unverified.

### Fixed

- Discover Sober logs immediately and accept inherited logs within one verified sandbox; ambiguity stays Unknown and diagnostics expose no credentials.
- Match account group dropdown and button heights.

## [1.1.0] — 2026-10-06 (beta)

### Added

- Linux/Sober preview using shared Uno layouts; Windows retains WinUI.
- Linux encrypted credentials, browser login, process/log monitoring, desktop integration, and verified archive updates.
- Native Ubuntu/Arch GNOME/KDE parity and live-player checks remain incomplete; credentials/backups are OS/user specific, requiring sign-in again.

## [1.0.0] — 2026-10-06

### Added

- Per-user Windows installer, shortcuts, uninstall, and portable package.
- Startup/six-hour update checks; verified Download → Relaunch backs up data and keeps Roblox open.
- Groups, atomic bulk edits, and saved account profiles with review/apply/launch/import/export/management.
- Recovery reasons/countdowns, eligible retry, sign-in repair, and public/stay/pause fallback policies.
- Persistent filtered history, sanitized reports, ten encrypted backups, and offline corruption recovery.
- CI release packages with source, notices, AGENTS.md, and SHA256 checksums.

### Changed

- RoLauncher name/icon; preserve legacy accounts/backups.
- Separate usage/API/build guides from README.

### Fixed

- Keep legacy data accessible when update downloads create the new data folder.

## [0.7.0] — 2026-10-05 (local development)

### Changed

- Top-center toasts preserve layout and close after five seconds/dismissal; new actions reset the timer, while repeated background warnings do not.

## [0.6.1] — 2026-10-05 (local development)

### Fixed

- Match status/rejoin filter heights to search and Clear controls.

## [0.6.0] — 2026-10-05 (local development)

### Added

- Account dialog with Save/Cancel replaces autosave; add search, status/rejoin filters, and row edit/delete.

### Changed

- Bulk actions affect selected visible accounts; confirm deletion.

## [0.5.0] — 2026-10-05 (local development)

### Changed

- WinUI 3 desktop with native controls, cards, badges, and editing; retain login/accounts/Discord/tray and bundle the runtime.

## [0.4.0] — 2026-10-05 (local development)

### Added

- Optional Discord webhook alerts for disconnects/exits/attention and recovery; encrypted settings, test delivery, and local activity.

## [0.3.0] — 2026-10-05 (local development)

### Added

- Accounts/Settings/Changelog tabs, bulk account actions/rejoin, Ctrl+A selection, and valid-edit autosave.

## [0.2.0] — 2026-10-05 (local development)

### Changed

- Recognize more kick/disconnect/failed-join logs; confirmed reconnection cancels recovery during 30-second grace.

## [0.1.4] — 2026-10-05 (local development)

### Fixed

- Recognize error 279 and wait through reconnect grace; ignore unrelated timeouts and avoid public fallback on connection failure alone.

## [0.1.3] — 2026-10-05 (local development)

### Fixed

- Avoid false Windows error 5 when clients exit during closure; resume recovery while retaining genuine access/authentication errors.

## [0.1.2] — 2026-10-05 (local development)

### Fixed

- Fix ticket requests/current-client discovery, redact request secrets, and include WebView2 loader.

## [0.1.0] — Local development

### Added

- Native Windows account launcher with encrypted sessions and local API.
