# Free ↔ Premium Synchronization Handoff (PR #84)

This document records the RoLauncher Free synchronization completed on PR #84 (`feature/basic-client-customization-free`) and provides the exact handoff for the subsequent RoLauncher Premium synchronization.

## 1. Baseline Revisions

- **Active repository**: `https://github.com/oangsa/RoLauncher` (Free)
- **Active branch & PR**: `feature/basic-client-customization-free` (PR #84)
- **Free starting HEAD**: `27023891b75804c2bd0d1b8206d14e0c3b9a0ab6`
- **Free `origin/dev` base**: `568934f5688cb5e7a4d1348681b3b6e06b2944ae` (includes merged PR #83 Basic FastFlags; PR #84 started cleanly 2 commits ahead, 0 behind)
- **Read-only Premium `dev` reference SHA**: `2303cd8910ac79e228da2e979d28ec8fda3f5ecf` (includes merged Premium PRs #13, #14, #15, #16, #17; never modified)

## 2. PR #84 Client Customization Integration

All PR #84 Basic Client Customization functionality and previously accepted engineering fixes remain intact:

- **Allowlisted cosmetic slots (15)**: Mouse/hover/text/Shift Lock cursors, game font with family mapping (`all_installed` or `selected`), emoji font (`TwemojiMozilla.ttf`), and OGG/MP3 character and death sounds.
- **Safety, previews & packaging**: Supervisor-side format/size/symlink validation, visual cursor/font/emoji previews, Windows MCI MP3 preview playback, `.rocustom.json` import/export, and overlay `.zip` export.
- **Backups & recovery**: Per-version originals backup before first write, durable interrupted-operation recovery markers, external-edit conflict detection, transactional rollback, and cross-version restoration.
- **Roblox Settings organization**: **Settings → Roblox** groups **Graphics**, **Advanced FastFlags**, and **Customization** in one segmented bar. **Customization** shows cursors, fonts, emoji, and sounds first and moves **Packages & defaults** and **Backups** behind a **Packages & backups** toggle.
- **Policy notice**: Cosmetic overrides stay opt-in within allowlisted `content/` paths under owner policy and do not claim immunity from Roblox moderation or anti-cheat enforcement.

## 3. Synchronized Shared GPUI Components

Backported from Premium `dev` (`2303cd8910ac79e228da2e979d28ec8fda3f5ecf`) and adapted without Premium-only dependencies:

- `desktop/src/components/primitives.rs`: Exported `button_surface`, added `Role::Button` / `Role::Group` and `aria_label` metadata, Enter/Space keyboard activation, and `SharedString` + `max_w(px(300.0))` on `IconTooltip`.
- `desktop/src/components/text_input.rs`: Added `Role::TextInput` and `aria_label` metadata.
- `desktop/src/components/menu.rs`: Added `info_tip` trailing contextual help button with hover tooltip and click/keyboard popover backed by `OpenMenu::Info(&'static str, usize)`.
- `desktop/src/lookup_model.rs`: Entity-neutral lookup state supporting search, sorting, pagination (`10 | 25 | 50`), single and multi-select, cross-page selection persistence, disabled-row handling, and `SessionId` / `RequestToken` stale-response rejection (17 unit tests).
- `desktop/src/lookup.rs`: Reusable `lookup_field` and `LookupDialog` (`LookupHost`, `Session`, `Purpose::EditorGame`, Tab focus trap, focus restoration, live snapshot refresh, ARIA roles) adapted to Free's `Account` and `GameProfile` fields.

## 4. Shared UI & Settings Design Contract

Adopted Premium's Settings design contract in [docs/SETTINGS-DESIGN.md](SETTINGS-DESIGN.md):

- **Account management**: Inline **Edit account** row action in `accounts.rs`; searchable/sortable/paginated saved-game `LookupField` + nested `LookupDialog` in `account_editor.rs`; draft-only selection until **Save changes**; manual destination edit detaches saved-game binding cleanly; Escape closes nested lookup before parent editor.
- **Shared Settings pages**: Updated **General**, **Game joining**, **Roblox** (**Graphics**, **Advanced FastFlags**, **Customization**), **Discord**, **Backups**, **Updates**, and **Resources** to lead with common controls, shorten labels/actions, move optional explanations into trailing `info_tip` controls, and keep safety warnings, restart notices, shared-scope notices, and destructive prerequisites visible.
- **Themes & tokens**: All updated pages use existing `AppTheme` and `DensityTokens` across Light and Dark themes with no hardcoded colors.

## 5. Common Functionality & Correctness Fixes

- **FastFlag renderer-conflict guard (`src/fastflags/sync.rs`)**: Rejects writing a renderer flag when an unowned case-insensitive competing renderer key already exists in `ClientAppSettings.json`.
- **Pre-save backup on config switch (`src/engine/fastflags.rs`)**: Captures a `pre_save` backup before replacing an active non-empty synced FastFlag set so previous applied configs stay restorable.
- **Coordinated pre-launch FastFlag sync (`src/engine.rs`, `src/engine/fastflags.rs`)**: Acquires `fastflag_sync_lock` during `submit_launch_with_wait` before `dispatch_lock`; defers dispatch safely with `FASTFLAGS_BUSY_WAIT_ERROR` if FastFlags are mid-save; detects same-version external edits via `inspect_sync_status` and records `FASTFLAGS_LAUNCH_WARNING` without breaking `sync_customization_before_launch`.
- **Optimistic revision & stale saved-game guards (`desktop/src/app/actions.rs`, `desktop/src/state.rs`)**: Tracks `RobloxFastFlagsState.draft_revision` so saves send the loaded draft revision; rejects submitting `AccountEditor` if a selected saved game was removed or edited while the modal was open.
- **FastFlag compatibility copy (`desktop/src/pages/settings_roblox.rs`)**: Reconciled 18-flag `FlagRuntimeStatus` metadata (`VerifiedEffective`, `AllowlistedUnverified`, `DeprecatedOrRemoved`, `IgnoredOnCurrentClient`), removed dead Texture Quality and Windows OpenGL presets, replaced `"Applied"` with honest `"Written to disk"` (`SyncStatusKind::WrittenToDisk`, `runtime_effect_verified: false`), and surfaced `SyncFailed` / `InstallationMismatch` warnings. See [docs/FASTFLAG-LIVE-COMPATIBILITY-REPORT.md](FASTFLAG-LIVE-COMPATIBILITY-REPORT.md).
- **Shared installation resolver & post-launch verification (`src/roblox_install.rs`, `src/platform.rs`, `src/engine.rs`, `src/engine/fastflags.rs`, `src/customization/sync.rs`)**: Added unified HKCU/HKLM `roblox-player` protocol inspection, scoped physical installation keys (`InstallRootKind` + canonical root hash + version GUID) + `active_instance_id`, safe Official-only legacy migration, post-write SHA-256 readback, `platform::player_executable_path(pid)` + `verify_launched_player_version(pid)`, and `InstallationMismatch` surfacing.
- **Native Roblox bootstrapper (`src/bootstrapper/*`, `src/engine/bootstrapper.rs`, `src/platform_image.rs`, `src/api.rs`, `src/main.rs`, `desktop/src/pages/settings_roblox_client.rs`)**: Added GPUI-independent CDN/ZIP bootstrapper, manifest-verified official migration with CDN fallback (`P1-07`), post-deploy config reconciliation & error propagation (`P1-02`), durable promotion/rollback recovery (`P1-04`), two-phase transactional HKCU protocol backup/restore (`P1-05`), `PreparedLaunchTarget` / `PreparedLaunchLease` pins (`P1-06`), and verified cold/supervisor `--protocol-launch` via `POST /v1/bootstrapper/protocol-launch` (`P1-03`). Also set a 4 MiB stack on the Windows `roblox-metadata` WMI worker (`src/platform_discovery.rs`). See [docs/BOOTSTRAPPER-REFERENCE-RESEARCH.md](BOOTSTRAPPER-REFERENCE-RESEARCH.md), [docs/BOOTSTRAPPER-ARCHITECTURE.md](BOOTSTRAPPER-ARCHITECTURE.md), and [docs/BOOTSTRAPPER-ACCEPTANCE-REPORT.md](BOOTSTRAPPER-ACCEPTANCE-REPORT.md).
- **Saved Game lookup & Account Editor cleanup (`src/roblox.rs`, `src/engine/management.rs`, `desktop/src/components/thumbnail.rs`, `desktop/src/dialogs/game_editor.rs`, `desktop/src/dialogs/account_editor.rs`)**: Switched `game_details` to public-first endpoints (optional cookie fallback), raised `ThumbnailCache` connect timeout (`6s -> 15s`) with explicit retry, and removed `"acct-ed-lookup"` from `AccountEditor` while keeping `saved_game_card`.

## 6. Changed Files & Transfer Classification

### Direct-transfer candidates (Free → Premium)

These files contain no Premium-specific features and can be transferred or copied directly into Premium after PR #84 merges into Free `dev`:

- `src/customization/mod.rs`, `catalog.rs`, `validation.rs`, `storage.rs`, `sync.rs`, `package.rs`, `tests.rs` (PR #84 Client Customization core)
- `src/engine/customization.rs` (PR #84 supervisor customization engine)
- `desktop/src/domain/customization.rs` (PR #84 desktop customization DTOs)
- `desktop/src/platform/audio.rs` (PR #84 Windows MCI MP3 preview helper)
- `desktop/src/pages/settings_roblox_customization.rs` (PR #84 Customization UI aligned with `SETTINGS-DESIGN.md`)
- `desktop/src/lookup_model.rs` (entity-neutral lookup model + 17 tests)
- `desktop/src/components/menu.rs` (`info_tip` + shared menus)
- `desktop/src/components/primitives.rs` (`button_surface`, ARIA roles, keyboard activation, `IconTooltip`)
- `desktop/src/components/text_input.rs` (`Role::TextInput`, `aria_label`)
- `src/roblox_install.rs` (shared protocol-aware Roblox installation resolver for `fastflags` and `customization`)
- `src/fastflags/catalog.rs`, `src/fastflags/sync.rs`, `src/fastflags/validation.rs`, `src/fastflags/tests.rs` (reconciled `FlagRuntimeStatus`, SHA-256 readback, `WrittenToDisk` / `SyncFailed` / `InstallationMismatch`, renderer-conflict guard)
- `src/customization/sync.rs` (`CustomizationSyncStatusKind::InstallationMismatch` using `roblox_install`)
- `desktop/src/components/thumbnail.rs` (`15s` connect timeout + `clear_failed` retry for `tr.rbxcdn.com`)
- `docs/SETTINGS-DESIGN.md`, `docs/CUSTOMIZATION-PREMIUM-INTEGRATION.md`, `docs/CUSTOMIZATION-REFERENCE-RESEARCH.md`, `docs/FASTFLAG-LIVE-COMPATIBILITY-REPORT.md`

### Reconcile with Premium extensions (merge carefully)

These files are shared with Premium-only features (Product Lab, Workspaces, Performance Profiles, Window Manager, FastFlag Preset Library, Named Custom Profiles) and must be merged rather than overwritten:

- `src/model.rs`, `src/store.rs`, `src/api.rs`, `src/api/compat_tests.rs` (add `Database.customization` and `/v1/settings/customization*` routes alongside Premium models/routes)
- `src/engine.rs`, `src/engine/fastflags.rs`, `src/engine/close_tests.rs`, `src/engine/lifecycle_tests.rs` (retain Premium launch/profile hooks alongside `sync_customization_before_launch` and Free's v2.0.4 exit-reconciliation fixes)
- `desktop/src/main.rs`, `desktop/src/state.rs`, `desktop/src/api.rs`, `desktop/src/app/mod.rs`, `desktop/src/app/actions.rs` (wire Customization state/actions and `RobloxSection::Customization` without removing Premium tabs or modals)
- `desktop/src/lookup.rs` (keep Premium's additional `Purpose` variants, e.g., Workspace/Performance account pickers, while keeping `EditorGame` and shared dialog behavior aligned)
- `desktop/src/dialogs/account_editor.rs`, `desktop/src/dialogs/game_editor.rs` (keep Premium's Performance Profile / Workspace selectors alongside the shared Saved Game `LookupField`; `"acct-ed-lookup"` removed in Free)
- `desktop/src/pages/accounts.rs` (keep Premium account columns/badges alongside Free's v2.0.4 lifecycle waiting labels and inline **Edit account**)
- `desktop/src/pages/resources.rs` (shared header/help/sort polish; reconcile with any Premium telemetry extensions)
- `desktop/src/pages/settings_roblox.rs` (add **Customization** as a section alongside Premium's **Presets** and **Advanced** FastFlag Preset Library)
- `desktop/src/pages/settings_general.rs`, `settings_joining.rs`, `settings_discord.rs`, `settings_backups.rs`, `settings_updates.rs` (reconcile Free update repo `oangsa/RoLauncher` and Premium's edition/update differences)
- `desktop/src/smoke.rs`, `src/desktop.rs` (add Customization smoke + `PrintWindow` screenshot helper + Step 10 Lookup/Help checks alongside Premium smoke cases)
- `CHANGELOG.md`, `desktop/CHANGELOG.txt`, `docs/RELEASE-2.1.0.md` (Free release notes only; do not overwrite Premium release history)

## 7. Reusable Modules & Interfaces

- **Lookup subsystem**: `desktop/src/lookup_model.rs` (`LookupModel`, `LookupRow`, `LookupColumn`, `SelectionMode`, `SessionId`, `RequestToken`, `PageView`) and `desktop/src/lookup.rs` (`lookup_field`, `LookupHost`, `open_editor_game`, `refresh_active_session`, `dismiss`, `reset`, `render`).
- **Contextual help & primitives**: `menu::info_tip`, `primitives::button_surface`, `primitives::icon_button`.
- **Customization & FastFlag cores**: `src/roblox_install.rs` (shared protocol-aware installation resolver), `src/customization/*` (allowlisted `content/` ownership, zero overlap with `ClientSettings/`), and `src/fastflags/*` (18-flag allowlist with `FlagRuntimeStatus`, exclusive `ClientSettings\ClientAppSettings.json` ownership). See [docs/CUSTOMIZATION-PREMIUM-INTEGRATION.md](CUSTOMIZATION-PREMIUM-INTEGRATION.md), [docs/FASTFLAG-PREMIUM-INTEGRATION.md](FASTFLAG-PREMIUM-INTEGRATION.md), and [docs/FASTFLAG-LIVE-COMPATIBILITY-REPORT.md](FASTFLAG-LIVE-COMPATIBILITY-REPORT.md).

## 8. API & Database Compatibility

- **Database**: 100% backward-compatible (`#[serde(default)]` on all new fields). `SavedFastFlags::applied_installations`, `SavedFastFlags::last_applied_installation_id`, `AppliedVersionState` (`install_root_kind`, `versions_root`, `instance_token`), `SavedBootstrapperConfig::pending_protocol_operation`, and v2 exact `ProtocolKeyBackup` deserialize cleanly alongside v2.0.x databases; legacy bare-version FastFlag/original records migrate strictly for `Official` roots.
- **HTTP API**: Existing routes, bearer auth, loopback binding, and secret redaction are preserved. Additive changes: `RobloxInstallationView` gains `#[serde(default)]` `install_root_kind` and `active_installation_id`, and `POST /v1/bootstrapper/protocol-launch` accepts authenticated loopback `--protocol-launch` handoffs (`supervisor-port.txt`) without leaking URIs or tickets.

## 9. Dependency Changes

- Root `Cargo.toml` / `Cargo.lock` added `crc32fast = "1.5"` and `flate2 = { version = "1.1", default-features = false, features = ["rust_backend"] }` for the native pure-Rust ZIP extractor (both already present in the workspace lockfile; 0 external crate downloads; `desktop/Cargo.toml` unchanged).

## 10. Regression Tests to Synchronize

- `src/roblox_install.rs`: `parses_official_and_external_bootstrapper_protocol_commands`, `detects_protocol_mismatch_and_prefers_protocol_version_when_installed`
- `src/fastflags/tests.rs`: `sync_refuses_a_renderer_conflict_with_an_unowned_file_entry`, `reconciled_catalog_and_status_distinguish_written_from_verified_and_surface_errors`
- `src/customization/sync.rs`: `customization_status_surfaces_protocol_target_mismatch`
- `src/roblox.rs`: `public_game_details_succeeds_without_cookie_and_handles_missing_icon`, `game_details_falls_back_to_authenticated_endpoint_when_public_unavailable`
- `desktop/src/components/thumbnail.rs`: `validates_only_https_roblox_thumbnail_hosts`, `clear_failed_allows_explicit_retry`, `live_rbxcdn_thumbnail_downloads_and_decodes` (`--ignored`)
- `src/engine/fastflags.rs`: `fastflag_profile_switch_keeps_the_previous_applied_configuration_restorable`, `live_roblox_fastflag_deployment_vulkan_and_clean_reset` (`--ignored`)
- `src/engine.rs`: `fastflags_busy_defers_dispatch_and_releases_the_launch_reservation`, `fastflags_configuration_lock_stays_held_through_dispatch`, `fastflags_same_version_external_edit_is_reported_at_dispatch`
- `src/customization/tests.rs`, `src/engine/customization.rs`, `src/api/compat_tests.rs`: full PR #84 validation, originals backup, recovery, cross-version restoration, and authenticated API suite
- `desktop/src/lookup_model.rs`: 17 unit tests covering search, sort, pagination, single/multi selection, disabled rows, duplicate labels, and stale-response rejection
- `desktop/src/smoke.rs` & `src/desktop.rs`: Step 10 nested `LookupDialog` + manual-detach + `info_tip` checks, plus all 4 GPUI smoke tests (`desktop_bootstrap_pipe_*`, `desktop_fastflags_smoke_*`, `desktop_customization_smoke_*`, `desktop_bootstrapper_smoke_*`)
- `src/bootstrapper/tests.rs`: `failure_injection_promotion_state_save_rollback_and_restart_recovery` (`P1-04`), `protocol_registry_exact_backup_partial_failure_and_external_preservation` (`P1-05`), `official_migration_verifies_manifest_and_falls_back_to_cdn_on_tampering_or_missing_archives` (`P1-07`)
- `src/engine/bootstrapper.rs`: `p1_01_shared_version_guid_installation_identity_switching_migration_and_isolation`, `p1_02_repair_and_reinstall_redeploy_active_config_and_propagate_failures`, `p1_03_protocol_launch_respects_mode_verifies_target_syncs_config_and_guards_secrets`, `p1_05_engine_protocol_registration_db_failures_external_changes_and_restart_recovery`, `p1_06_prepared_launch_target_pins_revalidates_mode_switches_updates_and_multi_account`, and `live_windows_bootstrapper_cdn_migration_transitions_and_active_config_repair` (`--ignored`)
- `src/api/compat_tests.rs`: `protocol_launch_api_requires_auth_rejects_origins_and_redacts_uri` (`P1-03`)

## 11. Intentional Free / Premium Differences

Free preserves strict freemium boundaries and does **not** include:

- Product Lab shell chrome, Workspace Presets V2, Advanced Window Manager, Performance Profiles, Optimization Lab, Premium FastFlag Preset Library, Named Custom FastFlag Profiles, or Premium HWID/auth/licensing/entitlement infrastructure.
- Free retains all 8 direct Basic Graphics presets, full 18-flag allowlist editor, unlimited accounts, Free official update channel (`oangsa/RoLauncher`), and Free's v2.0.4 process-exit lifecycle reconciliation.

## 12. Licensing & Provenance

- **Repository licenses**: Both `oangsa/RoLauncher` (Free) and `oangsa/RoLauncher-Premium` (Premium `dev` at `2303cd8910ac79e228da2e979d28ec8fda3f5ecf`) are licensed under `GPL-3.0-only`. Neither repository's license was modified.
- **Authorship**: Synchronized shared code from Premium `dev` (PRs #13–#17) and Free PR #84 is solely authored by repository owner `oangsa` (`Suthang Sukrueangkun`), establishing transfer rights into public `GPL-3.0-only` Free.
- **Third-party references**: Community bootstrapper projects referenced during earlier FastFlag/Customization research (Bloxstrap/Corestrap MIT, Fishstrap MIT, Froststrap MPL-2.0) were used as research references only; no third-party source code was copied.
- **Unresolved proprietary-distribution note**: As recorded in Premium's `PREMIUM_LICENSING_READINESS.md`, any future non-GPL proprietary distribution of RoLauncher Premium requires explicit sole-copyright verification and owner relicensing/dual-licensing before distributing `GPL-3.0-only` Free modules (`src/fastflags/*`, `src/customization/*`, shared `desktop/src/*`).

## 13. Verification Results

Executed on Windows (`x86_64-pc-windows-msvc`) against the synchronized PR #84 worktree:

| Check | Result | Details |
| --- | --- | --- |
| `cargo fmt --check` | Pass | Zero formatting diffs |
| `cargo test --workspace --locked` | Pass | `rolauncher` lib: 411 passed, 0 failed (16 ignored); `windows-device-identity`: 49 passed; `rolauncher-desktop`: 41 passed, 0 failed (1 ignored) |
| `cargo clippy --workspace --all-targets --locked` | Local note | 0 errors/warnings in modified files; 1 pre-existing `needless_range_loop` warning at `src/engine/lifecycle_tests.rs:6886` under Rust `1.100.1` (`cargo clippy --workspace --locked -- -D warnings` passes 0 warnings) |
| `cargo clippy -p rolauncher-desktop --features ui-smoke --all-targets --locked` | Pass | 0 errors, 0 warnings |
| `cargo build --workspace --locked` | Pass | Full Windows workspace debug build (`RoLauncher.exe` + `rolauncher-desktop.exe`) |
| `scripts/build-desktop.ps1 -Smoke -Debug -OutputDirectory target\ui-smoke` | Pass | Built smoke binary and generated locked license inventory (`dependencies.json`) |
| `desktop_bootstrap_pipe_connects_to_real_rust_api_and_exits` (`--ignored`) | Pass | Real Rust supervisor + GPUI bootstrap pipe (15.93s) |
| `desktop_fastflags_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + isolated Roblox install FastFlags flow (23.38s) |
| `desktop_customization_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + cursor/font/MP3 customization, previews, backup/restore, clean original restoration (2.39s) |
| `desktop_bootstrapper_smoke_connects_to_real_rust_api_and_isolated_install` (`--ignored`) | Pass | Real Rust API + Settings → Roblox → Client, Managed mode switch, unified target, cache clear, exit (15.95s) |
| `windows_pins_exited_parent_and_verifies_trackerless_direct_child` (`--ignored`) | Pass | Native Windows WMI exited-parent & trackerless direct-child handoff verification (1.14s) |
| `live_windows_bootstrapper_cdn_migration_transitions_and_active_config_repair` (`--ignored`) | Pass | Live `0.749.0.7491426` CDN install, `WinVerifyTrust`, manifest migration, same-GUID transitions, repair with active Vulkan/Customization, and reset (65.77s) |
| `live_windows_bootstrapper_install_vulkan_customization_and_repair` (`--ignored`) | Baseline / upgraded | Initial PR #84 live `--app` pass (85.10s) confirmed Vulkan FastFlag + stock D3D11 logs; upgraded for active-config repair and paused locally while user Roblox session was active |
| `live_roblox_fastflag_deployment_vulkan_and_clean_reset` (`--ignored`) | Pass | Live `RobloxPlayerBeta.exe` `0.749.0.7491426`: `Engine::save_fastflags` switched to `Vulkan Device` and `Engine::reset_fastflags` restored `D3D11 Adapter` (28.40s) |
| `cargo metadata --locked --offline --filter-platform x86_64-pc-windows-msvc` | Pass | 395 locked packages verified; zero dependency changes |
| Premium leakage scan | Pass | Zero references to Premium-only modules/symbols in Free code |

## 14. Known Limitations

- **Host tool gaps**: Python, `cargo-audit`, `cargo-deny`, and `gitleaks` are not installed on this Windows host (`python.exe` resolves only to the Microsoft Store stub). The full GPUI smoke suite was executed via a local loopback HTTP/1.1 harness mirroring `scripts/test-ui-smoke.py`; Python governance scripts (`scripts/test-versioning.py`, `scripts/test-security.py`, `scripts/security-inventory.py`) and external advisory/secret scanners remain verified by repository CI.
- **Cross-target offline metadata**: Only `x86_64-pc-windows-msvc` crates are cached locally, so offline `--filter-platform x86_64-pc-windows-gnu` metadata requires CI or online crate cache.
- **Global Roblox installation scope**: Both `ClientAppSettings.json` and allowlisted `content/` overrides apply per installed `version-*` directory across newly launched Roblox clients; running clients are never force-closed.

## 15. UI Screenshots

Comparable dark/light captures committed under `docs/sync-evidence/` for zero-manual-transfer review:

- Accounts & Account Editor: [accounts.jpg](sync-evidence/accounts.jpg), [account-editor.jpg](sync-evidence/account-editor.jpg), [lookup-saved-game.jpg](sync-evidence/lookup-saved-game.jpg)
- Resources: [resources.jpg](sync-evidence/resources.jpg)
- Settings (General with live help popover, Game joining, Discord, Backups, Updates): [settings-general-help.jpg](sync-evidence/settings-general-help.jpg), [settings-joining.jpg](sync-evidence/settings-joining.jpg), [settings-discord.jpg](sync-evidence/settings-discord.jpg), [settings-backups.jpg](sync-evidence/settings-backups.jpg), [settings-updates.jpg](sync-evidence/settings-updates.jpg)
- Settings → Roblox (Dark & Light Graphics, Advanced FastFlags, Real-engine Customization previews): [settings-roblox-graphics.jpg](sync-evidence/settings-roblox-graphics.jpg), [settings-roblox-graphics-light.jpg](sync-evidence/settings-roblox-graphics-light.jpg), [settings-roblox-advanced.jpg](sync-evidence/settings-roblox-advanced.jpg), [settings-roblox-customization-cursor.jpg](sync-evidence/settings-roblox-customization-cursor.jpg), [settings-roblox-customization-fonts.jpg](sync-evidence/settings-roblox-customization-fonts.jpg), [settings-roblox-customization-sounds.jpg](sync-evidence/settings-roblox-customization-sounds.jpg)

## 16. Instructions for Subsequent Premium Synchronization

**NO-GO for synchronization.** Managed startup after repair and reset and native browser acceptance remain open. Preserve ExistingOfficial as the default and keep browser registration separate from installation mode. See the [launch reliability report](LAUNCH-RELIABILITY-REPORT.md).

Reconcile the Managed installation reservation, cancellation, and configuration failure policy with Premium's existing Supervisor before transferring the bootstrapper. Keep the account generation and durable tracker paths authoritative for Desktop, Discord, and Auto Rejoin. See the [launch reliability report](LAUNCH-RELIABILITY-REPORT.md) for verification and open live gates.

Perform the Premium synchronization entirely through git after PR #84 is merged into Free `dev` (no manual file transfers required):

1. Start from a clean worktree on the latest `RoLauncher-Premium` `dev` branch and create a dedicated synchronization branch.
2. Fetch `https://github.com/oangsa/RoLauncher` (`dev` branch) as a read-only remote or read-only clone and record the merged PR #84 commit SHA.
3. Transfer the **Direct-transfer candidates** from Section 6 (`src/roblox_install.rs`, `src/customization/*`, `src/engine/customization.rs`, `desktop/src/domain/customization.rs`, `desktop/src/platform/audio.rs`, `desktop/src/pages/settings_roblox_customization.rs`, `desktop/src/components/thumbnail.rs`, and `src/fastflags/*` updates).
4. Reconcile the **Reconcile with Premium extensions** files from Section 6:
   - Wire `Database.customization`, `/v1/settings/customization*`, and `sync_customization_before_launch` into Premium's supervisor `Engine` while preserving Premium launch profiles, Workspaces, and Performance hooks.
   - Add **Customization** as a section inside Premium's **Settings → Roblox** (`Presets | Advanced | Customization`) while keeping Premium's FastFlag Preset Library and Named Custom Profiles intact.
   - Bring over Free's v2.0.4 process-exit lifecycle improvements (`src/engine/connectivity.rs`, `src/engine/inspection.rs`, `AccountLifecycleView`) if not yet present in Premium.
5. Synchronize all regression tests in Section 10 and run Premium's full Rust, GPUI smoke (including `desktop_customization_smoke`), formatting, clippy, and licensing/security checks.
6. Verify that no Free-only branding, Free update URLs (`oangsa/RoLauncher`), or missing Premium features were regressed.
