# Bootstrapper Acceptance Report

This report records the verification and live Windows acceptance results for RoLauncher Free's Roblox Bootstrapper & Client Manager (`feature/basic-client-customization-free`, PR #84).

## 1. Implementation Summary

- Added a GPUI-independent native Rust bootstrapper (`src/bootstrapper/*`) supporting official CDN resolution, bounded concurrent downloads, MD5 & Windows Authenticode verification, hardened pure-Rust ZIP extraction, atomic staged promotion, startup recovery, official migration, repair, and opt-in HKCU protocol handling.
- Unified installation resolution (`src/roblox_install.rs`, `src/platform_image.rs`, `src/engine/bootstrapper.rs`) across Bootstrapper, FastFlags, Client Customization, and Supervisor process verification.
- Added **Settings → Roblox → Client** (`desktop/src/pages/settings_roblox_client.rs`) with installation mode selection, health badges, update checks, live download/extract progress, cancellation, repair/reinstall, cache clearing, and opt-in protocol registration.

## 2. Automated Verification Matrix

| Check | Result | Details |
| --- | --- | --- |
| `cargo fmt --check` | Pass | 0 formatting diffs |
| `cargo clippy --workspace --all-targets --locked` | Pass | 0 errors; 0 warnings in new/modified files |
| `cargo clippy -p rolauncher-desktop --features ui-smoke --all-targets --locked` | Pass | 0 errors, 0 warnings |
| `cargo test --workspace --locked` | Pass | `rolauncher` lib: 402 passed, 0 failed (15 ignored); `windows-device-identity`: 49 passed; `rolauncher-desktop`: 41 passed, 0 failed (1 ignored) |
| `cargo build --workspace --locked` | Pass | Clean Windows debug workspace build |
| `scripts/build-desktop.ps1 -Smoke -Debug -OutputDirectory target\ui-smoke` | Pass | Built `RoLauncher.Desktop.exe` smoke shell |
| `desktop_bootstrap_pipe_connects_to_real_rust_api_and_exits` (`--ignored`) | Pass | Real Rust API + GPUI bridge exit (15.79s) |
| `desktop_fastflags_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + isolated FastFlags flow (2.07s) |
| `desktop_customization_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + cursor/font/MP3 customization + restore (15.75s) |
| `desktop_bootstrapper_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + Settings → Roblox → Client, Managed mode switch, unified target, cache clear, Dark/Light screenshots (18.50s) |
| `live_windows_bootstrapper_install_vulkan_customization_and_repair` (`--ignored`) | Pass | Full live Windows Roblox CDN install, migration, Authenticode, managed launch, Vulkan FastFlag, cursor apply/restore, and damage/repair (85.10s) |
| `scripts/test-ui-smoke.py` | Not run | Python is not installed on this Windows host (Microsoft Store alias stub only); covered by the 4 native Rust-GPUI smoke tests above |

## 3. Live Windows Acceptance Verification (`0.749.0.7491426`)

Executed `engine::bootstrapper::tests::live_windows_bootstrapper_install_vulkan_customization_and_repair` against live official Roblox endpoints and `RobloxPlayerBeta.exe` `0.749.0.7491426` (`version-a6be0dc9d0dd480e`) using isolated temporary directories:

1. **Fresh CDN installation & Authenticode**: Downloaded all official `v0` manifest packages from `setup.rbxcdn.com`, verified MD5 digests, extracted safely, wrote `AppSettings.xml`, and passed native `WinVerifyTrust` + `CryptQueryObject` checks (`Roblox Corporation`, `Microsoft Corporation`). Reported `InstallHealth::Healthy`.
2. **Official installation migration**: Imported verified local `version-a6be0dc9d0dd480e` files into a second isolated directory without re-downloading packages. Reported `InstallHealth::Healthy`.
3. **Managed launch & executable ownership**: Spawned `<temp>\roblox\Versions\version-a6be0dc9d0dd480e\RobloxPlayerBeta.exe --app`; `platform::is_valid_player_pid` and `platform::player_version_dir` verified the managed PID path.
4. **FastFlags & Client Customization on managed install**:
   - Saved `FFlagDebugGraphicsPreferVulkan: "True"` and applied a custom 64×64 `ArrowFarCursor.png` through `Engine`.
   - Live log `0.749.0.7491426_20261205T035042Z_Player_FA039_last.log` confirmed `LoadClientSettingsFromLocal`, `Vulkan Device: NVIDIA GeForce RTX 3060`, and `Loaded 3729 shaders from pack vulkan_desktop variant default`. Custom `ArrowFarCursor.png` persisted across startup.
5. **Clean restoration**: `reset_fastflags` and `reset_customization` removed `ClientAppSettings.json` and restored `ArrowFarCursor.png` to its original MD5. Relaunch (`0.749.0.7491426_20261205T035056Z_Player_0200A_last.log`) restored `D3D11 Adapter`.
6. **Damage & repair**: Deleted `RobloxPlayerBeta.dll` and corrupted `AppSettings.xml`; `inspect_managed_health` reported `RepairNeeded`. Re-running `deploy_version` restored missing/damaged files from the local cache and returned `InstallHealth::Healthy`.
7. **Host isolation**: Confirmed `%LOCALAPPDATA%\Roblox\Versions\version-a6be0dc9d0dd480e\ClientSettings\ClientAppSettings.json` remained absent, stock cursors matched backups, and HKCU `roblox-player` remained untouched.

## 4. UI Screenshots

Dark and light captures of **Settings → Roblox → Client** from `desktop_bootstrapper_smoke_connects_to_real_rust_api_and_isolated_install`:

![Settings Roblox Client Dark](bootstrapper-evidence/settings-roblox-client-dark.png)

![Settings Roblox Client Light](bootstrapper-evidence/settings-roblox-client-light.png)

## 5. Remaining Limitations

- **Auth-gated in-experience checks**: Automated live acceptance verified native `RobloxPlayerBeta.exe --app` launch, process ownership, Vulkan FastFlag execution, cursor customization, and repair without storing personal credentials. Live authenticated experience join, multi-account simultaneous launch against live servers, and live disconnect recovery remain covered by Supervisor unit/lifecycle suites rather than automated live-account runs.
- **Same-version repair while running**: Repairing or reinstalling the exact `version-*` directory currently locked by an active `RobloxPlayerBeta.exe` refuses to overwrite in-use binaries and asks the user to close running clients first.
- **Allowlist & flag compatibility**: FastFlag runtime effectiveness remains governed by Roblox's client allowlist; see [FastFlag Live Compatibility Report](FASTFLAG-LIVE-COMPATIBILITY-REPORT.md).

## 6. GO / NO-GO Assessment

**GO** — All automated unit, integration, API, workspace build, GPUI smoke, and live Windows CDN install/launch/Vulkan/customization/repair acceptance checks passed.
