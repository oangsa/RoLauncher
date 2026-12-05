# Launch Reliability Report

[PR #84](https://github.com/oangsa/RoLauncher/pull/84) started at `6694e2f7e15968773050332e6757b85f33d8a087` on `feature/basic-client-customization-free`, targeting `dev` at `568934f5688cb5e7a4d1348681b3b6e06b2944ae`. The changes below address failures reproduced on the Managed preparation and dispatch paths. The reported production duplicate launches and session conflicts still need a live reproduction.

## Confirmed failures and fixes

- **Overlapping installation requests.** `start_bootstrapper_operation` read progress, reset cancellation, and then published a reservation under a second lock. Its worker acquired the installation lock later, so a manual request could publish progress while launch preparation already owned the installation. The caller now acquires the existing lock before reserving work, and cancellation changes only active, cancellable work.
- **Stale progress after Stop.** The account coordinator aborts superseded workers. If it aborts a worker during Managed deployment, neither the success nor the error branch runs. The worker now marks active progress cancelled before dropping the installation lock, allowing another account to continue safely.
- **Dispatch after incomplete configuration.** Account and protocol launch both caught configuration errors and continued. Managed launches now return the error before dispatch for FastFlags and Client Customization, including sync conflicts and failed recovery. ExistingOfficial keeps the existing warning and compatibility path.
- **Update check state writes.** The user-triggered update check reads and writes the same installation state as deploy. It now holds the installation lock while checking and saving metadata, so it cannot write back a stale installation snapshot across a promotion.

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
| Reset to default renderer | Cursor bytes restored. The stock Player hit `Can't initialize the TaskScheduler before flags have been loaded` before Direct3D 11 initialized. The end-to-end native fixture did not pass. |

The first authenticated connection was recorded about 33 seconds after dispatch. The journal recorded Windows acceptance and verified ownership before the connected state. During Auto Rejoin, about 14 seconds elapsed between confirmed exit and replacement dispatch, followed by 34 seconds to connection.

Both authorized accounts joined in separate single-instance runs. Simultaneous joins and live Roblox session-conflict handling remain unverified. The fixtures cover concurrent account ownership and cooldown handling.

## Reference launchers

The [reference research](BOOTSTRAPPER-REFERENCE-RESEARCH.md#6-launch-coordination-follow-up) records the current source revisions. The launch routines demonstrate installation serialization, cancellation, and startup observation. The reviewed paths provide no evidence of RoLauncher's account-scoped Auto Rejoin or durable recovery protocol.

Reference FastFlags may be researched and retained by import quarantine. Roblox Player ignores local keys outside its supported allowlist. [Roblox's FastFlag announcement](https://devforum.roblox.com/t/allowlist-for-local-client-configuration-via-fast-flags/3966569)

## Readiness

- **Development merge** — NO-GO pending reliable native Managed `--app` startup after repair and reset. Authenticated account launch and recovery passed.
- **Managed default** — NO-GO. ExistingOfficial remains the default. Simultaneous accounts and session-conflict recovery need evidence from a supported environment.
- **Premium synchronization** — NO-GO pending the native gate and independent review.
