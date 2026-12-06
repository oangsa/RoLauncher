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

## PR #84 stabilization follow-up

### Official updates and browser recovery

Both launch preparation and the worker previously rejected RoLauncher as a browser handler. The signed stock worker now supports a backed-up RoLauncher registration and verified stock handlers. It checks the selected installation, respects Auto-update, and verifies the new deployment before dispatch. The dialog offers Retry for transient failures and gives manual recovery steps for unsupported configurations.

The installer can change class registration. RoLauncher leaves the user's opt-in and original backup intact and exposes **Restore RoLauncher browser integration** in Roblox Client settings when registration changes. Restore runs with user consent after the updater exits and preserves unrelated registrations. Interrupted restore uses its own recovery snapshot, and Windows Default apps controls the user's Windows selection.

### Native environment and original baseline

Windows `10.0.26300.0`, RoLauncher baseline `de63bbfefb298686a31244ac569ef3dc8c1678a7`, Roblox `0.749.0.7491426` (`version-a6be0dc9d0dd480e`). The fixture used separate Managed and migration roots, no local FastFlags, a stock Official control, and a process isolation guard. It launched the Player with `--app` from its version directory without authenticated accounts or browser handoff.

Both deployments verified required files and publisher signatures. The inventories contained 3,123 Official and 3,060 Managed paths. Shared file hashes matched except generated `AppSettings.xml`; the base URL and content folder fields agreed. Official also contained the stock installer, empty runtime directories, and non-package images. The previous failing Player log ended at the TaskScheduler error before renderer initialization. Its raw log has since rotated out.

| Test | Expected | Observed | Status |
| --- | --- | --- | --- |
| B12 Official control before | Verified image and D3D11 | D3D11, `5C46A_last.log` | PASS |
| B01 Fresh Managed | Verified image and D3D11 | D3D11, `FB940_last.log`; prior baseline failed with the TaskScheduler error | FAIL |
| B03 Managed with cursor | Verified image and D3D11 | Correct image and flags loaded; D3D11 absent, `EA252_last.log` | FAIL |
| B04 Managed after repair | Healthy installation and D3D11 | Both observed, `02596_last.log` | PASS |
| B05–B06 Managed after reset | Stock cursor, no override JSON, D3D11 | All observed, `3B0D9_last.log`; FastFlags were already off for this run | PASS (B05), UNVERIFIED (B06) |
| B12 Official control after | Verified image and D3D11 | D3D11, `76479_last.log` | PASS |

All six test-owned processes required fallback cleanup after the graceful-close wait. The matrix failed overall. These runs measured startup milestones and did not test authenticated game entry.

### Empty ClientSettings comparison

The `2.1.0-dev.ca8f0d8eb530` harness build from the PR working tree tested a second independent fresh Managed deployment. The four starts used the same executable, working directory, Windows profile, `--app` argument, and deployment. Only the presence of an empty `ClientSettings` directory changed. Neither condition included `ClientAppSettings.json`.

| Trial | Directory | Sanitized Player log | Startup milestone |
| --- | --- | --- | --- |
| B01-A1 | Absent | `933B2_last.log` | PASS — D3D11 |
| B01-B1 | Empty | `C94E9_last.log` | PASS — D3D11 |
| B01-B2 | Empty | `A9AFA_last.log` | PASS — D3D11 |
| B01-A2 | Absent | `9E25D_last.log` | PASS — D3D11 |

All four test-owned processes again required fallback cleanup. The directory experiment produced no TaskScheduler error in either condition, so it does not establish a causal fix. These four starts used one deployment and count as one fresh trial.

Windows Application Error events produced no matching Player entries. The available evidence identifies the failure point. It leaves the underlying flag-initialization condition open.

### Active FastFlags and cursor comparison

A third independent fresh Managed deployment used the `2.1.0-dev.ca8f0d8eb530` harness. The run started stock, then enabled the supported Vulkan flag and cursor before repair. Reset removed the flag override and restored the original cursor bytes.

| Trial | Sanitized Player log | Startup milestone |
| --- | --- | --- |
| B12 Official control before | `07E28_last.log` | PASS — D3D11 |
| B01 Fresh Managed | `7C977_last.log` | PASS — D3D11 |
| B03 Managed with Vulkan and cursor | `B5AB8_last.log` | PASS — local flag load and Vulkan |
| B04 Repaired with active configuration | `B7B25_last.log` | PASS — local flag load and Vulkan |
| B05–B06 Reset cursor and FastFlags | `E6E53_last.log` | PASS — no local flag load and D3D11 |
| B12 Official control after | `C8CEB_last.log` | PASS — D3D11 |

All six processes needed fallback cleanup. B02 still requires a first startup with FastFlags already configured. The earlier B01 and B03 failures remain part of acceptance history.

### Native acceptance gates

| IDs | Scenario | Native status |
| --- | --- | --- |
| A01 | Current ExistingOfficial with browser integration | BLOCKED — isolated authenticated browser session unavailable |
| A02–A04, C11 | Outdated Official, stock updater, class observation and recovery | BLOCKED — an older directory exists beside the active current deployment; no isolated older active installation |
| A05–A11, A15–A16 | Failure, retry, continuation, mandatory update, cancel, stale target, Auto-update off, contention, manual recovery | UNVERIFIED — fixture evidence only |
| A12, D13 | Expired browser request and overlapping account launch | BLOCKED — isolated authenticated browser session unavailable |
| A13–A14, C09 | Restart during class recovery and external changes | UNVERIFIED — registry fixtures only |
| B02 | Fresh Managed with supported FastFlags | UNVERIFIED — flag startup passed after a stock first launch |
| B07 | Ten normal Managed start/stop cycles | FAIL — graceful close was not observed in the baseline matrix and the ten-cycle gate was not completed |
| B08–B09 | Manual Restart and Supervisor reconciliation | BLOCKED — isolated authorized game session unavailable |
| B10–B11, B14 | Managed update startup, interrupted installation, and configuration contention | UNVERIFIED — fixture evidence only in this pass |
| B13 | Installation mode switching | PASS for verifying isolated target identities; native dispatch across both modes remains UNVERIFIED |
| B15, D03 | Two authorized accounts | BLOCKED — no two authorized test accounts in the isolated environment |
| C01–C08, C10 | Updater timeout, abandonment, Supervisor restart, child tracking, contention, mode switch, release, and failed worker startup | UNVERIFIED — Windows worker and orchestration fixtures are separate evidence |
| D01–D02, D04–D12, D14 | Launch deduplication, restart, exit, network recovery, conflict, Stop, supervisor reconciliation, failed launch, unowned Player, and update overlap | UNVERIFIED in this pass — existing lifecycle fixtures and prior native runs are separate evidence |

The minimum repeated validation requires five independent fresh deployments, ten clean Managed starts and stops, five repairs, five resets, and five Official controls after a causal correction. This pass recorded three independent fresh deployments, zero clean stop cycles, two repairs, two resets, and four Official controls. The Managed crash fix and repeated acceptance remain open.

### Automated verification

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --locked --all-targets -- -D warnings` | PASS on Rust 1.100 after removing an index-loop lint in the launch isolation fixture |
| `cargo test --workspace --locked` | PASS at default concurrency on `dfa50f5a273c919a1bad3fb49db218d2f8dc097d` — 512 passed, 0 failed, 17 ignored |
| Windows updater and browser fixtures | PASS — actual update orchestration invoked the fixture updater twice, including Retry; verified replay, contention, and original-backup preservation |
| `scripts/test-ui-smoke.py` and explicit `desktop::tests` | PASS — GPUI navigation and all four isolated Supervisor bridges (bootstrap pipe, FastFlags, customization, bootstrapper) |
| `scripts/test-installer.ps1` | PASS — isolated installation, checksum rejection, cancellation, process exit waits, restart, and data preservation |
| Redacted source and commit-range secret scans | PASS — no findings |
| `scripts/test-security.py` and license/source inventory | PASS — 17 security fixtures passed, 3 skipped, and no license or source errors |
| RustSec | FINDINGS — existing dependencies include advisories in `rustls`, `rustls-webpki`, `cookie`, and other crates; dependency versions unchanged |

The first package passed the standard verifier, but an additional binary check caught a build that predated the explicit recovery request. Packaging was restarted under development identity `2.1.0-dev.353a6c4b350d`. The final package and CI outcomes are recorded in the PR verification section. [PR #84](https://github.com/oangsa/RoLauncher/pull/84)

**Readiness.** Development merge remains **NO-GO** pending a causal Managed startup correction, repeated Windows acceptance, and a native Official update with browser integration. Managed by default and Premium synchronization remain **NO-GO**.

## Remaining native acceptance follow-up

The current production endpoint and active Official registration selected `0.749.0.7491426` (`version-a6be0dc9d0dd480e`). No compilation or packaging ran during the native comparisons. [Startup and shutdown evidence](LAUNCH-RELIABILITY-REPORT.md#remaining-native-blockers)

| Gate | Decision | Evidence or prerequisite |
| --- | --- | --- |
| Managed TaskScheduler startup | **NO-GO** | Reproduced after a stock reset and through authenticated production launch. The failing Player exited before successful flag loading or renderer initialization. A causal correction remains open. |
| Cursor-only startup | **NO-GO** | A controlled cursor-only replay reached D3D11 in 4.91 seconds. Stock Managed took 15.16 seconds. The old cutoff could truncate a valid start, and the historical cursor-only log is unavailable for confirmation. |
| Clean Managed Stop | **NO-GO** | The authenticated Supervisor completed Stop with verified force escalation. The direct cursor-only trial also required fallback after a window close request. An Official control left a verified child when its parent exited gracefully. |
| Five independent fresh Managed deployments | **NO-GO** | 0/5 after a causal correction. Two fresh CDN attempts with the instrumented harness stopped at mirror probing before launch. |
| Ten clean Managed start/stop cycles | **NO-GO** | 0/10 after a causal correction. The authenticated Stop used force escalation. |
| Five repair/startup cycles | **NO-GO** | 0/5 after a causal correction. Historical repair results remain baseline evidence. |
| Five reset/startup cycles | **NO-GO** | 0/5 after a causal correction. The idle baseline reset reproduced the fatal error. |
| Five same-version Official controls | **NO-GO** | 0/5 after a causal correction. Native comparisons are baseline evidence. |
| Live Official update and browser class recovery (A02–A04, C11) | **BLOCKED** | Requires an isolated, selected, signed Official installation that Roblox’s stock updater currently reports as outdated. This host selects the latest version. The leftover `0.747.651.7470004` folder is inactive. |
| Authenticated browser launch and handoff | **BLOCKED** | Requires an isolated Windows profile with RoLauncher selected as the effective handler and a signed-in browser for the supplied test accounts. The available profile uses the stock handler and the API sessions validated separately. |
| Authenticated Managed accounts and overlap (B15, D03) | **NO-GO** | Two distinct sessions validated. Account 1 joined the supplied place and stopped. Account 2 reproduced the startup crash before connection. Concurrent acceptance requires both accounts to join using a supported configuration that permits concurrent Players. |

Formatting, strict workspace Clippy, and `cargo test --workspace --locked` passed under the interactive Windows profile. Tests passed 422 Supervisor, 49 device identity, and 41 desktop, with 17 ignored. The restricted shell lacked the key-provider access required by 12 native device-identity tests, and the interactive rerun passed all 12.

Development merge and Managed by default remain **NO-GO**.

## December 5 root cause recovery

The Windows host selected official Player `0.749.0.7491426` (`version-a6be0dc9d0dd480e`). The targeted run used the current harness and a disposable LocalAppData Managed root with an empty package cache. [Experiment ledger and architecture decision](LAUNCH-RELIABILITY-REPORT.md#december-5-root-cause-recovery)

### Targeted results

| Check | Result |
| --- | --- |
| Healthy CDN and fallback | **PASS.** Native Rust requests obtained the exact Player manifest from three official mirrors where the Studio probe timed out. A deterministic test rejects unavailable, malformed, and oversized responses and selects a healthy root mirror even without a working sentinel. |
| Fresh Managed installation | **PASS.** Downloaded from the configured official CDNs, verified and extracted packages, and promoted the signed installation to `Healthy` without reusing stock download files. |
| Same-version Official control | **PASS for startup.** Reached D3D11 at 12.56 seconds. The direct harness attempted external cleanup after its close wait. This check provides no production Supervisor Stop evidence. |
| Fresh stock Managed startup | **FAIL.** After a successful clean install outside the temporary directory, Player failed before flags-loaded and D3D11 and exited `0x80000003`. |
| Managed repair, reset, and authenticated entry | **DEFERRED after fatal.** The focused run stopped before these cases. Historical repair, reset, and authenticated results remain in the evidence above. |
| Cursor-only miss | **UNCLASSIFIED.** The historical log is unavailable. A later cursor-only start reached D3D11, and the original cutoff could miss a slow healthy start. |
| Production Supervisor Stop | **One historical escalated pass for the observed account.** Account 1 reached `stopped` after five graceful submissions and one verified force submission with no external cleanup. Current focused fixtures cover account ownership, verified handoff, and suppression of pending recovery. The native fatal blocked a new end-to-end pass. |
| Supported concurrent launch | **OPEN.** The earlier second account hit the startup fatal before game entry. Two simultaneous verified entries and isolated Stops remain outstanding. |
| Preserved P1-05 and P1-07 | **PASS.** Transactional class backup/restoration and verified Official migration with CDN fallback passed focused regression checks. |
| Procmon comparison | **BLOCKED.** All three Players exited with `0xC0000424` before Player logging in an invalid test environment. |
| Stock comparison after restart | **PASS for startup.** Official, Froststrap, and Managed reached D3D11 with Procmon closed. The intermittent Managed failure and repeated acceptance remain open. [Diagnostic environment recovery](LAUNCH-RELIABILITY-REPORT.md#december-5-diagnostic-environment-recovery) |
| Rotated stock reliability campaign | **30/30 starts.** Each installation passed 10/10 with zero TaskScheduler fatals and zero other startup failures. Clean window closes were Official 7/10, Froststrap 5/10, and Managed 8/10. [Summary and all 30 trials](LAUNCH-RELIABILITY-REPORT.md#december-5-bounded-native-reliability-validation) |
| Focused authenticated Managed launch and Stop | **2/2 joins and escalated Stops** on prebuilt Supervisor `2.1.0-dev.353a6c4b350d`. Both accounts joined sequentially and reached `stopped` after verified force escalation. Current-build acceptance and supported overlap remain open. [Authenticated evidence](LAUNCH-RELIABILITY-REPORT.md#authenticated-managed-launch-and-supervisor-stop) |

For a production Stop, record graceful exit or verified bounded escalation separately. Require exit of the account's owned Player and verified descendants, no action on unrelated processes, reconciliation to `stopped`, no pending recovery or Auto Rejoin dispatch, and no external cleanup. The direct stock harness records test-only teardown and unrelated process interference separately from account Stop.

Thirty targeted Rust tests, formatting, and strict Clippy on the Rust library and tests passed. The broad matrix remains deferred, including the five independent fresh deployments, ten Managed start/Stop cycles, five repairs, five resets, and five same-version Official controls after a causal startup correction.

### External prerequisites

- **Live Official update and registration recovery.** Provide an isolated Windows profile or VM with a naturally outdated, supported and signed Official installation still selected by Roblox. The stock updater must offer a newer version. The inactive older directory on this host is insufficient.
- **Browser handoff.** In the isolated Windows profile, select RoLauncher as the effective `roblox-player` handler through Windows Default apps and sign the intended browser profile into the designated test account. Use a place that account can enter.
- **Current-build authenticated Managed and overlap.** The prebuilt Supervisor passed focused sequential launch and Stop for both test accounts. Native overlap requires an environment where Roblox supports concurrent Players.

**Recommendations.** Development merge **NO-GO** pending a causal Managed startup correction and focused native evidence. Managed default **NO-GO**, with ExistingOfficial as the default. Premium synchronization **NO-GO** pending startup and supported concurrent-account acceptance.

## December 5 authenticated acceptance gates

Fresh Supervisor and GPUI binaries were built and packaged from PR #84 head `e95e3c6276fbc147624ce954f680f3d2703a158f`. The native baseline used the packaged Supervisor and its supported API. [Executable hashes and trial matrix](LAUNCH-RELIABILITY-REPORT.md#december-5-authenticated-acceptance)

| Gate | Result |
|---|---|
| Managed sequential authenticated Start and Stop | **FAIL on the corrected build.** The initial build passed ten cycles. The corrected package connected 9/10 starts. B2 reproduced the historical fatal, and all ten Stops reconciled. |
| ExistingOfficial sequential authenticated Start and Stop | **BLOCKED.** Effective Windows registration targets an external bootstrapper. The Supervisor reported a mismatch with the expected stock deployment. |
| Managed Auto Rejoin | **PASS for tested exit, Stop during backoff, and manual Restart during backoff.** One recovery was scheduled in each trial and both intended replacements authenticated. |
| ExistingOfficial recovery and temporary network loss | **BLOCKED.** Requires a verified stock registration and a network fault scoped to test traffic. |
| Native overlap M01–M10 | **BLOCKED.** No supported same-host concurrent Player configuration was available. The isolated Supervisor used single-instance mode. |
| Native Official update and browser handoff | **BLOCKED.** Requires a verified Official test profile, an officially outdated installation for the updater case, and an authorized signed-in browser for handoff. |
| 60-minute stability session | **BLOCKED.** Focused acceptance remains incomplete. |
| Historical TaskScheduler error | **REPRODUCED.** The corrected Managed Player exited with `0x80000003` before flags loaded. The same-version signed Official control reached D3D11. The root cause and automatic recovery from a real recurrence remain open. [Native fatal evidence](LAUNCH-RELIABILITY-REPORT.md#corrected-package-confirmation-and-native-fatal) |

### Deterministic startup and recovery coverage

The Windows workspace suite passed with 514 tests and 17 ignored. These scenarios use disposable launch hooks, process fixtures, and sanitized log events.

| Case | Observed fixture behavior |
|---|---|
| F01 Early exit | A verified fixture Player exited before connection. The Supervisor confirmed the exit, released ownership, and entered the documented retry or attention state. |
| F02 Historical fatal marker | The owned fixture log contained the exact fatal marker and the Player exited with `0x80000003`. Supervisor diagnostics recorded the code and classified it as a pre-connection exit. |
| F03 Repeated pre-connection exit | Five failed attempts ended in `needs_attention`. A new manual Restart was required for the sixth dispatch. |
| F04 Stop during recovery | The Stop fixture cancelled the pending retry and observed zero further dispatches. |
| F05 Transient startup failure | The initial Managed version-service timeout was followed by one replacement dispatch and a verified synthetic connection. |
| F06 Independent account | A second account retained its original owned PID and running state throughout the first account's failure sequence. |
| F07 Supervisor reopen during backoff | Reopening preserved the retry deadline and generation. Stop invalidated that generation and kept the account ineligible after a second reopen. Concurrent coordinator tests separately cover dispatch deduplication. |
| F08 Explicit fallback | The terminal Managed preparation failure kept Managed selected. An explicit mode change prepared a verified Official fixture and preserved the Managed deployment. |

The F02 equivalence uses generic Supervisor startup-exit classification. The native log monitor recognizes the TaskScheduler text independently of the exit code.

### Readiness decisions

| Decision | Assessment |
|---|---|
| Development merge | **NO-GO.** Current-build Managed startup reproduced the historical fatal and ExistingOfficial acceptance remains open. |
| Managed experimental opt-in | **HOLD wider use.** Keep the experimental option limited to owner-directed validation until the recurrence and recovery behavior are understood. |
| Managed by default | **NO-GO.** Historical fatal and broader acceptance gates remain open. |
| Production release | **NO-GO.** Focused and 60-minute stability gates remain incomplete. |
| Premium synchronization | **NO-GO.** Supported concurrent-account and release acceptance remain open. |

## December 6 compatibility follow-up

ExistingOfficial passed ten authenticated Start/Stop cycles and the three controlled recovery scenarios while Froststrap remained registered. The rejection on the prior build was a launch eligibility defect. The fix preserves the verified direct target, external browser registration, and updater restrictions. [Stable comparison, native matrix, and executable hashes](LAUNCH-RELIABILITY-REPORT.md#december-6-external-bootstrapper-compatibility-audit)

Managed startup remains **NO-GO** for broader readiness after the real recurrence. The 60-minute stability gate remains blocked. Supported concurrent Roblox Players, temporary process-scoped network loss, and native browser registration recovery remain unverified.

The final client-picker package verified authenticated Start and Stop with the selected Froststrap executable and preserved its settings by default. A controlled Auto Rejoin replacement on that external deployment reproduced the TaskScheduler fatal after ownership verification. The historical startup failure now has native reproductions in Managed and external mode, and its root cause remains open. [External recovery evidence](LAUNCH-RELIABILITY-REPORT.md#external-recovery-fatal)

## RoLauncher 3.0.0 release readiness

**Initial 3.0.0 candidate.** Source `78c4eb3c365e7bea609153aad7f2d873e6288cba`, built from PR #84 head `5670ea57b9d3e63d637c24a4ffa962e321928fe0` against `dev` at `470db45df4e8a8f3dfbd037ebdaeef806dbe0603`. The comparison starts at `36c7dc9cfdbd4ef67db4ec24f50fd4ed4ddeb712`. The original checkout also had unpublished UI edits. The next candidate integrates those edits.

**Version.** The latest published stable is [2.0.4](https://github.com/oangsa/RoLauncher/releases/tag/v2.0.4). The release preparation script selected `3.0.0-dev.3e6a3215bcff` and consolidated unpublished changes into the [3.0.0 release notes](RELEASE-3.0.0.md). Earlier 2.1.0 development run identities remain in the historical evidence.

| Executable | SHA256 |
|---|---|
| Supervisor | `b8d2061791dcc75b5722bc24ddeed3817e011df1cad2d1596c4124e7707197be` |
| GPUI | `48b1f7151aae82e34e6ca662708e75f17be10a77d05125b37b990a1f34490f1f` |

**Changes since the previous review.** `0b0577d` added the startup window, preference, Discord Rich Presence, Gray Sky, Pause Voxel Lighting, narrow Accounts navigation, and CI packaging integration. `5670ea5` changed the fresh installation default and interactive setup task. The follow-up preserves legacy or explicit modes, keeps browser registration opt-in on upgrade, closes the startup window on exit, and gives Discord time to clear activity when the Supervisor shuts down.

**Integrated candidate.** Build 3.0.0-dev.1d04f06df585 uses source 5b0f2895e81e22ead31d3849dac34efa0f77ed88. It includes the owner’s unpublished settings layout, eased scrolling, and Roblox operation dialog. Accounts retains the narrow-window controls, and the new Discord and graphics controls use the updated cards.

| Integrated executable | SHA256 |
|---|---|
| Supervisor | 6db742213924a3d03eee57cf9652e250013725689f9bf02768d3d2cf7bc470bd |
| GPUI | ebb5e42cf0299624d8c25106fb214df7a57616463fac1aadf9fc6b703982d078 |

The installer, portable ZIP, required notices, and source archive passed verification. The local app opened with the integrated version for manual Browser Play acceptance. Both executables carry numeric Windows version 3.0.0.0 and the full development product version. Native launch evidence below applies to this integrated package. The earlier candidate and its interrupted trial are preserved for comparison.

| Gate | Result | Evidence |
|---|---|---|
| Version preparation and stable updater comparison | PASS | Verified 2.0.4 as latest stable. The updater fixture accepts stable 3.0.0 from both the matching development series and 2.0.4. |
| MD01 · Fresh Windows profile without installed Roblox | BLOCKED | Requires a Windows test profile without an existing Player or Froststrap. |
| MD02 · Fresh Managed with Official installed | PASS | The final package installed stock Managed from official packages and connected both authorized accounts while Official remained installed. |
| MD03 · Fresh Managed with Froststrap installed | PASS | Managed installed and connected independently. The installed Froststrap configuration was preserved, and the External comparison used a verified stock copy. |
| MD04 · Upgrade from 2.0.4 | UNVERIFIED | Migration and isolated installer fixtures passed their settings and data checks. A full in-place 2.0.4 upgrade with representative account, settings, and encrypted backup state remains open. |
| MD05 · Legacy database without mode | PASS | Regression fixture reproduces the previous silent Managed selection and checks Official selection for missing sections or modes. |
| MD06 · Saved Official mode | PASS | Database fixture preserves the explicit selection and unrelated preferences. |
| MD07 · Saved External mode | PASS | Database fixture preserves path and configuration ownership opt-in. |
| MD08 · Unhealthy Managed recovery | UNVERIFIED | Existing deployment and failure fixtures cover the failure path. Native current-candidate recovery needs confirmation. |
| MD09 · First deployment failure | UNVERIFIED | Current native install succeeded. Cancellation and rollback fixtures cover failure states. |
| MD10 · Mode switch | UNVERIFIED | Switched Managed to Official to External between stopped trials, with the correct exact Player verified in each mode. Switching while a launch or owned Player is active remains open. |
| Loading screen | UNVERIFIED | Corrected local smoke passed startup lifecycle, preference, and appearance assertions. Manual Browser Play showed the popup and opened Roblox. Native focus, reduced-motion, high-contrast, and all cancellation cases remain open. |
| Discord IPC and lifecycle | UNVERIFIED | IPC frame and oversized-message tests ran. Local candidate lacked an Application ID. Native connection, reconnect, shutdown clearing, and playtime remain open. |
| Discord packaging configuration | UNVERIFIED | The Actions secret exists. Stable and beta packaging validate its format. Current live packaging and runtime behavior with the intended ID remain open. |
| Graphics mapping | PASS | The catalog and UI map Gray Sky and Pause Voxel Lighting to supported boolean FastFlags. [Roblox allowlist](https://devforum.roblox.com/t/allowlist-for-local-client-configuration-via-fast-flags/3966569) |
| Graphics workflow and runtime effects | UNVERIFIED | Existing JSON and configuration fixtures cover validation and scoped writes. Confirm both flags through current GPUI save, preset, reset, backup, restore, and actual Player behavior. |
| GPUI Accounts and settings | PASS | Local and GitHub smoke passed narrow Accounts, settings, and operation dialog assertions. Inspected fixture captures of the Roblox settings layout and the startup window. |
| Official and Froststrap normal flows | UNVERIFIED | Owner is performing browser Play with the authorized test profiles. |
| RoLauncher Official | PASS | Three initial connections and one manual Restart replacement. Four verified dispatches and zero TaskScheduler fatals. |
| RoLauncher External | PASS | Three initial test cycles and one manual Restart completed through the verified stock Froststrap copy. Two pre-connection fatals recovered in the first cycle. |
| RoLauncher Managed | PASS | Three initial connections on the final package. Manual Restart hit the natural fatal and Auto Rejoin connected the replacement. |
| Natural TaskScheduler fatal | FAIL | Three comparison recurrences and two more during the subsequent Managed recovery check. The failure occurred in Managed and External on the same signed deployment. No causal correction was established. |
| Native containment of the observed fatal | PASS | Each confirmed pre-connection exit produced one retry. The Managed and External episodes eventually connected. The natural case that exhausts the retry limit remains unverified. |
| L01 · Sequential authenticated Start and Stop | PASS | Nine completed cycles across the three modes. Verified the expected account, destination and Player image, and confirmed final Stop with no Players left. |
| L02 · Repeated Start | PASS | Both Start requests returned the same operation ID per cycle. Dispatch totals account for manual Restarts and one retry per natural failure. |
| L03 · Manual Restart | PASS | One manual Restart per mode reconciled the old owned Player. Official and External replacements connected directly. Managed connected after the fatal and one Auto Rejoin. |
| L04 · Controlled recoverable owned exit | PASS | An intentional verified Player exit with status 1 produced one Auto Rejoin replacement, which connected. |
| L05 · Stop during recovery | PASS | Stop during backoff settled the account. No dispatch occurred in the next 18 seconds. |
| L06 · Manual Restart during recovery | PASS | Manual Restart dispatched under a new generation and the previous generation dispatched zero times. Two subsequent natural failures each scheduled one retry, and the final replacement connected. |
| L07 · Supervisor restart | PASS | After Supervisor process loss, reopening reconciled the exact existing Player. It sent no duplicate dispatch and completed Stop. |
| L08–L09 · Concurrent account isolation and Stop A while B runs | BLOCKED | Requires a configuration supported by Roblox for simultaneous native Players. |
| L10 · Bulk Start and Stop | UNVERIFIED | Full current GPUI and backend native lifecycle pending. |
| L11 · Same Device or session conflict | UNVERIFIED | Deterministic coverage exists. Current native classification and bounded handling remain open. |
| L12 · Installation mode switch | UNVERIFIED | Idle mode switching passed all three verified targets. Pending and owned native switch reconciliation remains open. |
| Manifest and integrity · install and repair | PASS | Final package installed and repaired a fresh Managed root to Ready using the same deployment GUID and Player hash as Official and Froststrap. |
| Native reset, External update and configuration | UNVERIFIED | Current native reset and verification of the owning launcher’s update behavior remain open. |
| Official updater and P1-05/P1-07 | BLOCKED | Existing updater fixtures cover lifecycle protections. Actual handoff needs a naturally outdated supported Official installation. |
| Browser Play to Roblox Player | PASS | Owner screenshots show the browser asking to open RoLauncher, the startup popup appearing, and the Roblox window opening. |
| Browser account, destination, and registration lifecycle | UNVERIFIED | Open and closed launch cases need individual results. Real install, upgrade, disable, restore, and uninstall remain open. |
| 60-minute stability session | BLOCKED | Starts after the focused native gates pass. |
| Formatting and strict Clippy | PASS | The integrated workspace passed formatting and strict Clippy with the GPUI smoke feature. |
| Workspace tests at default concurrency | PASS | Integrated candidate passed 519 tests, with 17 ignored. The six-account fixture had timed out under default concurrency. It now advances its test clock while waiting for a fresh scan, with the original assertions retained. |
| F01–F08 startup and recovery fixtures | UNVERIFIED | Historical completed fixture campaign and current lifecycle unit results are available. The named end-to-end fixture campaign still needs an explicit current rerun. |
| Versioning and release-policy checks | PASS | Versioning, source archive, beta, promotion, hotfix, and owner evidence fixtures passed. |
| Installer/update handoff fixture | PASS | Verified checksum rejection, cancellation, exit handles, complete install with automatic restart, and preservation of the data directory, port, and test data. |
| Package and real GPUI bridge | PASS | Verified checksums, archive contents, version metadata, notices and WebView2 loader. Packaged GPUI polled its fixture, and the real Supervisor opened the real GPUI on its dynamically bound port. |
| Redacted secrets, license and source inventory | PASS | Tracked source, PR history, and package scans were clean. The dependency inventory recorded 432 Rust packages. Cargo license and Git source policy passed. |
| RustSec advisories | FAIL | The unchanged lockfile has 15 advisory findings including active Windows TLS dependencies. Review reachable Windows impact and mitigations before release. |
| CI | PASS | Windows and branch checks passed for the source commit and the smoke timing fix. The source commit also passed the security inventory, identity feasibility, and GitGuardian checks. [Windows CI](https://github.com/oangsa/RoLauncher/actions/runs/47612785342) |

The Official fixture helper supplies Official paths for configuration tests that require them. The fresh settings API, missing-mode migration, and Managed deployment tests exercise their own production mode selection.

### Decisions

- **Development merge — NO-GO.** The natural startup failure still recurs. Complete the remaining native gates and obtain an owner decision on the demonstrated residual risk.
- **Managed experimental use — GO for attended testing.** Fresh install and repair succeeded. A prior native fatal can still interrupt startup.
- **Managed as default — NO-GO.** Fresh/default acceptance and containment of native startup failures are open.
- **Production release — NO-GO.** Complete native, browser and stability gates and address relevant RustSec findings.
- **Premium synchronization — NO-GO.** Revalidate shared launch and ownership paths before transferring changes.

Any acceptance of the historical fatal risk requires demonstrated native containment and explicit owner approval. [Current and historical launch evidence](LAUNCH-RELIABILITY-REPORT.md#rolauncher-300-candidate-evidence)

## PR #84 Player lifecycle follow-up

| Check | Result |
|---|---|
| Official native comparison | **PASS for this sample.** Eight candidate Starts connected, all Stops reconciled, and duplicate Starts never produced an extra dispatch. Baseline connection succeeded in five of eight trials. |
| External native launch | **PARTIAL.** One of two attempts connected and stopped. The other verified ownership, hit the historical TaskScheduler fatal and exited. |
| Managed native launch | **FAIL.** One attempt exceeded the test wait during preparation and was stopped before dispatch. The next verified ownership and hit the historical fatal before flags or connection. |
| Candidate native Auto Rejoin | **OPEN.** Native validation stopped after two Windows bugchecks. A matched recovery timing sample was unavailable. |
| Browser account link | **Fixture pass.** Exact log identity linked a saved account with monitor-only intent. An authenticated browser round trip and username lookup remain open. |
| Instance resources | **Official native and fixture evidence.** Native Official trials produced one deduplicated instance row. Fixtures cover monitor-only rows, missing metrics, and PID reuse. |
| Exact receipt, stale generation and identity isolation | **Fixture pass.** Four targeted tests passed, including image and creation-time rejection, a terminated process, stale ownership, and conflicting browser identity. |
| Stop, recovery and resources | **Fixture pass.** 97 targeted tests passed, including the four new fixtures. Formatting, desktop type-check and workspace Clippy completed. The reboot interrupted the broader native acceptance sequence. |

The native campaign used development build `3.0.0-dev.d4479a613162`. The Windows System log recorded `KMODE_EXCEPTION_NOT_HANDLED` (`0x1E`) at 16:56 and 17:04 Bangkok time on December 6, 2026. Both exception codes were `0xC000010A` (`STATUS_PROCESS_IS_TERMINATING`). Windows recorded the same stop and exception on December 1, before this candidate. Both current minidumps remain local. The faulting driver and the test's role are unresolved. [Bugcheck reference](https://learn.microsoft.com/en-us/windows-hardware/drivers/debugger/bug-check-0x1e--kmode-exception-not-handled) [Windows status codes](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-erref/596a1078-e883-4972-9bbc-49e60bebca55)

**Release readiness remains NO-GO.** Native stability, browser identity and recovery acceptance remain open. [Lifecycle comparison and timing data](LAUNCH-RELIABILITY-REPORT.md#pr-84-direct-launch-and-player-instances)

After the measured build, the follow-up added a second liveness check at attachment, limited resource identity lookups to monitor-only Players, and hid account close controls when only a recognized browser session is present. The follow-up was checked with fixtures and compile checks.

The baseline Supervisor suite in the restricted runner reported 412 passes, 17 failures and 16 ignored tests. Failures included Windows data writes and Restart Manager access. The full candidate suite and named F01–F08 campaign did not produce current results.

### Windows host risk

The owner deferred investigation of the Windows bugchecks and reports no similar disruption during normal use. The affected host has third-party kernel-level injection software, which may have contributed. Rapid Player startup and shutdown may have exposed an existing driver race. Both causes remain hypotheses, and attribution to either RoLauncher or the injector is unconfirmed.

The existing minidumps stay local. The owner later authorized paced authenticated account checks on the affected host and reserved Browser Play for their own testing. Remaining release acceptance still calls for a stable Windows environment without the injector. Stop native testing on any host that bugchecks and preserve its evidence.

### Current-build native gates

The table defines the evidence required for the rebuilt candidate. Current authenticated results are recorded below. Record the source revision, development version, and executable SHA256 before further testing.

| Area | Evidence required |
|---|---|
| Authenticated account launches | Official, Managed, and External Start and Stop with verified ownership and reconciled exit. |
| Recovery | Auto Rejoin, Stop during recovery, Restart supersession, and verified Player successor handling. |
| Browser Play | RoLauncher open and closed, known and unknown account identities, linked and unlinked monitor rows, and username resolution. |
| Saved session and conflicts | A linked account with an expired saved sign-in keeps playing. Duplicate Start, Retry, Restart, bulk Start, profile launch, and recovery are suppressed only for the matching live account. |
| Multi-account and remaining 3.0 gates | Supported overlap, stock updater and handoff, the 60-minute session, and unresolved release/security gates from the consolidated matrix. |
| TaskScheduler | Observe naturally occurring failures separately. If one occurs, record the Player log marker, exit code, and bounded Supervisor recovery outcome. |

### Authenticated native checks

The owner-authorized trials used the packaged `3.0.0-dev.d424dbdc5f54` Supervisor, two supplied test accounts, and a disposable single-instance profile. Official, Managed, and selected External each connected after one verified dispatch and stopped with no Player remaining. Both accounts connected across the sequential trials.

The Official test script misread the account list. The Supervisor journal confirmed connection and exit, and the account database confirmed Stop. The first External settings request combined incompatible fields and was rejected before dispatch. The corrected External selection passed.

Managed Auto Rejoin connected one verified replacement after a controlled exit. Stop during the next recovery backoff left zero new dispatches over 18 seconds. Restart during backoff created a new generation and one connected replacement, then Stop reconciled it.

The normal close and in-game controls did not complete an exit in the test, so recovery used paced, separately verified exits of the owned fixture only. All eight native dispatches connected. No TaskScheduler fatal, new Windows bugcheck, or surviving test Player was observed during these trials.

### Owner-run acceptance

The owner reported these results after the packaged `3.0.0-dev.d424dbdc5f54` desktop was opened for manual testing on December 6, 2026.

| Client mode | Concurrent Player launches | Auto Rejoin | Browser Play and recognition of externally started Players | FastFlags applied |
|---|---|---|---|---|
| Managed by RoLauncher | Pass | Pass | Pass | Pass |
| Existing Official | Pass | Pass | Pass | Pass |
| External (Froststrap) | Pass | Pass | Pass | Pass |

Remaining native evidence includes separate Browser Play results with RoLauncher open and closed, linked and unlinked account recognition, username resolution, expired saved sign-in, the browser-account conflict matrix, and verified successor handoff. Concurrent Stop and Restart isolation still needs a recorded result.

### Deterministic follow-up verification

The Windows workspace suite passed at default concurrency on source commit `c7720d9`. Supervisor 437, device identity 49, desktop 41. Zero failures and 17 ignored. Formatting, strict workspace Clippy, GPUI smoke, the Supervisor-to-GPUI bootstrap bridge, and the isolated installer/update fixture passed.

GitHub branch-flow, Windows, security, and device identity checks passed on `eb57c30`.

The new regressions cover command and dispatch conflicts, recovery deferral and fresh exit checks, PID reuse, unique browser successors, saved sign-in status and deduplication, and log rotation. A verified browser handoff keeps Browser origin and manual recovery intent. A Supervisor restart without lineage evidence leaves origin unresolved and can still link the session through fresh Player evidence.

The verified local package is `3.0.0-dev.d424dbdc5f54`, built from `57f9700c5c674a26718ccb4d89bf3567246bc092` plus its development version stamp. Package verification passed for the installer, checksums, matching source, portable files, notices, WebView2 loader, and isolated packaged desktop and Supervisor startup.

| Executable | SHA256 |
|---|---|
| `RoLauncher.exe` | `19b206a5225348af0815bbf99c271c46abad119c482fdccc826861fd0527f181` |
| `RoLauncher.Desktop.exe` | `7f51314896882d483b3fee92a88a6ffc6d504eb652bdee94ebb9bc7f8caf071` |

Source-secret, license, source-policy, versioning, and release governance checks passed. The unchanged lockfile still has the documented RustSec findings. A local offline repeat returned 15 vulnerability records but lacked audit database metadata required by the release policy.

#### F01–F08

| Cases | Passing deterministic run |
|---|---|
| F01, F02, F03, F06 | Verified early exit, exact fatal-marker fixture with `0x80000003`, five-attempt cap, and healthy second account isolation. |
| F04, F05, F08 | Stop before retry, one verified replacement after a version-service timeout, and explicit Official selection after a terminal Managed failure. The Managed installation remains intact. |
| F07 | Supervisor reopen retains the retry deadline. Stop invalidates the recovery generation across a second reopen. |

### Gate recommendations

| Gate | Recommendation | Evidence still required |
|---|---|---|
| Development merge | **NO-GO** | Remaining browser account and conflict cases, verified successor handoff, and concurrent lifecycle isolation. |
| Managed default | **NO-GO** | Clean-host Managed startup and recovery evidence, including the historical TaskScheduler risk. |
| Production release | **NO-GO** | Remaining 3.0 native, package, and security acceptance gates. |
| Premium synchronization | **NO-GO** | Accepted Free baseline and separately verified Premium integration. |

## PR #84 targeted closure

### Duplicate launch and startup cleanup

Resource Monitor found signed Players outside registered installation paths. The duplicate-launch guard reapplied the registered-path policy during discovery and liveness checks, so a matching account could appear online without blocking another launch.

Both read-only paths now use same-session publisher verification. The guard still requires a uniquely owned Player log, a verified Roblox User ID, and a fresh check of the process birth time and exit state. Lifecycle ownership uses its existing verification policy.

Automatic background cleanup now requires a uniquely owned, complete log with a failed join before any confirmed connection. It rechecks that evidence before escalation. A missing, ambiguous, truncated, or previously connected log leaves the process open.

### Focused acceptance

The owner-run Managed, Official, and Froststrap passes above remain the record for the prior package. Live Discord IPC returned `READY`, acknowledged `SET_ACTIVITY` under `RoLauncherRPC`, and acknowledged clearing the activity.

The Windows workspace suite passed 529 tests with 17 ignored. The focused native Windows WMI test verified a direct successor after parent exit. The GPUI smoke passed compact scrolling, tall Accounts sizing, and separate windows for concurrent browser starts.

The live localhost Supervisor-to-GPUI bridge, strict Clippy, the isolated installer and update handoff, version checks, and dependency license and source policy passed. See the [PR checks](https://github.com/oangsa/RoLauncher/pull/84/checks) for hosted Windows packaging on the current head.

| Area | Current acceptance requirement |
|---|---|
| Browser Play with RoLauncher open and closed | Record both real website launch paths on a suitable Windows host. Fixture coverage exercises protocol dispatch and registration backup, restore, recovery, and external changes. |
| Linked and unlinked identity, username, and expired sign-in | Record all three with live test accounts. Fixtures exercise exact process birth and log identity, cached sign-in validity, and permission boundaries. |
| Browser successor | Record a real verified parent-to-child handoff and confirm Browser origin. Fixtures cover unique successor and ambiguous lineage. |
| Concurrent Stop and Restart | Record overlapping acknowledged operations for distinct owned Players on a suitable host. Fixtures cover dispatch isolation and stale operations. |
| Installer, browser registration, and updater | Verify default-handler changes and rollback across fresh installation, upgrade, disable, and uninstall. Exercise applicable live updater gates on a suitable host. |
| Stability | A clean Windows host without the previously reported kernel-level injector was unavailable. The deferred bugcheck investigation and historical TaskScheduler failure remain separately tracked. |

### Windows runtime security

Updated Rustls, WebPKI, trust roots, and URL parsing. The Discord Gateway now uses Windows Schannel via Serenity. Existing RoLauncher HTTPS clients explicitly select patched Rustls.

The RustSec snapshot at `7720381ba9643c278c87f0a39c94c5e129d1522d` reported one remaining vulnerability, [`RUSTSEC-2026-0594`](https://rustsec.org/advisories/RUSTSEC-2026-0594.html). Its nonce reuse requires Unix `fork()` and has no Windows execution path.

The Windows graph excludes `heapless`. Tokio's reported `AsyncFd` issue is Unix-only. The audit also records unmaintained dependencies and a yanked `pin-project-lite` version.

### Release decisions

| Gate | Decision | Remaining evidence |
|---|---|---|
| Development merge | **NO-GO** | Current PR checks and focused native browser and concurrent lifecycle acceptance. |
| Managed default | **NO-GO** | Stable-host clean Managed launch and recovery acceptance. |
| Production release | **NO-GO** | Stable-host gates, live Discord Gateway connection after the TLS change, and audited current package acceptance. |
| Premium synchronization | **NO-GO** | Accepted Free baseline and independent Premium integration verification. |
