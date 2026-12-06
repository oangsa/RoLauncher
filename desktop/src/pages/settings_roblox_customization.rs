//! Settings → Roblox → Customization view: Cursors, Fonts, Emoji, Sounds, Packages, and Backups.

use crate::app::{RoLauncherApp, on_action, on_select};
use crate::components::menu::{info_tip, settings_dropdown};
use crate::components::primitives::{
    BannerTone, ButtonVariant, badge, banner, button, card, checkbox, section_title,
    segmented_control,
};
use crate::domain::customization::{
    AssetPreviewMeta, FontMappingMode, ManagedAssetRecord, SlotCatalogView, format_bytes_human,
    format_preview_summary,
};
use crate::state::{ActiveModal, ConfirmAction, ConfirmModal, CustomizationCategory, OpenMenu};
use gpui::{AnyElement, Context, RenderImage, Window, div, img, prelude::*, px};
use std::sync::Arc;

pub fn render(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let busy = app.busy;
    let loaded = app.customization.loaded;
    let show_advanced = app.customization.show_advanced;
    let unsaved = app.customization.has_unsaved_changes();

    let view = app.customization.view.clone();
    let sync_status = view.as_ref().map(|v| &v.sync_status);
    let install = view.as_ref().map(|v| &v.installation);
    let catalog = view.as_ref().map(|v| v.catalog.clone()).unwrap_or_default();

    let (status_label, status_fg, status_bg, status_border) =
        match sync_status.map(|s| s.kind.as_str()) {
            Some("applied") => (
                "Applied",
                theme.success,
                theme.success_bg,
                theme.success_border,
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
            Some("cleanup_pending") => (
                "Cleanup pending",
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
            Some("external_modification" | "interrupted_operation") => (
                "Needs attention",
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
                "Sync off",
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
        .unwrap_or_else(|| "Loading client customization status…".to_string());

    let running_count = sync_status.map(|s| s.running_roblox_count).unwrap_or(0);
    let is_external_conflict = sync_status.is_some_and(|s| s.kind == "external_modification");
    let is_interrupted = sync_status.is_some_and(|s| s.kind == "interrupted_operation");
    let is_cleanup_pending = sync_status.is_some_and(|s| s.kind == "cleanup_pending");
    let is_install_mismatch = sync_status.is_some_and(|s| s.kind == "installation_mismatch");

    let save_label = if app.customization.draft_sync_enabled {
        "Apply"
    } else {
        "Save"
    };
    let can_save = loaded && !busy;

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
                    show_advanced.then(|| active_ver_text.into()),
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
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(checkbox(
                    "roblox-cust-sync-toggle",
                    app.customization.draft_sync_enabled,
                    Some("Sync with Roblox".into()),
                    busy || !loaded,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.customization.draft_sync_enabled =
                            !this.customization.draft_sync_enabled;
                        cx.notify();
                    }),
                ))
                .child(info_tip(
                    ("cust-sync", 0),
                    if show_advanced {
                        format!(
                            "{status_message} Applies allowlisted cosmetic assets with original-file backup and clean restoration. Not officially endorsed by Roblox."
                        )
                    } else {
                        "Applies allowlisted cosmetic cursors, fonts, emoji, and sounds with original-file backup and clean restoration. Not officially endorsed by Roblox.".into()
                    },
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )),
        )
        .child(
            div()
                .text_size(px(density.font_caption))
                .text_color(theme.text_secondary)
                .child("Shared across accounts. Restart Roblox after applying."),
        );

    if running_count > 0 {
        status_card = status_card.child(banner(
            "cust-running-banner",
            BannerTone::Info,
            format!(
                "{running_count} Roblox client(s) running. Restart them to load updated assets."
            ),
            None,
            None,
            &theme,
            &density,
        ));
    }

    if is_interrupted {
        let interrupted_text = sync_status
            .and_then(|s| s.recovery_error.as_deref())
            .unwrap_or(&status_message);
        status_card = status_card.child(banner(
            "cust-interrupted-banner",
            BannerTone::Warning,
            interrupted_text.to_string(),
            None,
            None,
            &theme,
            &density,
        ));
    }

    if is_cleanup_pending {
        status_card = status_card.child(banner(
            "cust-cleanup-pending-banner",
            BannerTone::Warning,
            status_message.clone(),
            None,
            None,
            &theme,
            &density,
        ));
    }

    if is_install_mismatch {
        status_card = status_card.child(banner(
            "cust-install-mismatch-banner",
            BannerTone::Warning,
            status_message.clone(),
            None,
            None,
            &theme,
            &density,
        ));
    }

    if is_external_conflict {
        let count = sync_status.map(|s| s.conflicted_files.len()).unwrap_or(0);
        status_card = status_card.child(banner(
            "cust-external-conflict-banner",
            BannerTone::Warning,
            format!("{count} customized file(s) changed outside RoLauncher."),
            None,
            None,
            &theme,
            &density,
        ));
    }

    if let Some(err) = &app.customization.validation_error {
        status_card = status_card.child(banner(
            "cust-validation-err",
            BannerTone::Danger,
            err.clone(),
            None,
            None,
            &theme,
            &density,
        ));
    }

    for (idx, warn) in app.customization.draft_warnings.iter().enumerate() {
        status_card = status_card.child(banner(
            ("cust-draft-warn", idx),
            BannerTone::Warning,
            warn.clone(),
            None,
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
                "cust-save-btn",
                save_label,
                ButtonVariant::Primary,
                !can_save,
                false,
                &theme,
                &density,
                on_action(cx, |this, _w, cx| this.save_customization(cx)),
            ))
            .when(is_external_conflict, |row| {
                row.child(button(
                    "cust-overwrite-btn",
                    "Back up & apply…",
                    ButtonVariant::Danger,
                    !can_save,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.modal = ActiveModal::Confirm(ConfirmModal {
                            title: "Back up & apply customization?".into(),
                            body: "RoLauncher backs up the externally modified asset files before applying your configuration.".into(),
                            confirm_label: "Back up & apply".into(),
                            dangerous: true,
                            action: ConfirmAction::OverwriteExternalCustomization,
                        });
                        cx.notify();
                    }),
                ))
            })
            .child(button(
                "cust-discard-btn",
                "Discard",
                ButtonVariant::Secondary,
                busy || !unsaved,
                false,
                &theme,
                &density,
                on_action(cx, |this, _w, cx| this.discard_customization_draft(cx)),
            ))
            .when(show_advanced || !loaded, |row| {
                row.child(button(
                    "cust-refresh-btn",
                    "Refresh",
                    ButtonVariant::Secondary,
                    busy,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| this.refresh_customization(false, cx)),
                ))
            }),
    );

    // ---- Category Selector + Packages/Backups Toggle ----
    let cat_bar = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(segmented_control(
            "cust-category-seg",
            &[
                ("cursor", "Cursor"),
                ("fonts", "Fonts"),
                ("emoji", "Emoji"),
                ("sounds", "Sounds"),
            ],
            app.customization.category.key(),
            false,
            &theme,
            &density,
            on_select(cx, |this, key, _w, cx| {
                let next = CustomizationCategory::from_key(&key);
                if this.customization.category != next {
                    if this.customization.category == CustomizationCategory::Sounds {
                        this.stop_sound_preview();
                    }
                    this.customization.category = next;
                    this.open_menu = None;
                    cx.notify();
                }
            }),
        ))
        .child(button(
            "cust-advanced-toggle",
            if show_advanced {
                "Hide packages & backups"
            } else {
                "Packages & backups"
            },
            if show_advanced {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            false,
            false,
            &theme,
            &density,
            on_action(cx, |this, _w, cx| {
                this.customization.show_advanced = !this.customization.show_advanced;
                this.open_menu = None;
                cx.notify();
            }),
        ));

    let category_card = match app.customization.category {
        CustomizationCategory::Cursor => render_cursor_card(app, &catalog, &theme, &density, cx),
        CustomizationCategory::Fonts => {
            render_fonts_card(app, &catalog, view.as_ref(), &theme, &density, cx)
        }
        CustomizationCategory::Emoji => render_emoji_card(app, &catalog, &theme, &density, cx),
        CustomizationCategory::Sounds => render_sounds_card(app, &catalog, &theme, &density, cx),
    };

    // ---- Import / Export / Reset Card ----
    let io_card = card(&theme, &density)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title("Packages & defaults", None, &theme, &density))
                .child(info_tip(
                    ("cust-io", 0),
                    "Import or export .rocustom.json packages, export a Roblox content overlay ZIP, or restore Roblox defaults.",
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
                    "cust-import-pkg",
                    "Import…",
                    ButtonVariant::Secondary,
                    busy,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.import_customization_package_picker(cx);
                    }),
                ))
                .child(button(
                    "cust-export-pkg",
                    "Export .rocustom…",
                    ButtonVariant::Secondary,
                    busy || !loaded,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.export_customization_package_picker("rocustom", cx);
                    }),
                ))
                .child(button(
                    "cust-export-zip",
                    "Export .zip…",
                    ButtonVariant::Secondary,
                    busy || !loaded,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.export_customization_package_picker("zip", cx);
                    }),
                ))
                .child(button(
                    "cust-reset-all",
                    "Reset defaults…",
                    ButtonVariant::Danger,
                    busy || !loaded,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.modal = ActiveModal::Confirm(ConfirmModal {
                            title: "Reset all customization to Roblox defaults?".into(),
                            body: "Creates a backup, clears custom cursors, fonts, emoji, and sounds, and restores Roblox originals while preserving external edits.".into(),
                            confirm_label: "Reset to defaults".into(),
                            dangerous: true,
                            action: ConfirmAction::ResetCustomization,
                        });
                        cx.notify();
                    }),
                )),
        );

    // ---- Backup & Restore Card ----
    let backups = view.as_ref().map(|v| v.backups.clone()).unwrap_or_default();
    let selected_backup = app
        .customization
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
                    "{} ({}, {} assets, disk: {})",
                    b.created_at.format("%Y-%m-%d %H:%M"),
                    b.reason,
                    b.slot_count,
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
                    ("cust-backups", 0),
                    "Automatic snapshots are created before overwrites, resets, and restores. Up to 20 customization backups are retained.",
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
                    "cust-backup-create",
                    "Back up",
                    ButtonVariant::Primary,
                    busy || !loaded,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| this.create_customization_backup(cx)),
                ))
                .child(button(
                    "cust-backup-restore",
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
                            title: "Restore customization backup?".into(),
                            body: format!("Restore snapshot '{name}'? Current settings will be backed up first."),
                            confirm_label: "Restore".into(),
                            dangerous: true,
                            action: ConfirmAction::RestoreCustomizationBackup(name),
                        });
                        cx.notify();
                    }),
                )),
        )
        .child(settings_dropdown(
            OpenMenu::RobloxCustomizationBackup,
            app.open_menu,
            &backup_option_refs,
            selected_backup.as_deref().unwrap_or_default(),
            busy || backup_option_refs.is_empty(),
            &theme,
            &density,
            cx,
            |this, name, _w, _cx| {
                this.customization.selected_backup = Some(name);
            },
        ));

    div()
        .flex()
        .flex_col()
        .gap(px(density.section_gap))
        .child(
            card(&theme, &density)
                .child(section_title("Roblox startup", None, &theme, &density))
                .child(checkbox(
                    "roblox-launch-screen-toggle",
                    app.launch_screen_enabled,
                    Some("Show RoLauncher loading screen".into()),
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _, cx| {
                        this.set_launch_screen_enabled(!this.launch_screen_enabled, cx);
                    }),
                )),
        )
        .child(status_card)
        .child(cat_bar)
        .child(category_card)
        .when(show_advanced, |page| page.child(io_card).child(backup_card))
        .into_any_element()
}

fn render_cursor_card(
    app: &RoLauncherApp,
    catalog: &[SlotCatalogView],
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
    cx: &mut Context<RoLauncherApp>,
) -> gpui::Div {
    let busy = app.busy;
    let loaded = app.customization.loaded;
    let cursor_slots: Vec<SlotCatalogView> = catalog
        .iter()
        .filter(|s| s.category == "cursor")
        .cloned()
        .collect();

    let mut c = card(theme, density).child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(section_title("Cursors & Shift Lock", None, theme, density))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(button(
                        "cust-reset-cursors",
                        "Reset",
                        ButtonVariant::Secondary,
                        busy || !loaded,
                        true,
                        theme,
                        density,
                        on_action(cx, |this, _w, cx| {
                            this.reset_customization_category_draft(
                                CustomizationCategory::Cursor,
                                cx,
                            );
                        }),
                    ))
                    .child(info_tip(
                        ("cust-cursors", 0),
                        "Customize pointer and Shift Lock cursors. Accepts PNG, ICO, CUR, or static first-frame ANI (up to 512×512 px).",
                        app.open_menu,
                        theme,
                        density,
                        cx,
                    )),
            ),
    );

    for (idx, slot) in cursor_slots.into_iter().enumerate() {
        let record = app.customization.draft_slots.get(&slot.id).cloned();
        let active_img: Option<Arc<RenderImage>> = record
            .as_ref()
            .and_then(|r| app.customization.preview_images.get(&r.storage_file))
            .and_then(|o| o.clone())
            .or_else(|| {
                app.customization
                    .preview_images
                    .get(&format!("default:{}", slot.id))
                    .and_then(|o| o.clone())
            });

        let status_badge = if record.is_some() {
            badge(
                "Custom",
                theme.success,
                theme.success_bg,
                theme.success_border,
                density,
            )
        } else {
            badge(
                "Roblox default",
                theme.text_secondary,
                theme.bg_surface_elevated,
                theme.border_strong,
                density,
            )
        };

        let meta_line = record
            .as_ref()
            .map(|r| format!("{} — {}", r.display_name, format_preview_summary(r)))
            .unwrap_or_else(|| "Roblox default".to_string());
        let slot_tip = format!("{} {}", slot.description, slot.compatibility_note);

        let slot_pick = slot.id.clone();
        let slot_label = slot.label.clone();
        let slot_rm = slot.id.clone();

        c = c.child(
            div()
                .id(("cust-cursor-row", idx))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(theme.border_subtle)
                .bg(theme.bg_surface_elevated)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .flex_1()
                        .min_w(px(260.0))
                        .child(render_cursor_swatch(active_img, theme))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(density.font_body))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_primary)
                                                .child(slot.label),
                                        )
                                        .child(status_badge),
                                )
                                .child(
                                    div()
                                        .text_size(px(density.font_caption))
                                        .text_color(theme.text_muted)
                                        .child(meta_line),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(button(
                            ("cust-cursor-pick", idx),
                            if record.is_some() {
                                "Change…"
                            } else {
                                "Select…"
                            },
                            ButtonVariant::Secondary,
                            busy || !loaded,
                            true,
                            theme,
                            density,
                            on_action(cx, move |this, _w, cx| {
                                this.import_customization_asset_from_picker(
                                    slot_pick.clone(),
                                    format!("Select {slot_label}"),
                                    cx,
                                );
                            }),
                        ))
                        .when(record.is_some(), |row| {
                            row.child(button(
                                ("cust-cursor-rm", idx),
                                "Remove",
                                ButtonVariant::Danger,
                                busy || !loaded,
                                true,
                                theme,
                                density,
                                on_action(cx, move |this, _w, cx| {
                                    this.remove_draft_customization_slot(&slot_rm, cx);
                                }),
                            ))
                        })
                        .child(info_tip(
                            ("cust-cursor-slot", idx),
                            slot_tip,
                            app.open_menu,
                            theme,
                            density,
                            cx,
                        )),
                ),
        );
    }
    c
}

fn render_cursor_swatch(
    image: Option<Arc<RenderImage>>,
    theme: &crate::theme::AppTheme,
) -> gpui::Div {
    let mut box_el = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(48.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border_strong)
        .bg(theme.bg_input);
    if let Some(render_img) = image {
        box_el = box_el.child(
            img(render_img)
                .size(px(32.0))
                .object_fit(gpui::ObjectFit::Contain),
        );
    } else {
        box_el = box_el.child(
            div()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child("—"),
        );
    }
    box_el
}

fn render_fonts_card(
    app: &RoLauncherApp,
    catalog: &[SlotCatalogView],
    view: Option<&crate::domain::customization::CustomizationView>,
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
    cx: &mut Context<RoLauncherApp>,
) -> gpui::Div {
    let busy = app.busy;
    let loaded = app.customization.loaded;
    let slot = catalog.iter().find(|s| s.id == "font_custom").cloned();
    let record = app.customization.draft_slots.get("font_custom").cloned();
    let families = view
        .map(|v| v.installed_font_families.clone())
        .unwrap_or_default();

    let (preview_family, font_loaded) = match record.as_ref() {
        Some(rec) => {
            let fam = match &rec.preview {
                AssetPreviewMeta::Font { family_name, .. } => family_name.clone(),
                _ => "Inter".to_string(),
            };
            let is_loaded = app.customization.loaded_font_hashes.contains(&rec.sha256);
            (Some(fam), is_loaded)
        }
        None => (None, false),
    };

    let mut c = card(theme, density)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title("Game font", None, theme, density))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(button(
                            "cust-reset-fonts",
                            "Reset",
                            ButtonVariant::Secondary,
                            busy || !loaded,
                            true,
                            theme,
                            density,
                            on_action(cx, |this, _w, cx| {
                                this.reset_customization_category_draft(
                                    CustomizationCategory::Fonts,
                                    cx,
                                );
                            }),
                        ))
                        .child(info_tip(
                            ("cust-fonts", 0),
                            slot.as_ref()
                                .map(|s| s.compatibility_note.clone())
                                .unwrap_or_else(|| "Single-face TTF or OTF font.".into()),
                            app.open_menu,
                            theme,
                            density,
                            cx,
                        )),
                ),
        )
        .child(render_asset_header_row(
            "font_custom",
            "Game font",
            record.as_ref(),
            "Using Roblox's default font families.",
            "Select game font (.ttf / .otf)",
            busy || !loaded,
            theme,
            density,
            cx,
        ));

    if let (Some(rec), Some(fam)) = (&record, &preview_family) {
        let mut preview_box = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.bg_surface_elevated)
            .child(
                div()
                    .text_size(px(density.font_caption))
                    .text_color(theme.text_muted)
                    .child(if font_loaded {
                        format!("Live font preview — {fam} ({})", rec.display_name)
                    } else {
                        format!("Font metadata — {}", format_preview_summary(rec))
                    }),
            );
        if font_loaded {
            preview_box = preview_box.child(
                div()
                    .text_size(px(16.0))
                    .font_family(fam.clone())
                    .text_color(theme.text_primary)
                    .child("The quick brown fox jumps over the lazy dog 0123456789"),
            );
        }
        c = c.child(preview_box);
    }

    // Font family mapping selector
    let mapping_mode_key = match app.customization.draft_font_mapping.mode {
        FontMappingMode::AllInstalled => "all_installed",
        FontMappingMode::Selected => "selected",
    };

    c = c.child(
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(
                div()
                    .text_size(px(density.font_body))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text_primary)
                    .child("Font family mappings"),
            )
            .child(segmented_control(
                "cust-font-mapping-mode",
                &[
                    ("all_installed", "All installed Roblox fonts"),
                    ("selected", "Selected font families only"),
                ],
                mapping_mode_key,
                busy || !loaded,
                theme,
                density,
                on_select(cx, |this, key, _w, cx| {
                    this.customization.draft_font_mapping.mode = if key == "selected" {
                        FontMappingMode::Selected
                    } else {
                        FontMappingMode::AllInstalled
                    };
                    cx.notify();
                }),
            )),
    );

    if app.customization.draft_font_mapping.mode == FontMappingMode::Selected {
        if families.is_empty() {
            c = c.child(
                div()
                    .text_size(px(density.font_caption))
                    .text_color(theme.text_muted)
                    .child("No installed Roblox font-family manifests detected yet."),
            );
        } else {
            let mut fam_list = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(theme.border_subtle)
                .bg(theme.bg_surface_elevated);
            for (idx, fam) in families.into_iter().enumerate() {
                let checked = app
                    .customization
                    .draft_font_mapping
                    .selected_families
                    .contains(&fam.family_key);
                let key_owned = fam.family_key.clone();
                let label = if fam.has_cloud_faces {
                    format!(
                        "{} ({} faces, incl. cloud)",
                        fam.display_name, fam.face_count
                    )
                } else {
                    format!("{} ({} faces)", fam.display_name, fam.face_count)
                };
                fam_list = fam_list.child(div().min_w(px(230.0)).child(checkbox(
                    ("cust-fam", idx),
                    checked,
                    Some(label.into()),
                    busy || !loaded,
                    theme,
                    density,
                    on_action(cx, move |this, _w, cx| {
                        let set = &mut this.customization.draft_font_mapping.selected_families;
                        if set.contains(&key_owned) {
                            set.remove(&key_owned);
                        } else {
                            set.insert(key_owned.clone());
                        }
                        cx.notify();
                    }),
                )));
            }
            c = c.child(fam_list);
        }
    }

    c
}

fn render_emoji_card(
    app: &RoLauncherApp,
    catalog: &[SlotCatalogView],
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
    cx: &mut Context<RoLauncherApp>,
) -> gpui::Div {
    let busy = app.busy;
    let loaded = app.customization.loaded;
    let slot = catalog.iter().find(|s| s.id == "emoji_font").cloned();
    let record = app.customization.draft_slots.get("emoji_font").cloned();

    let mut c = card(theme, density)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title("Emoji font", None, theme, density))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(button(
                            "cust-reset-emoji",
                            "Reset",
                            ButtonVariant::Secondary,
                            busy || !loaded,
                            true,
                            theme,
                            density,
                            on_action(cx, |this, _w, cx| {
                                this.reset_customization_category_draft(
                                    CustomizationCategory::Emoji,
                                    cx,
                                );
                            }),
                        ))
                        .child(info_tip(
                            ("cust-emoji", 0),
                            slot.as_ref()
                                .map(|s| s.compatibility_note.clone())
                                .unwrap_or_else(|| {
                                    "Overrides TwemojiMozilla.ttf. RobloxEmoji.ttf UI icons stay untouched.".into()
                                }),
                            app.open_menu,
                            theme,
                            density,
                            cx,
                        )),
                ),
        )
        .child(render_asset_header_row(
            "emoji_font",
            "Emoji font",
            record.as_ref(),
            "Roblox default (TwemojiMozilla.ttf)",
            "Select emoji font (.ttf)",
            busy || !loaded,
            theme,
            density,
            cx,
        ));

    if let Some(rec) = &record {
        let is_colrv0 = matches!(
            &rec.preview,
            AssetPreviewMeta::Font { color_table, .. } if color_table == "colr_v0_cpal"
        );
        let font_loaded = app.customization.loaded_font_hashes.contains(&rec.sha256);
        let fam_name = match &rec.preview {
            AssetPreviewMeta::Font { family_name, .. } => family_name.clone(),
            _ => "Twemoji".to_string(),
        };

        let mut sample = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.bg_surface_elevated)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(density.font_caption))
                            .text_color(theme.text_muted)
                            .child(format_preview_summary(rec)),
                    )
                    .child(if is_colrv0 {
                        badge(
                            "COLRv0 Compatible",
                            theme.success,
                            theme.success_bg,
                            theme.success_border,
                            density,
                        )
                    } else {
                        badge(
                            "Compatibility warning",
                            theme.warning,
                            theme.warning_bg,
                            theme.warning_border,
                            density,
                        )
                    }),
            );

        let mut sample_text = div().text_size(px(22.0)).text_color(theme.text_primary);
        if font_loaded {
            sample_text = sample_text.font_family(fam_name);
        }
        sample = sample.child(sample_text.child("😀 😎 🎮 🚀 ⭐ ❤️ 🔥 🎉"));
        c = c.child(sample);
    }

    c
}

fn render_sounds_card(
    app: &RoLauncherApp,
    catalog: &[SlotCatalogView],
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
    cx: &mut Context<RoLauncherApp>,
) -> gpui::Div {
    let busy = app.busy;
    let loaded = app.customization.loaded;
    let sound_slots: Vec<SlotCatalogView> = catalog
        .iter()
        .filter(|s| s.category == "sound")
        .cloned()
        .collect();

    let mut c = card(theme, density).child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(section_title("Character & death sounds", None, theme, density))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(button(
                        "cust-reset-sounds",
                        "Reset",
                        ButtonVariant::Secondary,
                        busy || !loaded,
                        true,
                        theme,
                        density,
                        on_action(cx, |this, _w, cx| {
                            this.reset_customization_category_draft(
                                CustomizationCategory::Sounds,
                                cx,
                            );
                        }),
                    ))
                    .child(info_tip(
                        ("cust-sounds", 0),
                        "MP3 slots support in-app playback preview; OGG slots show validated codec metadata.",
                        app.open_menu,
                        theme,
                        density,
                        cx,
                    )),
            ),
    );

    for (idx, slot) in sound_slots.into_iter().enumerate() {
        let record = app.customization.draft_slots.get(&slot.id).cloned();
        let is_playing = app.customization.playing_sound_slot.as_deref() == Some(slot.id.as_str());
        let expected_ext = slot
            .accepted_extensions
            .first()
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_else(|| "AUDIO".into());

        let meta_text = record
            .as_ref()
            .map(|r| format!("{} — {}", r.display_name, format_preview_summary(r)))
            .unwrap_or_else(|| "Roblox default".to_string());
        let sound_tip = slot.compatibility_note.clone();

        let slot_pick = slot.id.clone();
        let slot_label = slot.label.clone();
        let slot_play = slot.id.clone();
        let slot_rm = slot.id.clone();
        let playable = record.as_ref().is_some_and(|r| {
            matches!(
                r.preview,
                AssetPreviewMeta::Audio {
                    playable_in_app: true,
                    ..
                }
            )
        });

        c = c.child(
            div()
                .id(("cust-sound-row", idx))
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
                        .gap(px(3.0))
                        .flex_1()
                        .min_w(px(240.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(density.font_body))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_primary)
                                        .child(slot.label),
                                )
                                .child(badge(
                                    expected_ext,
                                    theme.text_secondary,
                                    theme.bg_input,
                                    theme.border_strong,
                                    density,
                                ))
                                .when(record.is_some(), |row| {
                                    row.child(badge(
                                        "Custom",
                                        theme.success,
                                        theme.success_bg,
                                        theme.success_border,
                                        density,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(density.font_caption))
                                .text_color(theme.text_muted)
                                .child(meta_text),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .when(playable, |row| {
                            row.child(button(
                                ("cust-sound-play", idx),
                                if is_playing { "Stop" } else { "Play" },
                                ButtonVariant::Secondary,
                                busy || !loaded,
                                true,
                                theme,
                                density,
                                on_action(cx, move |this, _w, cx| {
                                    this.toggle_sound_preview(&slot_play, cx);
                                }),
                            ))
                        })
                        .child(button(
                            ("cust-sound-pick", idx),
                            if record.is_some() {
                                "Change…"
                            } else {
                                "Select…"
                            },
                            ButtonVariant::Secondary,
                            busy || !loaded,
                            true,
                            theme,
                            density,
                            on_action(cx, move |this, _w, cx| {
                                this.import_customization_asset_from_picker(
                                    slot_pick.clone(),
                                    format!("Select {slot_label}"),
                                    cx,
                                );
                            }),
                        ))
                        .when(record.is_some(), |row| {
                            row.child(button(
                                ("cust-sound-rm", idx),
                                "Remove",
                                ButtonVariant::Danger,
                                busy || !loaded,
                                true,
                                theme,
                                density,
                                on_action(cx, move |this, _w, cx| {
                                    this.remove_draft_customization_slot(&slot_rm, cx);
                                }),
                            ))
                        })
                        .child(info_tip(
                            ("cust-sound-slot", idx),
                            sound_tip,
                            app.open_menu,
                            theme,
                            density,
                            cx,
                        )),
                ),
        );
    }

    c
}

#[allow(clippy::too_many_arguments)]
fn render_asset_header_row(
    slot_id: &'static str,
    label: &'static str,
    record: Option<&ManagedAssetRecord>,
    default_desc: &'static str,
    picker_title: &'static str,
    disabled: bool,
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
    cx: &mut Context<RoLauncherApp>,
) -> gpui::Div {
    let summary = record
        .map(|r| {
            format!(
                "{} ({}, {})",
                r.display_name,
                format_bytes_human(r.size_bytes),
                format_preview_summary(r)
            )
        })
        .unwrap_or_else(|| default_desc.to_string());

    div()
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
                .flex_1()
                .min_w(px(220.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(density.font_body))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_primary)
                                .child(label),
                        )
                        .child(if record.is_some() {
                            badge(
                                "Custom",
                                theme.success,
                                theme.success_bg,
                                theme.success_border,
                                density,
                            )
                        } else {
                            badge(
                                "Roblox default",
                                theme.text_secondary,
                                theme.bg_input,
                                theme.border_strong,
                                density,
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(density.font_caption))
                        .text_color(theme.text_muted)
                        .child(summary),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(button(
                    format!("cust-pick-single-{slot_id}"),
                    if record.is_some() {
                        "Change…"
                    } else {
                        "Select…"
                    },
                    ButtonVariant::Secondary,
                    disabled,
                    true,
                    theme,
                    density,
                    on_action(cx, move |this, _w, cx| {
                        this.import_customization_asset_from_picker(
                            slot_id.to_string(),
                            picker_title.to_string(),
                            cx,
                        );
                    }),
                ))
                .when(record.is_some(), |row| {
                    row.child(button(
                        format!("cust-rm-single-{slot_id}"),
                        "Remove",
                        ButtonVariant::Danger,
                        disabled,
                        true,
                        theme,
                        density,
                        on_action(cx, move |this, _w, cx| {
                            this.remove_draft_customization_slot(slot_id, cx);
                        }),
                    ))
                }),
        )
}
