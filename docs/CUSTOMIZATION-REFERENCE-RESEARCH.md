# Client Customization Reference Research and Roblox Compatibility Analysis

## 1. Inspected Repositories and Sources

| Project | URL | Inspected Commit / Version | License | Role |
| --- | --- | --- | --- | --- |
| **Bloxstrap** | https://github.com/bloxstraplabs/bloxstrap | `78cfa389adc673e2d965a3da949f18448a299c54` (`main`) | MIT | Primary reference |
| **Froststrap** | https://github.com/Froststrap/Froststrap | `be5fd1effa1bcaadff3bdd5a623054bc21a58526` (`main`) | MPL-2.0 | Primary reference |
| **Fishstrap** | https://github.com/fishstrap/fishstrap | `a14279a010751983456f2cf764a6d4c8c70445f1` (`main`) | MIT | Secondary reference |
| **Horizon Lite / Docs** | https://horizonclient.dev/free, https://horizonclient.dev/documentation | `HorizonLite.exe` v0.1.0 (live web inspection) | Proprietary | UX / freemium product reference only |

### Inspected Source Files

- **Bloxstrap**: `LICENSE`, `Bloxstrap/Bootstrapper.cs` (`ApplyModifications`, package restore), `Bloxstrap/UI/ViewModels/Settings/ModsViewModel.cs`, `Bloxstrap/UI/Elements/Settings/Pages/ModsPage.xaml`, `Bloxstrap/Models/SettingTasks/{ModPresetTask,EnumModPresetTask,FontModPresetTask,EmojiModPresetTask}.cs`, `Bloxstrap/Extensions/EmojiTypeEx.cs`.
- **Froststrap**: `LICENSE`, `Froststrap/Mods/ModEngine.cs`, `Froststrap/Clients/Layouts/{ClientLayoutBase,WindowsPlayerLayout}.cs`, `Froststrap/UI/ViewModels/Settings/ModsPresetsViewModel.cs`, `Froststrap/UI/Elements/Settings/Pages/ModsPresetsPage.axaml`, `Froststrap/UI/ViewModels/Settings/Mods/ModsViewModel.cs`, `Froststrap/Utility/CursorConverter.cs`, `Froststrap/Extensions/EmojiTypeEx.cs`.
- **Fishstrap**: `LICENSE`, `LICENSE.Bloxstrap`, `Bloxstrap/Bootstrapper.cs`, `Bloxstrap/UI/ViewModels/Settings/ModsViewModel.cs`, `Bloxstrap/Utility/PathValidator.cs`.
- **Live Windows Roblox Player**: `version-a6be0dc9d0dd480e` and `version-542fed3ed1414376` under `%LOCALAPPDATA%\Roblox\Versions` (`content/textures/Cursors/KeyboardMouse/*`, `content/textures/MouseLockedCursor.png`, `content/fonts/families/*.json`, `content/fonts/TwemojiMozilla.ttf`, `content/fonts/RobloxEmoji.ttf`, `content/sounds/*`).

---

## 2. Reference Architecture Comparison

| Capability | Bloxstrap (MIT) | Froststrap (MPL-2.0) | Fishstrap (MIT) | RoLauncher Free (GPL-3.0-only) |
| --- | --- | --- | --- | --- |
| **Application Mechanism** | Copies `Modifications\` into `Versions\version-*` on launch; deletes/re-extracts packages on removal | Priority-ordered `Mods` + `ModEngine` with `_Delete` flags; `PackageReextract` or `VersionBackup` | Copies `Modifications\` into `Versions\version-*` on launch; skips `.mesh` in avatar folders | Opt-in two-phase atomic sync (`src/customization/sync.rs`) restricted to 15 allowlisted `content/` slots + `content/fonts/families/*.json` |
| **Cursor & Shift Lock** | Presets only (`From2006`, `From2013`: `ArrowCursor.png`, `ArrowFarCursor.png`) | Presets + custom cursor sets (`ArrowCursor`, `ArrowFarCursor`, `IBeamCursor`, `MouseLockedCursor`) + `.ico`/`.cur`/`.ani` converter | Same as Bloxstrap | 4 slots (`ArrowCursor`, `ArrowFarCursor`, `IBeamCursor`, `MouseLockedCursor`), `.png`/`.ico`/`.cur`/`.ani` normalized to PNG (`1..=512` px) with live GPUI swatches |
| **Fonts** | Copies `CustomFont.ttf` + rewrites all `content/fonts/families/*.json` | Same as Bloxstrap, supports `.ttf` or `.otf` | Same as Bloxstrap | Validates SFNT TTF/OTF, extracts `name` metadata, live GPUI font preview, supports `AllInstalled` or `Selected` family mapping |
| **Emoji** | Downloads external `TwemojiMozilla.ttf` packs (`Catmoji`, `Win11`, `Win10`, `Win8`) | Same external download list | Same external download list | User-provided `.ttf` targeting `TwemojiMozilla.ttf` with `COLRv0/CPAL` compatibility check; never touches `RobloxEmoji.ttf` |
| **Sounds** | Toggle preset (`OldCharacterSounds`) only; maps `action_falling.mp3` | Custom death sound (`oof.ogg`) picker only | Same as Bloxstrap | 9 validated slots (`oof.ogg`, `ouch.ogg`, `action_jump.mp3`, `action_jump_land.mp3`, `action_footsteps_plastic.mp3`, `action_falling.ogg`, `action_get_up.mp3`, `action_swim.mp3`, `impact_water.mp3`), native Win32 MP3 preview |
| **Security & Rollback** | No image/audio validation; non-atomic `File.Copy` | Checks 4-byte font magic; no size/dimension/executable bounds; non-atomic `File.Copy` | Adds `PathValidator` reserved-name check; non-atomic `File.Copy` | Rejects symlinks/reparse points, executables (`MZ`/ELF/Mach-O/`#!`), oversized/corrupt assets; captures originals + full disk rollback on failure |

---

## 3. Roblox Compatibility & Policy Analysis

### Four-Tier Classification

1. **Tier 1 — Supported User-Created Configuration (FastFlags)**:
   `ClientSettings\ClientAppSettings.json` (18 allowlisted flags) remains owned exclusively by `src/fastflags/`.
2. **Tier 2 — Officially Documented In-Experience Mechanisms (Out of Client Scope)**:
   Developers can set `Mouse.Icon` or `Font.fromId()` per experience in Roblox Studio; players have no built-in global Roblox client setting for cursors, fonts, emoji, or character sounds.
3. **Tier 3 — Opt-In Cosmetic `content/` Overrides (Owner-Authorized Scope)**:
   Repository-owner authorization is distinct from official Roblox authorization and does not guarantee immunity from Roblox moderation or anti-cheat enforcement. Verified against live Roblox Player `version-a6be0dc9d0dd480e` / `version-542fed3ed1414376`:
   - **Cursors**: `content/textures/Cursors/KeyboardMouse/{ArrowCursor,ArrowFarCursor,IBeamCursor}.png` and `content/textures/MouseLockedCursor.png`.
   - **Fonts**: `content/fonts/CustomFont.{ttf,otf}` + `content/fonts/families/*.json` (`rbxasset://fonts/CustomFont.{ttf,otf}`). Note: `BuilderSans.json` includes `rbxassetid://` cloud faces (`Thin`, `Light`, `Semi Bold`), which RoLauncher remaps locally when selected.
   - **Emoji**: `content/fonts/TwemojiMozilla.ttf` (`COLRv0/CPAL` recommended). `RobloxEmoji.ttf` (1,860 bytes) is preserved untouched.
   - **Sounds**: `oof.ogg`, `ouch.ogg`, `action_falling.ogg` (Ogg Vorbis) and `action_jump.mp3`, `action_jump_land.mp3`, `action_footsteps_plastic.mp3`, `action_get_up.mp3`, `action_swim.mp3`, `impact_water.mp3` (MP3). Experiences that override character sound scripts may play their own audio.
4. **Tier 4 — Prohibited Client Modifications (Strictly Blocked)**:
   Process memory writes, DLL/code injection, patching `RobloxPlayerBeta.exe` / `RobloxPlayerBeta.dll`, anti-cheat/integrity circumvention, `.mesh`/`.rbxl`/`.lua` overrides, and executors are strictly prohibited by `AGENTS.md` and blocked by `is_allowed_roblox_rel_path`.

### Reference Defects Identified and Avoided

- **Bloxstrap & Fishstrap**: Hardcode `content\sounds\action_falling.mp3`, whereas current live Roblox uses `content\sounds\action_falling.ogg`. RoLauncher maps `sound_falling` to `content/sounds/action_falling.ogg`.
- **Bloxstrap & Fishstrap**: Download third-party copyrighted emoji TTFs (`Win1122H2SegoeUIEmoji.ttf`, etc.) from external GitHub releases and bundle third-party audio/cursors. RoLauncher Free bundles zero third-party copyrighted assets and validates user-provided files instead.
- **Froststrap**: `ModEngine` checks `File.ReadAllBytes` without size limits, skips executable magic checks, and copies files non-atomically without transactional rollback. RoLauncher enforces strict byte/dimension bounds, rejects executables/symlinks, captures originals before first write, and rolls back all files on write or DB persistence failure.
- **Horizon Lite**: Paid Horizon reserves `.hrzn` modules and profiles; Horizon Lite includes cursors, sounds, fonts, and emoji without module SDKs. RoLauncher Free keeps `.hrzn`/module SDKs and multi-profile features out of Free scope.

---

## 4. Licensing & Clean-Room Provenance

- **RoLauncher Free**: `GPL-3.0-only`.
- **Bloxstrap / Fishstrap**: `MIT` (compatible with GPL-3.0-only).
- **Froststrap**: `MPL-2.0` (compatible with GPL-3.0-only under MPL-2.0 §3.3).
- **Horizon**: Proprietary (used strictly as a high-level product/UX feature-boundary reference).
- **Implementation**: All Rust and GPUI code in `src/customization/`, `src/engine/customization.rs`, and `desktop/` was authored clean-room with zero copied C#/XAML/AXAML code, zero new third-party Cargo crates, and zero bundled third-party copyrighted media assets.
