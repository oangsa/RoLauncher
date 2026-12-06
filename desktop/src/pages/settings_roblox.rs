//! Settings → Roblox page: Basic Graphics Settings, FastFlag Editor, Import/Export, and Backup/Restore.

use crate::app::{RoLauncherApp, on_action, on_select};
use crate::components::menu::{info_tip, settings_dropdown};
use crate::components::primitives::{
    BannerTone, ButtonVariant, badge, banner, button, card, checkbox, section_title,
    segmented_control, settings_checkbox, settings_row, settings_rows,
};
use crate::domain::fastflags::{
    CatalogEntryView, DpiScalingPreset, FrmQualityPreset, FullscreenPreset, GraphicsPresetsView,
    GrassPreset, MeshDetailPreset, MsaaPreset, RendererPreset, TextureQualityPreset,
    apply_dpi_preset, apply_frm_preset, apply_fullscreen_preset, apply_grass_preset,
    apply_mesh_preset, apply_msaa_preset, apply_renderer_preset, apply_texture_preset,
    format_flags_json,
};
use crate::state::{ActiveModal, ConfirmAction, ConfirmModal, OpenMenu, RobloxSection};
use gpui::{
    Animation, AnimationExt, AnyElement, ClipboardItem, Context, Window, div, prelude::*, px,
};
use std::collections::HashSet;
use std::time::Duration;

pub fn render(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let busy = app.busy;
    let section = app.customization.section;
    let section_bar = div().flex().flex_row().child(segmented_control(
        "roblox-section-seg",
        &[
            ("client", "Client"),
            ("graphics", "Graphics"),
            ("fastflags", "Advanced FastFlags"),
            ("customization", "Customization"),
        ],
        section.key(),
        false,
        &theme,
        &density,
        on_select(cx, |this, key, _w, cx| {
            let next = RobloxSection::from_key(&key);
            switch_section(this, next, cx);
        }),
    ));

    if section == RobloxSection::Client {
        return div()
            .flex()
            .flex_col()
            .gap(px(density.section_gap))
            .child(section_bar)
            .child(section_content(
                section,
                super::settings_roblox_client::render(app, window, cx),
                cx.reduce_motion(),
            ))
            .into_any_element();
    }

    if section == RobloxSection::Customization {
        return div()
            .flex()
            .flex_col()
            .gap(px(density.section_gap))
            .child(section_bar)
            .child(section_content(
                section,
                super::settings_roblox_customization::render(app, window, cx),
                cx.reduce_motion(),
            ))
            .into_any_element();
    }

    let loaded = app.fastflags.loaded;
    let advanced = section == RobloxSection::FastFlagEditor;
    let unsaved = app.fastflags.has_unsaved_changes();
    let has_unsupported = !app.fastflags.unsupported_draft.is_empty();
    let has_issues = !app.fastflags.validation_issues.is_empty();

    let view = app.fastflags.view.clone();
    let sync_status = view.as_ref().map(|v| &v.sync_status);
    let install = view.as_ref().map(|v| &v.installation);
    let catalog = view.as_ref().map(|v| v.catalog.clone()).unwrap_or_default();

    let (status_label, status_fg, status_bg, status_border) =
        match sync_status.map(|s| s.kind.as_str()) {
            Some("written_to_disk" | "applied") => (
                "Written to disk",
                theme.info,
                theme.info_bg,
                theme.info_border,
            ),
            Some("restart_required") => (
                "Restart Roblox",
                theme.warning,
                theme.warning_bg,
                theme.warning_border,
            ),
            Some("version_update_detected") => (
                "Update detected",
                theme.warning,
                theme.warning_bg,
                theme.warning_border,
            ),
            Some("installation_mismatch") => (
                "Install mismatch",
                theme.warning,
                theme.warning_bg,
                theme.warning_border,
            ),
            Some("sync_failed") => (
                "Sync failed",
                theme.danger,
                theme.danger_bg,
                theme.danger_border,
            ),
            Some("external_modification" | "malformed_external_json") => (
                "External change",
                theme.danger,
                theme.danger_bg,
                theme.danger_border,
            ),
            Some("roblox_missing") => (
                "Roblox not found",
                theme.text_secondary,
                theme.bg_surface_elevated,
                theme.border_strong,
            ),
            Some("sync_disabled") => (
                "Saved only",
                theme.text_secondary,
                theme.bg_surface_elevated,
                theme.border_strong,
            ),
            _ => (
                "Loading…",
                theme.text_secondary,
                theme.bg_surface_elevated,
                theme.border_strong,
            ),
        };

    let active_ver_text = install
        .and_then(|i| i.active_version.as_deref())
        .map(|v| format!("Player: {v}"))
        .unwrap_or_else(|| "Player unavailable".to_string());

    let status_message = sync_status
        .map(|s| s.message.clone())
        .unwrap_or_else(|| "Loading Roblox FastFlag status…".to_string());

    let is_external_conflict = sync_status
        .is_some_and(|s| s.kind == "external_modification" || s.kind == "malformed_external_json");
    let is_sync_failed = sync_status.is_some_and(|s| s.kind == "sync_failed");
    let is_install_mismatch = sync_status.is_some_and(|s| s.kind == "installation_mismatch");
    let flag_warning = sync_status.and_then(|s| s.effective_flag_warning.clone());

    let save_label = if app.fastflags.draft_sync_enabled {
        "Apply"
    } else {
        "Save"
    };
    let can_save = loaded && !busy && !has_unsupported && !has_issues;

    let mut status_card = card(&theme, &density)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title(
                    "Sync",
                    advanced.then(|| active_ver_text.into()),
                    &theme,
                    &density,
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .when(unsaved, |row| {
                            row.child(badge(
                                "Unsaved changes",
                                theme.warning,
                                theme.warning_bg,
                                theme.warning_border,
                                &density,
                            ))
                        })
                        .child(badge(
                            status_label,
                            status_fg,
                            status_bg,
                            status_border,
                            &density,
                        )),
                ),
        )
        .child(settings_checkbox(
            "roblox-ff-sync-toggle",
            "Sync with Roblox",
            "Writes supported flags to the active Roblox configuration.",
            Some(
                info_tip(
                    ("roblox-sync", 0),
                    "Set the frame cap in Roblox Settings › Maximum Framerate.",
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )
                .into_any_element(),
            ),
            app.fastflags.draft_sync_enabled,
            busy || !loaded,
            &theme,
            &density,
            on_action(cx, |this, _, cx| {
                this.fastflags.draft_sync_enabled = !this.fastflags.draft_sync_enabled;
                cx.notify();
            }),
        ))
        .child(
            div()
                .text_size(px(density.font_caption))
                .text_color(theme.text_secondary)
                .child(status_message.clone()),
        );

    if is_sync_failed {
        let err_text = sync_status
            .and_then(|s| s.last_sync_error.as_deref())
            .unwrap_or(&status_message)
            .to_string();
        status_card = status_card.child(banner(
            "ff-sync-failed-banner",
            BannerTone::Danger,
            err_text,
            None,
            None,
            &theme,
            &density,
        ));
    }

    if is_install_mismatch {
        let mismatch_text = sync_status
            .and_then(|s| s.mismatch_reason.as_deref())
            .unwrap_or(&status_message)
            .to_string();
        status_card = status_card.child(banner(
            "ff-install-mismatch-banner",
            BannerTone::Warning,
            mismatch_text,
            None,
            None,
            &theme,
            &density,
        ));
    }

    if let Some(warn) = flag_warning {
        status_card = status_card.child(banner(
            "ff-compat-warning-banner",
            BannerTone::Warning,
            warn,
            None,
            None,
            &theme,
            &density,
        ));
    }

    if !advanced && (has_unsupported || has_issues) {
        status_card = status_card.child(banner(
            "ff-review-draft",
            BannerTone::Warning,
            "Review flag errors before saving.",
            Some((
                "Open Advanced",
                Box::new(on_action(cx, |this, _, cx| {
                    switch_section(this, RobloxSection::FastFlagEditor, cx);
                })),
            )),
            None,
            &theme,
            &density,
        ));
    }

    if is_external_conflict {
        status_card = status_card.child(banner(
            "ff-external-conflict-banner",
            BannerTone::Warning,
            "Roblox settings changed outside RoLauncher.",
            Some((
                "Import external",
                Box::new(on_action(cx, |this, _, cx| {
                    switch_section(this, RobloxSection::FastFlagEditor, cx);
                    this.import_external_fastflags(cx);
                })),
            )),
            None,
            &theme,
            &density,
        ));
    }

    status_card = status_card.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.0))
            .child(button(
                "ff-save-btn",
                save_label,
                ButtonVariant::Primary,
                !can_save,
                false,
                &theme,
                &density,
                on_action(cx, |this, _w, cx| this.save_fastflags(cx)),
            ))
            .when(is_external_conflict, |row| {
                row.child(button(
                    "ff-overwrite-btn",
                    "Back up & overwrite…",
                    ButtonVariant::Danger,
                    !can_save,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.modal = ActiveModal::Confirm(ConfirmModal {
                            title: "Back up & overwrite ClientAppSettings.json?".into(),
                            body: "RoLauncher backs up the current file before applying your settings.".into(),
                            confirm_label: "Back up & overwrite".into(),
                            dangerous: true,
                            action: ConfirmAction::OverwriteExternalFastFlags,
                        });
                        cx.notify();
                    }),
                ))
            })
            .child(button(
                "ff-discard-btn",
                "Discard",
                ButtonVariant::Secondary,
                busy || !unsaved,
                false,
                &theme,
                &density,
                on_action(cx, |this, _w, cx| this.discard_fastflags_draft(cx)),
            ))
            .when(advanced || !loaded, |row| {
                row.child(button(
                    "ff-refresh-btn",
                    "Refresh",
                    ButtonVariant::Secondary,
                    busy,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| this.refresh_fastflags(false, cx)),
                ))
            }),
    );

    let presets = GraphicsPresetsView::from_flags(&app.fastflags.draft_flags);

    let mut frm_options: Vec<(String, String)> =
        vec![("default".into(), "Default (Roblox automatic)".into())];
    for lvl in 1u8..=21 {
        frm_options.push((format!("level_{lvl}"), format!("Level {lvl}")));
    }
    if matches!(presets.frm_quality, FrmQualityPreset::Custom) {
        frm_options.push(("custom".into(), "Custom".into()));
    }
    let frm_option_refs: Vec<(&str, &str)> = frm_options
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let frm_key = presets.frm_quality.key();

    let msaa_options: &[(&str, &str)] = if presets.msaa == MsaaPreset::Custom {
        &[
            ("default", "Default (Automatic)"),
            ("off_1x", "1x (Disabled)"),
            ("x2", "2x"),
            ("x4", "4x"),
            ("custom", "Custom"),
        ]
    } else {
        &[
            ("default", "Default (Automatic)"),
            ("off_1x", "1x (Disabled)"),
            ("x2", "2x"),
            ("x4", "4x"),
        ]
    };

    let renderer_options: &[(&str, &str)] = if presets.renderer == RendererPreset::Custom
        || presets.renderer == RendererPreset::OpenGL
    {
        &[
            ("default", "Default (Automatic)"),
            ("direct3_d11", "Direct3D 11"),
            ("vulkan", "Vulkan"),
            ("custom", "Custom / Legacy"),
        ]
    } else {
        &[
            ("default", "Default (Automatic)"),
            ("direct3_d11", "Direct3D 11"),
            ("vulkan", "Vulkan"),
        ]
    };

    let dpi_options: &[(&str, &str)] = if presets.dpi_scaling == DpiScalingPreset::Custom {
        &[
            ("default", "Default (Roblox DPI behavior)"),
            (
                "preserve_full_resolution",
                "Disable DPI scaling (native pixels)",
            ),
            ("custom", "Custom"),
        ]
    } else {
        &[
            ("default", "Default (Roblox DPI behavior)"),
            (
                "preserve_full_resolution",
                "Disable DPI scaling (native pixels)",
            ),
        ]
    };

    let fullscreen_options: &[(&str, &str)] = &[
        ("default", "Default (Roblox managed)"),
        (
            "exclusive_d3d11",
            "Direct3D 11 exclusive fullscreen (Alt+Enter)",
        ),
        ("manual_borderless", "Manual borderless fullscreen"),
    ];

    let mesh_options: &[(&str, &str)] = if presets.mesh_detail == MeshDetailPreset::Custom {
        &[
            ("default", "Default (Roblox automatic)"),
            ("lowest", "Lowest (0 / 0 / 0 / 0 studs)"),
            ("low", "Low (100 / 200 / 300 / 400 studs)"),
            ("medium", "Medium (250 / 500 / 750 / 1000 studs)"),
            ("high", "High (500 / 1000 / 1500 / 2000 studs)"),
            ("custom", "Custom"),
        ]
    } else {
        &[
            ("default", "Default (Roblox automatic)"),
            ("lowest", "Lowest (0 / 0 / 0 / 0 studs)"),
            ("low", "Low (100 / 200 / 300 / 400 studs)"),
            ("medium", "Medium (250 / 500 / 750 / 1000 studs)"),
            ("high", "High (500 / 1000 / 1500 / 2000 studs)"),
        ]
    };

    let grass_options: &[(&str, &str)] = if presets.grass == GrassPreset::Custom {
        &[
            ("default", "Default (Roblox automatic)"),
            ("reduced_motion", "Reduced motion (static grass)"),
            ("hidden", "Hidden terrain grass (distance 0)"),
            ("custom", "Custom"),
        ]
    } else {
        &[
            ("default", "Default (Roblox automatic)"),
            ("reduced_motion", "Reduced motion (static grass)"),
            ("hidden", "Hidden terrain grass (distance 0)"),
        ]
    };

    let mut graphics_card =
        card(&theme, &density).child(section_title("Graphics settings", None, &theme, &density));

    if presets.texture_quality != TextureQualityPreset::Default {
        graphics_card = graphics_card.child(banner(
            "ff-legacy-texture-banner",
            BannerTone::Warning,
            "Legacy texture quality override flags are removed in Roblox Player 0.749 and have no effect.",
            Some((
                "Clear legacy flags",
                Box::new(on_action(cx, |this, _w, cx| {
                    apply_texture_preset(
                        &mut this.fastflags.draft_flags,
                        TextureQualityPreset::Default,
                    );
                    this.sync_json_editor_from_draft(cx);
                })),
            )),
            None,
            &theme,
            &density,
        ));
    }

    let quick_flags = [
        (
            OpenMenu::RobloxGraySky,
            "FFlagDebugSkyGray",
            "Gray sky",
            "Replaces skyboxes with flat gray where supported.",
        ),
        (
            OpenMenu::RobloxPauseVoxelLighting,
            "DFFlagDebugPauseVoxelizer",
            "Pause voxel lighting",
            "Pauses lighting grid updates. May leave stale shadows.",
        ),
    ]
    .map(|(menu, name, label, description)| {
        let selected = app
            .fastflags
            .draft_flags
            .get(name)
            .map_or("", String::as_str);
        settings_row(
            label,
            description,
            None,
            settings_dropdown(
                label,
                menu,
                app.open_menu,
                &[("", "Roblox default"), ("True", "On"), ("False", "Off")],
                selected,
                busy || !loaded || !catalog.iter().any(|entry| entry.name == name),
                &theme,
                &density,
                cx,
                move |this, value, _, cx| {
                    if value.is_empty() {
                        this.remove_draft_flag(name, cx);
                    } else {
                        this.set_draft_flag(name.to_owned(), value, cx);
                    }
                },
            ),
            &theme,
            &density,
        )
    });

    let graphics_card = graphics_card.child(settings_rows(
        [
            settings_row(
                "Anti-aliasing (MSAA)",
                "Controls multisample edge smoothing.",
                None,
                settings_dropdown(
                    "Anti-aliasing (MSAA)",
                    OpenMenu::RobloxMsaa,
                    app.open_menu,
                    msaa_options,
                    presets.msaa.key(),
                    busy || !loaded,
                    &theme,
                    &density,
                    cx,
                    |this, val, _w, cx| {
                        apply_msaa_preset(
                            &mut this.fastflags.draft_flags,
                            MsaaPreset::from_key(&val),
                        );
                        this.sync_json_editor_from_draft(cx);
                    },
                ),
                &theme,
                &density,
            ),
            settings_row(
                "Rendering backend",
                "Selects preferred graphics API at Roblox startup.",
                None,
                settings_dropdown(
                    "Rendering backend",
                    OpenMenu::RobloxRenderer,
                    app.open_menu,
                    renderer_options,
                    if presets.renderer == RendererPreset::OpenGL {
                        "custom"
                    } else {
                        presets.renderer.key()
                    },
                    busy || !loaded,
                    &theme,
                    &density,
                    cx,
                    |this, val, _w, cx| {
                        apply_renderer_preset(
                            &mut this.fastflags.draft_flags,
                            RendererPreset::from_key(&val),
                        );
                        this.sync_json_editor_from_draft(cx);
                    },
                ),
                &theme,
                &density,
            ),
            settings_row(
                "Display scaling",
                "Prevents Windows display scaling from reducing render resolution.",
                None,
                settings_dropdown(
                    "Display scaling",
                    OpenMenu::RobloxDpi,
                    app.open_menu,
                    dpi_options,
                    presets.dpi_scaling.key(),
                    busy || !loaded,
                    &theme,
                    &density,
                    cx,
                    |this, val, _w, cx| {
                        apply_dpi_preset(
                            &mut this.fastflags.draft_flags,
                            DpiScalingPreset::from_key(&val),
                        );
                        this.sync_json_editor_from_draft(cx);
                    },
                ),
                &theme,
                &density,
            ),
            settings_row(
                "Fullscreen behavior",
                "Controls Alt+Enter exclusive Direct3D 11 vs borderless fullscreen.",
                None,
                settings_dropdown(
                    "Fullscreen behavior",
                    OpenMenu::RobloxFullscreen,
                    app.open_menu,
                    fullscreen_options,
                    presets.fullscreen.key(),
                    busy || !loaded,
                    &theme,
                    &density,
                    cx,
                    |this, val, _w, cx| {
                        apply_fullscreen_preset(
                            &mut this.fastflags.draft_flags,
                            FullscreenPreset::from_key(&val),
                        );
                        this.sync_json_editor_from_draft(cx);
                    },
                ),
                &theme,
                &density,
            ),
            settings_row(
                "Quality override (FRM)",
                "Locks quality and may affect draw distance.",
                None,
                settings_dropdown(
                    "Quality override (FRM)",
                    OpenMenu::RobloxFrmQuality,
                    app.open_menu,
                    &frm_option_refs,
                    &frm_key,
                    busy || !loaded,
                    &theme,
                    &density,
                    cx,
                    |this, val, _w, cx| {
                        apply_frm_preset(
                            &mut this.fastflags.draft_flags,
                            FrmQualityPreset::from_key(&val),
                        );
                        this.sync_json_editor_from_draft(cx);
                    },
                ),
                &theme,
                &density,
            ),
            settings_row(
                "CSG mesh detail",
                "Sets mesh detail distances in studs.",
                None,
                settings_dropdown(
                    "CSG mesh detail",
                    OpenMenu::RobloxMeshDetail,
                    app.open_menu,
                    mesh_options,
                    presets.mesh_detail.key(),
                    busy || !loaded,
                    &theme,
                    &density,
                    cx,
                    |this, val, _w, cx| {
                        apply_mesh_preset(
                            &mut this.fastflags.draft_flags,
                            MeshDetailPreset::from_key(&val),
                        );
                        this.sync_json_editor_from_draft(cx);
                    },
                ),
                &theme,
                &density,
            ),
            settings_row(
                "Terrain grass",
                "Reduces grass wind animation or hides terrain grass.",
                None,
                settings_dropdown(
                    "Terrain grass",
                    OpenMenu::RobloxGrass,
                    app.open_menu,
                    grass_options,
                    presets.grass.key(),
                    busy || !loaded,
                    &theme,
                    &density,
                    cx,
                    |this, val, _w, cx| {
                        apply_grass_preset(
                            &mut this.fastflags.draft_flags,
                            GrassPreset::from_key(&val),
                        );
                        this.sync_json_editor_from_draft(cx);
                    },
                ),
                &theme,
                &density,
            ),
        ]
        .into_iter()
        .chain(quick_flags),
        &theme,
        &density,
    ));

    // ---- FastFlag Editor Card ----
    let catalog_options: Vec<(String, String)> = catalog
        .iter()
        .map(|entry| {
            (
                entry.name.clone(),
                format!("{} ({})", entry.label, entry.name),
            )
        })
        .collect();
    let catalog_refs: Vec<(&str, &str)> = catalog_options
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let selected_entry = catalog
        .iter()
        .find(|e| e.name == app.fastflags.selected_catalog_flag)
        .or_else(|| catalog.first())
        .cloned();

    let is_selected_bool = selected_entry
        .as_ref()
        .is_some_and(|e| e.value_kind == "bool");
    let current_add_bool = app
        .fastflags
        .draft_flags
        .get(&app.fastflags.selected_catalog_flag)
        .is_some_and(|v| v == "True");

    let add_hint = selected_entry
        .as_ref()
        .map(format_entry_constraints)
        .unwrap_or_default();

    let search_query = app.fastflags.search_input.read(cx).text().to_lowercase();
    let preset_managed_names: HashSet<&str> = catalog
        .iter()
        .filter(|e| e.preset_managed)
        .map(|e| e.name.as_str())
        .collect();

    let filtered_flags: Vec<(String, String, Option<CatalogEntryView>)> = app
        .fastflags
        .draft_flags
        .iter()
        .filter(|(name, _)| {
            app.fastflags.show_preset_flags || !preset_managed_names.contains(name.as_str())
        })
        .filter(|(name, _)| {
            if search_query.is_empty() {
                return true;
            }
            let label = catalog
                .iter()
                .find(|e| &e.name == *name)
                .map(|e| e.label.as_str())
                .unwrap_or("");
            name.to_lowercase().contains(&search_query)
                || label.to_lowercase().contains(&search_query)
        })
        .map(|(name, val)| {
            let meta = catalog.iter().find(|e| &e.name == name).cloned();
            (name.clone(), val.clone(), meta)
        })
        .collect();

    let mut editor_card = card(&theme, &density)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title("FastFlag editor", None, &theme, &density))
                .child(badge(
                    format!("{} active", app.fastflags.draft_flags.len()),
                    theme.text_secondary,
                    theme.bg_surface_elevated,
                    theme.border_strong,
                    &density,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(px(440.0))
                        .min_w_0()
                        .max_w_full()
                        .child(
                            settings_dropdown(
                                "Supported FastFlag",
                                OpenMenu::RobloxAddCatalogFlag,
                                app.open_menu,
                                &catalog_refs,
                                &app.fastflags.selected_catalog_flag,
                                busy || !loaded || catalog_refs.is_empty(),
                                &theme,
                                &density,
                                cx,
                                |this, name, _w, cx| {
                                    this.fastflags.selected_catalog_flag = name;
                                    cx.notify();
                                },
                            )
                            .w_full(),
                        ),
                )
                .child(if is_selected_bool {
                    let selected_flag_name = app.fastflags.selected_catalog_flag.clone();
                    let entity = cx.entity();
                    segmented_control(
                        "ff-add-bool",
                        &[("True", "True"), ("False", "False")],
                        if current_add_bool { "True" } else { "False" },
                        busy || !loaded,
                        &theme,
                        &density,
                        move |val, _w, cx| {
                            let flag_name = selected_flag_name.clone();
                            entity.update(cx, |this, cx| {
                                this.set_draft_flag(flag_name, val, cx);
                            });
                        },
                    )
                    .into_any_element()
                } else {
                    div()
                        .w(px(140.0))
                        .child(app.fastflags.add_value_input.clone())
                        .into_any_element()
                })
                .when(!is_selected_bool, |row| {
                    let selected_meta = selected_entry.clone();
                    row.child(button(
                        "ff-add-flag-btn",
                        "Set flag",
                        ButtonVariant::Secondary,
                        busy || !loaded,
                        false,
                        &theme,
                        &density,
                        on_action(cx, move |this, _w, cx| {
                            let Some(entry) = selected_meta.clone() else {
                                return;
                            };
                            let raw = this
                                .fastflags
                                .add_value_input
                                .read(cx)
                                .text()
                                .trim()
                                .to_string();
                            match validate_scalar_for_entry(&entry, &raw) {
                                Ok(norm) => {
                                    this.set_draft_flag(entry.name, norm, cx);
                                    this.fastflags
                                        .add_value_input
                                        .update(cx, |ti, cx| ti.set_text("", cx));
                                }
                                Err(msg) => this.show_error(msg, cx),
                            }
                        }),
                    ))
                }),
        );

    if !add_hint.is_empty() {
        editor_card = editor_card.child(
            div()
                .text_size(px(density.font_caption))
                .text_color(theme.text_muted)
                .child(add_hint),
        );
    }

    editor_card = editor_card.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(220.0))
                    .child(app.fastflags.search_input.clone()),
            )
            .child(checkbox(
                "ff-show-presets-check",
                app.fastflags.show_preset_flags,
                Some("Show graphics preset flags".into()),
                false,
                &theme,
                &density,
                on_action(cx, |this, _w, cx| {
                    this.fastflags.show_preset_flags = !this.fastflags.show_preset_flags;
                    cx.notify();
                }),
            )),
    );

    if filtered_flags.is_empty() {
        editor_card = editor_card.child(
            div()
                .p(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(theme.border_subtle)
                .text_size(px(density.font_body))
                .text_color(theme.text_muted)
                .child("No matching flags."),
        );
    } else {
        let mut rows = div().flex().flex_col().gap(px(6.0));
        for (idx, (flag_name, flag_val, meta)) in filtered_flags.into_iter().enumerate() {
            let is_editing = app.fastflags.edit_flag_name.as_deref() == Some(flag_name.as_str());
            let label = meta
                .as_ref()
                .map(|m| m.label.as_str())
                .unwrap_or("Allowlisted flag");
            let is_bool = meta.as_ref().is_some_and(|m| m.value_kind == "bool");
            let fn_del = flag_name.clone();
            let fn_edit = flag_name.clone();
            let fv_edit = flag_val.clone();
            let fn_toggle = flag_name.clone();
            let next_bool = if flag_val == "True" { "False" } else { "True" };
            let meta_for_commit = meta.clone();

            rows = rows.child(
                div()
                    .id(("ff-row", idx))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.bg_surface_elevated)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w(px(220.0))
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(density.font_body))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .child(label.to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(density.font_caption))
                                    .font_family("Consolas")
                                    .text_color(theme.text_muted)
                                    .child(flag_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .when(is_editing, |ctrl| {
                                let fn_save = flag_name.clone();
                                let meta_save = meta_for_commit.clone();
                                ctrl.child(
                                    div()
                                        .w(px(100.0))
                                        .child(app.fastflags.edit_value_input.clone()),
                                )
                                .child(button(
                                    ("ff-edit-ok", idx),
                                    "Apply",
                                    ButtonVariant::Primary,
                                    busy,
                                    true,
                                    &theme,
                                    &density,
                                    on_action(cx, move |this, _w, cx| {
                                        let raw = this
                                            .fastflags
                                            .edit_value_input
                                            .read(cx)
                                            .text()
                                            .trim()
                                            .to_string();
                                        let res = if let Some(entry) = &meta_save {
                                            validate_scalar_for_entry(entry, &raw)
                                        } else {
                                            Ok(raw)
                                        };
                                        match res {
                                            Ok(norm) => {
                                                this.fastflags.edit_flag_name = None;
                                                this.set_draft_flag(fn_save.clone(), norm, cx);
                                            }
                                            Err(msg) => this.show_error(msg, cx),
                                        }
                                    }),
                                ))
                                .child(button(
                                    ("ff-edit-cancel", idx),
                                    "Cancel",
                                    ButtonVariant::Secondary,
                                    false,
                                    true,
                                    &theme,
                                    &density,
                                    on_action(cx, |this, _w, cx| {
                                        this.fastflags.edit_flag_name = None;
                                        cx.notify();
                                    }),
                                ))
                            })
                            .when(!is_editing, |ctrl| {
                                ctrl.child(badge(
                                    flag_val.clone(),
                                    theme.text_primary,
                                    theme.bg_input,
                                    theme.border_strong,
                                    &density,
                                ))
                                .child(if is_bool {
                                    button(
                                        ("ff-toggle", idx),
                                        format!("Set {next_bool}"),
                                        ButtonVariant::Secondary,
                                        busy,
                                        true,
                                        &theme,
                                        &density,
                                        on_action(cx, move |this, _w, cx| {
                                            this.set_draft_flag(
                                                fn_toggle.clone(),
                                                next_bool.into(),
                                                cx,
                                            );
                                        }),
                                    )
                                } else {
                                    button(
                                        ("ff-edit", idx),
                                        "Edit",
                                        ButtonVariant::Secondary,
                                        busy,
                                        true,
                                        &theme,
                                        &density,
                                        on_action(cx, move |this, _w, cx| {
                                            this.fastflags.edit_flag_name = Some(fn_edit.clone());
                                            this.fastflags.edit_value_input.update(cx, |ti, cx| {
                                                ti.set_text(fv_edit.clone(), cx);
                                            });
                                            cx.notify();
                                        }),
                                    )
                                })
                            })
                            .child(button(
                                ("ff-remove", idx),
                                "Remove",
                                ButtonVariant::Danger,
                                busy,
                                true,
                                &theme,
                                &density,
                                on_action(cx, move |this, _w, cx| {
                                    this.remove_draft_flag(&fn_del, cx);
                                }),
                            )),
                    ),
            );
        }
        editor_card = editor_card.child(rows);
    }

    if has_unsupported {
        let mut quarantined = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.warning_border)
            .bg(theme.warning_bg)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(density.font_body))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.warning)
                            .child(format!(
                                "{} unsupported imported flag(s) preserved for review — remove them before saving.",
                                app.fastflags.unsupported_draft.len()
                            )),
                    )
                    .child(button(
                        "ff-clear-unsupported",
                        "Remove all unsupported",
                        ButtonVariant::Danger,
                        busy,
                        true,
                        &theme,
                        &density,
                        on_action(cx, |this, _w, cx| this.clear_unsupported_draft_flags(cx)),
                    )),
            );

        for (idx, (u_name, u_val)) in app
            .fastflags
            .unsupported_draft
            .clone()
            .into_iter()
            .enumerate()
        {
            let rm_name = u_name.clone();
            quarantined = quarantined.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(density.font_caption))
                            .font_family("Consolas")
                            .text_color(theme.text_primary)
                            .child(format!("{u_name} = {u_val}")),
                    )
                    .child(button(
                        ("ff-rm-unsupported", idx),
                        "Remove",
                        ButtonVariant::Secondary,
                        busy,
                        true,
                        &theme,
                        &density,
                        on_action(cx, move |this, _w, cx| {
                            this.remove_unsupported_draft_flag(&rm_name, cx);
                        }),
                    )),
            );
        }
        editor_card = editor_card.child(quarantined);
    }

    for (idx, issue) in app.fastflags.validation_issues.iter().enumerate() {
        editor_card = editor_card.child(banner(
            ("ff-issue-banner", idx),
            BannerTone::Danger,
            issue.message.clone(),
            None,
            None,
            &theme,
            &density,
        ));
    }
    for (idx, warn) in app.fastflags.warnings.iter().enumerate() {
        editor_card = editor_card.child(banner(
            ("ff-warn-banner", idx),
            BannerTone::Warning,
            warn.clone(),
            None,
            None,
            &theme,
            &density,
        ));
    }

    // Progressive disclosure: Advanced JSON editor
    editor_card = editor_card.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(button(
                "ff-toggle-json",
                if app.fastflags.show_json_editor {
                    "Hide JSON editor ▴"
                } else {
                    "Show JSON editor ▾"
                },
                ButtonVariant::Secondary,
                false,
                false,
                &theme,
                &density,
                on_action(cx, |this, _w, cx| {
                    this.fastflags.show_json_editor = !this.fastflags.show_json_editor;
                    if this.fastflags.show_json_editor {
                        this.sync_json_editor_from_draft(cx);
                    }
                    cx.notify();
                }),
            )),
    );

    if app.fastflags.show_json_editor {
        editor_card = editor_card
            .child(app.fastflags.json_editor_input.clone())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(button(
                        "ff-apply-json",
                        "Load JSON",
                        ButtonVariant::Primary,
                        busy,
                        false,
                        &theme,
                        &density,
                        on_action(cx, |this, _w, cx| this.apply_json_editor_to_draft(cx)),
                    ))
                    .child(button(
                        "ff-sync-json",
                        "Reset JSON",
                        ButtonVariant::Secondary,
                        busy,
                        false,
                        &theme,
                        &density,
                        on_action(cx, |this, _w, cx| this.sync_json_editor_from_draft(cx)),
                    )),
            );
    }

    // ---- Import / Export / Reset Card ----
    let io_card = card(&theme, &density)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title("Configuration file", None, &theme, &density))
                .child(info_tip(
                    ("roblox-io", 0),
                    "Import or export ClientAppSettings.json, copy validated JSON, or reset to Roblox defaults.",
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .child(button(
                    "ff-import-file",
                    "Import JSON…",
                    ButtonVariant::Secondary,
                    busy,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| this.import_fastflags_from_file(cx)),
                ))
                .child(button(
                    "ff-export-file",
                    "Export JSON…",
                    ButtonVariant::Secondary,
                    busy,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| this.export_fastflags_to_file(cx)),
                ))
                .child(button(
                    "ff-copy-json",
                    "Copy JSON",
                    ButtonVariant::Secondary,
                    busy,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        let json = format_flags_json(&this.fastflags.draft_flags);
                        cx.write_to_clipboard(ClipboardItem::new_string(json));
                        this.show_info("Copied FastFlag JSON to clipboard.", Some(4), cx);
                    }),
                ))
                .child(button(
                    "ff-reset-defaults",
                    "Reset defaults…",
                    ButtonVariant::Danger,
                    busy || !loaded,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.modal = ActiveModal::Confirm(ConfirmModal {
                            title: "Reset FastFlags to Roblox defaults?".into(),
                            body: "Creates a backup if flags are set, clears all managed FastFlags, and removes RoLauncher-managed keys from ClientAppSettings.json.".into(),
                            confirm_label: "Reset to defaults".into(),
                            dangerous: true,
                            action: ConfirmAction::ResetFastFlags,
                        });
                        cx.notify();
                    }),
                )),
        );

    // ---- Backup & Restore Card ----
    let backups = view.as_ref().map(|v| v.backups.clone()).unwrap_or_default();
    let selected_backup = app
        .fastflags
        .selected_backup
        .as_ref()
        .filter(|name| backups.iter().any(|b| &b.name == *name))
        .cloned()
        .or_else(|| backups.first().map(|b| b.name.clone()));

    let backup_options: Vec<(String, String)> = backups
        .iter()
        .map(|b| {
            let ver = b.disk_version.as_deref().unwrap_or("none");
            (
                b.name.clone(),
                format!(
                    "{} ({}, {} flags, disk: {})",
                    b.created_at.format("%Y-%m-%d %H:%M"),
                    b.reason,
                    b.flag_count,
                    ver
                ),
            )
        })
        .collect();
    let backup_option_refs: Vec<(&str, &str)> = backup_options
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let restore_target = selected_backup.clone();

    let backup_card = card(&theme, &density)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title("Backups", None, &theme, &density))
                .child(info_tip(
                    ("roblox-backups", 0),
                    "Automatic snapshots are created before overwrites, saves, and resets. Up to 20 FastFlag backups are retained.",
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .child(button(
                    "ff-backup-create",
                    "Back up",
                    ButtonVariant::Primary,
                    busy || !loaded,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| this.create_fastflag_backup(cx)),
                ))
                .child(button(
                    "ff-backup-restore",
                    "Restore…",
                    ButtonVariant::Danger,
                    busy || restore_target.is_none(),
                    false,
                    &theme,
                    &density,
                    on_action(cx, move |this, _w, cx| {
                        let Some(name) = restore_target.clone() else {
                            return;
                        };
                        this.modal = ActiveModal::Confirm(ConfirmModal {
                            title: "Restore FastFlag backup?".into(),
                            body: format!("Restore FastFlag snapshot '{name}'? Current settings will be backed up first."),
                            confirm_label: "Restore".into(),
                            dangerous: true,
                            action: ConfirmAction::RestoreFastFlagBackup(name),
                        });
                        cx.notify();
                    }),
                )),
        )
        .child(settings_dropdown(
            "FastFlags backup",
            OpenMenu::RobloxBackup,
            app.open_menu,
            &backup_option_refs,
            selected_backup.as_deref().unwrap_or_default(),
            busy || backup_option_refs.is_empty(),
            &theme,
            &density,
            cx,
            |this, name, _w, _cx| {
                this.fastflags.selected_backup = Some(name);
            },
        ));

    let mut page = div()
        .flex()
        .flex_col()
        .gap(px(density.section_gap))
        .child(status_card);
    if section == RobloxSection::Graphics {
        page = page.child(graphics_card);
    } else {
        page = page.child(editor_card).child(io_card).child(backup_card);
    }
    div()
        .flex()
        .flex_col()
        .gap(px(density.section_gap))
        .child(section_bar)
        .child(section_content(
            section,
            page.into_any_element(),
            cx.reduce_motion(),
        ))
        .into_any_element()
}

fn section_content(
    section: RobloxSection,
    content: AnyElement,
    reduced_motion: bool,
) -> AnyElement {
    let content = div().relative().min_w_0().child(content);
    if reduced_motion {
        return content.into_any_element();
    }
    content
        .with_animation(
            ("roblox-section-slide", section as usize),
            Animation::new(Duration::from_millis(150))
                .with_easing(|progress| 1.0 - (1.0 - progress).powi(3)),
            |content, progress| {
                content
                    .left(px(12.0 * (1.0 - progress)))
                    .opacity(0.8 + 0.2 * progress)
            },
        )
        .into_any_element()
}

fn switch_section(app: &mut RoLauncherApp, next: RobloxSection, cx: &mut Context<RoLauncherApp>) {
    if app.customization.section == next {
        return;
    }
    if app.customization.section == RobloxSection::Customization {
        app.stop_sound_preview();
    }
    app.customization.section = next;
    app.open_menu = None;
    if let Some(scroll) = app.tab_scroll_handles.get(&crate::state::NavTab::Roblox) {
        scroll.set_offset(gpui::point(px(0.0), px(0.0)));
    }
    cx.notify();
}

fn format_entry_constraints(entry: &CatalogEntryView) -> String {
    if entry.value_kind == "bool" {
        format!("{} — Boolean (True / False).", entry.summary)
    } else if let Some(allowed) = &entry.allowed_values {
        let choices = allowed
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} — Allowed integer values: {choices}.", entry.summary)
    } else if let (Some(min), Some(max)) = (entry.min_value, entry.max_value) {
        format!("{} — Integer range: {min}..={max}.", entry.summary)
    } else {
        entry.summary.clone()
    }
}

fn validate_scalar_for_entry(entry: &CatalogEntryView, raw: &str) -> Result<String, String> {
    if entry.value_kind == "bool" {
        if raw.eq_ignore_ascii_case("true") {
            Ok("True".into())
        } else if raw.eq_ignore_ascii_case("false") {
            Ok("False".into())
        } else {
            Err(format!("{} must be True or False.", entry.name))
        }
    } else {
        let parsed = raw
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("{} must be an integer.", entry.name))?;
        if let Some(allowed) = &entry.allowed_values
            && !allowed.contains(&parsed)
        {
            let choices = allowed
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!("{} must be one of: {choices}.", entry.name));
        }
        if let (Some(min), Some(max)) = (entry.min_value, entry.max_value)
            && (parsed < min || parsed > max)
        {
            return Err(format!("{} must be between {min} and {max}.", entry.name));
        }
        Ok(parsed.to_string())
    }
}
