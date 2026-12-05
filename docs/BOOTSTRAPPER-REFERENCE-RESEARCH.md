# Bootstrapper Reference Research

This document records the source-level research across Bloxstrap, Froststrap, Fishstrap, Roblox Client Tracker, and Horizon used to design RoLauncher Free's Roblox bootstrapper (`feature/basic-client-customization-free`, PR #84).

## 1. Inspected References and Revisions

| Reference | Revision / Date | License | Inspected Source Paths |
| --- | --- | --- | --- |
| [Bloxstrap](https://github.com/bloxstraplabs/bloxstrap) | `78cfa389adc673e2d965a3da949f18448a299c54` (`v2.12.0`, 2026-11-28) | MIT | `Bloxstrap/Bootstrapper.cs`, `Bloxstrap/RobloxInterfaces/Deployment.cs`, `Bloxstrap/Models/Manifest/PackageManifest.cs`, `Bloxstrap/AppData/CommonAppData.cs`, `Bloxstrap/AppData/RobloxPlayerData.cs`, `Bloxstrap/Utility/WindowsRegistry.cs` |
| [Froststrap](https://github.com/Froststrap/Froststrap) | `d1115c2c52e5c3af619c55b5ab2a8711e65a89a5` (2026-12-05) | MPL-2.0 | `Froststrap/Bootstrapper.cs`, `Froststrap/Bootstrapping/DeploymentInstaller.cs`, `Froststrap/Clients/Sources/DeploymentPackages.cs`, `Froststrap/Clients/Sources/DeploymentCdnSource.cs`, `Froststrap/Clients/Layouts/WindowsPlayerLayout.cs`, `Froststrap/Clients/Launchers/NativeLauncher.cs`, `Froststrap/Clients/Runtimes/RobloxClient.cs`, `Froststrap/RobloxInterfaces/Deployment.cs`, `Froststrap/Utility/WindowsRegistry.cs`, `Froststrap/Utility/VersionsCleaner.cs` |
| [Fishstrap](https://github.com/fishstrap/fishstrap) | `a14279a010751983456f2cf764a6d4c8c70445f1` (2026-11-25) | MIT | `Bloxstrap/Bootstrapper.cs`, `Bloxstrap/LaunchHandler.cs`, `Bloxstrap/AppData/CommonAppData.cs`, `Bloxstrap/RobloxInterfaces/Deployment.cs` |
| [Roblox-Client-Tracker](https://github.com/MaximumADHD/Roblox-Client-Tracker) | `72ebd4e60e7f916751bc98209bf43ac35a2b35e3` (`0.749.0.7491426`, 2026-12-01) | Community metadata | `FVariables.txt` |
| [DevForum #3966569](https://devforum.roblox.com/t/allowlist-for-local-client-configuration-via-fast-flags/3966569) | 2025-09-29 (edited 2025-10-16) | Official Roblox | Allowlisted Player FastFlag keys (18 flags) |
| [Horizon Client](https://horizonclient.dev/free) / [Horizon](https://horizonclient.dev/) | Product reference only | Proprietary | Public UX overview only (no source inspected or reused) |

## 2. Architecture Comparison

| Area | Bloxstrap `v2.12.0` | Froststrap | Fishstrap | RoLauncher Free Selection |
| --- | --- | --- | --- | --- |
| Entry & architecture | Single-process bootstrapper/GUI | Modular `IRobloxClient` + layout/launcher | Forked Bloxstrap bootstrapper + GUI | Isolated Rust Supervisor + GPUI shell; `src/bootstrapper/` GPUI-free |
| Version resolution | `clientsettingscdn.roblox.com` fallback `clientsettings.roblox.com` | Same + channel token support | Same | Same HTTPS endpoints; validated numeric version & `version-*` GUID |
| CDN mirrors | 5 `setup` mirrors probed via `/versionStudio` (`version-012732894899482c`) | 5 mirrors with 300ms stagger race | Same | Same 5 HTTPS mirrors raced concurrently with 300ms stagger |
| Manifest & layout | `v0` `{guid}-rbxPkgManifest.txt`; skips `RobloxPlayerLauncher.exe` | `v0` manifest + `CommonPackageMap` | Same | Strict `v0` parser + verified 21-package WindowsPlayer map |
| Package download | Sequential download + async extract; copies stock cache unverified; retries over `http://` on IO error | Bounded `SemaphoreSlim` concurrency + stock cache copy | Bounded concurrency (`THREAD_LIMIT`) | Bounded concurrency (`1..=8`, default 4), atomic `.part` staging, **MD5 re-verified** on all caches, **HTTPS-only** |
| Extraction safety | `SharpZipLib` `FastZip`; ignores `.ttf` errors | BCL `ZipFile` with traversal & Linux symlink bounds | `SharpZipLib` | Pure-Rust PKZIP (`flate2` + `crc32fast`) rejecting traversal, symlinks, reparse points, reserved names, zip bombs, and bad CRC-32 |
| Signature check | MD5 only on Windows | MD5 only on Windows (`codesign` on macOS) | MD5 only on Windows | **MD5 for package integrity + Windows `WinVerifyTrust` & `CryptQueryObject` Authenticode publisher check** |
| Client startup | Direct `RobloxPlayerBeta.exe`, disposes `Process` handle quickly for Byfron | Direct spawn via `NativeLauncher`, immediate handle drop (`using var process`) | Direct spawn via `Bootstrapper.StartRoblox` | Direct `Command::spawn()` + immediate `drop(Child)` + `valid_player_image` root verification |
| Protocol handling | Mandatory HKCU hijack | Mandatory HKCU hijack | Mandatory HKCU hijack | **Opt-in** HKCU registration with exact prior-value backup & clean restore; `--protocol-launch` avoids recursion |
| FastFlags & Mods | Syncs `Modifications` + `ClientAppSettings.json`; removed Player graphics presets | `ModEngine` + `ClientSettings` + `GBSEditor` | Removed dead Texture/OpenGL presets + `GlobalSettingsManager` | Shared `roblox_install` resolver for Bootstrapper, FastFlags, and Customization; honest `"Written to disk"` status |

## 3. Current Roblox Windows Player Compatibility (`0.749.0.7491426`)

Live queries against `clientsettings.roblox.com/v2/client-version/WindowsPlayer` and `setup.rbxcdn.com/channel/common/version-a6be0dc9d0dd480e-rbxPkgManifest.txt` confirm:

- `setup.rbxcdn.com` serves packages under `/channel/common/{version_guid}-{package}` with `v0` 4-line records (`name`, 32-char MD5, packed bytes, unpacked bytes).
- Official Windows `.zip` packages prefix relative paths with a single `\` (for example `\abilities\`, `\RobloxPlayerBeta.exe`), which the extractor must normalize safely without allowing UNC `\\` or `/` root escapes.
- `RobloxPlayerBeta.exe`, `RobloxPlayerBeta.dll`, and `RobloxCrashHandler.exe` carry valid Authenticode signatures from `Roblox Corporation`; `WebView2Loader.dll` is signed by `Microsoft Corporation`.
- `<version_dir>\AppSettings.xml` (`<ContentFolder>content</ContentFolder>`) and `<version_dir>\ClientSettings\ClientAppSettings.json` are both honored by direct `RobloxPlayerBeta.exe` launch.

## 4. Selected and Rejected Approaches

- **Selected**:
  - Staging into `<data_dir>/roblox/Staging/<guid>.<op>`, verifying files + Authenticode, then atomically renaming into `Versions/<guid>` with `.old` backup rollback.
  - Re-verifying MD5 even when reusing local `Downloads` or `%LOCALAPPDATA%\Roblox\Downloads` caches.
  - Validating publisher Authenticode signatures via `wintrust.dll` + `crypt32.dll` before activating or launching binaries.
  - Keeping `InstallMode::ExistingOfficial` as the safe default alongside explicit opt-in `InstallMode::Managed` and opt-in protocol registration.
- **Rejected**:
  - **Bloxstrap HTTP downgrade on IO errors**: Rejected because downgrading binary package downloads to plaintext `http://` weakens transport security.
  - **Unverified cache trust**: Rejected Bloxstrap/Froststrap's copy-without-hashing shortcut from `%LOCALAPPDATA%\Roblox\Downloads`.
  - **Mandatory HKCU protocol hijack**: Rejected because multi-account supervisor launches do not require hijacking system-wide browser links unless the user opts in.
  - **Third-party code copying**: Zero code was copied from Bloxstrap, Froststrap, or Fishstrap; all Rust modules are independently authored.

## 5. Licensing and Provenance

- **Reference licenses**: Bloxstrap (`LICENSE`, MIT), Fishstrap (`LICENSE`, MIT), and Froststrap (`LICENSE`, MPL-2.0) were used as behavioral references only.
- **RoLauncher Free license**: All new code in `src/bootstrapper/`, `src/engine/bootstrapper.rs`, and `desktop/src/pages/settings_roblox_client.rs` is authored by repository owner `oangsa` under `GPL-3.0-only`.
- **New crate dependencies**: Added only `crc32fast = "1.5"` (MIT/Apache-2.0) and `flate2 = "1.1"` (`rust_backend` / `miniz_oxide`, MIT/Apache-2.0), both already present in `Cargo.lock`.
- **Future Premium integration**: Because RoLauncher Free is `GPL-3.0-only`, any future non-GPL proprietary distribution of RoLauncher Premium must verify sole authorship and apply owner dual-licensing before redistributing `src/bootstrapper/*` or shared UI modules.

## 6. Launch coordination follow-up

- **Bloxstrap repository, now Corestrap** (`9b92a0193f536c41f03a43613c31fbe56012b186`). `Bloxstrap/Bootstrapper.cs` uses a cancellable named mutex around bootstrapper work and checks cancellation before `StartRoblox`. It starts Player directly and scopes the process handle. [Source](https://github.com/selvoxel/corestrap/blob/9b92a0193f536c41f03a43613c31fbe56012b186/Bloxstrap/Bootstrapper.cs)
- **Froststrap** (`d1115c2c52e5c3af619c55b5ab2a8711e65a89a5`). `Bootstrapper.cs` passes cancellation through update and runtime preparation, invokes `TargetClient.LaunchAsync`, and waits on launch readiness. `Clients/Launchers/NativeLauncher.cs` owns direct process creation. [Bootstrapper source](https://github.com/Froststrap/Froststrap/blob/d1115c2c52e5c3af619c55b5ab2a8711e65a89a5/Froststrap/Bootstrapper.cs), [native launcher source](https://github.com/Froststrap/Froststrap/blob/d1115c2c52e5c3af619c55b5ab2a8711e65a89a5/Froststrap/Clients/Launchers/NativeLauncher.cs)
- **Fishstrap** (`a14279a010751983456f2cf764a6d4c8c70445f1`). `LaunchHandler.cs` makes some bootstrapper invocations exit when the lock is held. `Bootstrapper.Run` takes a cancellable mutex, checks cancellation, and calls `StartRoblox`; startup uses direct process creation and a Player log watcher. [Launch handler source](https://github.com/fishstrap/fishstrap/blob/a14279a010751983456f2cf764a6d4c8c70445f1/Bloxstrap/LaunchHandler.cs), [bootstrapper source](https://github.com/fishstrap/fishstrap/blob/a14279a010751983456f2cf764a6d4c8c70445f1/Bloxstrap/Bootstrapper.cs)

## 7. Browser registration and version compatibility follow-up

- **Bloxstrap/Corestrap** resolves the channel's WindowsPlayer metadata, uses the secondary client settings host on eligible failures, and compares the returned GUID with the installed GUID before launch. The Windows registration code writes `roblox` and `roblox-player` commands. [Deployment](https://github.com/selvoxel/corestrap/blob/9b92a0193f536c41f03a43613c31fbe56012b186/Bloxstrap/RobloxInterfaces/Deployment.cs) · [Registration](https://github.com/selvoxel/corestrap/blob/9b92a0193f536c41f03a43613c31fbe56012b186/Bloxstrap/Utility/WindowsRegistry.cs)
- **Froststrap** probes mirrors, compares channel metadata with production when requested, and checks the resolved version GUID before passing a launch request to the native runtime. [Deployment](https://github.com/Froststrap/Froststrap/blob/d1115c2c52e5c3af619c55b5ab2a8711e65a89a5/Froststrap/RobloxInterfaces/Deployment.cs) · [Registration](https://github.com/Froststrap/Froststrap/blob/d1115c2c52e5c3af619c55b5ab2a8711e65a89a5/Froststrap/Utility/WindowsRegistry.cs)
- **Fishstrap** checks eligible channels against production, falls back through its metadata endpoints, and checks the installed GUID and upgrade state before dispatch. [Deployment](https://github.com/fishstrap/fishstrap/blob/a14279a010751983456f2cf764a6d4c8c70445f1/Bloxstrap/RobloxInterfaces/Deployment.cs) · [Registration](https://github.com/fishstrap/fishstrap/blob/a14279a010751983456f2cf764a6d4c8c70445f1/Bloxstrap/Utility/WindowsRegistry.cs)

The official WindowsPlayer metadata observed December 5, 2026 reported `0.749.0.7491426` and `version-a6be0dc9d0dd480e`. The GUID identifies a deployment. Numeric version ordering provides the downgrade guard. The metadata does not state a minimum supported build or a moderation policy.

RoLauncher reuses its installation lock for reservation and update checks. Account generations, durable tracker reconciliation, and Auto Rejoin remain Supervisor responsibilities.

## 8. Managed startup comparison

The current heads matched the revisions in sections 6 and 7. Corestrap and Fishstrap use the selected Player version directory as the working directory. Froststrap uses its resolved Windows Player installation root. All three spawn Player directly and release their startup process handle after obtaining the PID. They use cancellation, log observation, or client-specific readiness checks to coordinate startup.

Their Windows deployments map the official packages into the version folder, generate the same `ContentFolder` and `BaseUrl` fields, and handle WebView2 installation separately when missing. Froststrap explicitly requires `RobloxPlayerBeta.dll` and `WebView2Loader.dll`. The same-host comparison found identical shared file hashes except for the generated XML, whose fields agreed. [Corestrap](https://github.com/selvoxel/corestrap/blob/9b92a0193f536c41f03a43613c31fbe56012b186/Bloxstrap/Bootstrapper.cs) · [Froststrap](https://github.com/Froststrap/Froststrap/blob/d1115c2c52e5c3af619c55b5ab2a8711e65a89a5/Froststrap/Bootstrapping/DeploymentInstaller.cs) · [Fishstrap](https://github.com/fishstrap/fishstrap/blob/a14279a010751983456f2cf764a6d4c8c70445f1/Bloxstrap/Bootstrapper.cs)

## 9. ExistingOfficial updates with browser registration

- Roblox documents installation and repair through its website installer. The documentation provides no installer switch that guarantees preservation of third-party browser registration. [Install and play](https://en.help.roblox.com/hc/en-us/articles/204473560-How-to-Install-and-Play-Roblox) · [Reinstall](https://en.help.roblox.com/hc/en-us/articles/203312910-How-Do-I-Reinstall-the-Roblox-Software/)
- Bloxstrap/Corestrap, Froststrap, and Fishstrap download and activate packages under their own bootstrapper control. Their deployment paths provide no stock-installer contract for preserving registration in an ExistingOfficial installation. [Bloxstrap/Corestrap](https://github.com/selvoxel/corestrap/blob/9b92a0193f536c41f03a43613c31fbe56012b186/Bloxstrap/Bootstrapper.cs) · [Froststrap](https://github.com/Froststrap/Froststrap/blob/d1115c2c52e5c3af619c55b5ab2a8711e65a89a5/Froststrap/Bootstrapping/DeploymentInstaller.cs) · [Fishstrap](https://git.fishstrap.app/fishstrap/fishstrap/src/commit/a8e507610e7ee2ff5a6a79197b9a14c38af7d7e5/Bloxstrap/Bootstrapper.cs)
- The stock worker runs the verified installer directly with no launch URI. The Windows Job Object tracks the installer and descendants. ExistingOfficial accepts a verified stock handler or RoLauncher's backed-up registration. [Windows Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) · [Process creation job list](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute)
- The upstream implementations register their own `roblox` and `roblox-player` classes. Fishstrap's registry consolidation moved those writes into its Windows registry utility. These sources describe their own registration, and the exact stock-installer write set remains unverified. No reference code was reused. [Fishstrap registry change `62064117b6243daff96be3da8009bc718c2ba1a0`](https://git.fishstrap.app/fishstrap/fishstrap/commit/62064117b6243daff96be3da8009bc718c2ba1a0)
- Windows combines per-user and machine class registrations, and the user's default selection can control activation. RoLauncher preserves its browser opt-in and original backup, surfaces changed classes in Roblox Client settings, and requires the explicit Restore action. Restore reclaims missing or verified stock entries. [Merged classes](https://learn.microsoft.com/en-us/windows/win32/sysinfo/hkey-classes-root-key) · [Windows Default apps](https://learn.microsoft.com/en-us/windows/apps/develop/launch/launch-default-apps-settings)
