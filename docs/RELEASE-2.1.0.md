# RoLauncher 2.1.0

**Status:** Upcoming / Unreleased (development build)

## User-visible changes

- **Settings → Roblox**: Added **Client** bootstrapper & client manager (Managed mode by default, Authenticode/MD5 verification, automatic updates, repair, download cache, and browser registration selected by default in setup), native Graphics Settings presets, allowlist-validated FastFlag editor, and progressive-disclosure JSON import/export.
- **Allowlist safety**: Enforced Roblox Player's 18-flag local allowlist, type/range checks, duplicate-key rejection, and reviewable quarantine for unsupported imported flags.
- **Opt-in ClientSettings sync**: Added opt-in atomic `ClientAppSettings.json` synchronization with unrelated-key preservation, external-edit detection, automatic backups, and pre-launch sync across Roblox updates.
- **Backup, restore, and reset**: Added FastFlag snapshots (including prior on-disk `ClientAppSettings.json` restoration) and one-click reset to Roblox defaults.
- **Multi-instance scope**: Running Roblox clients are never auto-terminated; changes apply to new client startups and are shared globally across instances.
- **Settings → Roblox → Customization**: Added opt-in cosmetic customization for mouse/Shift Lock cursors, game fonts with family mapping, emoji font (`TwemojiMozilla.ttf`), and character/death sounds.
- **Validation, previews & packages**: Added strict format/size/safety validation, visual cursor/font/emoji previews, Windows MP3 audio playback, `.rocustom.json` import/export, and overlay `.zip` export.
- **Backups & safe restoration**: Added per-version original asset capture, external-edit protection, transactional rollback, and customization backups.
- **Account Editor & saved-game lookup**: Added searchable, sortable, paginated saved-game lookup with draft-only selection and an inline **Edit account** row action.
- **Settings & Resources polish**: Simplified Settings pages and Resources headers with trailing contextual help buttons, three-section Roblox settings, and coordinated pre-launch FastFlag sync.
- Added a Roblox startup screen with a toggle in Customization.
- Added Gray Sky and Pause Voxel Lighting controls for allowlisted FastFlags.
- Added optional Discord Rich Presence for Roblox playtime, enabled by default.
- Added horizontal navigation so Accounts actions stay reachable on narrow windows.
