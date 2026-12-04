# Client Customization Core — Premium Integration Contract

## 1. Reusable Architecture

Basic Client Customization in RoLauncher Free is split into three decoupled layers so **RoLauncher Premium** can reuse the core and API/UI contracts without duplicating validation, storage, backup, or synchronization logic:

1. **GPUI- and Engine-Independent Core (`src/customization/`)**:
   - `src/customization/mod.rs`: Public re-exports.
   - `src/customization/catalog.rs`: Compiled 15-slot allowlist (`CUSTOMIZATION_CATALOG`), `AssetCategory`, `SlotFormat`, `SlotDefinition`, `SlotCatalogView`, `lookup_slot`, `catalog_views`, `is_allowed_roblox_rel_path`.
   - `src/customization/validation.rs`: `validate_asset_file`, `validate_asset_bytes`, `decode_and_verify_png`, `AssetPreviewMeta`, `FontColorFormat`, `ValidatedAsset`, `is_reparse_or_symlink`, `is_safe_storage_basename`.
   - `src/customization/storage.rs`: `SavedCustomization`, `ManagedAssetRecord`, `FontMappingConfig`, `FontMappingMode`, `AppliedVersionState`, `AppliedFileOwnership`, `validate_saved_customization`, `AssetStore`, `OriginalsStore`, `CustomizationBackupStore`, `PendingSyncMarker`.
   - `src/customization/sync.rs`: `discover_installed_font_families`, `read_default_cursor_preview`, `collect_candidate_paths`, `CustomizationRollback`, `synchronize_customization`, `inspect_customization_status`, `CustomizationConflictPolicy`, `CustomizationSyncStatusKind`, `CustomizationSyncError`.
   - `src/customization/package.rs`: `export_rolauncher_package`, `import_rolauncher_package`, `export_overlay_zip`, `RoCustomPackage`, `ImportedPackageDraft`.
2. **Supervisor Engine & HTTP API (`src/engine/customization.rs`, `src/api.rs`, `src/model.rs`, `src/store.rs`)**:
   - `Database.customization: SavedCustomization` (`#[serde(default)]`).
   - `Engine` methods: `customization_view`, `import_customization_asset`, `read_customization_asset_bytes`, `read_default_cursor_preview_bytes`, `save_customization`, `reset_customization`, `create_customization_backup`, `restore_customization_backup`, `export_customization_package`, `import_customization_package`, `sync_customization_before_launch`.
   - Authenticated loopback routes (`/v1/settings/customization*`).
3. **GPUI Desktop Layer (`desktop/src/domain/customization.rs`, `desktop/src/platform/audio.rs`, `desktop/src/pages/settings_roblox_customization.rs`, `desktop/src/api.rs`)**:
   - Pure DTOs, Win32 MCI MP3 preview player, and Settings → Roblox → Customization UI.

### Dependencies

Zero new Cargo crates were added. Image, font, audio, and STORE ZIP handling reuse `png` (`0.17`), `image` (`0.25` in desktop), and pure-Rust parsers.

---

## 2. Persistence & Package Schemas

### `SavedCustomization` (`Database.customization`)

```json
{
  "sync_enabled": false,
  "slots": {},
  "font_mapping": { "mode": "all_installed", "selected_families": [] },
  "revision": 0,
  "applied_versions": {},
  "last_applied_version": null,
  "last_applied_at": null
}
```

### Asset Storage & Originals

- **Managed Blobs**: `<data_dir>/customization/assets/<sha256>.<ext>` (SHA-256 verified on read; pruned when unreferenced by active config or backups).
- **Originals Backup**: `<data_dir>/customization/originals/<version_guid>/{manifest.json,files/...}` (captured once per `(version_guid, rel_path)` before first modification).
- **Config Backups**: `<data_dir>/customization-backups/*.custbackup.json` (`schema: 1`, max 20 retained).
- **Export Packages**: `.rocustom.json` (`schema: 1`, portable base64 + SHA-256 verified on import) and `.zip` (standard Roblox `content/` overlay).

### HTTP Endpoints

- `GET /v1/settings/customization` → `CustomizationView`
- `PUT /v1/settings/customization` → `SaveCustomizationRequest` → `CustomizationView`
- `POST /v1/settings/customization/import-asset` → `ImportAssetRequest` → `ImportAssetResponse`
- `GET /v1/settings/customization/assets/{file}` → Verified asset bytes
- `GET /v1/settings/customization/default-preview/{slot}` → Default cursor PNG bytes (`204` if unavailable)
- `POST /v1/settings/customization/reset` → `CustomizationView`
- `POST /v1/settings/customization/backups` → `CustomizationView`
- `POST /v1/settings/customization/backups/{name}/restore` → `CustomizationView`
- `POST /v1/settings/customization/export` → `ExportPackageRequest`
- `POST /v1/settings/customization/import-package` → `ImportPackageRequest` → `ImportPackageResponse`

---

## 3. Premium Extension Seams & FastFlag Coordination

- **Multiple Saved Customization Profiles**: Store named `(BTreeMap<String, ManagedAssetRecord>, FontMappingConfig)` profiles in Premium's `Database`, referencing content-addressed blobs in `AssetStore` without duplicating files on disk.
- **Combined FastFlag + Customization Profiles**: `src/fastflags/` exclusively owns `ClientSettings\ClientAppSettings.json`, while `src/customization/` exclusively owns allowlisted `content/` paths (`is_allowed_roblox_rel_path` rejects `ClientSettings/*`). Premium can activate both sequentially using `fastflag_sync_lock` and `customization_sync_lock` with zero conflicting writes.
- **Per-Game / Workspace Activation & History**: Project the selected profile into `SavedCustomization` and call `synchronize_customization` with `CustomizationConflictPolicy::RequireClean`.

### Global Installation Scope Constraint

Roblox Player reads `Versions\version-*\content\` from a shared installation directory across all accounts running from that `version-*` folder. Profile switching affects subsequent client launches only; simultaneous per-account asset isolation within a single Windows installation is not supported without prohibited client modification.

---

## 4. Licensing Obligations

RoLauncher Free is licensed under `GPL-3.0-only`. Proprietary RoLauncher Premium builds must not incorporate `GPL-3.0-only` source files from `src/customization/*` unless the repository owner holds sole copyright (or valid contributor assignments) for those files and explicitly dual-licenses or relics them for Premium use.
