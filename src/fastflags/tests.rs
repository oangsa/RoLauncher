use super::*;
use base64::Engine as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn create_player_version(root: &std::path::Path, version: &str) -> PathBuf {
    let dir = root.join(version);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("RobloxPlayerBeta.exe"), b"fixture-player").unwrap();
    dir
}

#[test]
fn sha256_matches_nist_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn allowlist_catalog_contains_all_18_official_player_flags() {
    assert_eq!(ALLOWLIST_CATALOG.len(), 18);
    let mut names = BTreeSet::new();
    for entry in ALLOWLIST_CATALOG {
        assert!(names.insert(entry.name), "duplicate flag {}", entry.name);
        assert!(has_valid_fastflag_syntax(entry.name));
    }
    assert_eq!(names.len(), 18);
}

#[test]
fn json_parsing_normalizes_scalars_and_reports_syntax_duplicate_and_size_errors() {
    let (ok, _) = validate_json_strict(
        r#"{"FIntDebugForceMSAASamples": 2, "DFFlagDisableDPIScale": true, "FFlagDebugSkyGray": "false"}"#,
    )
    .expect("valid allowlisted json");
    assert_eq!(ok.get("FIntDebugForceMSAASamples").unwrap(), "2");
    assert_eq!(ok.get("DFFlagDisableDPIScale").unwrap(), "True");
    assert_eq!(ok.get("FFlagDebugSkyGray").unwrap(), "False");

    let syntax = validate_json_strict(r#"{"FIntDebugForceMSAASamples": }"#).unwrap_err();
    assert_eq!(syntax[0].code, ValidationCode::JsonSyntax);
    assert!(syntax[0].message.contains("line 1"));

    let not_obj = validate_json_strict("[1, 2, 3]").unwrap_err();
    assert_eq!(not_obj[0].code, ValidationCode::NotJsonObject);

    let dup =
        validate_json_strict(r#"{"FIntDebugForceMSAASamples": 2, "FIntDebugForceMSAASamples": 4}"#)
            .unwrap_err();
    assert_eq!(dup[0].code, ValidationCode::DuplicateKey);

    let huge = format!(
        "{{\"FIntDebugForceMSAASamples\": \"{}\"}}",
        "1".repeat(MAX_JSON_BYTES)
    );
    let too_large = validate_json_strict(&huge).unwrap_err();
    assert_eq!(too_large[0].code, ValidationCode::OversizedInput);
}

#[test]
fn validation_rejects_bad_types_ranges_and_non_allowlisted_flags_while_preserving_drafts() {
    let bad_types = validate_json_strict(
        r#"{"FIntDebugForceMSAASamples": 1.5, "DFFlagDisableDPIScale": null}"#,
    )
    .unwrap_err();
    assert!(
        bad_types
            .iter()
            .all(|i| i.code == ValidationCode::InvalidValueType)
    );

    let out_of_range = validate_json_strict(
        r#"{"FIntDebugForceMSAASamples": 3, "DFIntDebugFRMQualityLevelOverride": 22}"#,
    )
    .unwrap_err();
    assert!(
        out_of_range
            .iter()
            .any(|i| i.code == ValidationCode::OutOfRangeValue
                && i.flag.as_deref() == Some("FIntDebugForceMSAASamples"))
    );
    assert!(
        out_of_range
            .iter()
            .any(|i| i.code == ValidationCode::OutOfRangeValue
                && i.flag.as_deref() == Some("DFIntDebugFRMQualityLevelOverride"))
    );

    let inspected = inspect_import_json(
        r#"{"FIntDebugForceMSAASamples": 4, "DFIntTaskSchedulerTargetFps": 120, "dfflagdisabledpiscale": true, "FooBar": "1"}"#,
    )
    .expect("JSON parses into inspection");
    assert!(!inspected.is_strictly_valid());
    assert_eq!(
        inspected
            .supported
            .get("FIntDebugForceMSAASamples")
            .map(String::as_str),
        Some("4")
    );
    assert_eq!(
        inspected
            .unsupported
            .get("DFIntTaskSchedulerTargetFps")
            .map(String::as_str),
        Some("120")
    );
    assert_eq!(
        inspected
            .unsupported
            .get("dfflagdisabledpiscale")
            .map(String::as_str),
        Some("True")
    );
    assert!(inspected.issues.iter().any(|i| {
        i.code == ValidationCode::CaseMismatch
            && i.flag.as_deref() == Some("dfflagdisabledpiscale")
            && i.message.contains("DFFlagDisableDPIScale")
    }));
    assert!(inspected.issues.iter().any(|i| {
        i.code == ValidationCode::InvalidFlagSyntax && i.flag.as_deref() == Some("FooBar")
    }));
}

#[test]
fn cross_flag_rules_and_graphics_presets_round_trip() {
    let mut flags = BTreeMap::new();
    apply_preset_patch(
        &mut flags,
        &GraphicsPresetPatch {
            msaa: Some(MsaaPreset::X4),
            texture_quality: Some(TextureQualityPreset::High3),
            renderer: Some(RendererPreset::Vulkan),
            dpi_scaling: Some(DpiScalingPreset::PreserveFullResolution),
            fullscreen: Some(FullscreenPreset::ExclusiveD3D11),
            frm_quality: Some(FrmQualityPreset::Level(10)),
            mesh_detail: Some(MeshDetailPreset::Medium),
            grass: Some(GrassPreset::Hidden),
        },
    );
    let (normalized, _warnings) = validate_flags_strict(&flags).expect("valid combined presets");
    let projected = GraphicsPresets::from_flags(&normalized);
    assert_eq!(projected.msaa, MsaaPreset::X4);
    assert_eq!(projected.texture_quality, TextureQualityPreset::High3);
    assert_eq!(projected.renderer, RendererPreset::Vulkan);
    assert_eq!(
        projected.dpi_scaling,
        DpiScalingPreset::PreserveFullResolution
    );
    assert_eq!(projected.fullscreen, FullscreenPreset::ExclusiveD3D11);
    assert_eq!(projected.frm_quality, FrmQualityPreset::Level(10));
    assert_eq!(projected.mesh_detail, MeshDetailPreset::Medium);
    assert_eq!(projected.grass, GrassPreset::Hidden);

    // Resetting individual presets back to Default removes their managed keys.
    apply_preset_patch(
        &mut flags,
        &GraphicsPresetPatch {
            msaa: Some(MsaaPreset::Default),
            texture_quality: Some(TextureQualityPreset::Default),
            renderer: Some(RendererPreset::Default),
            dpi_scaling: Some(DpiScalingPreset::Default),
            fullscreen: Some(FullscreenPreset::Default),
            frm_quality: Some(FrmQualityPreset::Default),
            mesh_detail: Some(MeshDetailPreset::Default),
            grass: Some(GrassPreset::Default),
        },
    );
    assert!(flags.is_empty());

    // Conflicting renderers
    let mut conflict = BTreeMap::new();
    conflict.insert("FFlagDebugGraphicsPreferD3D11".into(), "True".into());
    conflict.insert("FFlagDebugGraphicsPreferVulkan".into(), "True".into());
    let err = validate_flags_strict(&conflict).unwrap_err();
    assert!(
        err.iter()
            .any(|i| i.code == ValidationCode::ConflictingFlags)
    );

    // Grass min > max
    let mut grass_bad = BTreeMap::new();
    grass_bad.insert("FIntFRMMinGrassDistance".into(), "200".into());
    grass_bad.insert("FIntFRMMaxGrassDistance".into(), "100".into());
    let err = validate_flags_strict(&grass_bad).unwrap_err();
    assert!(
        err.iter()
            .any(|i| i.code == ValidationCode::ConflictingFlags)
    );

    // Missing companion texture override flag
    let mut tex_bad = BTreeMap::new();
    tex_bad.insert("DFIntTextureQualityOverride".into(), "1".into());
    let err = validate_flags_strict(&tex_bad).unwrap_err();
    assert!(
        err.iter()
            .any(|i| i.code == ValidationCode::MissingCompanionFlag)
    );
}

#[test]
fn installation_discovery_handles_missing_studio_files_and_version_selection() {
    let missing = temp_dir("ff-missing-root").join("does-not-exist");
    let report = discover_installations_in(&missing, None);
    assert_eq!(report.selection_reason, SelectionReason::None);
    assert!(report.installed_versions.is_empty());

    let root = temp_dir("ff-versions");
    std::fs::write(root.join("RobloxStudioInstaller.exe"), b"ignored").unwrap();
    let studio_dir = root.join("version-studio");
    std::fs::create_dir_all(&studio_dir).unwrap();
    std::fs::write(studio_dir.join("RobloxStudioBeta.exe"), b"studio").unwrap();

    create_player_version(&root, "version-old");
    std::thread::sleep(Duration::from_millis(25));
    create_player_version(&root, "version-new");

    let by_hint = discover_installations_in(&root, Some("version-old"));
    assert_eq!(by_hint.active_version.as_deref(), Some("version-old"));
    assert_eq!(by_hint.selection_reason, SelectionReason::Registry);
    assert_eq!(
        by_hint.installed_versions,
        vec!["version-new", "version-old"]
    );

    let by_mtime = discover_installations_in(&root, Some("version-stale"));
    assert_eq!(by_mtime.active_version.as_deref(), Some("version-new"));
    assert_eq!(by_mtime.selection_reason, SelectionReason::NewestExecutable);

    std::fs::remove_dir_all(root.parent().unwrap().join(root.file_name().unwrap())).unwrap();
}

#[test]
fn safe_sync_preserves_unrelated_keys_detects_conflicts_and_rolls_back_atomically() {
    let root = temp_dir("ff-sync-versions");
    let data = temp_dir("ff-sync-data");
    let ver_dir = create_player_version(&root, "version-aaa");
    let settings_dir = ver_dir.join("ClientSettings");
    std::fs::create_dir_all(&settings_dir).unwrap();
    let settings_path = settings_dir.join("ClientAppSettings.json");
    let original_bytes =
        br#"{"ExternalCustomKey":"keep-me","DFIntDebugFRMQualityLevelOverride":2}"#;
    std::fs::write(&settings_path, original_bytes).unwrap();

    let install = discover_installations_in(&root, Some("version-aaa"));
    let backups = FastFlagBackupStore::new(&data);

    let prev = SavedFastFlags::default();
    let mut next = SavedFastFlags {
        sync_enabled: true,
        flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
        revision: 1,
        ..Default::default()
    };

    synchronize_client_settings(
        &root,
        &install,
        &backups,
        &prev,
        &mut next,
        ConflictPolicy::RequireClean,
    )
    .expect("first apply succeeds and preserves unrelated key");

    let list = backups.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].reason, "pre_first_apply");
    assert!(list[0].has_disk_snapshot);

    let disk_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(disk_json["ExternalCustomKey"], "keep-me");
    assert_eq!(disk_json["FIntDebugForceMSAASamples"], "2");

    // Atomic write failure leaves previous disk file intact and leaves no .tmp files.
    sync::inject_next_sync_write_failure();
    let mut failed_next = next.clone();
    failed_next
        .flags
        .insert("DFFlagDisableDPIScale".into(), "True".into());
    let err = synchronize_client_settings(
        &root,
        &install,
        &backups,
        &next,
        &mut failed_next,
        ConflictPolicy::RequireClean,
    )
    .unwrap_err();
    assert!(matches!(err, SyncError::Io(_)));
    let after_fail_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    assert!(after_fail_json.get("DFFlagDisableDPIScale").is_none());
    assert!(
        std::fs::read_dir(&settings_dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp"))
    );

    // External modification detected under RequireClean, allowed under BackupAndMerge.
    std::fs::write(
        &settings_path,
        br#"{"ExternalCustomKey":"edited","FIntDebugForceMSAASamples":"2"}"#,
    )
    .unwrap();
    let conflict_err = synchronize_client_settings(
        &root,
        &install,
        &backups,
        &next,
        &mut failed_next,
        ConflictPolicy::RequireClean,
    )
    .unwrap_err();
    assert!(matches!(conflict_err, SyncError::ExternalModification(_)));

    synchronize_client_settings(
        &root,
        &install,
        &backups,
        &next,
        &mut failed_next,
        ConflictPolicy::BackupAndMerge,
    )
    .expect("BackupAndMerge merges cleanly");

    // Disabling sync removes only RoLauncher-managed keys and leaves ExternalCustomKey.
    let before_disable = failed_next.clone();
    failed_next.sync_enabled = false;
    synchronize_client_settings(
        &root,
        &install,
        &backups,
        &before_disable,
        &mut failed_next,
        ConflictPolicy::RequireClean,
    )
    .expect("disable cleanup succeeds");
    let cleaned: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(cleaned["ExternalCustomKey"], "edited");
    assert!(cleaned.get("FIntDebugForceMSAASamples").is_none());

    // Malformed JSON handling + raw snapshot restore.
    std::fs::write(&settings_path, b"{broken-json").unwrap();
    let malformed_prev = SavedFastFlags::default();
    let mut malformed_next = SavedFastFlags {
        sync_enabled: true,
        flags: BTreeMap::from([("DFFlagDisableDPIScale".into(), "True".into())]),
        revision: 1,
        ..Default::default()
    };
    let malformed_err = synchronize_client_settings(
        &root,
        &install,
        &backups,
        &malformed_prev,
        &mut malformed_next,
        ConflictPolicy::BackupAndMerge,
    )
    .unwrap_err();
    assert!(matches!(malformed_err, SyncError::MalformedExistingJson(_)));

    synchronize_client_settings(
        &root,
        &install,
        &backups,
        &malformed_prev,
        &mut malformed_next,
        ConflictPolicy::BackupAndReplace,
    )
    .expect("BackupAndReplace overwrites malformed file after backup");
    let raw_backup = backups
        .list()
        .unwrap()
        .into_iter()
        .find(|b| b.reason == "pre_malformed_replace")
        .expect("pre_malformed_replace backup created");
    let record = backups.read(&raw_backup.name).unwrap();
    let raw_bytes = base64::engine::general_purpose::STANDARD
        .decode(record.disk_raw_base64.unwrap())
        .unwrap();
    restore_raw_disk_snapshot(&root, &install, &raw_bytes).unwrap();
    assert_eq!(std::fs::read(&settings_path).unwrap(), b"{broken-json");

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn sync_resolves_an_external_renderer_conflict_when_overwrite_is_allowed() {
    let root = temp_dir("ff-renderer-versions");
    let data = temp_dir("ff-renderer-data");
    let version = create_player_version(&root, "version-a");
    let dir = version.join("ClientSettings");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ClientAppSettings.json");
    let bytes = br#"{"fflagdebuggraphicsprefervulkan":true,"FFlagDebugGraphicsPreferOpenGL":"True","Unrelated":42}"#;
    std::fs::write(&path, bytes).unwrap();
    let installation = discover_installations_in(&root, Some("version-a"));
    let backups = FastFlagBackupStore::new(&data);
    let previous = SavedFastFlags::default();
    let mut next = SavedFastFlags {
        sync_enabled: true,
        flags: BTreeMap::from([("FFlagDebugGraphicsPreferD3D11".into(), "True".into())]),
        ..Default::default()
    };
    let error = synchronize_client_settings(
        &root,
        &installation,
        &backups,
        &previous,
        &mut next,
        ConflictPolicy::RequireClean,
    )
    .unwrap_err();
    assert!(matches!(error, SyncError::ExternalModification(_)));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(backups.list().unwrap().is_empty());

    for policy in [
        ConflictPolicy::BackupAndMerge,
        ConflictPolicy::BackupAndReplace,
    ] {
        std::fs::write(&path, bytes).unwrap();
        synchronize_client_settings(&root, &installation, &backups, &previous, &mut next, policy)
            .unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "FFlagDebugGraphicsPreferD3D11": "True",
                "Unrelated": 42,
            })
        );
    }
    let created = backups.list().unwrap();
    assert_eq!(created.len(), 2);
    for backup in created {
        let snapshot = backups.read(&backup.name).unwrap().disk_raw_base64.unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(snapshot)
                .unwrap(),
            bytes
        );
    }
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn disabling_sync_preserves_external_keys_even_when_present_in_new_draft() {
    let root = temp_dir("ff-disable-draft-versions");
    let data = temp_dir("ff-disable-draft-data");
    let ver_dir = create_player_version(&root, "version-aaa");
    let settings_path = ver_dir
        .join("ClientSettings")
        .join("ClientAppSettings.json");
    std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
    std::fs::write(
        &settings_path,
        br#"{"ExternalCustomKey":"keep-me","DFIntDebugFRMQualityLevelOverride":2}"#,
    )
    .unwrap();

    let install = discover_installations_in(&root, Some("version-aaa"));
    let backups = FastFlagBackupStore::new(&data);

    let prev = SavedFastFlags::default();
    let mut applied = SavedFastFlags {
        sync_enabled: true,
        flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
        revision: 1,
        ..Default::default()
    };
    synchronize_client_settings(
        &root,
        &install,
        &backups,
        &prev,
        &mut applied,
        ConflictPolicy::RequireClean,
    )
    .expect("initial apply succeeds");

    // Disable sync while the user's new draft includes a flag already owned externally on disk.
    let mut disabled = applied.clone();
    disabled.sync_enabled = false;
    disabled
        .flags
        .insert("DFIntDebugFRMQualityLevelOverride".into(), "10".into());
    disabled.revision = 2;

    synchronize_client_settings(
        &root,
        &install,
        &backups,
        &applied,
        &mut disabled,
        ConflictPolicy::RequireClean,
    )
    .expect("disable cleanup succeeds");

    let disk_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(disk_json["ExternalCustomKey"], "keep-me");
    assert_eq!(disk_json["DFIntDebugFRMQualityLevelOverride"], 2);
    assert!(disk_json.get("FIntDebugForceMSAASamples").is_none());

    // Also verify when the draft-overlapping external key is the sole remaining key on disk.
    let ver_b = create_player_version(&root, "version-bbb");
    let settings_b = ver_b.join("ClientSettings").join("ClientAppSettings.json");
    std::fs::create_dir_all(settings_b.parent().unwrap()).unwrap();
    std::fs::write(&settings_b, br#"{"DFIntDebugFRMQualityLevelOverride":2}"#).unwrap();

    let install_b = discover_installations_in(&root, Some("version-bbb"));
    let mut applied_b = SavedFastFlags {
        sync_enabled: true,
        flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
        revision: 1,
        ..Default::default()
    };
    synchronize_client_settings(
        &root,
        &install_b,
        &backups,
        &SavedFastFlags::default(),
        &mut applied_b,
        ConflictPolicy::RequireClean,
    )
    .expect("initial apply on version-bbb succeeds");

    let mut disabled_b = applied_b.clone();
    disabled_b.sync_enabled = false;
    disabled_b
        .flags
        .insert("DFIntDebugFRMQualityLevelOverride".into(), "10".into());
    synchronize_client_settings(
        &root,
        &install_b,
        &backups,
        &applied_b,
        &mut disabled_b,
        ConflictPolicy::RequireClean,
    )
    .expect("disable cleanup preserves sole external key");
    assert!(settings_b.is_file());
    let disk_b: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_b).unwrap()).unwrap();
    assert_eq!(disk_b["DFIntDebugFRMQualityLevelOverride"], 2);
    assert!(disk_b.get("FIntDebugForceMSAASamples").is_none());

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn version_transition_preserves_external_keys_matching_previous_version_managed_keys() {
    let root = temp_dir("ff-version-scope-versions");
    let data = temp_dir("ff-version-scope-data");
    let ver_old = create_player_version(&root, "version-old");
    let old_settings = ver_old
        .join("ClientSettings")
        .join("ClientAppSettings.json");
    let install_old = discover_installations_in(&root, Some("version-old"));
    let backups = FastFlagBackupStore::new(&data);

    let mut applied_old = SavedFastFlags {
        sync_enabled: true,
        flags: BTreeMap::from([
            ("FIntDebugForceMSAASamples".into(), "2".into()),
            ("DFFlagDisableDPIScale".into(), "True".into()),
        ]),
        revision: 1,
        ..Default::default()
    };
    synchronize_client_settings(
        &root,
        &install_old,
        &backups,
        &SavedFastFlags::default(),
        &mut applied_old,
        ConflictPolicy::RequireClean,
    )
    .expect("initial apply in version-old succeeds");
    let old_disk_before = std::fs::read(&old_settings).unwrap();

    // Roblox updates to version-new, which already has an external ClientAppSettings.json
    // containing a key that RoLauncher happened to manage in version-old.
    let ver_new = create_player_version(&root, "version-new");
    let new_settings = ver_new
        .join("ClientSettings")
        .join("ClientAppSettings.json");
    std::fs::create_dir_all(new_settings.parent().unwrap()).unwrap();
    let new_external_bytes = br#"{"FIntDebugForceMSAASamples":4,"ExternalNewKey":"keep-new"}"#;
    std::fs::write(&new_settings, new_external_bytes).unwrap();
    let install_new = discover_installations_in(&root, Some("version-new"));

    // Resetting (sync_enabled=true, empty flags) or disabling sync in version-new must not strip
    // keys that were only managed in version-old.
    let mut reset_new = applied_old.clone();
    reset_new.flags.clear();
    synchronize_client_settings(
        &root,
        &install_new,
        &backups,
        &applied_old,
        &mut reset_new,
        ConflictPolicy::BackupAndMerge,
    )
    .expect("reset in version-new preserves external keys");
    let after_reset: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&new_settings).unwrap()).unwrap();
    assert_eq!(after_reset["FIntDebugForceMSAASamples"], 4);
    assert_eq!(after_reset["ExternalNewKey"], "keep-new");

    // Restore original external bytes and test disabling sync in version-new.
    std::fs::write(&new_settings, new_external_bytes).unwrap();
    let mut disabled_new = applied_old.clone();
    disabled_new.sync_enabled = false;
    synchronize_client_settings(
        &root,
        &install_new,
        &backups,
        &applied_old,
        &mut disabled_new,
        ConflictPolicy::RequireClean,
    )
    .expect("disable in version-new leaves external file intact");
    assert_eq!(std::fs::read(&new_settings).unwrap(), new_external_bytes);

    // Applying a different flag in version-new preserves FIntDebugForceMSAASamples: 4 from version-new.
    let mut next_new = applied_old.clone();
    next_new.flags = BTreeMap::from([("DFFlagDisableDPIScale".into(), "True".into())]);
    next_new.revision = 2;
    synchronize_client_settings(
        &root,
        &install_new,
        &backups,
        &applied_old,
        &mut next_new,
        ConflictPolicy::RequireClean,
    )
    .expect("save in version-new preserves external key from new install");

    let new_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&new_settings).unwrap()).unwrap();
    assert_eq!(new_json["FIntDebugForceMSAASamples"], 4);
    assert_eq!(new_json["ExternalNewKey"], "keep-new");
    assert_eq!(new_json["DFFlagDisableDPIScale"], "True");
    assert_eq!(
        next_new.last_applied_version.as_deref(),
        Some("version-new")
    );
    assert_eq!(
        next_new.managed_keys_on_disk,
        BTreeSet::from(["DFFlagDisableDPIScale".to_string()])
    );
    assert_eq!(std::fs::read(&old_settings).unwrap(), old_disk_before);
    assert!(
        backups
            .list()
            .unwrap()
            .iter()
            .any(|b| b.reason == "pre_first_apply"
                && b.disk_version.as_deref() == Some("version-new"))
    );

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn reconciled_catalog_and_status_distinguish_written_from_verified_and_surface_errors() {
    assert_eq!(
        lookup_flag("DFFlagTextureQualityOverrideEnabled")
            .unwrap()
            .runtime_status,
        FlagRuntimeStatus::DeprecatedOrRemoved
    );
    assert_eq!(
        lookup_flag("DFIntTextureQualityOverride")
            .unwrap()
            .runtime_status,
        FlagRuntimeStatus::DeprecatedOrRemoved
    );
    assert_eq!(
        lookup_flag("FFlagDebugGraphicsPreferOpenGL")
            .unwrap()
            .runtime_status,
        FlagRuntimeStatus::IgnoredOnCurrentClient
    );
    assert_eq!(
        lookup_flag("FFlagDebugGraphicsPreferVulkan")
            .unwrap()
            .runtime_status,
        FlagRuntimeStatus::VerifiedEffective
    );

    let root = std::env::temp_dir().join(format!("ff-status-{}", uuid::Uuid::new_v4()));
    let data = std::env::temp_dir().join(format!("ff-status-data-{}", uuid::Uuid::new_v4()));
    let ver_a = root.join("version-a");
    std::fs::create_dir_all(&ver_a).unwrap();
    std::fs::write(ver_a.join("RobloxPlayerBeta.exe"), b"player").unwrap();

    let install = discover_installations_in(&root, Some("version-a"));
    let backups = FastFlagBackupStore::new(&data);
    let prev = SavedFastFlags::default();
    let mut saved = SavedFastFlags {
        sync_enabled: true,
        flags: BTreeMap::from([
            ("DFFlagTextureQualityOverrideEnabled".into(), "True".into()),
            ("DFIntTextureQualityOverride".into(), "1".into()),
        ]),
        ..Default::default()
    };
    synchronize_client_settings(
        &root,
        &install,
        &backups,
        &prev,
        &mut saved,
        ConflictPolicy::RequireClean,
    )
    .unwrap();

    let written = inspect_sync_status_with_runtime(&root, &install, &saved, 0, None, None);
    assert_eq!(written.kind, SyncStatusKind::WrittenToDisk);
    assert!(!written.runtime_effect_verified);
    assert!(written.message.contains("not verified"));
    assert!(written.effective_flag_warning.is_some());

    let failed =
        inspect_sync_status_with_runtime(&root, &install, &saved, 0, Some("disk error"), None);
    assert_eq!(failed.kind, SyncStatusKind::SyncFailed);
    assert_eq!(failed.last_sync_error.as_deref(), Some("disk error"));

    let mismatch = inspect_sync_status_with_runtime(
        &root,
        &install,
        &saved,
        0,
        None,
        Some("Launched version differs"),
    );
    assert_eq!(mismatch.kind, SyncStatusKind::InstallationMismatch);
    assert_eq!(
        mismatch.mismatch_reason.as_deref(),
        Some("Launched version differs")
    );

    let (_issues, warnings) = validate_cross_flag_rules(&BTreeMap::from([(
        "FFlagDebugGraphicsPreferOpenGL".into(),
        "True".into(),
    )]));
    assert!(warnings.iter().any(|w| w.contains("OpenGL")));

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(data);
}
