use super::*;
use crate::fastflags::discover_installations_in;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(crate) fn make_png_bytes(width: u32, height: u32, rgba_pixel: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        data.extend_from_slice(&rgba_pixel);
    }
    writer.write_image_data(&data).unwrap();
    drop(writer);
    out
}

pub(crate) fn make_ico_with_png(width: u8, height: u8, png_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    // ICONDIR: reserved=0, type=1 (ICO), count=1
    out.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    // ICONDIRENTRY: w, h, colors=0, res=0, planes=1, bpp=32, size, offset=22
    out.push(width);
    out.push(height);
    out.push(0);
    out.push(0);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&(png_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(png_bytes);
    out
}

pub(crate) fn make_dib_cur(width: u8, height: u8) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let xor_size = w * h * 4;
    let and_stride = w.div_ceil(32) * 4;
    let and_size = and_stride * h;
    let dib_size = 40 + xor_size + and_size;

    let mut dib = Vec::with_capacity(dib_size);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(w as i32).to_le_bytes());
    dib.extend_from_slice(&((h * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes()); // planes
    dib.extend_from_slice(&32u16.to_le_bytes()); // bpp
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&(xor_size as u32).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    for _ in 0..(w * h) {
        dib.extend_from_slice(&[0x10, 0x80, 0xF0, 0xFF]); // BGRA
    }
    dib.resize(40 + xor_size + and_size, 0);

    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 2, 0, 1, 0]); // CUR (type=2)
    out.push(width);
    out.push(height);
    out.push(0);
    out.push(0);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(dib.len() as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(&dib);
    out
}

pub(crate) fn make_ani_with_cur(cur_bytes: &[u8]) -> Vec<u8> {
    let mut icon_chunk = Vec::new();
    icon_chunk.extend_from_slice(b"icon");
    icon_chunk.extend_from_slice(&(cur_bytes.len() as u32).to_le_bytes());
    icon_chunk.extend_from_slice(cur_bytes);
    if cur_bytes.len() % 2 == 1 {
        icon_chunk.push(0);
    }

    let list_size = 4 + icon_chunk.len();
    let mut list_chunk = Vec::new();
    list_chunk.extend_from_slice(b"LIST");
    list_chunk.extend_from_slice(&(list_size as u32).to_le_bytes());
    list_chunk.extend_from_slice(b"fram");
    list_chunk.extend_from_slice(&icon_chunk);

    let riff_size = 4 + list_chunk.len();
    let mut riff = Vec::new();
    riff.extend_from_slice(b"RIFF");
    riff.extend_from_slice(&(riff_size as u32).to_le_bytes());
    riff.extend_from_slice(b"ACON");
    riff.extend_from_slice(&list_chunk);
    riff
}

pub(crate) fn make_sfnt_font(family: &str, otf: bool, include_colr_v0: bool) -> Vec<u8> {
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"head", vec![0u8; 54]),
        (*b"hhea", vec![0u8; 36]),
        (*b"maxp", vec![0u8; 6]),
        (*b"cmap", vec![0u8; 8]),
    ];

    let utf16_bytes: Vec<u8> = family
        .encode_utf16()
        .flat_map(|u| u.to_be_bytes())
        .collect();
    let mut name_table = Vec::new();
    name_table.extend_from_slice(&0u16.to_be_bytes()); // format
    name_table.extend_from_slice(&1u16.to_be_bytes()); // count
    name_table.extend_from_slice(&(6u16 + 12).to_be_bytes()); // stringOffset
    // NameRecord: platform 3, encoding 1, lang 0x0409, nameID 1
    name_table.extend_from_slice(&3u16.to_be_bytes());
    name_table.extend_from_slice(&1u16.to_be_bytes());
    name_table.extend_from_slice(&0x0409u16.to_be_bytes());
    name_table.extend_from_slice(&1u16.to_be_bytes());
    name_table.extend_from_slice(&(utf16_bytes.len() as u16).to_be_bytes());
    name_table.extend_from_slice(&0u16.to_be_bytes());
    name_table.extend_from_slice(&utf16_bytes);
    tables.push((*b"name", name_table));

    if include_colr_v0 {
        tables.push((*b"COLR", vec![0, 0, 0, 0])); // version 0
        tables.push((*b"CPAL", vec![0, 0, 0, 0]));
    }

    let num_tables = tables.len();
    let header_len = 12 + num_tables * 16;
    let mut data_offset = header_len;
    let mut dir = Vec::new();
    let mut body = Vec::new();

    for (tag, payload) in &tables {
        dir.extend_from_slice(tag);
        dir.extend_from_slice(&0u32.to_be_bytes()); // checksum
        dir.extend_from_slice(&(data_offset as u32).to_be_bytes());
        dir.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        body.extend_from_slice(payload);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        data_offset = header_len + body.len();
    }

    let mut out = Vec::new();
    if otf {
        out.extend_from_slice(b"OTTO");
    } else {
        out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
    }
    out.extend_from_slice(&(num_tables as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&dir);
    out.extend_from_slice(&body);
    out
}

pub(crate) fn make_ogg_vorbis(sample_rate: u32, channels: u8) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend_from_slice(b"\x01vorbis");
    packet.extend_from_slice(&0u32.to_le_bytes()); // version
    packet.push(channels);
    packet.extend_from_slice(&sample_rate.to_le_bytes());
    packet.extend_from_slice(&[0u8; 15]); // bitrates + blocksize + framing

    let mut page = Vec::new();
    page.extend_from_slice(b"OggS");
    page.push(0); // version
    page.push(2); // BOS
    page.extend_from_slice(&(sample_rate as u64).to_le_bytes()); // 1s granule
    page.extend_from_slice(&1u32.to_le_bytes()); // serial
    page.extend_from_slice(&0u32.to_le_bytes()); // seq
    page.extend_from_slice(&0u32.to_le_bytes()); // crc
    page.push(1); // 1 segment
    page.push(packet.len() as u8);
    page.extend_from_slice(&packet);
    page
}

pub(crate) fn make_mp3_bytes() -> Vec<u8> {
    // MPEG-1 Layer III, 128 kbps (idx 9), 44100 Hz (idx 0), Stereo
    let mut out = vec![0xFF, 0xFB, 0x90, 0x00];
    out.resize(417 * 4, 0x55);
    out
}

fn setup_roblox_version(versions_root: &Path, version: &str) -> PathBuf {
    let ver_dir = versions_root.join(version);
    let cursors = ver_dir
        .join("content")
        .join("textures")
        .join("Cursors")
        .join("KeyboardMouse");
    let textures = ver_dir.join("content").join("textures");
    let families = ver_dir.join("content").join("fonts").join("families");
    let fonts = ver_dir.join("content").join("fonts");
    let sounds = ver_dir.join("content").join("sounds");
    std::fs::create_dir_all(&cursors).unwrap();
    std::fs::create_dir_all(&families).unwrap();
    std::fs::create_dir_all(&sounds).unwrap();
    std::fs::write(ver_dir.join("RobloxPlayerBeta.exe"), b"fixture-player").unwrap();
    std::fs::write(
        cursors.join("ArrowCursor.png"),
        make_png_bytes(16, 16, [255, 255, 255, 255]),
    )
    .unwrap();
    std::fs::write(
        textures.join("MouseLockedCursor.png"),
        make_png_bytes(16, 16, [200, 200, 200, 255]),
    )
    .unwrap();
    std::fs::write(
        fonts.join("TwemojiMozilla.ttf"),
        make_sfnt_font("Twemoji", false, true),
    )
    .unwrap();
    std::fs::write(
        fonts.join("RobloxEmoji.ttf"),
        make_sfnt_font("RobloxEmoji", false, true),
    )
    .unwrap();
    std::fs::write(
        families.join("BuilderSans.json"),
        br#"{"name":"Builder Sans","faces":[{"name":"Regular","weight":400,"style":"normal","assetId":"rbxasset://fonts/BuilderSans-Regular.otf"}]}"#,
    )
    .unwrap();
    std::fs::write(
        families.join("GothamSSm.json"),
        br#"{"name":"Gotham","faces":[{"name":"Regular","weight":400,"style":"normal","assetId":"rbxasset://fonts/GothamSSm-Medium.otf"}]}"#,
    )
    .unwrap();
    std::fs::write(sounds.join("oof.ogg"), make_ogg_vorbis(44_100, 1)).unwrap();
    std::fs::write(sounds.join("action_jump.mp3"), make_mp3_bytes()).unwrap();
    ver_dir
}

#[test]
fn validates_cursor_formats_and_rejects_oversized_or_corrupt_inputs() {
    let png = make_png_bytes(32, 32, [0, 255, 0, 255]);
    let res = validate_asset_bytes("cursor_arrow", "arrow.png", "png", &png).unwrap();
    assert_eq!(res.stored_extension, "png");
    assert!(matches!(
        res.preview,
        AssetPreviewMeta::Image {
            width: 32,
            height: 32,
            ..
        }
    ));

    let ico = make_ico_with_png(24, 24, &make_png_bytes(24, 24, [255, 0, 0, 255]));
    let ico_res = validate_asset_bytes("cursor_arrow_far", "hover.ico", "ico", &ico).unwrap();
    assert!(matches!(
        ico_res.preview,
        AssetPreviewMeta::Image {
            width: 24,
            height: 24,
            ..
        }
    ));

    let cur = make_dib_cur(16, 16);
    let ani = make_ani_with_cur(&cur);
    let ani_res = validate_asset_bytes("cursor_shift_lock", "spin.ani", "ani", &ani).unwrap();
    assert_eq!(ani_res.stored_extension, "png");
    assert!(!ani_res.warnings.is_empty());

    let too_big_dim = make_png_bytes(513, 16, [0, 0, 0, 255]);
    assert!(validate_asset_bytes("cursor_arrow", "wide.png", "png", &too_big_dim).is_err());

    let oversized = vec![0u8; MAX_CURSOR_BYTES + 1];
    assert!(validate_asset_bytes("cursor_arrow", "big.png", "png", &oversized).is_err());

    assert!(validate_asset_bytes("cursor_arrow", "evil.png", "png", b"MZ\x90\x00").is_err());
    assert!(validate_asset_bytes("cursor_arrow", "bad.png", "png", b"not-a-png").is_err());
}

#[test]
fn validates_fonts_emoji_and_audio_formats_and_rejects_executables() {
    let ttf = make_sfnt_font("Inter Fixture", false, false);
    let font_res = validate_asset_bytes("font_custom", "Inter.ttf", "ttf", &ttf).unwrap();
    assert!(matches!(
        font_res.preview,
        AssetPreviewMeta::Font {
            ref family_name,
            color_table: FontColorFormat::Monochrome,
            ..
        } if family_name == "Inter Fixture"
    ));

    let otf = make_sfnt_font("Builder OTF", true, false);
    let otf_res = validate_asset_bytes("font_custom", "Builder.otf", "otf", &otf).unwrap();
    assert_eq!(otf_res.stored_extension, "otf");

    // TTC must be rejected with clear guidance
    assert!(validate_asset_bytes("font_custom", "family.ttc", "ttc", b"ttcf\x00\x01").is_err());

    // Emoji: COLRv0 has no warning; monochrome has compatibility warning; OTF is rejected
    let emoji_ok = make_sfnt_font("Twemoji", false, true);
    let emoji_res = validate_asset_bytes("emoji_font", "Twemoji.ttf", "ttf", &emoji_ok).unwrap();
    assert!(emoji_res.warnings.is_empty());

    let emoji_mono = make_sfnt_font("Mono", false, false);
    let emoji_warn = validate_asset_bytes("emoji_font", "Mono.ttf", "ttf", &emoji_mono).unwrap();
    assert!(!emoji_warn.warnings.is_empty());
    assert!(validate_asset_bytes("emoji_font", "Mono.otf", "otf", &otf).is_err());

    // Audio OGG + MP3
    let ogg = make_ogg_vorbis(48_000, 2);
    let ogg_res = validate_asset_bytes("sound_death", "oof.ogg", "ogg", &ogg).unwrap();
    assert!(matches!(
        ogg_res.preview,
        AssetPreviewMeta::Audio {
            sample_rate_hz: Some(48_000),
            channels: Some(2),
            playable_in_app: false,
            ..
        }
    ));

    let mp3 = make_mp3_bytes();
    let mp3_res = validate_asset_bytes("sound_jump", "jump.mp3", "mp3", &mp3).unwrap();
    assert!(matches!(
        mp3_res.preview,
        AssetPreviewMeta::Audio {
            sample_rate_hz: Some(44_100),
            channels: Some(2),
            playable_in_app: true,
            ..
        }
    ));

    // Reject script / ELF / PE disguised as audio
    assert!(validate_asset_bytes("sound_jump", "run.mp3", "mp3", b"#!/bin/sh\necho hi").is_err());
    assert!(validate_asset_bytes("sound_death", "bad.ogg", "ogg", b"\x7fELF\x02\x01").is_err());
}

#[test]
fn rejects_unsafe_paths_and_non_allowlisted_targets() {
    assert!(!is_allowed_roblox_rel_path("../RobloxPlayerBeta.exe"));
    assert!(!is_allowed_roblox_rel_path("RobloxPlayerBeta.exe"));
    assert!(!is_allowed_roblox_rel_path(
        "ClientSettings/ClientAppSettings.json"
    ));
    assert!(!is_allowed_roblox_rel_path("content/fonts/RobloxEmoji.ttf"));
    assert!(!is_allowed_roblox_rel_path(
        "content/fonts/families/CON.json"
    ));
    assert!(!is_allowed_roblox_rel_path(
        "content\\textures\\MouseLockedCursor.png"
    ));
    assert!(is_allowed_roblox_rel_path(
        "content/textures/MouseLockedCursor.png"
    ));
    assert!(is_allowed_roblox_rel_path(
        "content/fonts/families/BuilderSans.json"
    ));

    let dir = temp_dir("cust-unsafe-path");
    let store = AssetStore::new(&dir);
    assert!(store.resolve_safe_path("../secret.png").is_err());
    assert!(store.resolve_safe_path("CON.png").is_err());
    assert!(validate_asset_file("cursor_arrow", &dir.join("missing.png")).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sync_tracks_ownership_per_version_preserves_external_and_rolls_back_failures() {
    let data_dir = temp_dir("cust-sync-data");
    let versions_root = temp_dir("cust-sync-ver");
    let ver_a = setup_roblox_version(&versions_root, "version-a");
    let ver_b = setup_roblox_version(&versions_root, "version-b");
    let install_a = discover_installations_in(&versions_root, Some("version-a"));

    let asset_store = AssetStore::new(&data_dir);
    let originals = OriginalsStore::new(&data_dir);
    let backups = CustomizationBackupStore::new(&data_dir);

    let custom_cursor = validate_asset_bytes(
        "cursor_arrow",
        "custom.png",
        "png",
        &make_png_bytes(32, 32, [1, 2, 3, 255]),
    )
    .unwrap();
    let cursor_rec = asset_store.store_validated(&custom_cursor).unwrap();

    let custom_font = validate_asset_bytes(
        "font_custom",
        "MyFont.ttf",
        "ttf",
        &make_sfnt_font("MyFont", false, false),
    )
    .unwrap();
    let font_rec = asset_store.store_validated(&custom_font).unwrap();

    let mut saved = SavedCustomization {
        sync_enabled: true,
        slots: BTreeMap::from([
            ("cursor_arrow".into(), cursor_rec.clone()),
            ("font_custom".into(), font_rec.clone()),
        ]),
        font_mapping: FontMappingConfig {
            mode: FontMappingMode::Selected,
            selected_families: BTreeSet::from(["BuilderSans".to_string()]),
        },
        revision: 1,
        ..Default::default()
    };

    let previous = SavedCustomization::default();
    let candidates = collect_candidate_paths(
        &versions_root,
        &install_a,
        &asset_store,
        &originals,
        &previous,
        &saved,
    )
    .unwrap();
    let rollback =
        CustomizationRollback::capture_for_paths(&versions_root, &install_a, &candidates).unwrap();

    synchronize_customization(
        &versions_root,
        &install_a,
        &asset_store,
        &originals,
        &backups,
        &previous,
        &mut saved,
        CustomizationConflictPolicy::RequireClean,
        rollback.as_ref(),
    )
    .unwrap();

    // Selected font mapping patched BuilderSans.json only, leaving GothamSSm.json untouched.
    let builder_json =
        std::fs::read_to_string(ver_a.join("content/fonts/families/BuilderSans.json")).unwrap();
    let gotham_json =
        std::fs::read_to_string(ver_a.join("content/fonts/families/GothamSSm.json")).unwrap();
    assert!(builder_json.contains("rbxasset://fonts/CustomFont.ttf"));
    assert!(gotham_json.contains("GothamSSm-Medium.otf"));
    assert!(ver_a.join("content/fonts/CustomFont.ttf").is_file());

    // Version isolation: version-b is NOT claimed as owned by RoLauncher.
    let install_b = discover_installations_in(&versions_root, Some("version-b"));
    let pending = PendingSyncMarker::new(&data_dir);
    let status_b = inspect_customization_status(&versions_root, &install_b, &saved, &pending, 0);
    assert_eq!(
        status_b.kind,
        CustomizationSyncStatusKind::VersionUpdateDetected
    );
    assert_eq!(status_b.owned_file_count, 0);

    // Simulate external modification on ArrowCursor.png in version-a -> RequireClean must block!
    let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
    let external_bytes = make_png_bytes(8, 8, [99, 99, 99, 255]);
    std::fs::write(&arrow_a, &external_bytes).unwrap();

    let prev_v1 = saved.clone();
    let mut next_v2 = saved.clone();
    next_v2.slots.remove("cursor_arrow");
    let err = synchronize_customization(
        &versions_root,
        &install_a,
        &asset_store,
        &originals,
        &backups,
        &prev_v1,
        &mut next_v2,
        CustomizationConflictPolicy::RequireClean,
        None,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        CustomizationSyncError::ExternalModification { .. }
    ));

    // Disabling sync must restore RoLauncher-owned files while PRESERVING externally modified ArrowCursor.png!
    let mut disable_saved = prev_v1.clone();
    disable_saved.sync_enabled = false;
    synchronize_customization(
        &versions_root,
        &install_a,
        &asset_store,
        &originals,
        &backups,
        &prev_v1,
        &mut disable_saved,
        CustomizationConflictPolicy::RequireClean,
        None,
    )
    .unwrap();
    assert_eq!(std::fs::read(&arrow_a).unwrap(), external_bytes);
    assert!(!ver_a.join("content/fonts/CustomFont.ttf").exists());
    let restored_builder =
        std::fs::read_to_string(ver_a.join("content/fonts/families/BuilderSans.json")).unwrap();
    assert!(restored_builder.contains("BuilderSans-Regular.otf"));

    // Mid-sync write failure must roll back all writes in the same batch!
    let mut rb_saved = SavedCustomization {
        sync_enabled: true,
        slots: BTreeMap::from([("cursor_arrow".into(), cursor_rec)]),
        revision: 3,
        ..Default::default()
    };
    let rb_candidates = collect_candidate_paths(
        &versions_root,
        &install_a,
        &asset_store,
        &originals,
        &disable_saved,
        &rb_saved,
    )
    .unwrap();
    let rb = CustomizationRollback::capture_for_paths(&versions_root, &install_a, &rb_candidates)
        .unwrap();
    sync::inject_next_customization_write_failure();
    let write_err = synchronize_customization(
        &versions_root,
        &install_a,
        &asset_store,
        &originals,
        &backups,
        &disable_saved,
        &mut rb_saved,
        CustomizationConflictPolicy::BackupAndApply,
        rb.as_ref(),
    )
    .unwrap_err();
    assert!(matches!(write_err, CustomizationSyncError::Io(_)));
    assert_eq!(std::fs::read(&arrow_a).unwrap(), external_bytes);

    let _ = ver_b;
    std::fs::remove_dir_all(data_dir).unwrap();
    std::fs::remove_dir_all(versions_root).unwrap();
}

#[test]
fn backup_failure_aborts_sync_and_package_round_trip_validates_entries() {
    let data_dir = temp_dir("cust-pkg-data");
    let versions_root = temp_dir("cust-pkg-ver");
    let export_dir = temp_dir("cust-pkg-export");
    let _ver_a = setup_roblox_version(&versions_root, "version-a");
    let install_a = discover_installations_in(&versions_root, Some("version-a"));

    let asset_store = AssetStore::new(&data_dir);
    let fail_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let originals = OriginalsStore::new(&data_dir).with_fail_next_capture(fail_flag);
    let backups = CustomizationBackupStore::new(&data_dir);

    let cursor = validate_asset_bytes(
        "cursor_shift_lock",
        "sl.png",
        "png",
        &make_png_bytes(16, 16, [5, 6, 7, 255]),
    )
    .unwrap();
    let cursor_rec = asset_store.store_validated(&cursor).unwrap();
    let mut saved = SavedCustomization {
        sync_enabled: true,
        slots: BTreeMap::from([("cursor_shift_lock".into(), cursor_rec)]),
        revision: 1,
        ..Default::default()
    };

    // Original capture failure must abort before modifying Roblox disk.
    let err = synchronize_customization(
        &versions_root,
        &install_a,
        &asset_store,
        &originals,
        &backups,
        &SavedCustomization::default(),
        &mut saved,
        CustomizationConflictPolicy::RequireClean,
        None,
    )
    .unwrap_err();
    assert!(matches!(err, CustomizationSyncError::BackupFailed(_)));

    // Export .rocustom.json and .zip overlay, then import into a fresh store.
    let pkg_path = export_dir.join("my-pack.rocustom.json");
    export_rolauncher_package(&pkg_path, Some(&versions_root), &asset_store, &saved).unwrap();
    assert!(pkg_path.is_file());

    let zip_path = export_dir.join("my-overlay.zip");
    export_overlay_zip(
        &zip_path,
        Some(&versions_root),
        &install_a,
        &asset_store,
        &saved,
    )
    .unwrap();
    let zip_bytes = std::fs::read(&zip_path).unwrap();
    assert_eq!(&zip_bytes[0..4], b"PK\x03\x04");

    // Refusing export inside Roblox Versions folder
    assert!(
        export_rolauncher_package(
            &versions_root.join("version-a").join("bad.rocustom.json"),
            Some(&versions_root),
            &asset_store,
            &saved
        )
        .is_err()
    );

    let import_data_dir = temp_dir("cust-pkg-import");
    let import_store = AssetStore::new(&import_data_dir);
    let imported = import_rolauncher_package(&pkg_path, &import_store).unwrap();
    assert!(imported.slots.contains_key("cursor_shift_lock"));

    // Tampered SHA-256 in package must fail import
    let mut tampered: RoCustomPackage =
        serde_json::from_slice(&std::fs::read(&pkg_path).unwrap()).unwrap();
    tampered.assets[0].sha256 = "0".repeat(64);
    let tampered_path = export_dir.join("tampered.rocustom.json");
    std::fs::write(&tampered_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
    assert!(import_rolauncher_package(&tampered_path, &import_store).is_err());

    std::fs::remove_dir_all(data_dir).unwrap();
    std::fs::remove_dir_all(versions_root).unwrap();
    std::fs::remove_dir_all(export_dir).unwrap();
    std::fs::remove_dir_all(import_data_dir).unwrap();
}

#[test]
fn customization_sync_never_modifies_client_app_settings_json() {
    let data_dir = temp_dir("cust-ff-compat-data");
    let versions_root = temp_dir("cust-ff-compat-ver");
    let ver_a = setup_roblox_version(&versions_root, "version-a");
    let client_settings = ver_a.join("ClientSettings").join("ClientAppSettings.json");
    std::fs::create_dir_all(client_settings.parent().unwrap()).unwrap();
    let ff_bytes = br#"{"FIntDebugForceMSAASamples":"2"}"#;
    std::fs::write(&client_settings, ff_bytes).unwrap();

    let install = discover_installations_in(&versions_root, Some("version-a"));
    let asset_store = AssetStore::new(&data_dir);
    let originals = OriginalsStore::new(&data_dir);
    let backups = CustomizationBackupStore::new(&data_dir);

    let sound = validate_asset_bytes("sound_jump", "jump.mp3", "mp3", &make_mp3_bytes()).unwrap();
    let sound_rec = asset_store.store_validated(&sound).unwrap();
    let mut saved = SavedCustomization {
        sync_enabled: true,
        slots: BTreeMap::from([("sound_jump".into(), sound_rec)]),
        revision: 1,
        ..Default::default()
    };

    synchronize_customization(
        &versions_root,
        &install,
        &asset_store,
        &originals,
        &backups,
        &SavedCustomization::default(),
        &mut saved,
        CustomizationConflictPolicy::RequireClean,
        None,
    )
    .unwrap();
    assert_eq!(std::fs::read(&client_settings).unwrap(), ff_bytes);

    std::fs::remove_dir_all(data_dir).unwrap();
    std::fs::remove_dir_all(versions_root).unwrap();
}

#[test]
fn pending_sync_marker_and_store_backup_validation_work_cleanly() {
    let data_dir = temp_dir("cust-pending-data");
    let versions_root = temp_dir("cust-pending-ver");
    let ver_a = setup_roblox_version(&versions_root, "version-a");
    let install = discover_installations_in(&versions_root, Some("version-a"));
    let pending = PendingSyncMarker::new(&data_dir);

    let arrow_path = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
    let orig_arrow = std::fs::read(&arrow_path).unwrap();
    let custom_arrow = make_png_bytes(32, 32, [44, 55, 66, 255]);
    let custom_font_path = ver_a.join("content/fonts/CustomFont.ttf");
    let custom_font = make_sfnt_font("Custom", false, false);

    let mut target_saved = SavedCustomization {
        sync_enabled: true,
        revision: 1,
        ..Default::default()
    };
    let target_fp = saved_state_fingerprint(&target_saved);
    pending
        .begin_transaction(
            "save",
            &versions_root,
            0,
            Some(1),
            target_fp,
            vec![(
                "version-a".into(),
                vec![
                    (
                        "content/textures/Cursors/KeyboardMouse/ArrowCursor.png".into(),
                        Some(orig_arrow.clone()),
                        Some(crate::fastflags::sha256_hex(&custom_arrow)),
                    ),
                    (
                        "content/fonts/CustomFont.ttf".into(),
                        None,
                        Some(crate::fastflags::sha256_hex(&custom_font)),
                    ),
                ],
            )],
        )
        .unwrap();
    // Simulate partial disk writes before DB persistence.
    std::fs::write(&arrow_path, &custom_arrow).unwrap();
    std::fs::write(&custom_font_path, &custom_font).unwrap();

    let saved = SavedCustomization {
        sync_enabled: true,
        ..Default::default()
    };
    let status = inspect_customization_status(&versions_root, &install, &saved, &pending, 0);
    assert_eq!(
        status.kind,
        CustomizationSyncStatusKind::InterruptedOperation
    );
    assert!(status.pending_interrupted);

    // Refusing to start a new transaction while an unresolved pending transaction exists.
    assert!(
        pending
            .begin_transaction(
                "save",
                &versions_root,
                0,
                Some(1),
                saved_state_fingerprint(&saved),
                Vec::new(),
            )
            .is_err()
    );

    // Recovery restores existing file and deletes newly created file.
    let outcome = recover_pending_sync(&pending, &saved).unwrap();
    assert_eq!(
        outcome,
        PendingRecoveryOutcome::RolledBack {
            restored_files: 1,
            removed_files: 1,
            preserved_external: Vec::new(),
        }
    );
    assert_eq!(std::fs::read(&arrow_path).unwrap(), orig_arrow);
    assert!(!custom_font_path.exists());
    assert!(!pending.exists());

    // Store::read_backup validates customization and clears applied_versions.
    let store = crate::store::Store::new(data_dir.clone()).unwrap();
    let mut db = crate::model::Database {
        version: 2,
        ..Default::default()
    };
    db.customization
        .applied_versions
        .insert("version-a".into(), AppliedVersionState::default());
    let backup_name = store.backup(&db).unwrap();
    let restored = store.read_backup(&backup_name).unwrap();
    assert!(restored.customization.applied_versions.is_empty());

    target_saved.slots.clear();
    std::fs::remove_dir_all(data_dir).unwrap();
    std::fs::remove_dir_all(versions_root).unwrap();
}

#[test]
fn verify_record_for_slot_rejects_cross_slot_substitution_and_inconsistent_metadata() {
    let data_dir = temp_dir("cust-slot-verify");
    let asset_store = AssetStore::new(&data_dir);

    let png = validate_asset_bytes(
        "cursor_arrow",
        "arrow.png",
        "png",
        &make_png_bytes(32, 32, [10, 20, 30, 255]),
    )
    .unwrap();
    let png_rec = asset_store.store_validated(&png).unwrap();

    // Cross-slot substitution: PNG stored for cursor_arrow submitted to sound_jump / sound_death / font_custom / emoji_font
    for wrong_slot in ["sound_jump", "sound_death", "font_custom", "emoji_font"] {
        let mut forged = png_rec.clone();
        forged.slot_id = wrong_slot.into();
        assert!(
            asset_store
                .verify_record_for_slot(wrong_slot, &forged)
                .is_err(),
            "expected rejection for {wrong_slot}"
        );
        assert!(
            asset_store.read_verified(&forged).is_err(),
            "read_verified must reject {wrong_slot}"
        );
    }

    // OTF font cannot be substituted into TTF-only emoji_font
    let otf = validate_asset_bytes(
        "font_custom",
        "Font.otf",
        "otf",
        &make_sfnt_font("Font OTF", true, false),
    )
    .unwrap();
    let otf_rec = asset_store.store_validated(&otf).unwrap();
    let mut otf_as_emoji = otf_rec.clone();
    otf_as_emoji.slot_id = "emoji_font".into();
    assert!(
        asset_store
            .verify_record_for_slot("emoji_font", &otf_as_emoji)
            .is_err()
    );

    // Inconsistent metadata: forged extension, storage_file, size_bytes, and preview
    let mut bad_ext = png_rec.clone();
    bad_ext.extension = "ico".into();
    assert!(
        asset_store
            .verify_record_for_slot("cursor_arrow", &bad_ext)
            .is_err()
    );

    let mut bad_storage = png_rec.clone();
    bad_storage.storage_file = format!("{}.png", "0".repeat(64));
    assert!(
        asset_store
            .verify_record_for_slot("cursor_arrow", &bad_storage)
            .is_err()
    );

    let mut bad_size = png_rec.clone();
    bad_size.size_bytes += 1;
    assert!(
        asset_store
            .verify_record_for_slot("cursor_arrow", &bad_size)
            .is_err()
    );

    let mut bad_preview = png_rec.clone();
    bad_preview.preview = AssetPreviewMeta::Image {
        width: 64,
        height: 64,
        source_format: "PNG".into(),
    };
    assert!(
        asset_store
            .verify_record_for_slot("cursor_arrow", &bad_preview)
            .is_err()
    );

    // Canonicalization recomputes server warnings & sanitizes display_name
    let mono_emoji = validate_asset_bytes(
        "emoji_font",
        "../Mono\nEmoji.ttf",
        "ttf",
        &make_sfnt_font("MonoEmoji", false, false),
    )
    .unwrap();
    let mut emoji_rec = asset_store.store_validated(&mono_emoji).unwrap();
    emoji_rec.warnings.clear();
    let (_, canonical_emoji) = asset_store
        .verify_record_for_slot("emoji_font", &emoji_rec)
        .unwrap();
    assert!(!canonical_emoji.warnings.is_empty());
    assert!(!canonical_emoji.display_name.contains('\n'));

    // validate_saved_customization rejects non-canonical extension / storage_file / preview on DB restore
    let mut bad_db_saved = SavedCustomization {
        sync_enabled: true,
        slots: BTreeMap::from([("sound_jump".into(), png_rec)]),
        ..Default::default()
    };
    assert!(validate_saved_customization(&mut bad_db_saved).is_err());

    std::fs::remove_dir_all(data_dir).unwrap();
}

#[test]
fn originals_store_never_overwrites_missing_or_corrupted_originals() {
    let data_dir = temp_dir("cust-orig-guard");
    let versions_root = temp_dir("cust-orig-ver");
    let ver_a = setup_roblox_version(&versions_root, "version-a");
    let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
    let orig_bytes = std::fs::read(&arrow_a).unwrap();

    let originals = OriginalsStore::new(&data_dir);
    let entry = originals
        .ensure_captured(
            "version-a",
            "content/textures/Cursors/KeyboardMouse/ArrowCursor.png",
            &arrow_a,
        )
        .unwrap();
    assert!(entry.existed);

    // Overwrite Roblox file with customized bytes, then corrupt original backup.
    let custom_bytes = make_png_bytes(32, 32, [200, 10, 10, 255]);
    std::fs::write(&arrow_a, &custom_bytes).unwrap();
    let backup_file = data_dir
        .join("customization")
        .join("originals")
        .join("version-a")
        .join("files")
        .join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
    std::fs::write(&backup_file, b"corrupted-backup").unwrap();

    // ensure_captured must fail and NOT replace corrupted backup with custom_bytes.
    assert!(
        originals
            .ensure_captured(
                "version-a",
                "content/textures/Cursors/KeyboardMouse/ArrowCursor.png",
                &arrow_a,
            )
            .is_err()
    );
    assert_eq!(std::fs::read(&backup_file).unwrap(), b"corrupted-backup");

    // Removing backup file also fails and never re-captures custom_bytes.
    std::fs::remove_file(&backup_file).unwrap();
    assert!(
        originals
            .ensure_captured(
                "version-a",
                "content/textures/Cursors/KeyboardMouse/ArrowCursor.png",
                &arrow_a,
            )
            .is_err()
    );
    assert!(!backup_file.exists());

    // Corrupting manifest.json also fails and never resets manifest.
    let manifest_path = data_dir
        .join("customization")
        .join("originals")
        .join("version-a")
        .join("manifest.json");
    std::fs::write(&manifest_path, b"{not-valid-json").unwrap();
    assert!(
        originals
            .ensure_captured(
                "version-a",
                "content/textures/Cursors/KeyboardMouse/ArrowCursor.png",
                &arrow_a,
            )
            .is_err()
    );
    assert_eq!(std::fs::read(&manifest_path).unwrap(), b"{not-valid-json");

    let _ = orig_bytes;
    std::fs::remove_dir_all(data_dir).unwrap();
    std::fs::remove_dir_all(versions_root).unwrap();
}
