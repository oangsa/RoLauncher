# Bootstrapper Architecture

RoLauncher Free integrates a native Rust Roblox Bootstrapper and Client Manager into the existing Supervisor + GPUI architecture without adding a second background service.

## 1. Module Responsibilities

| Module | Responsibility |
| --- | --- |
| `src/bootstrapper/mod.rs` | Core configuration (`InstallMode`, `SavedBootstrapperConfig`), progress/health DTOs (`BootstrapperProgress`, `InstallHealth`, `BootstrapperView`) |
| `src/bootstrapper/distribution.rs` | HTTPS-only version resolution, channel sanitization, `/versionStudio` CDN mirror probing, manifest/package URL builders |
| `src/bootstrapper/version.rs` | `ClientVersionInfo` validation, numeric version parsing, update check result |
| `src/bootstrapper/manifest.rs` | Strict `v0` `rbxPkgManifest.txt` parser and 21-package WindowsPlayer subdirectory map |
| `src/bootstrapper/integrity.rs` | Pure-Rust RFC 1321 MD5, required file/dir verification, `GetDiskFreeSpaceExW` check, Windows `WinVerifyTrust` + `CryptQueryObject` Authenticode publisher check |
| `src/bootstrapper/download.rs` | Bounded `Semaphore` downloader (`1..=8`), MD5-verified cache reuse, atomic `.part` staging, 4-attempt exponential backoff, cache stats/clear |
| `src/bootstrapper/packages.rs` | Pure-Rust PKZIP extractor (`flate2` + `crc32fast`) with traversal, symlink, reparse, reserved-name, zip-bomb, and CRC-32 guards |
| `src/bootstrapper/installation.rs` | `<data_dir>/roblox/` layout, atomic `state.json`, `APP_SETTINGS_XML`, in-use executable lock check, obsolete version cleanup |
| `src/bootstrapper/recovery.rs` | Startup cleanup of orphaned `Staging/*`, `Downloads/*.part.*`, and crashed `.old.*` swap rollback |
| `src/bootstrapper/deployment.rs` | End-to-end staged install, official Roblox migration, Authenticode verification, and atomic promotion |
| `src/bootstrapper/update.rs` & `repair.rs` | Remote update check (`check_for_updates`) and local health inspection (`inspect_managed_health`) |
| `src/bootstrapper/protocol.rs` & `lifecycle.rs` | Opt-in HKCU `roblox-player:` / `roblox:` registration with exact backup/restore, URI validation, direct `RobloxPlayerBeta.exe` spawn + immediate handle drop |
| `src/roblox_install.rs` | Unified installation resolver shared across Bootstrapper, FastFlags, and Client Customization |
| `src/engine/bootstrapper.rs` & `src/api.rs` | Supervisor orchestration, pre-launch `prepare_managed_launch`, async progress tracking, authenticated `/v1/settings/bootstrapper*` routes |
| `desktop/src/pages/settings_roblox_client.rs` | GPUI **Settings → Roblox → Client** page with installation card, live progress card, cache, update, and protocol controls |

## 2. Managed Installation Layout

All managed Roblox files live inside `<data_dir>/roblox/`, isolated from user account data (`accounts.json`, backups) and from stock `%LOCALAPPDATA%\Roblox\Versions`:

- `<data_dir>/roblox/Versions/<version_guid>/`: Active verified WindowsPlayer files (`RobloxPlayerBeta.exe`, `AppSettings.xml`, `ClientSettings/`, `content/`, `shaders/`, `ssl/`, etc.).
- `<data_dir>/roblox/Staging/<version_guid>.<op_id>/`: Isolated temporary staging directory used during download, extraction, or official migration.
- `<data_dir>/roblox/Downloads/<md5>`: Verified package archive cache keyed by manifest MD5.
- `<data_dir>/roblox/state.json`: Active version GUID, client version, channel, package hashes, and `pending_transaction` recovery marker.

## 3. Package and Update Lifecycle

1. **Resolve**: `fetch_client_version` queries `clientsettingscdn.roblox.com` (fallback `clientsettings.roblox.com`) and validates the version string and `version-*` GUID.
2. **Stage**: `deploy_version` checks disk space (`free_disk_space_bytes`) and either imports verified official files (`prefer_official_migration`) or probes CDN mirrors and downloads missing packages concurrently.
3. **Verify**: Every downloaded or cached archive is MD5-checked. Every staged installation must pass `REQUIRED_PLAYER_FILES`, `REQUIRED_PLAYER_DIRS`, and Windows Authenticode publisher checks (`Roblox Corporation`, `Microsoft Corporation`) before promotion.
4. **Promote & Clean**: A `PendingInstallTransaction` marker is persisted, any previous same-version folder is renamed `.old.<op>`, staging is atomically renamed into `Versions/<guid>`, and obsolete non-running versions are cleaned up without disturbing active clients.

## 4. Launch, FastFlags, and Customization Integration

1. **Unified resolver**: `Engine::discover_fastflag_installations()` inspects `Database.bootstrapper.install_mode`. In `InstallMode::Managed`, it resolves `<data_dir>/roblox/Versions`; in `InstallMode::ExistingOfficial`, it uses the protocol-aware `%LOCALAPPDATA%\Roblox\Versions` resolver.
2. **Pre-launch pipeline (`launch_one`)**:
   - Calls `prepare_managed_launch()` under `bootstrapper_op_lock` (skips remote checks within a 5-minute TTL, auto-updates/repairs if needed, never silently falls back to `ExistingOfficial`).
   - Obtains the Roblox authentication ticket (`launch_uri`) without logging tickets or cookies.
   - Syncs Client Customization (`sync_customization_before_launch`) and FastFlags (`sync_fastflags_before_launch_locked`) to the exact selected installation.
   - Launches either directly via `platform::launch_managed_player(&exe, &uri)` (`Managed`) or via `platform::launch_for(&uri, &account.id)` (`ExistingOfficial`).
3. **Process ownership & verification**: `Engine::open_with_launch_gate` registers `<data_dir>/roblox/Versions` with `platform::register_managed_versions_root` so `valid_player_image` (`src/platform_image.rs`) verifies managed `RobloxPlayerBeta.exe` PIDs identically to official installs.

## 5. Recovery and Security Boundaries

- **Crash recovery**: `recover_interrupted_installs` runs on `Engine::open_with_launch_gate`, deleting orphaned `Staging/*` and `Downloads/*.part.*` files and rolling back incomplete `.old.*` swaps.
- **No executable modification**: RoLauncher never patches Roblox executables, injects DLLs, modifies Roblox process memory, or bypasses the FastFlag allowlist.
- **Allowlisted writes only**: FastFlags write exclusively to `<active_version_dir>/ClientSettings/ClientAppSettings.json`; Client Customization writes exclusively to allowlisted `<active_version_dir>/content/` paths with original-file backups.
- **Zero secret persistence**: Authentication tickets, session cookies, and `--protocol-launch` URIs are never written to journals, logs, or UI diagnostics.
