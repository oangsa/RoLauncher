# Bootstrapper Acceptance Report

This report records verification and native Windows acceptance results for RoLauncher Free's Roblox Bootstrapper & Client Manager (`feature/basic-client-customization-free`, PR #84), including fixes for review findings P1-01 through P1-07.

## 1. Implementation Summary

- Native Rust bootstrapper (`src/bootstrapper/*`): CDN resolution, bounded concurrent downloads, MD5 & Windows Authenticode verification, hardened pure-Rust ZIP extraction, manifest-verified official migration with CDN fallback, durable staged promotion/recovery, and transactional HKCU protocol registration.
- Scoped installation & launch consistency (`src/roblox_install.rs`, `src/engine/bootstrapper.rs`, `src/engine.rs`, `src/api.rs`, `src/main.rs`): Distinct `Official`/`Managed` installation identities sharing the same version GUID, post-deploy FastFlag/Customization reconciliation with error propagation, immutable `PreparedLaunchTarget` / `PreparedLaunchLease` pin lifecycle, and verified `--protocol-launch` handling (cold start and authenticated supervisor handoff via `POST /v1/bootstrapper/protocol-launch`).
- UI integration (`desktop/src/pages/settings_roblox_client.rs`): **Settings → Roblox → Client** keeps `InstallMode::ExistingOfficial` as default and `InstallMode::Managed` opt-in.

## 2. Baseline Automated Verification Matrix

| Check | Result | Details |
| --- | --- | --- |
| `cargo fmt --all -- --check` | Pass | 0 formatting diffs |
| `cargo clippy --workspace --locked -- -D warnings` | Pass | 0 errors, 0 warnings |
| `cargo clippy -p rolauncher-desktop --features ui-smoke --all-targets --locked -- -D warnings` | Pass | 0 errors, 0 warnings |
| `cargo clippy --workspace --locked --all-targets -- -D warnings` | Local note | 0 warnings in modified files; 1 pre-existing `needless_range_loop` on untouched `src/engine/lifecycle_tests.rs:6886` under Rust `1.100.1` (CI runs `1.99.0`) |
| `cargo test --workspace --locked` | Pass | `rolauncher` lib: 411 passed, 0 failed (16 ignored); `windows-device-identity`: 49 passed; `rolauncher-desktop`: 41 passed, 0 failed (1 ignored) |
| `cargo build --workspace --locked` | Pass | Clean Windows workspace debug build |
| `scripts/test-installer.ps1` | Not run locally | Requires Inno Setup 6 (`ISCC.exe`), absent on local host; executed in GitHub Actions CI |
| `scripts/build-desktop.ps1 -Smoke -Debug -OutputDirectory target\ui-smoke` | Pass | Built `RoLauncher.Desktop.exe` smoke shell |
| `desktop_bootstrap_pipe_connects_to_real_rust_api_and_exits` (`--ignored`) | Pass | Real Rust API + GPUI bridge exit (15.93s) |
| `desktop_fastflags_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + isolated FastFlags flow (23.38s) |
| `desktop_customization_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + cursor/font/MP3 customization + restore (2.39s) |
| `desktop_bootstrapper_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + Settings → Roblox → Client, Managed switch, cache clear, clean exit (15.95s) |
| `windows_pins_exited_parent_and_verifies_trackerless_direct_child` (`--ignored`) | Pass | Native Windows WMI process ownership & exited-parent direct-child handoff (1.14s) |
| `live_windows_bootstrapper_cdn_migration_transitions_and_active_config_repair` (`--ignored`) | Pass | Live `0.749.0.7491426` CDN install, `WinVerifyTrust`, manifest migration, `Official <-> Managed` same-GUID transitions, repair with active Vulkan/Customization, and clean reset (65.77s) |
| P1-01..P1-07 regression tests | Pass | Covered in `cargo test --workspace --locked`: shared-GUID isolation & legacy migration (`p1_01_*`), active-config repair & error propagation (`p1_02_*`), protocol launch mode/recursion/secret hygiene (`p1_03_*` + `protocol_launch_api_*`), durable install recovery & failure injection (`failure_injection_promotion_*`), transactional HKCU registry backup/restore (`protocol_registry_*` + `p1_05_*`), launch-target pin concurrency (`p1_06_*`), and manifest-verified migration + CDN fallback (`official_migration_verifies_*`) |

## 3. Native Windows Acceptance Verification (`0.749.0.7491426`)

1. **Current pass (`live_windows_bootstrapper_cdn_migration_transitions_and_active_config_repair`, non-disruptive)**:
   - Downloaded all `0.749.0.7491426` (`version-a6be0dc9d0dd480e`) official `v0` manifest packages, verified MD5 + `WinVerifyTrust` / `CryptQueryObject`, migrated verified official files, switched `ExistingOfficial <-> Managed` sharing `version-a6be0dc9d0dd480e` across isolated roots, damaged `RobloxPlayerBeta.dll` + `AppSettings.xml` while Vulkan FastFlag and `ArrowFarCursor.png` remained active, repaired cleanly (`InstallHealth::Healthy`) with both configs redeployed automatically, and reset back to stock MD5.
   - Live `--app` re-launch was skipped during this pass because an unrelated active `RobloxPlayerBeta.exe` user session was running on the host (avoiding `ROBLOX_singletonEvent` closure).
2. **Baseline live `--app` launch evidence (`0.749.0.7491426`, preserved from initial PR #84 pass)**:
   - Direct managed launch verified PID path discovery, `LoadClientSettingsFromLocal`, `FFlagDebugGraphicsPreferVulkan`, `Vulkan Device: NVIDIA GeForce RTX 3060` (`0.749.0.7491426_20261205T035042Z_Player_FA039_last.log`), and stock `D3D11 Adapter` + cursor restoration after reset (`0.749.0.7491426_20261205T035056Z_Player_0200A_last.log`).
   - Note: `live_windows_bootstrapper_install_vulkan_customization_and_repair` has now also been upgraded to verify `player_executable_path`, same-GUID transitions, and post-repair Vulkan `--app` launch for isolated runs with no active Roblox session.
3. **Host isolation**: Confirmed `%LOCALAPPDATA%\Roblox\Versions\version-a6be0dc9d0dd480e\ClientSettings\ClientAppSettings.json` remained absent and HKCU `Software\Classes\roblox-player\shell\open\command` remained unchanged.

## 4. UI Screenshots

Dark and light captures of **Settings → Roblox → Client** from `desktop_bootstrapper_smoke_connects_to_real_rust_api_and_isolated_install`:

![Settings Roblox Client Dark](bootstrapper-evidence/settings-roblox-client-dark.png)

![Settings Roblox Client Light](bootstrapper-evidence/settings-roblox-client-light.png)

## 5. Remaining Limitations & Opt-In Gate

- **Authenticated live acceptance**. The earlier authorized run verified single-account launch, experience join, restart, and recovery. Simultaneous account launches, production network interruption and browser-originated joins still need native evidence.
- **Same-version repair while active**: Repairing or reinstalling a `version-*` folder pinned by an active or launching `RobloxPlayerBeta.exe` is rejected cleanly until those launches finish or close.
- **Allowlist & flag compatibility**: FastFlag runtime effectiveness remains governed by Roblox's client allowlist; see [FastFlag Live Compatibility Report](FASTFLAG-LIVE-COMPATIBILITY-REPORT.md).

## 6. GO / NO-GO Assessment

**NO-GO for development merge, Managed by default, and Premium synchronization.** Keep `ExistingOfficial` as the default installation mode and Managed as opt-in. Default browser registration is a separate opt-in and still needs native browser acceptance.

## Launch reliability follow-up

The [launch reliability report](LAUNCH-RELIABILITY-REPORT.md) tracks the follow-up on PR #84. Local Inno Setup verification passed, including update handoff and data preservation. The authorized live run verified Managed account joins, repeated Start, manual Restart, Auto Rejoin, Stop during backoff, and Supervisor restart reconciliation.

The updated native `--app` run verified the executable path, initial Vulkan use, repair with active configuration, and Vulkan startup after repair. Roblox also crashed before renderer initialization during the stock reset check and during a separate post-repair retry. The complete native `--app` gate remains open.

The follow-up official endpoint returned `0.749.0.7491426` and `version-a6be0dc9d0dd480e`. Native CDN installation and Official migration passed. The isolated Player comparison stopped at the active-session guard before dispatch.

After the active session closed, the initial, repaired, and reset Managed launches passed in one isolated run. Subsequent same-host comparisons reproduced the crash on fresh and repaired Managed startup. All four Official starts initialized their renderer. See the [launch reliability report](LAUNCH-RELIABILITY-REPORT.md).

The follow-up Windows workspace suite passed 415 Supervisor, 49 device identity, and 41 desktop tests. Formatting, workspace Clippy, all four GPUI bridge checks, and isolated installer verification passed. Fixture evidence covers recovery, cache retention, and protocol dispatch. Live browser identity, destinations, and uninstall restoration remain open.

## Focused re-review acceptance

Both stock Managed argument variants initialized D3D11. A separate stock Windows run passed fresh, repaired, and reset Managed startup, including exact cursor restoration. The earlier fresh and repaired startup failures remain unexplained, so the Managed default and merge gates remain closed. [Inventory, fixture results, and open native checks](LAUNCH-RELIABILITY-REPORT.md#focused-re-review)

## Final focused acceptance

- Fresh Managed failed before D3D11 with the previously observed TaskScheduler crash on Roblox Player `0.749.0.7491426`. The same-version Official control initialized D3D11.
- Cursor-customized and repaired Managed started with D3D11. Reset restored the original cursor and removed generated FastFlags. The isolation guard ended the reset startup check after reporting an overlapping Roblox process.
- Windows fixtures verified update decisions with RoLauncher browser registration enabled, mandatory updates blocking continuation, and timeout, cancellation, retry, and launch contention while a stock updater remains active.
- Browser handoff, account and destination argument preservation, concurrent accounts, Auto Rejoin, and protocol restoration have fixture coverage. The isolated native environment had no authorized Roblox test accounts or older supported Official installation for a live stock update.

Development merge, Managed as default, and Premium synchronization are each **NO-GO**. ExistingOfficial remains the default. [Final launch acceptance matrix](LAUNCH-RELIABILITY-REPORT.md#final-focused-stabilization)
