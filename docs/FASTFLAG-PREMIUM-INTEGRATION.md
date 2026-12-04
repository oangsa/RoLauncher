# FastFlag Core — Premium Integration Contract

## 1. Reusable Architecture

The Basic FastFlag feature in RoLauncher Free is split into three decoupled layers so **RoLauncher Premium** can synchronize the pure FastFlag core and HTTP/UI contracts without duplicating validation, allowlist, preset, or synchronization logic:

1. **GPUI- and Engine-Independent Core (`src/fastflags/`)**:
   - `src/fastflags/mod.rs`: Public re-exports.
   - `src/fastflags/catalog.rs`: Compiled 18-flag allowlist (`ALLOWLIST_CATALOG`), `CatalogEntry`, `CatalogEntryView`, `FlagCategory`, `FlagValueType`, `CompatibilitySource`, `lookup_flag`, `lookup_case_insensitive`.
   - `src/fastflags/validation.rs`: `validate_json_strict`, `validate_flags_strict`, `inspect_import_json`, `validate_cross_flag_rules`, `format_flags_json`, `ValidationCode`, `ValidationIssue`, `ImportInspection`.
   - `src/fastflags/presets.rs`: `GraphicsPresets`, `GraphicsPresetPatch`, `apply_preset_patch`, and typed preset enums (`MsaaPreset`, `TextureQualityPreset`, `RendererPreset`, `DpiScalingPreset`, `FullscreenPreset`, `FrmQualityPreset`, `MeshDetailPreset`, `GrassPreset`).
   - `src/fastflags/sync.rs`: `SavedFastFlags`, `validate_saved_fastflags`, `discover_default_installations`, `discover_installations_in`, `read_registry_player_version`, `synchronize_client_settings`, `restore_raw_disk_snapshot`, `inspect_sync_status`, `FastFlagBackupStore`, `ConflictPolicy`, `SyncStatusKind`, `FastFlagSyncStatus`, `SyncError`, `sha256_hex`.
2. **Supervisor Engine & HTTP API (`src/engine/fastflags.rs`, `src/api.rs`, `src/model.rs`, `src/store.rs`)**:
   - `Database.fastflags: SavedFastFlags` (backward-compatible `#[serde(default)]`).
   - `Engine` methods: `fastflags_view`, `validate_fastflags_input`, `save_fastflags`, `reset_fastflags`, `import_external_fastflags`, `create_fastflag_backup`, `restore_fastflag_backup`, `sync_fastflags_before_launch`.
   - Authenticated loopback routes (`/v1/settings/fastflags*`).
3. **GPUI Desktop Layer (`desktop/src/domain/fastflags.rs`, `desktop/src/pages/settings_roblox.rs`, `desktop/src/api.rs`)**:
   - Pure DTOs & preset projections (`GraphicsPresetsView`, `apply_*_preset`) and the `NavTab::Roblox` settings page.

### Dependencies

Zero new third-party crates were added. Windows registry discovery uses the existing `windows-sys` (`0.61`) crate with the `Win32_System_Registry` feature enabled in `Cargo.toml`.

---

## 2. Persistence & HTTP Contracts

### `SavedFastFlags` (`Database.fastflags`)

```json
{
  "sync_enabled": false,
  "flags": {},
  "revision": 0,
  "last_applied_version": null,
  "last_applied_sha256": null,
  "managed_keys_on_disk": [],
  "last_applied_at": null
}
```

### Backup Record (`<data_dir>/fastflag-backups/*.ffbackup.json`, `schema: 1`)

Stores `name`, `created_at`, `reason` (`manual`, `pre_first_apply`, `pre_external_overwrite`, `pre_malformed_replace`, `pre_reset`, `pre_restore`), `rolauncher_flags`, `sync_enabled`, `disk_version`, and optional `disk_raw_base64` (exact prior `ClientAppSettings.json` bytes).

### HTTP Endpoints

- `GET /v1/settings/fastflags` → `FastFlagsView`
- `PUT /v1/settings/fastflags` → `SaveFastFlagsRequest { sync_enabled, flags, expected_revision, conflict_policy }` → `FastFlagsView`
- `POST /v1/settings/fastflags/validate` → `FastFlagsValidateRequest { json }` → `ImportValidationResponse`
- `POST /v1/settings/fastflags/reset` → `FastFlagsView`
- `POST /v1/settings/fastflags/import-external` → `ImportValidationResponse`
- `POST /v1/settings/fastflags/backups` → `FastFlagsView`
- `POST /v1/settings/fastflags/backups/{name}/restore` → `FastFlagsView`

---

## 3. Premium Extension Seams

- **Multiple Saved FastFlag Profiles**: Store named `BTreeMap<String, String>` profiles in Premium's `Database` and validate each profile with `validate_flags_strict` before saving or switching.
- **Per-Game / Workspace Activation**: Before launching a profile or Workspace target, project the selected profile into `SavedFastFlags` and call `synchronize_client_settings` using `ConflictPolicy::RequireClean` (or `BackupAndMerge` when configured).
- **History & Diffing**: Compare `BTreeMap<String, String>` snapshots across `FastFlagBackupRecord` entries or saved profiles without modifying `src/fastflags/`.

### Global `ClientAppSettings.json` Constraint

Roblox Player reads `Versions\version-*\ClientSettings\ClientAppSettings.json` once at process startup and shares that file across all instances running from that `version-*` directory. Switching profiles before launch affects subsequent client startups only; true simultaneous per-account or per-instance isolation within a single `version-*` installation is not supported without prohibited client modification.

---

## 4. Required Tests & Licensing Obligations

- **Tests to Sync**: `src/fastflags/tests.rs` (unit tests for SHA-256, allowlist, JSON limits, duplicates, presets, cross-flag rules, discovery, safe sync, rollback) and `fastflags_api_persists_validates_detects_running_clients_and_restores_backups` in `src/api/compat_tests.rs`.
- **Licensing Note**: RoLauncher Free is licensed under `GPL-3.0-only`. Proprietary RoLauncher Premium builds must not copy `GPL-3.0-only` code unless the repository owner holds sole copyright (or valid contributor assignments) for the clean-room `src/fastflags/*` files and dual-licenses or relics them for Premium use.
