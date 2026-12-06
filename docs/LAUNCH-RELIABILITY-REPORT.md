# Launch Reliability Report

[PR #84](https://github.com/oangsa/RoLauncher/pull/84) started at `6694e2f7e15968773050332e6757b85f33d8a087` on `feature/basic-client-customization-free`, targeting `dev` at `568934f5688cb5e7a4d1348681b3b6e06b2944ae`. The changes below address failures reproduced on the Managed preparation and dispatch paths. The reported production duplicate launches and session conflicts still need a live reproduction.

## Confirmed failures and fixes

- **Overlapping installation requests.** `start_bootstrapper_operation` read progress, reset cancellation, and then published a reservation under a second lock. Its worker acquired the installation lock later, so a manual request could publish progress while launch preparation already owned the installation. The caller now acquires the existing lock before reserving work, and cancellation changes only active, cancellable work.
- **Stale progress after Stop.** The account coordinator aborts superseded workers. If it aborts a worker during Managed deployment, neither the success nor the error branch runs. The worker now marks active progress cancelled before dropping the installation lock, allowing another account to continue safely.
- **Dispatch after incomplete configuration.** Account and protocol launch both caught configuration errors and continued. Managed launches now return the error before dispatch for FastFlags and Client Customization, including sync conflicts and failed recovery. ExistingOfficial keeps the existing warning and compatibility path.
- **Update check state writes.** The user-triggered update check reads and writes the same installation state as deploy. It now holds the installation lock while checking and saving metadata, so it cannot write back a stale installation snapshot across a promotion.
- **Bootstrapper failure recovery.** Version and CDN failures reach the Supervisor as typed errors. Network failures retain transient pacing, rate limiting retains cooldown, and timeouts, service errors, and temporary contention use bounded recovery. Integrity and configuration failures pause the account. Cancellation stops the attempt without scheduling recovery.
- **Cache cleanup during deployment.** Cleanup acquires the installation lock before reading state or removing files. It retains the raw MD5 names recorded for the active installation and any pending recovery transaction. Download futures and partial file cleanup stay within the installation lock's lifetime.

Earlier tests covered serialized deployment and healthy configuration. The new fixtures assert reservation ownership while installation preparation holds the lock, cancellation while a mirror probe is pending, and actual dispatch counts when configuration fails.

Recent local history contained 21 dispatches across stable and development builds. Each repeated dispatch in the same account generation followed a confirmed Player exit. That sample did not reproduce an overlapping dispatch or establish the cause of the reported session conflicts.

## Launch and recovery invariants

- The Supervisor launch loop owns one worker per account generation. Desktop, bulk, API, Discord, and automatic recovery use the same saved intent and command paths. Dispatch requires current intent, generation, and an available launch slot.
- The installation lock serializes Managed preparation. Each verified launch acquires a `PreparedLaunchLease`. Account and external protocol dispatch revalidate its installation identity under the configuration and dispatch locks.
- An OS-accepted handoff, an observed Player, verified ownership, and a connected experience are distinct stages. The durable tracker reserves ownership across discovery delays and Supervisor restarts. A timeout with unresolved ownership pauses the account and preserves its tracker.
- Stop invalidates the previous operation. Restart reconciles the previous verified client or retired tracker before replacement. Recovery classifies exit and disconnect evidence, applies grace and cooldown where required, and pauses on terminal failures.
- Confirmed recoverable failures use bounded backoff and a five-failure limit. Network-only interruptions use a separate capped pacing interval so transient infrastructure failures preserve the account's recovery budget.

## Regression and baseline verification

| Scenario | Evidence |
| --- | --- |
| Manual install, update, or repair while launch owns preparation | Three requests rejected. Progress stays unchanged. |
| Abort a Managed launch during a mirror probe | Progress becomes `Cancelled` and the installation lock is available. |
| FastFlag write error before Managed dispatch | Account and protocol fixtures dispatch zero times. The account fixture dispatches once on its next clean attempt. |
| ExistingOfficial external configuration conflict | Existing fixture preserves changed bytes, journals the conflict, and dispatches once. |
| P1-01 Scoped installation identity | Same-GUID Official and Managed isolation, migration, switching, and restoration fixture passed. |
| P1-02 Configuration after repair | FastFlags and customization redeployment and injected failure fixture passed. |
| P1-03 Protocol lifecycle | Verified per-mode executable, configuration, recursion guard, and ticket-redaction fixture passed. |
| P1-04 Durable recovery | Promotion, state-save, rollback, and restart fault-injection tests passed. |
| P1-05 Registry restoration | Exact registry types, external changes, and engine restart recovery fixtures passed. |
| P1-06 Prepared launch leases | Target generation, same-GUID changes, and concurrent preparation fixture passed. |
| P1-07 Official migration integrity | Manifest-verified migration and CDN fallback after tampering or missing archives fixture passed. |
| Launch and recovery regression suite | Existing repeated Start, slow handoff, reconnect, Stop, cooldown, and restart fixtures passed. |
| Windows installer | Checksum rejection, cancellation, process exit waits, installation, restart, and preserved data passed. |
| Windows WMI | Exited-parent and trackerless direct-child ownership fixture passed. |

Rust 1.99.0 workspace results were 414 Supervisor, 49 device identity, and 41 desktop tests passed, with 17 ignored across the workspace. Formatting and workspace Clippy passed.

The Windows workspace build, native GPUI suite, all four GPUI-to-Supervisor smoke tests, and the redacted secret scan passed. The license and source inventory passed. RustSec reported findings against the existing lockfile, including `rustls` and `cookie` advisories.

## Live Windows acceptance

Managed Player `0.749.0.7491426` installed from official packages. The authenticated run imported two authorized test sessions into an isolated Supervisor and joined the supplied experience using the prepared Managed executable.

| Scenario | Evidence |
| --- | --- |
| Initial and repeated Start | Both requests returned the same operation ID. One OS dispatch, verified Player ownership, and a connected experience. |
| Supervisor restart | Same verified Player after reopen. Dispatch count remained one. |
| Manual Restart | Original Player exit confirmed before the replacement dispatch. The replacement connected. Total dispatches reached two. |
| Auto Rejoin | The Supervisor confirmed the owned test Player exit, scheduled one recovery, and connected the replacement with one additional dispatch. |
| Stop during recovery | The second authorized account reached recovery backoff. Stop returned it to `stopped`, with zero additional dispatches during the 20-second observation. |
| Repair with active configuration | Native CDN, migration, same-GUID transitions, and active FastFlag/customization repair test passed. |
| Updated Managed `--app` launch | Initial and post-repair Vulkan startup passed in an isolated run. A separate retry passed initial Vulkan and repair, then crashed before post-repair initialization. |
| Managed reset to default renderer | Cursor bytes restored. The Managed Player hit `Can't initialize the TaskScheduler before flags have been loaded` before Direct3D 11 initialized. This was a Managed installation using stock configuration. |
| Follow-up isolated startup reproduction | Official CDN installation and Official-to-Managed migration passed at `0.749.0.7491426`. A separate active Roblox Player triggered the fixture's isolation guard before Managed startup. Root cause and a same-host Official comparison remain open. |
| Follow-up after closing the active Player | Initial Vulkan, post-repair Vulkan, and default D3D11 after reset all passed in a single isolated run. |
| Same-host Official and Managed comparison | Fresh Managed reproduced the TaskScheduler crash. Initial Vulkan, repaired Vulkan, reset D3D11, and both same-version Official D3D11 checks passed. The complete comparison failed. |
| Comparison with graceful-close attempt | Repaired Managed reproduced the same crash with its Vulkan configuration on disk. Fresh Managed, initial Vulkan, reset D3D11, and both Official starts reached their expected renderer. The desktop close request did not exit the test Players within eight seconds, so the fixture reaped only its own processes with the existing fallback. |

The first authenticated connection was recorded about 33 seconds after dispatch. The journal recorded Windows acceptance and verified ownership before the connected state. During Auto Rejoin, about 14 seconds elapsed between confirmed exit and replacement dispatch, followed by 34 seconds to connection.

Both authorized accounts joined in separate single-instance runs. Simultaneous joins and live Roblox session-conflict handling remain unverified. The fixtures cover concurrent account ownership and cooldown handling.

The failed fresh Managed run used the expected executable path and working directory, with no local FastFlag file. The Official and Managed executable, DLL, CrashHandler, and WebView2Loader hashes matched. Their AppSettings fields matched. The Managed layout omits the stock updater and retained its normal managed update policy.

Fresh Managed began CDN flag fetch at 0.14 seconds and crashed at 8.93 seconds without logging successful flag loading. Official completed flag loading around 7.8 seconds in its first two runs. Fresh and repaired installations both reproduced the crash before renderer setup. The reason Player sometimes fails to finish flag initialization remains open.

## Browser and version follow-up

- The existing protocol handler submits the supplied URI through the shared dispatch slot and gate. A cold request starts the normal Supervisor. The Supervisor records short-lived, process-keyed request identities in memory to suppress a second dispatch of the same request.
- The Settings control and installer opt-in use the existing registry transaction. The uninstaller requests restoration before removing the handler executable. Registry fixtures cover prior-value recovery and preserving external replacements.
- Managed preparation compares numeric versions before promotion and rechecks apparently older metadata through the alternate official endpoint. An unresolved discrepancy blocks dispatch. The Client page shows the last successful version check.
- Browser Play, Join Friend, private-server links, account and destination verification, simultaneous browser and Desktop requests, and opt-in/uninstall restoration still need native acceptance. The interactive update-failure decision and mandatory-update continuation policy are also open.

## Reference launchers

The [reference research](BOOTSTRAPPER-REFERENCE-RESEARCH.md#6-launch-coordination-follow-up) records the current source revisions. The launch routines demonstrate installation serialization, cancellation, and startup observation. The reviewed paths provide no evidence of RoLauncher's account-scoped Auto Rejoin or durable recovery protocol.

Reference FastFlags may be researched and retained by import quarantine. Roblox Player ignores local keys outside its supported allowlist. [Roblox's FastFlag announcement](https://devforum.roblox.com/t/allowlist-for-local-client-configuration-via-fast-flags/3966569)

## Focused re-review

- **Managed startup.** A full recursive comparison at `0.749.0.7491426` counted 3,123 Official entries and 3,060 Managed entries. Every shared file matched by MD5 except AppSettings XML, whose content folder and base URL fields matched. Official-only entries were the installer, empty runtime/settings directories, and non-package images and their directories.
- **Controlled native starts.** Fresh Managed reached D3D11 both with `--app` and with no arguments on the same installation and working directory. Both starts used stock configuration and passed PID-image verification. These two successful starts leave the intermittent flag-initialization crash unresolved.
- **Stock Windows lifecycle.** Fresh, cursor-customized, repaired, and reset Managed Player each initialized D3D11. The repair restored launcher-generated AppSettings and reapplied the cursor. Reset restored the original cursor bytes. Player product versions matched Roblox's metadata in both installations.
- **Version check.** ExistingOfficial checks official WindowsPlayer metadata alongside Managed and verifies the selected executable's product version. The stock updater runs only for a supported idle default-root installation. Other Official installations that require an update report the action needed and remain selected.
- **Update decision.** Eligible interactive failures display Retry, Continue, and Cancel. Continue applies to the verified installation in the current launch. Installation changes reject the decision before dispatch. Automatic recovery retains backoff and pauses after repeated update-network failures.
- **Browser readiness.** Browser and Desktop use the same launch slot and process readiness checks. The Browser reservation tracks the spawned PID without assigning a saved account. Duplicate and expired requests do not dispatch a second time.
- **Regression checks.** The Supervisor (417), desktop (41), and device identity (49) suites passed. Formatting, workspace Clippy, and the isolated installer check passed. The device identity suite required the normal Windows user token.
- **Open native checks.** The isolated test fixture had no authorized Roblox accounts. Browser Play with RoLauncher open and closed, authenticated identity and destinations, simultaneous accounts, and temporary network recovery still need native acceptance. The update decision and handler restoration have fixture evidence. A live stock updater and live default-handler disable and uninstall restoration remain unverified.

## Readiness

- **Development merge** — NO-GO pending reliable native Managed `--app` startup after repair and reset. Authenticated account launch and recovery passed.
- **Managed default** — NO-GO. ExistingOfficial remains the default. Simultaneous accounts and session-conflict recovery need evidence from a supported environment.
- **Premium synchronization** — NO-GO pending the native gate and independent review.

## Final focused stabilization

- With RoLauncher browser registration active, an ExistingOfficial configuration offers Retry Update, Continue with Installed Version, and Cancel Launch for an ordinary version mismatch. The signed stock installer can replace browser registration, so RoLauncher leaves that update to the official installer. ExistingOfficial stays selected.
- Before dispatch, RoLauncher rechecks the selected executable, product version, installation integrity, and updater state. A confirmed Roblox update-required signal (280) blocks that owned Player's deployment when RoLauncher can verify its GUID.
- A separate worker retains the session-local Windows update job while the signed installer and its child processes run. Timeout, cancellation, and Supervisor exit release the caller without stopping the installer. Launch, retry, and protocol changes remain blocked while the updater is active.

| Acceptance case | Evidence |
| --- | --- |
| Fresh Managed startup | Native. Player `0.749.0.7491426` reproduced `Can't initialize the TaskScheduler before flags have been loaded` before D3D11. The same-version Official control initialized D3D11. |
| Managed startup after repair and reset | Native customization and repair launches initialized D3D11. Reset restored the original cursor and removed generated FastFlags. The isolation guard reported an overlapping Roblox process during reset startup, so the startup result is unverified. |
| Browser Play with RoLauncher open and closed | Fixtures cover the authenticated Supervisor API and shared cold-launch entry point. Live Browser Play remains unverified. |
| Browser account and destination | Synthetic ticket and place arguments reached the launch hook unchanged. Live Roblox account and destination resolution remain unverified. |
| Two authorized account launches | The simulated multi-instance fixture covers concurrent account isolation. The isolated native fixture had no authorized test accounts. |
| Initial launch and Auto Rejoin | Fixtures verify startup readiness, expired handoffs, duplicate suppression, and one dispatch per recovery. Prior authorized native Auto Rejoin evidence remains in this report. |
| Temporary update-network failure | Loopback HTTP failure fixtures cover Retry, Continue, and Cancel, including recovery after Retry and refusal of a changed or mandatory-update target. |
| Default protocol restoration | Registry fixtures cover exact value and type restoration, interrupted transactions, and preservation of external changes. Live Windows default-handler restoration remains unverified. |
| Official updater lifecycle | Windows process fixtures cover timeout, an abandoned wait, Supervisor handle loss, retry, overlapping launch, and continuation revalidation. A live update from an older stock-handler installation remains unverified. |

Formatting, strict workspace Clippy on Rust 1.99.0, and isolated installer verification passed. Secret, license, and dependency source scans were clean. RustSec reported advisories in the unchanged lockfile.

The final updater and browser regressions passed in the parallel Windows run. Two existing FastFlags tests collided on a shared failure-injection flag during that run.

**Final assessment.** Development merge is **NO-GO** because fresh Managed startup reproduced the crash. Managed as default and Premium synchronization are also **NO-GO**. ExistingOfficial remains the default.

## PR #84 stabilization follow-up

The verified review baseline is `de63bbfefb298686a31244ac569ef3dc8c1678a7`. ExistingOfficial version preparation and the updater worker previously required the stock browser handler even when RoLauncher could invoke the signed installer directly. The updater now uses the same Job Object with either supported registration. Browser registration recovery preserves the opt-in and waits for the updater to finish.

The stock comparison found a second acceptance failure. The cursor-customized Managed log reported successful flag loading and missed the D3D11 milestone. Fresh, repaired, reset, and both Official starts reached D3D11 in that run. The previously reproduced TaskScheduler failure remains unexplained.

Managed uses a separate version root, but Windows Player and the stock installer use the same per-user environment. Managed launch preparation and dispatch defer during an active RoLauncher Official updater job, including after a mode change. Process ownership, cancellation, and account recovery use the existing Supervisor coordinator.

See the [acceptance matrix](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#pr-84-stabilization-follow-up) for native and fixture evidence. Development merge, Managed by default, and Premium synchronization remain **NO-GO**.

## Remaining native blockers

The follow-up started at `dd0492852d0846aa56ce12b6ed7b1cef52abb801` against PR #84’s `dev` base. The baseline ran on Windows with compilation and packaging idle. The installed Player and the Managed deployment both used `0.749.0.7491426` (`version-a6be0dc9d0dd480e`).

The prebuilt harness was older than HEAD and ran its Vulkan scenario despite the stock-only setting. Fresh and repaired Managed reached Vulkan. Reset exited with Windows status `0x80000003` after logging the TaskScheduler fatal error at 7.39 seconds (`0BBDB_last.log`). The failed log reached flag fetching, with no successful flag-load milestone or renderer initialization. The successful neighboring logs reached both milestones despite reporting HTTP errors, so an HTTP error alone cannot explain the crash.

The older harness removed a DLL from its disposable Managed copy for the repair test. The revised harness induces repair using only RoLauncher’s generated `AppSettings.xml`. It polls renderer milestones before cleanup, observes up to 75 seconds, and records window visibility, close submission, exit status, and fallback cleanup separately.

The historical cursor-only log `EA252_last.log` was unavailable. The previous 14-second cutoff left open whether that Player would have reached D3D11 while still running. The raw `--app` harness also called the platform close primitive directly and skipped the Supervisor’s owned Stop workflow. Its fallback count cannot establish a defect in Supervisor Stop.

The current instrumented test resolved the production version but twice stopped before dispatch because RoLauncher’s CDN probe rejected every mirror. Between attempts, two separate PowerShell sentinel probes returned HTTP 200. This establishes the harness-side download failure and leaves its transport or response-validation cause open.

Both supplied sessions validated as distinct accounts, and the isolated Supervisor imported both. Account 1 joined the requested place from the verified Managed executable (`882A4_last.log`). Its Stop reconciled to `stopped` after five graceful submissions and one verified force submission, with no external cleanup.

Account 2 dispatched and reached verified process ownership. The Player then hit the same TaskScheduler fatal error and exited with `0x80000003` before connection (`69990_last.log`). This reproduces the crash through the authenticated production launch path. The missing successful flag-load milestone narrows the failure interval, but the cause of the intermittent flag initialization failure remains open.

The direct Official control reused the verified, installed same-version executable. D3D11 appeared at 12.76 seconds (`06EB4_last.log`), and the parent accepted a window close and exited. Windows process metadata tied a second same-version Player to that parent. The child outlived it and the isolation guard stopped the comparison before Managed dispatch. A parent-only check can therefore report a graceful exit while leaving an owned Player alive.

The retry reused the already verified Managed deployment and checked the Player executable hash against Official. Stock Managed first showed D3D11 at 15.16 seconds (`0AAA9_last.log`), past the former cutoff. The close helper returned false and the process still had a main window after the wait. The trial required fallback cleanup.

With only the backed-up cursor substituted, Managed reached D3D11 at 4.91 seconds (`FB943_last.log`). The close helper accepted the request, but the Player still had a main window after eight seconds and required fallback. The replay proves cursor-only startup can succeed and leaves the historical miss unclassified.

After byte-for-byte cursor restoration, Managed reached D3D11 at 12.36 seconds and the test PID exited without fallback (`02B0B_last.log`). The isolation guard waited for another Player to exit before starting Official. The final Official start reached D3D11 in 4.77 seconds and its test PID required fallback after the close wait (`63025_last.log`). The mixed outcomes identify a parent-only observation gap and close timeouts in both modes. Supervisor ownership and Stop require separate evidence.

## December 5 root cause recovery

The work started from verified PR #84 head `72c647595084e4016e40ab4f09ed013bb0325580` against `dev` at `568934f5688cb5e7a4d1348681b3b6e06b2944ae`. The tested WindowsPlayer remained `0.749.0.7491426` (`version-a6be0dc9d0dd480e`). [Pinned upstream comparison](BOOTSTRAPPER-REFERENCE-RESEARCH.md#8-managed-startup-comparison)

### CDN probe and installation

**Confirmed production defect.** RoLauncher gated every install, repair, and verified migration on a fixed `GET /versionStudio` response. That request could rule out a mirror that served the required WindowsPlayer manifest. The old error reported only one failure from the entire race.

| Experiment | Evidence and changed variable | Distinguishing result | Actual result and conclusion |
| --- | --- | --- | --- |
| Sentinel versus Player resource | PowerShell previously saw HTTP 200 between two app failures. Used the production reqwest builder and the same eight-second deadline for both GET resources. | If the Studio probe is a false negative, a mirror will miss the sentinel deadline while serving the selected Player manifest. | All five sentinels timed out. Setup, Akamai, and AWS each returned HTTP 200 and the 1,636-byte `v0` manifest on both paths in 7.61–7.73 seconds, without redirects. RoLauncher rejected mirrors that could serve the deployment. |
| Response-body control | Checked the same sentinel with PowerShell. Kept method and validation constant and recorded response length and exact equality. | If a changed sentinel body causes rejection, HTTP 200 will contain different bytes. | The same three mirrors returned the exact 24 expected bytes in the initial PowerShell check. CacheFly and S3 timed out. The paired Rust failures occurred before receiving a response. |
| Proxy control | PowerShell selected its Windows proxy configuration. Reqwest used rustls/webpki, had no environment overrides, and was built without the Windows system-proxy feature. Compared PowerShell default proxy behavior with explicit direct requests. | A proxy-only failure should change outcome with proxy routing for the same resource. | In the paired run both PowerShell routes obtained the 1,636-byte root Player manifest at about 7.86 seconds and both Studio requests timed out. A proxy or TLS validation failure alone does not explain the resource-dependent result. |
| Corrected production installer | Switched the gate to the selected Player's parsed manifest and started with no Managed or stock download cache. | The stage will reach verified extraction and promotion if an official mirror can serve the deployment. | Native Managed deployment reached `Healthy` with package digest and Windows publisher checks. The production download path passed. |

The resolver uses GET with the existing 15-second manifest budget and the existing 15-second client connect budget. It races the configured HTTPS mirrors, checks both `/channel/common` and root paths, and requires HTTP 200, a body no larger than 64 KiB, valid UTF-8, and a strict `v0` Player manifest. Cross-origin redirect responses are rejected. [Manifest resolver](../src/bootstrapper/distribution.rs#L157)

Each rejected mirror contributes a sanitized progress diagnostic. It identifies the mirror, attempted endpoint layouts, HTTP/transport failure, redirect rejection, or invalid body shape and size. The accepted manifest flows directly into the existing size, archive, signature, and staged-promotion checks. Package downloads still use the selected mirror's two resource layouts. [Deployment](../src/bootstrapper/deployment.rs#L175)

### TaskScheduler

| Experiment | Evidence and changed variable | Distinguishing result | Actual result and conclusion |
| --- | --- | --- | --- |
| Reference-aligned filesystem placement | References normally install a separate version image under the user profile. Previous disposable Managed runs used a temporary directory. Created a fresh isolated Managed root under LocalAppData and ran one same-version Official control with the same `--app` argument and executable-relative working directory. | Failure limited to the old temporary location would disappear under LocalAppData. | Official `DD0AC_last.log` reached D3D11 at 12.56 seconds from spawn. Fresh Managed `C1D41_last.log` exited `0x80000003` before D3D11 with the same fatal error. The temporary location alone cannot explain the failure. |
| Startup milestone and install comparison | Compared fixed markers in the two new logs, verified both images, and hashed their shared inventory. Compared native network startup, flag fetch completion, and renderer initialization. | A changed required file, earlier startup phase, or reproducible file-access denial would give a specific correction to test. | Both reached the network and flag-fetch modules near the start of logging. Official logged successful flag loading at 7.84 seconds after its first log entry. Managed reported the fatal at 7.79 seconds after its first entry with no success marker. |

Shared package files matched, including Player EXE and DLL. The parsed XML fields matched and neither image contained `ClientSettings/ClientAppSettings.json`. Local storage and log directories existed, and Windows Event Viewer yielded no matching new application-error or WER event for the pair.

Neither log exposed a file-access failure or the flag fetch's result in enough detail to identify the mechanism. Process Monitor was unavailable from the current non-administrator Windows session, and no installed reference binary was found in the usual locations. The isolated run left no live Player or disposable installation.

**Acceptance boundary.** The reproduced fatal stopped the focused native run before repair, reset, or authenticated cases. The cursor-only miss remains an unclassified historical observation. The startup harness reports renderer observation and slow rendering separately from a fatal, and records verified test closes, external test cleanup, and interference independently of Supervisor Stop. [Acceptance results](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#december-5-root-cause-recovery)

### December 5 diagnostic environment recovery

**Procmon comparison: BLOCKED by an invalid test environment.** Official, Froststrap, and Managed all exited within 0.6 seconds with `0xC0000424` (`STATUS_INCOMPATIBLE_DRIVER_BLOCKED`). The filtered trace contained zero events, and none of the Players produced a log. Procmon is the leading compatibility hypothesis. The blocked driver was unconfirmed. [Historical Roblox compatibility report](https://devforum.roblox.com/t/process-monitor-procmon-must-be-unloaded-before-continuing/2583700)

Windows restarted at 21:55 local time. Preflight found neither a Procmon process nor a running Procmon driver. On the same Windows profile, all three copies used `--app`, their executable directories as working directories, and no local FastFlags or authentication arguments.

| Installation | Flags loaded after launch | D3D11 after launch | Player log |
| --- | ---: | ---: | --- |
| Official, verified first | 10.97 s | 12.43 s | `6900F_last.log` |
| Froststrap 2.0.8 | 10.54 s | 11.98 s | `BE932_last.log` |
| RoLauncher Managed | 3.16 s | 4.57 s | `4DFCF_last.log` |

All three used current Player `0.749.0.7491426` (`version-a6be0dc9d0dd480e`). The four required signed binaries matched by SHA-256, and 59 cosmetic paths had equal hashes or were absent across all three copies. Froststrap and Managed had identical `AppSettings.xml`. Official had the same stock base URL and content folder.

After restoring Froststrap's deployed FastFlags, both its `ClientSettings` directory and JSON file accounted for the two extra paths compared with Managed. Each test-owned Player exited after a window close. The runs measured stock Player startup and test teardown. Authenticated dispatch, Supervisor Stop, and repeated native acceptance remain outstanding.

**Outcome.** The intermittent Managed TaskScheduler failure remains unresolved. The controls recovered after the restart, and the current comparison yielded no causal correction. The ExistingOfficial-first proposal remains an option for owner approval.

### Architecture decision

| Option | Code and migration | Risk and decision |
| --- | --- | --- |
| A. Correct the current deployment | Keep the native download, verification, migration, promotion, and launch lease. Correct the specific runtime boundary that a discriminating trace identifies. Keep the current state and version-root format. | Smallest change and preserves existing installs. Preferred when a specific configuration, file access, or process-environment difference reproduces. The CDN correction fits this option. |
| B. Narrow the Managed pipeline | Limit installation to official WindowsPlayer packages, a fixed version layout, stock XML, and only demonstrated Windows runtime setup before promotion. Reuse signature validation and leases. Move verified migration and optional configuration out of the first-start reference path, while preserving their opt-in behavior and existing backups. | More implementation and migration work. Compare with a same-version trusted reference control first. A successful reference start alone is insufficient to choose which differences the launcher should adopt. |
| C. Isolate Managed behind its opt-in boundary | With owner authorization, disable new Managed activation and prevent automatic selection at the mode boundary while keeping ExistingOfficial launch, customization, FastFlags, and P1-05 restoration available. Preserve Managed roots, backups, and active account state so the feature can be restored later. | Limits exposure if the stable capabilities must move ahead independently. Requires a product decision and transition coverage for users already in Managed mode. |

**Decision.** Keep the evidenced CDN correction on PR #84. Development merge, Managed by default, and Premium synchronization remain **NO-GO**. The stock comparison gives no basis for a production architecture change. Keep Managed available in its current opt-in mode pending an owner decision or new evidence.

## December 5 bounded native reliability validation

Windows build 26300 ran ten stock `--app` starts per installation on one profile. All 30 reused Roblox Player `0.749.0.7491426` (`version-a6be0dc9d0dd480e`), with all four required signed binaries and the allowlisted cosmetic assets matching. Froststrap's deployed FastFlags copy was set aside during the campaign and restored afterward.

The ten rounds rotated startup order. Timings use the UTC instant immediately before process creation and the timestamp of each Player log milestone. A start passed when Player loaded flags and initialized D3D11 within 35 seconds while still running.

### Stock startup summary

| Installation | Starts | TaskScheduler fatals | Other failures | Min D3D11 (s) | Median D3D11 (s) | Max D3D11 (s) | Clean shutdowns |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Official | 10/10 | 0 | 0 | 4.305 | 12.262 | 13.241 | 7/10 |
| Froststrap | 10/10 | 0 | 0 | 4.028 | 5.457 | 13.302 | 5/10 |
| Managed | 10/10 | 0 | 0 | 4.095 | 12.167 | 15.235 | 8/10 |

All 30 Player and crash-handler exits were confirmed before the next trial. Clean shutdown required window close and exit code zero within five seconds. The remaining ten trials required force cleanup of the test-owned root after successful startup.

The TaskScheduler failure did not reproduce during the campaign. The result leaves the intermittent failure unresolved. Direct window close provides Player teardown evidence. Supervisor Stop has its own acceptance gate.

### Stock trial records

All rows use the deployment above. All passed the flag-loading and renderer checks, with no observed fatal. Log references identify the source for the sanitized milestones.

| Order | Installation | Fetch (s) | Flags loaded (s) | D3D11 (s) | Exit code | Shutdown | Player log suffix |
| ---: | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | Official | 2.260 | 2.640 | 4.644 | `0x00000000` | Window close | `2B5C4_last.log` |
| 2 | Froststrap | 3.108 | 3.441 | 5.546 | `0xFFFFFFFF` | Forced test root | `DFDBB_last.log` |
| 3 | Managed | 3.010 | 3.364 | 6.261 | `0x00000000` | Window close | `6FE83_last.log` |
| 4 | Froststrap | 2.121 | 2.425 | 4.514 | `0x00000000` | Window close | `4C01D_last.log` |
| 5 | Official | 2.089 | 2.441 | 5.068 | `0x00000000` | Window close | `D56A7_last.log` |
| 6 | Managed | 2.475 | 2.596 | 4.968 | `0x00000000` | Window close | `01F44_last.log` |
| 7 | Official | 2.782 | 10.537 | 13.241 | `0x00000000` | Window close | `93890_last.log` |
| 8 | Managed | 2.662 | 10.420 | 12.944 | `0x00000000` | Window close | `06334_last.log` |
| 9 | Froststrap | 2.732 | 10.535 | 13.243 | `0x00000000` | Window close | `B5843_last.log` |
| 10 | Managed | 2.607 | 10.523 | 12.702 | `0xFFFFFFFF` | Forced test root | `F0B57_last.log` |
| 11 | Froststrap | 2.188 | 10.090 | 12.820 | `0xFFFFFFFF` | Forced test root | `8A710_last.log` |
| 12 | Official | 2.174 | 10.090 | 12.795 | `0xFFFFFFFF` | Forced test root | `A6D8E_last.log` |
| 13 | Froststrap | 2.168 | 9.945 | 12.232 | `0xFFFFFFFF` | Forced test root | `44F2C_last.log` |
| 14 | Managed | 2.818 | 10.580 | 13.007 | `0x00000000` | Window close | `E2DBD_last.log` |
| 15 | Official | 3.270 | 11.022 | 12.480 | `0xC0000005` | Forced test root | `28465_last.log` |
| 16 | Managed | 2.184 | 9.987 | 11.632 | `0xFFFFFFFF` | Forced test root | `CE236_last.log` |
| 17 | Official | 2.443 | 10.409 | 12.077 | `0x00000000` | Window close | `7091B_last.log` |
| 18 | Froststrap | 2.265 | 2.604 | 4.028 | `0x00000000` | Window close | `371E4_last.log` |
| 19 | Official | 2.703 | 3.079 | 4.732 | `0x00000000` | Window close | `E63BC_last.log` |
| 20 | Froststrap | 2.295 | 2.705 | 4.283 | `0x00000000` | Window close | `B5AC9_last.log` |
| 21 | Managed | 2.133 | 2.507 | 4.121 | `0x00000000` | Window close | `D4C07_last.log` |
| 22 | Froststrap | 2.741 | 3.121 | 4.726 | `0xFFFFFFFF` | Forced test root | `365DF_last.log` |
| 23 | Official | 2.348 | 2.724 | 4.305 | `0x00000000` | Window close | `9340C_last.log` |
| 24 | Managed | 2.139 | 2.502 | 4.095 | `0x00000000` | Window close | `B850C_last.log` |
| 25 | Official | 2.260 | 11.008 | 12.448 | `0x00000000` | Window close | `DFFEE_last.log` |
| 26 | Managed | 2.617 | 12.875 | 15.235 | `0x00000000` | Window close | `BEF0F_last.log` |
| 27 | Froststrap | 2.399 | 2.566 | 5.369 | `0x00000000` | Window close | `64475_last.log` |
| 28 | Managed | 2.822 | 10.602 | 12.929 | `0x00000000` | Window close | `66620_last.log` |
| 29 | Froststrap | 2.538 | 10.530 | 13.302 | `0xFFFFFFFF` | Forced test root | `575EF_last.log` |
| 30 | Official | 2.496 | 10.513 | 13.030 | `0xFFFFFFFF` | Forced test root | `31C97_last.log` |

### Authenticated Managed launch and Supervisor Stop

An isolated Supervisor from prebuilt Windows package `2.1.0-dev.353a6c4b350d` launched two authorized test accounts sequentially. Both reached the configured place using the verified Managed Player. Supervisor ownership and connection events matched the Player processes and logs. This evidence applies to the prebuilt Supervisor.

| Test account | Connection from dispatch | Stop to completion | Graceful submissions | Verified force submissions | Player log suffix |
| --- | ---: | ---: | ---: | ---: | --- |
| Account 1 | 32.89 s | 8.24 s | 5 | 1 | `428F1_last.log` |
| Account 2 | 33.91 s | 7.45 s | 5 | 1 | `45FE4_last.log` |

Both Stops confirmed the owned Player exit and reconciled to `stopped` with no outstanding launches or test-harness Player cleanup. Auto Rejoin was off for the focused run. The isolated store returned to its original empty-account state.

Both accounts passed sequential native validation. Same-host Player overlap remains open under the supported-environment requirement. [Roblox platform support statement](https://devforum.roblox.com/t/an-update-on-automated-action-against-modified-clients/3640609/381)

**Readiness.** Keep Managed opt-in. Development merge, Managed default, and Premium synchronization remain **NO-GO**. The campaign reused existing images, and live Official updating, browser handoff, and current-build follow-up acceptance remain open.

## December 5 authenticated acceptance

The fetched PR head was `e95e3c6276fbc147624ce954f680f3d2703a158f`. It contained the fetched `dev` baseline `470db45`. All five GitHub checks passed at that head.

The native tests used a fresh `2.1.0-dev.95368d4f786a` package and an isolated Supervisor data directory. The Managed installation came from official packages and passed verification at `version-a6be0dc9d0dd480e`. Two distinct authorized accounts imported through the existing account API and used the same public test place.

| Packaged executable | SHA256 |
|---|---|
| `RoLauncher.exe` | `82d7a5d73096479080f4189bfad9fda30e7f53b58b6964b5198cdca8b1a49bc7` |
| `RoLauncher.Desktop.exe` | `5e84937fffd6d8eaf776c5570162b5ba562ca06090b001cfc4a316974f085a37` |

### Sequential native Start and Stop

Each Managed row had one journaled dispatch for its Start operation, one verified Player parented by the Supervisor, and an authenticated connection. The matching Player logs confirmed the account and place, flag fetch, successful flag loading, and D3D11 initialization. Every Stop reached `stopped` with zero remaining Players and no external cleanup.

| Mode | Alias | Cycle | Player PID | Stop | Cycle time |
|---|---|---:|---:|---|---:|
| Managed | A | 1 | 15764 | Escalated | 51.25 s |
| Managed | A | 2 | 21568 | Escalated | 43.93 s |
| Managed | A | 3 | 14740 | Escalated | 44.10 s |
| Managed | A | 4 | 3436 | Escalated | 43.68 s |
| Managed | A | 5 | 7912 | Escalated | 43.63 s |
| Managed | B | 1 | 25860 | Escalated | 43.66 s |
| Managed | B | 2 | 27428 | Escalated | 51.56 s |
| Managed | B | 3 | 26356 | Escalated | 44.02 s |
| Managed | B | 4 | 19160 | Escalated | 43.75 s |
| Managed | B | 5 | 14636 | Escalated | 44.21 s |
| ExistingOfficial | A | 1–5 | — | BLOCKED | — |
| ExistingOfficial | B | 1–5 | — | BLOCKED | — |

The baseline accounted for 10 dispatches, 10 connections, zero duplicate dispatches, and zero startup failures. It recorded zero graceful-only Stops and 10 escalated Stops, each with five graceful submissions before one verified force submission. No incorrect ownership, stuck operations, or unrelated Player interference were observed in these trials.

The Official preflight resolved the same deployment GUID on disk, but Windows routed Roblox launches through an external bootstrapper and the Supervisor reported a target mismatch. The authenticated ExistingOfficial cells require a test profile with a verified stock installation and effective stock registration.

### TaskScheduler evidence

The sequential Managed trials yielded zero exact `Can't initialize the TaskScheduler before flags have been loaded` matches and zero observed `0x80000003` exits. A second monitor opened active logs with shared reads and corroborated the milestones after the first monitor missed locked files. The historical Managed fatal remains unresolved.

### Auto Rejoin and cancellation

Account A repeated three Managed scenarios with Auto Rejoin enabled. Each stimulus terminated only the verified test Player after matching its PID, creation time, and Managed executable path. The Supervisor recorded the prior exit as `0xFFFFFFFF` and scheduled one recovery per scenario.

| Scenario | Total dispatches | Observed result |
|---|---:|---|
| Automatic reconnect after verified exit | 2 | The replacement dispatched 14.05 seconds after recovery scheduling, reached verified ownership, and connected to the expected place. |
| Stop during backoff | 1 | Stop invalidated the previous generation. There was no replacement through the scheduled retry deadline plus five seconds. |
| Manual Restart during backoff | 2 | One manually requested replacement dispatched 2.22 seconds after recovery scheduling and connected under a new generation. |

All three scenarios finished stopped with zero remaining Players. Five starts loaded flags, initialized D3D11, and logged the expected account and place. No TaskScheduler fatal or overlapping replacement was observed.

ExistingOfficial recovery was blocked by the effective registration. Native temporary network loss was blocked because the test session lacked permission for a network fault scoped to the isolated Player.

### Desktop handoff and fixture findings

The initial packaged Desktop preflight failed with `--port 0`. The Supervisor bound an ephemeral port and published it to disk, while GPUI received the requested port `0` and rejected the bootstrap. The fix passes the bound port to GPUI and adds a packaged entry-point regression under `--smoke-shell`.

Three tests in the initial Windows workspace run matched the bare Roblox protocol scheme in a legitimate installation warning. Fixture journals contained no session, ticket, or authenticated URL. The assertions now check the launch URI prefix and its sensitive parameter labels in addition to the actual disposable secrets.

### Corrected package identity

The verified repeat package used source commit `f7fe81ab92e0c40a857fc2227f85436e694b1b53` and development identity `2.1.0-dev.9de28d908342`. Its archives, runtime files, installer, and checksums passed verification. The first fixed-package smoke opened GPUI but timed out waiting for window close. The rebuilt package passed after the smoke fixture took ownership of its own process cleanup.

| Packaged executable | SHA256 |
|---|---|
| `RoLauncher.exe` | `be6ca4c960ddf7410776719fc6ad99c08fcce2b33a4aae92ab29ef4ff582bcbe` |
| `RoLauncher.Desktop.exe` | `3b00a7237e8331e1272d968b71d4b06aa0f996c126300784dbd1804c4997e3e9` |

The packaged tests verified GPUI polling against a fixture and the actual Supervisor launching GPUI on an OS-assigned port. Workspace formatting, strict Clippy, and the Windows workspace test suite passed. All five PR checks passed on the corrected code head. [Windows CI and packaging](https://github.com/oangsa/RoLauncher/actions/runs/47542644188/job/145744217683)

### Corrected-package confirmation and native fatal

GPUI stayed connected to the isolated Supervisor while these Managed trials ran on `version-a6be0dc9d0dd480e`. Successful rows authenticated the expected account and destination, showed flag fetch and successful flag loading, and initialized D3D11. Every attempted row had one journaled dispatch.

| Account | Cycle | Player PID | Verified child PID | Outcome |
|---|---:|---:|---:|---|
| A | 1 | 14004 | 17852 | Connected, escalated Stop |
| A | 2 | 20516 | 17268 | Connected, escalated Stop |
| A | 3 | 25916 | 30084 | Connected, escalated Stop |
| A | 4 | 11768 | 22104 | Connected, escalated Stop |
| A | 5 | 8668 | 30700 | Connected, escalated Stop |
| B | 1 | 25208 | 11508 | Connected, escalated Stop |
| B | 2 | 30452 | — | TaskScheduler fatal, Stop reconciled the observed exit |
| B | 3 | 18748 | 31248 | Connected, escalated Stop |
| B | 4 | 24372 | 10624 | Connected, escalated Stop |
| B | 5 | 31456 | 29820 | Connected, escalated Stop |

At 23:42:58 Bangkok time, B2 emitted `Can't initialize the TaskScheduler before flags have been loaded`. The Supervisor had verified Player PID `30452` under parent `29212`. The Player fetched flags, then exited with `0x80000003` before successful flag loading, renderer initialization, or connection.

| Sanitized evidence | Value |
|---|---|
| Start operation | `b8332a6f-2671-40d4-a119-f8b1d4d21e85` |
| Account generation | `e31fd935-fcaf-4a3c-9ba3-ef6539d10cf8` |
| Player log SHA256 | `0511171a3f4eb72ed9c05c17e899060f1a0e4d9dd992e69a81e9f0fb0604ae51` |
| Flag fetch timestamp | `2026-12-05T16:42:51.301Z` |
| Fatal timestamp | `2026-12-05T16:42:58.691Z` |
| Supervisor journal | `391 launch_submitted`, `398 launch_ownership_verified`, `402 process_exit_pending`, `407 process_exit_confirmed` |

The monitored account never reached `running`. Stop reconciled within the 15.05-second trial, with no force submission, replacement dispatch, or remaining Player. Baseline Auto Rejoin was disabled. The original log stayed in the Windows Roblox log directory, and the local acceptance data preserved an allowlisted log extract and corresponding Supervisor events.

The signature-verified same-version Official control fetched and loaded flags, initialized D3D11 in 13.16 seconds, and closed gracefully. The control used direct `--app` startup and recorded zero TaskScheduler matches. It provides no authenticated ExistingOfficial or Supervisor Stop result.

The remaining three B trials ran with Auto Rejoin enabled. All connected with one dispatch each and reconciled after one force submission each. The fatal did not recur in these three starts, so automatic recovery from the real TaskScheduler fatal remains unverified.

## December 6 external bootstrapper compatibility audit

**Finding B — unnecessary protocol coupling.** The old discovery warning also acted as a direct launch veto in PR #84. The native pre-fix trial used Froststrap registration and the same signed stock Player that passed the Official control. ExistingOfficial failed before dispatch with `The Official Roblox launch target could not be verified.` [Discovery](../src/roblox_install.rs#L681) [Version preparation](../src/engine/bootstrapper.rs#L451)

| Baseline | Saved-account Windows dispatch | Installation owner |
|---|---|---|
| Stable `v2.0.4` | Account launch calls `platform::launch_for`, which opens the Roblox URI through `ShellExecuteW`. | Effective Windows protocol handler chooses the Player. |
| `dev` at `470db45df4e8d` and pre-Managed `5cf369d47566` | Both retain the stable Windows protocol dispatch. | Effective Windows protocol handler chooses the Player. |
| PR #84 before correction | ExistingOfficial authenticated preparation verifies the stock selection and dispatches its executable directly. Managed independently verifies and invokes its own Player. | Explicit RoLauncher installation mode chooses the Player. |
| PR #84 with correction | A recognized external browser handler no longer vetoes a separately verified stock executable. The direct lease rechecks root, installation identity, executable, version, and integrity before dispatch. | ExistingOfficial selects stock. Managed selects its isolated deployment. |

Source traces for the old and new paths. [Stable account dispatch](https://github.com/oangsa/RoLauncher/blob/v2.0.4/src/engine.rs#L2647) [Stable Windows shell dispatch](https://github.com/oangsa/RoLauncher/blob/v2.0.4/src/platform.rs#L771) [Development baseline](https://github.com/oangsa/RoLauncher/blob/470db45df4e8d/src/engine.rs#L2659) [Pre-Managed account dispatch](https://github.com/oangsa/RoLauncher/blob/5cf369d47566/src/engine.rs#L2692) [Current lease verification](../src/engine/bootstrapper.rs#L1949) [Current account dispatch](../src/engine.rs#L2816)

The native stable `2.0.4` process launched `%LOCALAPPDATA%\Froststrap\current\froststrap.exe`, which launched `%APPDATA%\Froststrap\Versions\version-a6be0dc9d0dd480e\RobloxPlayerBeta.exe`. Player logs confirmed the expected account and place plus network connection. The stable Supervisor never attached ownership and its Stop left the test Player running. Verified external test cleanup closed that Player while the pre-existing Froststrap process was left alone.

| Stable C01 executable | SHA256 |
|---|---|
| Installed RoLauncher Supervisor | `5e4dcb63a90dc63eef32ecb5b0eda9dd4f648c2a909b95942d6a3fbed045ddef` |
| Signature-verified Froststrap Player | `4011637bb0c8f167a263224ce1d2dc931f8b72fc325b7f57f29c1deef8db62b9` |

### Ownership and update boundaries

- Verified direct launches leave the browser handler in place. A missing browser handler already permits independently verified direct launch, and an unrecognized or conflicting stock selection still fails verification. [Direct launch eligibility](../src/roblox_install.rs#L243)
- Automatic stock updates still require a supported handler, signed installer, official root, and safe updater lifecycle. The external handler receives manual-update guidance for an outdated stock installation. Cached continuation remains unavailable in that configuration. [Update checks](../src/engine/bootstrapper.rs#L521) [Continuation eligibility](../src/engine/bootstrapper.rs#L317) [Updater worker](../src/bootstrapper/official_updater.rs#L248)
- FastFlags and customization keep the external-handler warning and ExistingOfficial launch-sync guard. Managed configuration is scoped to its verified Managed installation. Browser dispatch, installation selection, and configuration writes have separate safety checks. [FastFlags guard](../src/engine/fastflags.rs#L827) [Customization guard](../src/engine/customization.rs#L590)
- Stable could launch from a Froststrap-only installation through the Windows protocol. ExistingOfficial needs a verifiable stock installation and Managed needs its own deployment. Restoring legacy external delegation as a selectable path would require an explicit product decision about external update and configuration ownership.

### Compatibility build identity

Native confirmation used developer build `2.1.0-dev.4c782cec8030` from `e28d8284d0b38af0af82b5b4762675a4c5c80446`. The package, checksums, isolated GPUI polling, and real Supervisor-to-GPUI smoke passed. The Windows workspace suite passed 515 tests with 17 ignored. Formatting and strict workspace Clippy passed.

| Compatibility executable | SHA256 |
|---|---|
| `RoLauncher.exe` | `63759215dc84171d397346523a7887e6f84335024c1d7a1373b56fcc159d688f` |
| `RoLauncher.Desktop.exe` | `62f25efcd4d44989ed3d4e9cc08a13d142ac71cb1f451172d38c5a651b3fab54` |

### ExistingOfficial with Froststrap selected

The Supervisor directly parented the signed Player at `%LOCALAPPDATA%\Roblox\Versions\version-a6be0dc9d0dd480e\RobloxPlayerBeta.exe`. Its SHA256 matched the independently installed Froststrap Player above. Each trial recorded one dispatch, verified ownership, the expected account and place, flag fetch, successful flag loading, and D3D11 initialization.

| Account | Cycle | Stock Player PID | Verified child PID | Stop |
|---|---:|---:|---:|---|
| A | 1 | 13428 | 14444 | Escalated |
| A | 2 | 5776 | 14636 | Escalated |
| A | 3 | 3752 | 7680 | Escalated |
| A | 4 | 14048 | 17964 | Graceful |
| A | 5 | 29104 | 24228 | Escalated |
| B | 1 | 7384 | 28868 | Escalated |
| B | 2 | 6120 | 30620 | Escalated |
| B | 3 | 30760 | 22680 | Escalated |
| B | 4 | 27520 | 29628 | Escalated |
| B | 5 | 29820 | 23708 | Escalated |

All ten connected and stopped with zero owned Players remaining. There were no duplicate dispatches or exact TaskScheduler marker matches. Nine Stops required bounded escalation and one completed gracefully.

Official Auto Rejoin scheduled one recovery after confirmed exit and connected one replacement 12.11 seconds after scheduling. Stop during backoff cancelled that generation with zero replacement dispatches. Manual Restart during backoff connected one replacement after 2.77 seconds. All three scenarios stopped with zero remaining Players, and none logged the historical fatal.

### Compatibility matrix

| Case | Evidence |
|---|---|
| C01 Stable with Froststrap | Delegated to the Froststrap Player and authenticated. Stable ownership timed out, and the test Player needed separate cleanup after Stop. |
| C02–C03 Managed with Froststrap installed and selected | Managed dispatch and ownership confirmed independently. The corrected port-build matrix retained the TaskScheduler failure and its reconciled Stop. |
| C04–C05 ExistingOfficial with Froststrap installed and selected | Ten authenticated direct launches passed after correction. The pre-fix build rejected the same verified stock deployment before dispatch. |
| C06 Browser Play with Froststrap selected | The effective registration fingerprint stayed unchanged. Stable URI dispatch entered Froststrap. A browser-originated authenticated Play was unverified. |
| C07–C08 Choose and restore RoLauncher browser integration | Transactional registration and restoration have fixture coverage. Native switching and restoration were unverified in the owner's profile. |
| C09 Missing installation | The selected-mode preparation requires a physical installation and returns an actionable error. Verified Official fallback after a Managed error requires an explicit mode change in the fixture. |
| C10 Corrupt installation | Windows regression removed a required DLL and observed an integrity error before dispatch. |
| C11 Outdated Official | The external-handler fixture required manual update. A native outdated stock installation was unavailable. |
| C12 Handler changes during preparation | The direct lease rechecks the physical target and generation. Existing fixtures cover changed deployments. A live handler change during preparation was unverified. |
| C13 Manual Restart | One Official replacement connected under verified ownership when Restart superseded recovery. |
| C14 Auto Rejoin | Official and Managed passed controlled owned-exit recovery. A real TaskScheduler recovery remains unverified. |
| C15 Stop | All ten Official Stops reconciled, as did the tested Managed Stops including the historical fatal. |
| C16 Resident external process | The pre-existing Froststrap PID and creation time remained the same across the Official matrix and recovery. The registration fingerprint also matched. |

The configuration regression fixtures cover scoped deployment and restoration, external changes, and same-GUID mode switches. Native compatibility trials left the owner's external configuration untouched. The Managed TaskScheduler recurrence keeps the development merge and production release gates closed.

### External client picker and ownership

Settings → Roblox → Client now offers Official, Managed, and a user-selected signed external Player. The independent configuration checkbox defaults off. Opting in applies enabled RoLauncher FastFlags and cosmetics to that installation with the existing backup and conflict safeguards. Update the external client through its launcher before selecting a new deployment.

The first picker build `2.1.0-dev.0ae8b29e0219` started the correct Froststrap Player directly. Its logs showed the expected account and place, flag loading, and renderer initialization. Supervisor ownership timed out and the test Player required separate verified cleanup. The historical TaskScheduler marker was absent in that trial.

The old image gate recognized only the Official and Managed directories, which also explains why stable could delegate a working launch and still fail to own the Froststrap Player. The correction matches the exact verified external executable, retains the existing account tracker and process creation checks, and prevents retargeting during pending owned launches. [Windows image verification](../src/platform_image.rs#L34)

Final picker build `2.1.0-dev.8a24486e50a5` used `bd4443f710e58c49ff0004b15b0fd57773d73f1a`. Package verification, GPUI smoke, formatting, Clippy, and the Windows workspace suite passed with 516 tests and 17 ignored.

| Final picker executable | SHA256 |
|---|---|
| `RoLauncher.exe` | `94cb8370e3436f803b715b617ee68b361cf70824f97f2bbd8518ae4752c8ec7d` |
| `RoLauncher.Desktop.exe` | `8d81b3d28adfa4df1e45745154213de16e974f08d22fe482ab204f7a2236ef0c` |

The corrected Start used the signed Froststrap Player under Supervisor PID `4864`, owned Player PID `27888`, and verified child PID `29572`. The account and destination authenticated, and Stop reached `stopped` after one bounded force submission. The selected client's ClientSettings stayed unchanged with configuration off.

A disposable signed installation exercised the configuration opt-in through the packaged API. RoLauncher overrode the supported MSAA setting, kept an unrelated key, and backed up the original file. Restoring that backup reproduced the original bytes. The real Froststrap ClientSettings stayed unchanged.

### External recovery fatal

The controlled external recovery confirmed the initial Player's intentional exit and scheduled one replacement. The replacement dispatched after 12.03 seconds, verified ownership, and exited before successful flag load, renderer initialization, or connection. The Supervisor reconciled Stop with zero remaining Players. Automatic recovery beyond the observed fatal was stopped for evidence capture.

| Sanitized evidence | Value |
|---|---|
| Mode and deployment | External Froststrap Player, `version-a6be0dc9d0dd480e` |
| Replacement Player and Supervisor | `8184`, `4864` |
| Launch operation | `51b850fd-22c9-4735-b6dc-3438038ab5d8` |
| Launch generation | `d94103db-6eaa-438a-8d08-5c71af198e2b` |
| Exact fatal and exit | `Can't initialize the TaskScheduler before flags have been loaded`, `0x80000003` |
| Fatal timestamp | `2026-12-05T17:37:19.017Z` |
| Player log SHA256 | `7f3bc32d597fe042e92b257c8f0a8a7b09ce31fd1045b921f14fd9530ecfd397` |
| Supervisor journal | `120 process_exit_confirmed`, `121 recovery_scheduled`, `135 launch_submitted`, `143 launch_ownership_verified`, `152 process_exit_confirmed` |

## RoLauncher 3.0.0 candidate evidence

Candidate `3.0.0-dev.3e6a3215bcff` uses source `78c4eb3c365e7bea609153aad7f2d873e6288cba`. The packaged Supervisor imported two authorized sessions through its normal API into a disposable profile with native multi-instance disabled. The current campaign reused the public experience from the previous comparison.

Managed install and repair both reached Ready using deployment `version-a6be0dc9d0dd480e`. Its Player executable matched the SHA256 of the Official and Froststrap copies. The existing Froststrap installation had local graphics configuration, so the stock comparison left it untouched.

The first Managed trial produced one Supervisor dispatch and verified process ownership after two Start commands. Player log `2A13A_last.log` matched the test account and destination, showed flag fetch and successful flag loading, initialized D3D11, and logged connection acceptance. SHA256 `86210cbc64f2558a27ac8fd8aa773ba65bebcba1d5c79aeef9354c8ef645bf88`.

The tool session ended before the Supervisor recorded connection or verified Stop. The Player log had no historical fatal marker. This trial leaves launch-path attribution, real Auto Rejoin from the TaskScheduler fatal, and steady-state resource measurements open. [Consolidated acceptance matrix](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#rolauncher-300-release-readiness)

### Integrated UI candidate

Version 3.0.0-dev.1d04f06df585 uses source 5b0f2895e81e22ead31d3849dac34efa0f77ed88. Workspace tests passed at default concurrency, including the six-account discovery fixture after correcting its frozen clock. The packaged Supervisor opened the corresponding GPUI on a dynamically bound loopback port. [Integrated acceptance and hashes](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#rolauncher-300-release-readiness)

The first candidate’s native trial remains historical. On the integrated candidate, the owner’s browser Play check showed the RoLauncher prompt, startup window, and Roblox Player. Individual open and closed Supervisor cases, account, and destination remain unverified.

The three-mode comparison and natural recovery results follow. Supported native multi-account overlap and the 60-minute session remain open.

#### Current authenticated comparison

The final package tested the signed Player deployment version-a6be0dc9d0dd480e. Managed, Official, and the Froststrap reference had identical Player SHA256. External used a disposable copy of the signed Froststrap deployment with stock settings, keeping the installed Froststrap configuration untouched.

Both authorized accounts joined the same public destination in each mode. The test used three Start and Stop cycles per mode and one manual Restart within the third cycle. Each Start was submitted twice to check operation deduplication. Direct dispatch used the selected executable and its version directory.

| Mode | Completed cycles | Player dispatches | Connected Players | Natural fatals | Scheduled recoveries |
|---|---:|---:|---:|---:|---:|
| Managed | 3 | 5 | 4 | 1 | 1 |
| Official | 3 | 4 | 4 | 0 | 0 |
| External stock Froststrap copy | 3 | 6 | 4 | 2 | 2 |

All nine final Stops reconciled. Eight required verified force escalation, and one Official Stop completed without escalation. The original Player in each of the three manual Restarts also required escalation. Cleanup found zero remaining Players.

Ordinary browser flows through the Official and Froststrap launchers were outside the completed comparison. The RoLauncher Browser Play check reached Roblox. Its account, destination, and separate open and closed Supervisor cases remain unverified.

#### Natural TaskScheduler recovery

All three comparison failures ended with `0x80000003` and the exact `Can't initialize the TaskScheduler before flags have been loaded` marker. The Player logs reached flag fetch without successful flag loading, D3D11, or experience connection. Supervisor diagnostics confirmed pre-connection exit before starting each recovery.

| Context | Log suffix | SHA256 | Journal sequence for original, exit, retry and replacement | Retry delay |
|---|---|---|---|---:|
| Managed manual Restart | 1E18D_last.log | 8348e30e59a41685bbc1faad1791cf0067c452bb36f2035252c15cbf73728709 | 216 / 247 / 248 / 264 | 15.138 s |
| External initial Start | 12EF2_last.log | 65ea26ab93cc89b72482abb5142debebe2a7db37f5364247e2a2d66a28f2ac14 | 587 / 620 / 621 / 636 | 13.970 s |
| External first retry | ED85F_last.log | a61744b070a793edb91151cd092642cef5dea962e73a2a8cfd4dfc454a0826ec | 636 / 668 / 669 / 689 | 24.576 s |

Managed connected on its first Auto Rejoin replacement. External connected after two consecutive startup failures, with one retry scheduled after each confirmed exit. The failing runs involved account A, which also connected in each mode. The sample does not isolate account, installation, restart context, or a Roblox startup cause.

#### Controlled recovery

The controlled checks use an exit status of 1 for a connected, verified test-owned Player. They are separate from the naturally occurring startup failures.

- Auto Rejoin after owned exit. Passed with two dispatches.
- Stop during backoff. Passed with one dispatch.
- Manual Restart during backoff. The journal shows zero dispatches under the previous generation. The new generation dispatched once for the manual command, then twice after genuine startup exits. The final Player connected. The scripted assertion expected two total dispatches and flagged the two subsequent valid retries.
- Supervisor reopen with an active Player. Passed with one dispatch.

The two additional natural Managed exits appeared in the following logs during the manual Restart control.

- 29E86_last.log, SHA256 c31fe5377b9d3d992eb29f3e46eb139fc98c1db64f1e049942e7f0240fccea76, confirmed exit sequence 283.
- A54D9_last.log, SHA256 f5efdcc002d89948785891f994b259765fa3028cd862dd8a049edef79869c46c, confirmed exit sequence 330.

## PR #84 direct launch and Player instances

Compared published 2.0.4 (`51e7246`) with the fetched PR head `c7e6598`. The PR targeted `dev` at `470db45`. The lifecycle, installation and resource checks below apply to Windows.

| Area | Stable 2.0.4 | PR #84 at `c7e6598` | Lifecycle update |
|---|---|---|---|
| Account dispatch | The registered protocol handler could create an intermediate process. A persisted launch tracker authorized later discovery. | The Supervisor selected and started the verified executable but discarded the PID. Native enumeration and WMI still resolved initial ownership. | The dispatch receipt carries the exact PID, Windows creation time, canonical image, installation identity, operation, generation and dispatch clock. |
| Startup | The next launch waited for spacing and bounded process discovery. Connection required a verified signal. | Spacing and readiness remained 5s, 8s and 35s. Log discovery could wait 30s after an early miss. | Targeted process verification precedes fallback discovery. Owned log discovery retries at one-second spacing during startup. Connection still depends on the existing evidence. |
| Stop and recovery | Exact identity, fresh successor discovery, durable generation and explicit close authorization governed destructive effects. | The close-safety file was byte-identical to stable. | Direct attachment shares the ownership transaction. Stop, force escalation, tombstones and exit reconciliation still use the existing authorization and successor checks. |
| Browser launches | Roblox's registered handler owned browser dispatch. | RoLauncher reserved startup by PID and forwarded the original browser URI. | Browser origin is keyed by PID and creation time. A unique, process-bound native log can link a saved account for viewing. |
| Resource Monitor | Verified saved-account metrics and unmanaged process count. | The sampler and resource service matched stable. | The read-only instance registry publishes independently verified Players, separate all-instance totals and history, and PID plus creation time baselines. |

### Evidence and authority

- The account transaction checks generation, operation, tracker and competing claims. Windows verifies creation time, session, liveness and the exact executable selected by installation preparation. Process handles opened for the check have query and synchronization rights.
- Asynchronous tracker discovery remains available when exact metadata is unavailable and for Supervisor restart, successor detection and Stop. Missing scans never confirm exit. Installation and update checks run before dispatch as before.
- Browser identity requires a uniquely owned log and a native join marker plus connection evidence. The registry matches numeric User IDs and can cache public username lookups for 30 minutes. Conflicting IDs or an unavailable log leave identity unresolved.
- Browser and other monitor-only associations grant no Stop, Restart or automatic rejoin authority. They do not test or modify saved credentials, preferences or game targets. Saved-session validation remains part of the existing authorized account flow.
- Read-only discovery checks the Roblox publisher before listing signed Players outside lifecycle ownership. Known Official, Managed and selected External paths provide installation classification. Origin stays unknown when the Supervisor has no process-bound dispatch evidence.
- Resource snapshots and history add fields to the existing API. Account resource totals retain their saved-account semantics. Discord announcements and Rich Presence keep their existing inputs.

### Timing and native evidence

The 5s spacing and 8s/35s readiness bounds remain in place. Exact verification improves one stage. Installation integrity, version checks, Roblox flag initialization, connection, graceful exit and handoff have independent timings.

The native comparison used the same Windows host, disposable single-instance profile, authorized saved account, public place and selected Official deployment. Both builds were Cargo debug binaries. Each side ran eight sequential Start/duplicate Start/Stop trials. A Supervisor interruption split the candidate run into five and three trials. Application startup and verification network latency varied across the runs.

| Native metric | Fetched PR head median / p95 | Candidate median / p95 |
|---|---:|---:|
| Request to dispatch | 2,587 / 3,492 ms | 2,229 / 19,069 ms |
| Installation preparation | — | 596 / 8,614 ms |
| Configuration and final validation | — | 617 / 794 ms |
| Dispatch to spawn receipt | — | 7 / 12 ms |
| Dispatch to verified ownership | 2,545 / 2,552 ms | 8 / 14 ms |
| Ownership to first API poll with PID | 52 / 95 ms | 105 / 133 ms |
| Dispatch to successful flag loading | — | 7,177 / 13,694 ms |
| Request to confirmed connection | 36,638 / 37,556 ms (5) | 16,516 / 33,493 ms (8) |
| Stop to reconciled exit, connected trials | 7,657 / 9,071 ms (5) | 3,472 / 4,128 ms (8) |
| OS exit to observation | — | 185 / 305 ms |
| Exit observation to reconciliation | — | 1,289 / 1,300 ms (7) |
| Journaled broad process scans per trial | 11 / 14 | 10 / 12 |
| WMI worker submissions per trial | — | 1 / 1 |
| Last Resource Monitor sample duration | 22 / 31 ms | 15 / 19 ms |
| Supervisor working set | 45.0 / 45.4 MiB | 55.0 / 55.8 MiB |

A dash indicates no comparable baseline measurement. Results with no explicit sample size use all eight trials. Exit reconciliation excludes one invalid pair of journal events from the resumed run. API polling occurred at 125 ms intervals, so the observed publication delay includes polling.

Both sides dispatched once per trial, returned the same operation ID for duplicate Starts, and reached Stop with no remaining Player. Three baseline starts exited before connecting. All candidate Official starts connected and no candidate Official startup fatal was observed in this sample.

Supervisor CPU time averaged 7.4% of one logical processor over the baseline run. The two candidate batches averaged 11.5% and 10.6%. The benchmark includes managed lifecycle polling, HTTP traffic and resource requests, and ran alongside development work. It is insufficient to isolate the cost of 250 ms exit polling or characterize idle overhead.

Candidate Official samples returned one distinct Player row. The optimized journal provides phase and scan measurements for future matched runs. A matched native Auto Rejoin benchmark and a discovery-latency distribution for separately opened Players remain open.

[Acceptance and regression status](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#pr-84-player-lifecycle-follow-up)

### Windows host follow-up

The owner reports no comparable disruption during normal use. The affected host runs third-party kernel-level injection software. Its presence and a possible driver race exposed by rapid startup and termination are unresolved environmental risks. Attribution to RoLauncher or the injector remains unconfirmed. Bugcheck investigation is deferred. [Native gates and test-host requirements](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#windows-host-risk)

The historical Player TaskScheduler fatal remains a separate startup issue. Continue observing it during normal workflows. If it recurs, record the exact fatal marker, Player exit status, verified ownership, and whether bounded recovery completes.

### Supervisor overhead

Measured the packaged `3.0.0-dev.d424dbdc5f54` Supervisor headless with an empty profile. Each phase used 20 one-second samples. The active phase made 20 loopback Resource Monitor requests after one warmup, with zero failures.

The active native phase sampled one connected Managed Player for 12 seconds. All 12 loopback requests succeeded and returned one owned Player. Memory and CPU figures measure the Supervisor process.

| Metric | Idle median / p95 | Polling, empty profile median / p95 | Polling, one owned Player median / p95 |
|---|---:|---:|---:|
| CPU share of machine | 0.000% / 0.000% | 0.129% / 0.130% | 0.129% / 0.519% |
| Working set | 11.219 / 11.219 MiB | 17.027 / 17.656 MiB | 35.250 / 35.922 MiB |
| Private memory | 2.227 / 2.227 MiB | 7.043 / 7.684 MiB | 12.293 / 12.969 MiB |
| Resource sampler | — | 9 / 16 ms | 11.5 / 14 ms |
| Loopback request | — | 1.959 / 3.605 ms | 2.812 / 24.037 ms |

The samples leave adaptive polling during recovery, live monitor-only log discovery, and sustained multi-Player costs open. The conflict check skips log discovery when the current process scan has no unowned candidates. It reuses a log cursor only after fresh Windows ownership verification identifies the same file.

### December 6 authenticated follow-up timing

Eight paced dispatches on the owner-authorized host covered Official, Managed, and External Starts and Managed recovery. All eight verified ownership and connected. The sample included no concurrent Players and no historical TaskScheduler fatal.

| Stage | Median | p95 | Samples | Failures |
|---|---:|---:|---:|---:|
| Dispatch submission to verified ownership | 9.01 ms | 442.09 ms | 8 | 0 |
| Direct spawn receipt to verified ownership | 0.32 ms | 0.69 ms | 8 | 0 |
| Dispatch submission to first connection | 14.29 s | 23.63 s | 8 | 0 |

The dispatch-to-ownership tail included Windows process startup. The receipt-to-verification stage stayed below 1 ms in this sample. The mixed-mode trial has a different workload from the earlier matched Official comparison. [Current native acceptance](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#authenticated-native-checks)

### PR #84 duplicate-launch coverage

The duplicate-launch guard now shares Resource Monitor's publisher-verified read-only discovery and rechecks the exact process birth stamp after reading its uniquely owned log. Automatic background cleanup requires a verified startup failure and preserves active and unresolved Players.

[Targeted closure and remaining host acceptance](BOOTSTRAPPER-ACCEPTANCE-REPORT.md#pr-84-targeted-closure)
