# FastFlag Reference Research and Roblox Compatibility Analysis

## 1. Inspected Repositories and Sources

| Project | URL | Inspected Commit / Version | License | Role |
| --- | --- | --- | --- | --- |
| **Bloxstrap** | https://github.com/bloxstraplabs/bloxstrap | `78cfa389adc673e2d965a3da949f18448a299c54` (`main`) | MIT | Primary reference |
| **Froststrap** | https://github.com/Froststrap/Froststrap | `a313fa98d4405ae5bd46049a7245f91755c4bb40` (`main`) | MPL-2.0 | Primary reference |
| **Froststrap/config** | https://github.com/Froststrap/config | `8257f68ed23cf83862bce6a7586f87d2d1090577` | Unlicensed (no `LICENSE` file) | Remote allowlist schema reference |
| **Fishstrap** | https://github.com/fishstrap/fishstrap | `a14279a010751983456f2cf764a6d4c8c70445f1` (`main`) | MIT | Secondary reference |
| **Horizon Lite / Optimizer** | https://horizonclient.dev/free, https://horizonclient.dev/roblox-optimizer | `HorizonLite.exe` v0.1.0 | Proprietary | UX / freemium product reference only |
| **RoLauncher Prototype** | `origin/codex/basic-fastflags-free` | `bbb48e46e2f6a26d300bc82d2b693b19110f14b9` | GPL-3.0-only | Replaced unreferenced 7-flag UI draft |

### Inspected Source Files

- **Bloxstrap**: `LICENSE`, `Bloxstrap/FastFlagManager.cs`, `Bloxstrap/JsonManager.cs`, `Bloxstrap/Bootstrapper.cs`, `Bloxstrap/Paths.cs`, `Bloxstrap/Models/FastFlag.cs`, `Bloxstrap/Enums/FlagPresets/{MSAAMode,TextureQuality}.cs`, `Bloxstrap/UI/ViewModels/Settings/FastFlagsViewModel.cs`, `Bloxstrap/UI/Elements/Settings/Pages/{FastFlagsPage.xaml,FastFlagEditorPage.xaml,FastFlagEditorPage.xaml.cs}`, `Bloxstrap/UI/Elements/Dialogs/AddFastFlagDialog.xaml.cs`.
- **Froststrap**: `LICENSE`, `Froststrap/{FastFlagManager,JsonManager,RemoteData,Bootstrapper}.cs`, `Froststrap/Models/APIs/Config/RemoteDataBase.cs`, `Froststrap/Mods/ModEngine.cs`, `Froststrap/Bootstrapping/VersionResolver.cs`, `Froststrap/Clients/Layouts/{WindowsPlayerLayout,ClientLayoutBase}.cs`, `Froststrap/Clients/Contracts/ISettingsSync.cs`, `Froststrap/Clients/Runtimes/RobloxClient.cs`, `Froststrap/Froststrap.Core/Enums/FlagPresets/{FrmQualityLevel,MSAAMode,RenderingMode,TextureQuality}.cs`, `Froststrap/UI/ViewModels/Settings/{FastFlagsViewModel,FastFlags/FastFlagEditorViewModel}.cs`, `Froststrap/UI/Elements/Settings/Pages/{FastFlagsPage.axaml,FastFlags/FastFlagEditor.axaml.cs}`; `Froststrap/config/Data.json`.
- **Fishstrap**: `LICENSE`, `LICENSE.Bloxstrap`, `Bloxstrap/FastFlagManager.cs`, `Bloxstrap/Enums/FlagPresets/RenderingMode.cs`, `Bloxstrap/UI/ViewModels/Settings/FastFlagsViewModel.cs`, `Bloxstrap/UI/Elements/Settings/Pages/{FastFlagsPage.xaml,FastFlagEditorPage.xaml.cs}`.

---

## 2. Reference Architecture Comparison

| Capability | Bloxstrap (MIT) | Froststrap (MPL-2.0) | Fishstrap (MIT) | RoLauncher Free (GPL-3.0-only) |
| --- | --- | --- | --- | --- |
| **Application Mechanism** | Writes `ClientSettings\ClientAppSettings.json` in `Versions\version-*` | Writes `ClientSettings\ClientAppSettings.json` via `ModEngine` / `ISettingsSync` | Writes `ClientSettings\ClientAppSettings.json` in `Versions\version-*` | Opt-in atomic write to active `Versions\version-*\ClientSettings\ClientAppSettings.json` |
| **Allowlist Enforcement** | Studio-gated editor; no full Player allowlist enforcement | Base64-encoded allowlist in `Froststrap/config/Data.json` | Historical preset list + editor | Compiled 18-flag Player allowlist (`src/fastflags/catalog.rs`) |
| **Installation Discovery** | Bootstrapper-managed path | `HKCU` registry + `Versions` directory layout | Bootstrapper-managed path | `HKCU` registry hint + newest `RobloxPlayerBeta.exe` mtime fallback; rejects symlinks/reparse points |
| **Unrelated Keys & Backups** | Overwrites `ClientAppSettings.json` from manager dictionary | Overwrites `ClientAppSettings.json` from manager dictionary | Overwrites + injects non-allowlisted static marker flag | Preserves unrelated keys; captures SHA-256 + pre-apply/external/malformed/reset/manual backups |
| **External Edit / Malformed JSON** | Overwrites or fails load | Overwrites | Overwrites | Detects external hash drift (`RequireClean` vs `BackupAndMerge`) and malformed JSON (`BackupAndReplace`) |
| **Existing Prototype (`bbb48e46`)** | — | — | — | Replaced: only held 7 flags in `desktop/src/domain/fastflags.rs` with no core, sync, or API |

---

## 3. Roblox Player FastFlag Compatibility Tiers

1. **Tier 1 — Officially Documented Allowlist** (`https://devforum.roblox.com/t/allowlist-for-local-client-configuration-via-fast-flags/3966569`, 2025-09-29 / updated 2025-10-16):
   Roblox Player restricts local `ClientAppSettings.json` overrides to 18 allowlisted flags:
   - **Geometry**: `DFIntCSGLevelOfDetailSwitchingDistance`, `DFIntCSGLevelOfDetailSwitchingDistanceL12`, `DFIntCSGLevelOfDetailSwitchingDistanceL23`, `DFIntCSGLevelOfDetailSwitchingDistanceL34`.
   - **Rendering**: `FFlagHandleAltEnterFullscreenManually`, `DFFlagTextureQualityOverrideEnabled`, `DFIntTextureQualityOverride` (`0..=3`), `FIntDebugForceMSAASamples` (`0, 1, 2, 4`), `DFFlagDisableDPIScale`, `FFlagDebugGraphicsPreferD3D11`, `FFlagDebugGraphicsPreferVulkan`, `FFlagDebugGraphicsPreferOpenGL`, `DFIntDebugFRMQualityLevelOverride` (`1..=21`), `FIntFRMMinGrassDistance`, `FIntFRMMaxGrassDistance`, `FFlagDebugSkyGray`, `DFFlagDebugPauseVoxelizer`.
   - **User Interface**: `FIntGrassMovementReducedMotionFactor`.
2. **Tier 2 — Observed in Reference Implementations**:
   Froststrap's `Froststrap/config/Data.json` Base64 allowlist matches the exact same 18 Roblox Player flags.
3. **Tier 3 — Verified Against Current Client Metadata**:
   All 18 flags were cross-checked against live `https://clientsettingscdn.roblox.com/v2/settings/application/PCDesktopClient`, `MaximumADHD/Roblox-Client-Tracker` (`FVariables.txt`), and local Windows Roblox Player `0.749.0.7491426` (`version-a6be0dc9d0dd480e`):
   - Live Roblox Player CSG LOD defaults are ascending distances (`250`, `500`, `750`, `1000` studs).
   - Live `FFlagHandleAltEnterFullscreenManually` default is `True` (manual Alt+Enter borderless; setting `False` enables D3D11 exclusive fullscreen Alt+Enter).
   - `ClientAppSettings.json` is read once at `RobloxPlayerBeta.exe` startup and is shared globally across all Roblox instances using that `version-*` directory.
   - Roblox auto-updates install a new `Versions\version-*` directory without copying `ClientSettings\ClientAppSettings.json`.
4. **Tier 4 — Historical / Ignored / Unsupported**:
   `DFIntTaskSchedulerTargetFps`, `FIntRenderShadowIntensity`, Skybox/font/telemetry overrides, and Studio-only bypasses are excluded from `ClientAppSettings.json` application by Roblox Player and rejected by strict validation in RoLauncher Free (while preserved in a reviewable `unsupported_draft` map on import so user data is never silently discarded).

---

## 4. Reference Defects Identified and Avoided

- **Bloxstrap**: Silently mutates `FFlagHandleAltEnterFullscreenManually = "False"` on load and hides the FastFlag Editor unless Roblox Studio is installed. RoLauncher keeps Roblox defaults untouched unless chosen and never gates the editor on Studio.
- **Froststrap**: Maps a preset to missing `"Rendering.Mode.DisableD3D11"` (not allowlisted), inverts CSG LOD distances (`[2000, 1500, 1000, 500]`), omits Texture Quality `3`, and writes non-atomically via `File.WriteAllText`. RoLauncher uses ascending CSG LOD levels, supports `0..=3` texture levels, and writes atomically via temp file + `fsync` + `replace_file`.
- **Fishstrap**: Injects a non-allowlisted marker `"DFIntCSGLevelOfDetailSwitchingDistanceStatic"` into `ClientAppSettings.json` and also inverts CSG LOD distances. RoLauncher tracks managed keys in its own `Database` (`SavedFastFlags.managed_keys_on_disk`) instead of polluting `ClientAppSettings.json`.

---

## 5. Policy Isolation (`AGENTS.md`) and Licensing Provenance

- **Policy Isolation**: `AGENTS.md` forbids modifying Roblox process memory, injecting code, or patching executables or shipped client files. `ClientSettings\ClientAppSettings.json` is an officially documented, user-created configuration file absent from stock Roblox packages. All disk synchronization is isolated in `src/fastflags/sync.rs` behind an explicit user opt-in (`sync_enabled: false` by default), validates that neither `Versions`, `<active_version>`, `ClientSettings`, nor `ClientAppSettings.json` is a symlink/reparse point, and never touches shipped client binaries or assets. Validated JSON editing and export remain fully usable with sync disabled.
- **Clean-Room Provenance**: No C#, XAML, AXAML, or binary code was copied from Bloxstrap (MIT), Fishstrap (MIT), Froststrap (MPL-2.0), `Froststrap/config` (unlicensed), or Horizon (proprietary). All Rust and GPUI code in RoLauncher Free was authored clean-room under `GPL-3.0-only` with zero new external Cargo crates.
