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
| `src/bootstrapper/installation.rs` | `<data_dir>/roblox/` layout, atomic `state.json` (`active_instance_id`, `InstallTransactionStage`), `APP_SETTINGS_XML`, in-use lock check, pinned cleanup |
| `src/bootstrapper/recovery.rs` | Startup & pre-deploy cleanup of orphaned `Staging/*`, `Downloads/*.part.*`, and durable `.old.*` rollback (retains `RollbackFailed` on error) |
| `src/bootstrapper/deployment.rs` | Authoritative manifest-verified migration, CDN fallback, Authenticode check, atomic promotion (state committed before `.old.*` removal) |
| `src/bootstrapper/update.rs` & `repair.rs` | Remote update check (`check_for_updates`) and local health inspection (`inspect_managed_health`, surfacing unresolved transactions as `Error`) |
| `src/bootstrapper/protocol.rs` & `lifecycle.rs` | Transactional HKCU `roblox-player:` / `roblox:` registration, exact type/missing backup & external-change preservation, URI validation, direct `RobloxPlayerBeta.exe` spawn (`ROLAUNCHER_PROTOCOL_HANDLING=1`) |
| `src/roblox_install.rs` | Unified installation resolver & scoped identity (`<kind>_<16hex>_<version>`, `active_instance_id`) across Official and Managed roots |
| `src/engine/bootstrapper.rs`, `src/api.rs`, `src/main.rs` | `PreparedLaunchTarget` / `PreparedLaunchLease` pins, post-deploy config reconciliation, two-phase protocol registry transactions, cold/supervisor `--protocol-launch` handoff (`POST /v1/bootstrapper/protocol-launch`) |
| `desktop/src/pages/settings_roblox_client.rs` | GPUI **Settings → Roblox → Client** page with installation card, live progress card, cache, update, and protocol controls |

## 2. Managed Installation Layout

All managed Roblox files live inside `<data_dir>/roblox/`, isolated from user account data (`accounts.json`, backups) and from stock `%LOCALAPPDATA%\Roblox\Versions`:

- `<data_dir>/roblox/Versions/<version_guid>/`: Active verified WindowsPlayer files (`RobloxPlayerBeta.exe`, `AppSettings.xml`, `ClientSettings/`, `content/`, `shaders/`, `ssl/`, etc.).
- `<data_dir>/roblox/Staging/<version_guid>.<op_id>/`: Isolated temporary staging directory used during download, extraction, or official migration.
- `<data_dir>/roblox/Downloads/<md5>`: Verified package archive cache keyed by manifest MD5.
- `<data_dir>/roblox/state.json`: Active version GUID, `active_instance_id`, client version, channel, package hashes, and `pending_transaction` (`InstallTransactionStage` + `last_error`).

## 3. Package, Migration, and Durable Promotion Lifecycle

1. **Resolve & Recover**: `deploy_version_with_pins` runs durable startup recovery (`recover_interrupted_installs_with_policy`), blocking destructive replacement if a prior rollback failed or if `pinned_versions` references the target GUID. It resolves the official `v0` `rbxPkgManifest.txt` before staging.
2. **Stage & Verify Migration**: `try_stage_from_official_verified` imports from `%LOCALAPPDATA%\Roblox\Versions\<guid>` only when every file matches the official manifest's local MD5-verified archives (exact size and CRC-32), `AppSettings.xml` matches canonical bytes, Authenticode passes, and zero unexpected binaries or modifications exist. Otherwise, it falls back cleanly to verified CDN package extraction.
3. **Verify & Promote**: Staged files must pass `REQUIRED_PLAYER_FILES`, `REQUIRED_PLAYER_DIRS`, and Windows Authenticode checks (`Roblox Corporation`, `Microsoft Corporation`). `PendingInstallTransaction` is persisted before swapping the previous folder to `.old.<op>`; post-promotion verification and atomic `state.json` persistence commit **before** removing `.old.<op>`. Rollback failures retain `pending_transaction` (`RollbackFailed`), `last_error`, and the backup folder.
4. **Reconcile Active Config**: In `InstallMode::Managed`, `run_bootstrapper_deploy` immediately runs `reconcile_managed_configuration` (`PreparingConfig`) to redeploy FastFlags and Client Customization onto the new `active_instance_id`, propagating any config failure cleanly to `BootstrapperPhase::Failed`.

## 4. Scoped Identity, Protocol Launch, and Lock Ordering

1. **Scoped installation identity (`InstallRootKind`, canonical root hash, version GUID, `active_instance_id`)**: FastFlags, Client Customization, `OriginalsStore`, backups, and diagnostics key ownership by physical installation rather than bare `version-*` GUID. Legacy bare-version records migrate strictly for `Official` roots and never collide with `Managed`.
2. **Prepared launch target consistency (`PreparedLaunchTarget` / `PreparedLaunchLease`)**: Both `launch_one` and `prepare_and_launch_protocol_uri` resolve and pin the active installation once under `bootstrapper_op_lock`, revalidate mode/generation/instance/executable under `customization_sync_lock -> fastflag_sync_lock -> dispatch_lock`, and keep pinned versions protected from repair or cleanup until dispatch/cancellation drops the lease.

Manual install, update, and repair reserve the installation lock before publishing progress. Account launches wait for the lock and inspect the installation after acquiring it. Explicit update checks use the same lock because they persist installation metadata.

Cache cleanup uses the installation lock and retains raw MD5 package filenames referenced by the active or pending installation. Download futures drop before the lock is released. Managed deployment rejects older numeric version metadata before staging.

If an account launch is cancelled during deployment, it closes active progress before releasing the lock. Managed account and protocol launches return configuration sync errors before process dispatch. ExistingOfficial continues with the existing configuration and records a warning. See the [launch reliability report](LAUNCH-RELIABILITY-REPORT.md).
3. **Protocol registry and browser handoff.** Settings and installer opt-in use `update_bootstrapper_settings` to persist the exact prior registry values before writing HKCU. Disable and uninstall use the same restoration transaction and preserve external replacements. Warm browser requests use the authenticated loopback endpoint. Cold requests start the normal Supervisor, then use the same preparation and dispatch path.

Browser dispatch takes the shared launch slot and checks the Supervisor launch gate. The original URI reaches the verified executable without account substitution. Short-lived request identities are held in memory, and recursion is checked using `ROLAUNCHER_PROTOCOL_HANDLING=1`.
4. **Process ownership & verification**: `Engine::open_with_launch_gate` registers `<data_dir>/roblox/Versions` with `platform::register_managed_versions_root` so `valid_player_image` and `player_executable_path(pid)` verify managed PIDs identically to official installs. The `roblox-metadata` WMI worker uses a 4 MiB stack on Windows.

## 5. Security Boundaries

- **Lock hierarchy (deadlock-free)**: `launch_slot -> bootstrapper_op_lock -> customization_sync_lock -> fastflag_sync_lock -> dispatch_lock -> state -> leaf locks` (`launch_coordinator`, `launch_pins`, `fastflag_runtime`).
- **No executable modification**: RoLauncher never patches Roblox executables, injects DLLs, modifies Roblox process memory, or bypasses the FastFlag allowlist.
- **Allowlisted writes only**: FastFlags write exclusively to `<active_version_dir>/ClientSettings/ClientAppSettings.json`; Client Customization writes exclusively to allowlisted `<active_version_dir>/content/` paths with isolated per-installation backups.
- **Zero secret persistence**: Authentication tickets, session cookies, and `--protocol-launch` URIs are wrapped with `Zeroizing` where handled and never written to journals, error strings, or UI diagnostics.
