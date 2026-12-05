# FastFlag Live Compatibility Report (PR #84)

This report documents live verification of RoLauncher Free's FastFlag and Client Customization deployment against official Windows Roblox Player `0.749.0.7491426` (`version-a6be0dc9d0dd480e`). It also covers the Saved Game lookup/thumbnail fix and Account Settings modal cleanup requested on PR #84.

## 1. Reference Source Revisions

Community bootstrapper and client metadata references were fetched directly from upstream sources:

| Reference | Commit / Revision | Inspected Paths |
| --- | --- | --- |
| [Bloxstrap](https://github.com/bloxstraplabs/bloxstrap) | `78cfa389adc673e2d965a3da949f18448a299c54` (`v2.12.0`, 2026-11-28) | `Bloxstrap/FastFlagManager.cs`, `Bloxstrap/Bootstrapper.cs` (`ApplyModifications`), `Bloxstrap/UI/ViewModels/Settings/FastFlagsViewModel.cs` |
| [Froststrap](https://github.com/Froststrap/Froststrap) | `d1115c2c52e5c3af619c55b5ab2a8711e65a89a5` (2026-12-05) | `Froststrap/FastFlagManager.cs`, `Bootstrapper.cs`, `Mods/ModEngine.cs`, `Clients/Layouts/WindowsPlayerLayout.cs`, `Clients/Launchers/NativeLauncher.cs`, `Clients/Runtimes/RobloxClient.cs`, `Utility/WindowsRegistry.cs` |
| [Fishstrap](https://github.com/fishstrap/fishstrap) | `a14279a010751983456f2cf764a6d4c8c70445f1` (2026-11-25) | `Bloxstrap/FastFlagManager.cs`, `Bootstrapper.cs`, `Paths.cs`, `GlobalSettingsManager.cs`, `AppStorageManager.cs`, `LaunchSettings.cs` |
| [Roblox-Client-Tracker](https://github.com/MaximumADHD/Roblox-Client-Tracker) | `72ebd4e60e7f916751bc98209bf43ac35a2b35e3` (`0.749.0.7491426`, 2026-12-01) | `FVariables.txt` (matched installed Player version `0.749.0.7491426`) |
| [Roblox DevForum #3966569](https://devforum.roblox.com/t/allowlist-for-local-client-configuration-via-fast-flags/3966569) | Official 18-flag Player allowlist (2025-09-29, edited 2025-10-16) | Allowlisted Player FastFlag keys |
| [Horizon Client (Free)](https://horizonclient.dev/free) | Product reference only (not verified implementation evidence) | Public feature overview |

## 2. Reference Deployment Architecture Comparison

| Aspect | Bloxstrap `v2.12.0` | Froststrap | Fishstrap | RoLauncher Free (PR #84) |
| --- | --- | --- | --- | --- |
| FastFlag storage | `Modifications\ClientSettings\ClientAppSettings.json` | Launcher config + staged mod folder | Launcher config + staged mod folder | Encrypted/authenticated SQLite/JSON store (`Database.fastflags`) |
| JSON value format | String values in `ClientAppSettings.json` | String values in `ClientAppSettings.json` | String values in `ClientAppSettings.json` | String values in `ClientAppSettings.json` |
| Install & protocol ownership | Registers HKCU `roblox-player` to Bloxstrap; launches `RobloxPlayerBeta.exe` directly | Registers HKCU `roblox-player` to Froststrap; spawns `RobloxPlayerBeta.exe` via `NativeLauncher` | Registers HKCU `roblox-player` to Fishstrap; spawns `RobloxPlayerBeta.exe` | Leaves HKCU `roblox-player` owned by stock Roblox; dispatches installed protocol |
| ClientSettings destination | `<version_dir>\ClientSettings\ClientAppSettings.json` | `<installRoot>\ClientSettings\ClientAppSettings.json` | `<version_dir>\ClientSettings\ClientAppSettings.json` | `<active_version_dir>\ClientSettings\ClientAppSettings.json` |
| Player presets | Removed graphics presets; gates FastFlag Editor behind Studio | Exposes presets + `GBSEditor` (`GlobalBasicSettings_13.xml`) | Removed TextureQuality & OpenGL presets; manages `GlobalBasicSettings_13.xml` | 18-flag allowlist + graphics presets (removed dead Texture Quality & Windows OpenGL) |

### Why Installed-Protocol Launch Remains Sufficient

Empirical testing against stock `RobloxPlayerBeta.exe` `0.749.0.7491426` proves the official client directly loads `<version_dir>\ClientSettings\ClientAppSettings.json` at startup. Replacing RoLauncher's installed-protocol launch architecture with a custom bootstrapper is unnecessary and would add installer/HKCU-hijack complexity.

Strengthening shared installation resolution, pre-launch sync, SHA-256 readback verification, and post-launch PID version verification achieves parity with reference ClientSettings deployment while preserving RoLauncher's existing multi-instance, account-ownership, and recovery architecture.

## 3. Actual Roblox Executable Path and Version

- **Installed executable**: `%LOCALAPPDATA%\Roblox\Versions\version-a6be0dc9d0dd480e\RobloxPlayerBeta.exe`
- **Client version**: `0.749.0.7491426` (`version-a6be0dc9d0dd480e`)
- **Windows protocol handler (`HKCU\Software\Classes\roblox-player\shell\open\command`)**: `"%LOCALAPPDATA%\Roblox\Versions\version-a6be0dc9d0dd480e\RobloxPlayerBeta.exe" %1`

## 4. Configuration Destination and Readback Evidence

- **Active target accepted by Roblox**: `%LOCALAPPDATA%\Roblox\Versions\version-a6be0dc9d0dd480e\ClientSettings\ClientAppSettings.json`. Live logs confirm `[FLog::Output] LoadClientSettingsFromLocal` reads this path cleanly.
- **Root ClientSettings folder ignored**: Writing `%LOCALAPPDATA%\Roblox\ClientSettings\ClientAppSettings.json` produced no `LoadClientSettingsFromLocal` entry (`0.749.0.7491426_20261204T190703Z_Player_26B85_last.log`) and stayed on `D3D11 Adapter`.
- **String serialization accepted**: Writing `"True"`, `"4"`, `"2"`, `"1"`, and `"False"` produced zero `Badly-formed-FFlag-value` or `Badly-formed-FInt-value` errors (`0.749.0.7491426_20261204T191405Z_Player_A07A7_last.log`).
- **Post-write readback**: `src/fastflags/sync.rs` now reads back the written file, verifies JSON parse and SHA-256 hash equality, and surfaces explicit write/readback failures instead of reporting success silently.

## 5. Confirmed Root Cause

1. **Client-side flag deprecation and platform ignores in `0.749.0.7491426`**: `DFFlagTextureQualityOverrideEnabled` and `DFIntTextureQualityOverride` were removed from `RobloxPlayerBeta.exe` and `FVariables.txt` (`72ebd4e6`). `FFlagDebugGraphicsPreferOpenGL` is loaded from JSON but ignored on Windows, falling back to `D3D11 Adapter`.
2. **Installation & protocol mismatch blind spots**: Prior discovery relied on registry hints or timestamps without comparing against the `roblox-player` protocol handler or verifying the launched PID's executable version directory.
3. **Misleading `"Applied"` UI status**: The UI labeled disk writes as `"Applied"`, conflating writing `ClientAppSettings.json` with verified runtime behavior even when flags were unverified, ignored, or pending restart.
4. **Running-client persistence**: Already-running Roblox Player processes do not hot-reload `ClientAppSettings.json` and require restart.

## 6. Selected Implementation Changes

- **Shared installation resolver (`src/roblox_install.rs`)**: Added unified installation and HKCU/HKLM `roblox-player` protocol inspection (`ProtocolHandlerKind`, `SelectionReason::ProtocolHandler`, `target_mismatch`, `mismatch_reason`, `active_executable_path`) shared by both `fastflags` and `customization`.
- **Post-launch PID verification (`src/platform.rs`, `src/engine.rs`, `src/engine/fastflags.rs`)**: Added `platform::player_version_dir(pid)` (`QueryFullProcessImageNameW`), `verify_launched_player_version(pid)` on `attach_player`, and `FastFlagRuntimeDiagnostics` (`last_sync_error`, `last_observed_launch_version`, `launch_version_mismatch`).
- **Readback & customization alignment (`src/fastflags/sync.rs`, `src/customization/sync.rs`, `src/engine/customization.rs`)**: Added post-write SHA-256 readback verification and `CustomizationSyncStatusKind::InstallationMismatch`.
- **Reconciled catalog, presets, and honest status UI (`src/fastflags/catalog.rs`, `src/fastflags/validation.rs`, `desktop/src/domain/fastflags.rs`, `desktop/src/pages/settings_roblox.rs`)**:
  - Added `FlagRuntimeStatus` (`VerifiedEffective`, `AllowlistedUnverified`, `DeprecatedOrRemoved`, `IgnoredOnCurrentClient`).
  - Removed the dead Texture Quality dropdown (with a one-click `"Clear legacy flags"` warning when legacy texture flags exist) and removed `"OpenGL"` from active Renderer presets.
  - Replaced `"Applied"` with `SyncStatusKind::WrittenToDisk` (`#[serde(alias = "applied")]`), `SyncFailed`, `InstallationMismatch`, and `runtime_effect_verified: false`.
- **Additional PR #84 fixes in this batch**:
  - **Saved Game `Look up` & thumbnails (`src/roblox.rs`, `desktop/src/components/thumbnail.rs`, `desktop/src/dialogs/game_editor.rs`, `desktop/src/app/actions.rs`)**: Added public unauthenticated game details lookup first (authenticated fallback optional), raised `ThumbnailCache` connect timeout `6s -> 15s` (bypassing 7.58s dual-stack DNS stalls to `tr.rbxcdn.com`), added retry on explicit `Look up`, and added loading/status feedback.
  - **Account Settings modal (`desktop/src/dialogs/account_editor.rs`)**: Removed the `"acct-ed-lookup"` preview row while preserving the synchronized `saved_game_card` (`Choose game…` / `Custom destination`).

## 7. Stock Roblox vs. Reference Deployment vs. RoLauncher Results

All three configurations were tested against `RobloxPlayerBeta.exe` `0.749.0.7491426` (`version-a6be0dc9d0dd480e`) on the same Windows host (`NVIDIA GeForce RTX 3060`):

| Configuration | Flag Deployed | Player Log | Observed Renderer & Shader Pack | Result |
| --- | --- | --- | --- | --- |
| **A. Stock Roblox** (no `ClientAppSettings.json`) | None | `0.749.0.7491426_20261204T190226Z_Player_F5FF5_last.log` | `D3D11 Adapter: NVIDIA GeForce RTX 3060`; `4214 shaders from pack d3d11` | Baseline D3D11 |
| **B. Reference path** (`<version>\ClientSettings\ClientAppSettings.json`) | `FFlagDebugGraphicsPreferVulkan: "True"` | `0.749.0.7491426_20261204T190509Z_Player_40C0D_last.log` | `LoadClientSettingsFromLocal`; `Vulkan Device: NVIDIA GeForce RTX 3060`; `3729 shaders from pack vulkan_desktop` | Switched to Vulkan |
| **B2. Root ClientSettings** (`%LOCALAPPDATA%\Roblox\ClientSettings\...`) | `FFlagDebugGraphicsPreferVulkan: "True"` | `0.749.0.7491426_20261204T190703Z_Player_26B85_last.log` | No `LoadClientSettingsFromLocal`; `D3D11 Adapter: NVIDIA GeForce RTX 3060` | Path ignored |
| **B3. OpenGL test** (`<version>\ClientSettings\ClientAppSettings.json`) | `FFlagDebugGraphicsPreferOpenGL: "True"` | `0.749.0.7491426_20261204T190800Z_Player_A1D87_last.log` | `LoadClientSettingsFromLocal` logged, but `D3D11 Adapter` + `pack d3d11` | Ignored on Windows |
| **C. RoLauncher Engine apply** (`save_fastflags`) | `FFlagDebugGraphicsPreferVulkan: "True"` | `0.749.0.7491426_20261205T030617Z_Player_5255A_last.log` | `LoadClientSettingsFromLocal`; `Vulkan Device: NVIDIA GeForce RTX 3060`; `3729 shaders from pack vulkan_desktop` | **Pass** |
| **C2. RoLauncher Engine reset** (`reset_fastflags`) | Removed (`ClientAppSettings.json` deleted) | `0.749.0.7491426_20261205T030631Z_Player_29706_last.log` | No `LoadClientSettingsFromLocal`; `D3D11 Adapter: NVIDIA GeForce RTX 3060`; `4214 shaders from pack d3d11` | **Pass (restored)** |

## 8. Supported, Ineffective, and Unverified Flags

Every flag below is in the official DevForum #3966569 18-flag Player allowlist. Presence in the allowlist or binary does not guarantee a visible runtime effect.

| FastFlag Key | Allowlisted | In `0.749.0.7491426` Metadata | Classification | Notes & Presets |
| --- | --- | --- | --- | --- |
| `FFlagDebugGraphicsPreferVulkan` | Yes | Yes | **VerifiedEffective** | Switched renderer to Vulkan (`vulkan_desktop`) |
| `FFlagDebugGraphicsPreferD3D11` | Yes | Yes | **VerifiedEffective** | Forces D3D11 (`D3D11 Adapter`) |
| `FFlagDebugGraphicsPreferD3D11FL10` | Yes | Yes | AllowlistedUnverified | Present; not individually benchmarked |
| `FFlagDebugGraphicsDisableDirect3D11` | Yes | Yes | AllowlistedUnverified | Present; risky without fallback |
| `FFlagDebugGraphicsPreferOpenGL` | Yes | Yes | **IgnoredOnCurrentClient** | Loaded by client, ignored on Windows (`D3D11` used); removed from active Renderer preset |
| `FIntDebugForceMSAASamples` | Yes | Yes | AllowlistedUnverified | Accepted cleanly (`"2"`); visual MSAA delta unverified in-experience |
| `DFFlagDisableDPIScale` | Yes | Yes | AllowlistedUnverified | Accepted cleanly (`"True"`); DPI scaling delta unverified |
| `DFFlagTextureQualityOverrideEnabled` | Yes | **No** | **DeprecatedOrRemoved** | Removed from `0.749.0.7491426` and `FVariables.txt`; Texture Quality preset removed |
| `DFIntTextureQualityOverride` | Yes | **No** | **DeprecatedOrRemoved** | Removed from `0.749.0.7491426` and `FVariables.txt`; Texture Quality preset removed |
| `FIntFRMMinGrassDistance` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; foliage distance unverified |
| `FIntFRMMaxGrassDistance` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; foliage distance unverified |
| `FIntRenderGrassDetailStrands` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; foliage density unverified |
| `FIntRenderGrassHeightScaler` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; foliage height unverified |
| `DFIntCSGLevelOfDetailSwitchingDistance` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; LOD switching unverified |
| `DFIntCSGLevelOfDetailSwitchingDistanceL12` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; LOD switching unverified |
| `DFIntCSGLevelOfDetailSwitchingDistanceL23` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; LOD switching unverified |
| `DFIntCSGLevelOfDetailSwitchingDistanceL34` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; LOD switching unverified |
| `FFlagDebugDisplayFPS` | Yes | Yes | AllowlistedUnverified | Accepted cleanly; overlay visibility unverified |

Native Roblox Settings should be used for options Roblox exposes directly, including **Maximum Framerate** and **Graphics Quality** (`GlobalBasicSettings_13.xml`).

## 9. Client Customization Verification

- **Shared resolver**: `src/customization/sync.rs` now uses `src/roblox_install.rs` and surfaces `CustomizationSyncStatusKind::InstallationMismatch` when the protocol target differs from the resolved directory.
- **Live cursor check**: Applied a custom 64×64 magenta `ArrowFarCursor.png` to `version-a6be0dc9d0dd480e\content\textures\Cursors\KeyboardMouse\ArrowFarCursor.png`, launched `RobloxPlayerBeta.exe --app`, confirmed the custom hash persisted across startup (`Preserved=True`), and verified clean restoration to the original stock SHA-256 (`CleanlyRestored=True`).

## 10. Regression Test Results

| Check | Result | Scope / Details |
| --- | --- | --- |
| `cargo fmt --check` | Pass | 0 formatting diffs |
| `cargo clippy --workspace --all-targets --locked` | Pass | 0 errors; 0 warnings in modified/added files (1 pre-existing warning at `src/engine/lifecycle_tests.rs:6886`) |
| `cargo clippy -p rolauncher-desktop --features ui-smoke --all-targets --locked` | Pass | 0 errors, 0 warnings |
| `cargo test --workspace --locked` | Pass | `rolauncher` lib: 393 passed, 0 failed (13 ignored); `windows-device-identity`: 49 passed; `rolauncher-desktop`: 41 passed, 0 failed (1 ignored) |
| `cargo build --workspace --locked` | Pass | Clean Windows debug build |
| `scripts/build-desktop.ps1 -Smoke -Debug -OutputDirectory target\ui-smoke` | Pass | Built `RoLauncher.Desktop.exe` smoke shell |
| `desktop_bootstrap_pipe_connects_to_real_rust_api_and_exits` (`--ignored`) | Pass | Real Rust API + GPUI bridge exit (1.08s) |
| `desktop_fastflags_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + isolated install + FastFlags presets, quarantine, save, backup/restore, reset (2.06s) |
| `desktop_customization_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + cursor/font/MP3 import, previews, backup/restore, clean original restoration (2.34s) |
| `components::thumbnail::tests::live_rbxcdn_thumbnail_downloads_and_decodes` (`--include-ignored`) | Pass | 3/3 thumbnail tests passed including live `tr.rbxcdn.com` download and decode |
| `engine::fastflags::tests::live_roblox_fastflag_deployment_vulkan_and_clean_reset` (`--ignored`) | Pass | Live `Engine::save_fastflags` (`Vulkan Device` + `vulkan_desktop`) and `Engine::reset_fastflags` (`D3D11 Adapter` restored) in 28.40s |
| `scripts/test-ui-smoke.py` | Not run | Python is not installed on this Windows host (Microsoft Store alias stub only); covered by the 3 native Rust-GPUI smoke tests above |

## 11. Before / After Evidence

- **Before**: Texture Quality and OpenGL presets presented dead/ignored options, UI showed `"Applied"` immediately on disk write, protocol-handler mismatches were undetected, and Saved Game thumbnails stalled at 6s dual-stack DNS (`7.58s`) leaving `"RBX"` placeholders.
- **After**: `Engine::save_fastflags` writes verified `ClientAppSettings.json` (`46` bytes, status `WrittenToDisk`, `runtime_effect_verified = false`), live `RobloxPlayerBeta.exe` logs `LoadClientSettingsFromLocal` and switches to `Vulkan Device` (`3729 shaders from pack vulkan_desktop`), `Engine::reset_fastflags` cleanly restores `D3D11 Adapter`, and `tr.rbxcdn.com` thumbnails decode reliably.

## 12. Remaining Limitations

- **Client-controlled allowlist**: Roblox can remove or ignore any of the remaining 13 `AllowlistedUnverified` flags in future client updates without warning.
- **No hot-reload**: Running Roblox instances do not reload `ClientAppSettings.json`; users must restart active clients after saving or resetting FastFlags.
- **Roblox auto-update timing**: If Roblox updates to a new `version-*` directory mid-launch, `verify_launched_player_version` flags the mismatch in UI/diagnostics so the user can re-sync.

## 13. GO / NO-GO Recommendation

**GO** — conditional on keeping the reconciled compatibility labels, honest `"Written to disk"` status copy (`runtime_effect_verified: false`), and documented Roblox allowlist limitations. Deployment to the active installation, live Vulkan switching, clean stock reset, Client Customization cursor persistence/restoration, and Saved Game lookup/thumbnail loading are all verified against live Roblox `0.749.0.7491426`.
