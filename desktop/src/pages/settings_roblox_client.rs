//! Settings → Roblox → Client page: Managed Roblox installation, updates, repair, cache, and protocol.

use crate::app::{RoLauncherApp, on_action};
use crate::components::menu::{info_tip, settings_dropdown};
use crate::components::primitives::{
    BannerTone, ButtonVariant, badge, banner, button, card, checkbox, section_title,
};
use crate::domain::bootstrapper::{UpdateBootstrapperRequest, format_bytes, phase_label};
use crate::state::OpenMenu;
use gpui::{AnyElement, Context, Window, div, prelude::*, px};

pub fn render(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let busy = app.busy;
    let checking = app.bootstrapper.checking;
    let loaded = app.bootstrapper.loaded;
    let view = app.bootstrapper.view.clone();

    let Some(view) = view else {
        return card(&theme, &density)
            .child(section_title(
                "Roblox Client",
                Some("Loading bootstrapper and installation status…".into()),
                &theme,
                &density,
            ))
            .into_any_element();
    };

    let progress = &view.progress;
    let in_progress = progress.is_active();
    let is_managed = view.install_mode == "managed";
    let is_external = view.install_mode == "external";

    let (health_label, h_fg, h_bg, h_border) = match view.health.as_str() {
        "healthy" => (
            "Ready",
            theme.success,
            theme.success_bg,
            theme.success_border,
        ),
        "update_available" => (
            "Update available",
            theme.warning,
            theme.warning_bg,
            theme.warning_border,
        ),
        "repair_needed" => (
            "Repair needed",
            theme.danger,
            theme.danger_bg,
            theme.danger_border,
        ),
        "in_progress" => ("Working…", theme.info, theme.info_bg, theme.info_border),
        "error" => ("Error", theme.danger, theme.danger_bg, theme.danger_border),
        _ => (
            "Not installed",
            theme.text_secondary,
            theme.bg_surface_elevated,
            theme.border_strong,
        ),
    };

    let installed_ver_text = match (
        view.installed_client_version.as_deref(),
        view.installed_version_guid.as_deref(),
    ) {
        (Some(ver), Some(guid)) => format!("{ver} ({guid})"),
        (None, Some(guid)) => guid.to_string(),
        _ => "Not installed".to_string(),
    };
    let latest_ver_text = match (
        view.latest_remote_version.as_deref(),
        view.latest_remote_guid.as_deref(),
    ) {
        (Some(ver), Some(guid)) => format!("{ver} ({guid})"),
        (None, Some(guid)) => guid.to_string(),
        _ => "Version unverified".to_string(),
    };

    let active_target_text = view
        .active_installation
        .active_version
        .as_deref()
        .map(|v| format!("Active launch target: {v}"))
        .unwrap_or_else(|| "No active Roblox launch target detected".to_string());

    let mode_dropdown = div().w(px(220.0)).child(settings_dropdown(
        OpenMenu::RobloxInstallMode,
        app.open_menu,
        &[
            ("existing_official", "Existing official Roblox"),
            ("managed", "Managed by RoLauncher"),
            ("external", "External installation"),
        ],
        &view.install_mode,
        !loaded || busy || in_progress,
        &theme,
        &density,
        cx,
        |this, key, _w, cx| {
            this.open_menu = None;
            if key == "external"
                && this
                    .bootstrapper
                    .view
                    .as_ref()
                    .and_then(|view| view.external_player_path.as_ref())
                    .is_none()
            {
                this.choose_external_roblox_player(cx);
                return;
            }
            this.update_bootstrapper(
                UpdateBootstrapperRequest {
                    install_mode: Some(key),
                    ..Default::default()
                },
                cx,
            );
        },
    ));

    let install_btn_label = if view.health == "update_available" {
        "Update"
    } else if view.installed_version_guid.is_some() {
        "Verify / Update"
    } else {
        "Install Roblox"
    };

    let install_card = card(&theme, &density)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_title(
                    "Roblox Client",
                    Some(active_target_text.into()),
                    &theme,
                    &density,
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(badge(
                            if is_external { "External" } else if is_managed { "Managed" } else { "Official" },
                            theme.text_secondary,
                            theme.bg_surface_elevated,
                            theme.border_strong,
                            &density,
                        ))
                        .when(!is_external, |row| row.child(badge(health_label, h_fg, h_bg, h_border, &density))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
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
                            .child("Launch client"),
                        )
                        .child(info_tip(
                            ("client-mode-tip", 0),
                            "Choose stock Roblox, the copy managed by RoLauncher, or an installed Player from another launcher. Browser defaults stay separate.",
                            app.open_menu,
                            &theme,
                            &density,
                            cx,
                        )),
                )
                .child(mode_dropdown),
        )
        .when(is_external, |card| {
            card.child(info_row(
                "Player executable",
                view.external_player_path.as_deref().unwrap_or("Select an installed Roblox Player"),
                &theme, &density,
            ))
            .child(button(
                "client-choose-external", "Choose executable", ButtonVariant::Secondary,
                !loaded || busy || in_progress, false, &theme, &density,
                on_action(cx, |this, _w, cx| this.choose_external_roblox_player(cx)),
            ))
            .child(checkbox(
                "client-external-configuration", view.apply_external_configuration,
                Some("Apply RoLauncher configuration".into()),
                !loaded || busy || in_progress || view.active_installation.active_version.is_none(),
                &theme, &density,
                on_action(cx, |this, _w, cx| {
                    let enabled = this.bootstrapper.view.as_ref().is_some_and(|view| view.apply_external_configuration);
                    this.update_bootstrapper(UpdateBootstrapperRequest {
                        apply_external_configuration: Some(!enabled),
                        ..Default::default()
                    }, cx);
                }),
            ))
            .child(div().text_size(px(density.font_caption)).text_color(theme.text_secondary)
                .child("Update this client through its launcher. Restore earlier overrides from backups before turning off configuration changes."))
        })
        .when(!is_external, |card| card
        .child(info_row("Managed version", &installed_ver_text, &theme, &density))
        .child(info_row("Latest official", &latest_ver_text, &theme, &density))
        .child(info_row(
            "Last successful check",
            view.last_checked_at.as_deref().unwrap_or("Not checked yet"),
            &theme,
            &density,
        ))
        .child(info_row("Managed folder", &view.managed_directory, &theme, &density))
        .when_some(
            view.integrity
                .as_ref()
                .filter(|r| !r.healthy)
                .map(|r| r.summary.clone()),
            |c, summary| {
                c.child(banner(
                    "client-integrity-err",
                    BannerTone::Danger,
                    summary,
                    None,
                    None,
                    &theme,
                    &density,
                ))
            },
        )
        .when(
            !is_managed && view.installed_version_guid.is_some(),
            |c| {
                c.child(banner(
                    "client-mode-notice",
                    BannerTone::Info,
                    "Managed installation is ready on disk, but launches currently use Existing official Roblox.",
                    None,
                    None,
                    &theme,
                    &density,
                ))
            },
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(button(
                    "client-check-updates",
                    if checking { "Checking…" } else { "Check updates" },
                    ButtonVariant::Secondary,
                    !loaded || busy || checking || in_progress,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.check_bootstrapper_updates(cx);
                    }),
                ))
                .child(button(
                    "client-install-update",
                    install_btn_label,
                    ButtonVariant::Primary,
                    !loaded || busy || in_progress,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.start_bootstrapper_install(false, cx);
                    }),
                ))
                .when(
                    view.can_import_official && view.installed_version_guid.is_none(),
                    |row| {
                        let label = view
                            .official_active_version
                            .as_deref()
                            .map(|v| format!("Import official ({v})"))
                            .unwrap_or_else(|| "Import official".to_string());
                        row.child(button(
                            "client-import-official",
                            label,
                            ButtonVariant::Secondary,
                            !loaded || busy || in_progress,
                            false,
                            &theme,
                            &density,
                            on_action(cx, |this, _w, cx| {
                                this.start_bootstrapper_install(true, cx);
                            }),
                        ))
                    },
                )
                .when(view.installed_version_guid.is_some(), |row| {
                    row.child(button(
                        "client-repair",
                        "Repair",
                        ButtonVariant::Secondary,
                        !loaded || busy || in_progress,
                        false,
                        &theme,
                        &density,
                        on_action(cx, |this, _w, cx| {
                            this.start_bootstrapper_repair(cx);
                        }),
                    ))
                    .child(button(
                        "client-reinstall",
                        "Reinstall",
                        ButtonVariant::Secondary,
                        !loaded || busy || in_progress,
                        false,
                        &theme,
                        &density,
                        on_action(cx, |this, _w, cx| {
                            this.confirm_reinstall_roblox(cx);
                        }),
                    ))
                }),
        ));

    let mut root = div()
        .flex()
        .flex_col()
        .gap(px(density.section_gap))
        .child(install_card);

    if !is_external && progress.phase != "idle" {
        let pct = (progress.fraction() * 100.0).round() as u32;
        let detail = if progress.total_bytes > 0 {
            format!(
                "{} / {} · {}/{} packages ({pct}%)",
                format_bytes(progress.bytes_downloaded),
                format_bytes(progress.total_bytes),
                progress.packages_done,
                progress.packages_total
            )
        } else if progress.packages_total > 0 {
            format!(
                "{}/{} packages ({pct}%)",
                progress.packages_done, progress.packages_total
            )
        } else {
            progress.message.clone()
        };

        let mut prog_card = card(&theme, &density)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(section_title(
                        phase_label(&progress.phase),
                        Some(detail.into()),
                        &theme,
                        &density,
                    ))
                    .when(progress.cancellable, |row| {
                        row.child(button(
                            "client-op-cancel",
                            "Cancel",
                            ButtonVariant::Secondary,
                            false,
                            false,
                            &theme,
                            &density,
                            on_action(cx, |this, _w, cx| {
                                this.cancel_bootstrapper_operation(cx);
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .bg(theme.bg_surface_elevated)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(progress.fraction().max(if in_progress {
                                0.04
                            } else {
                                0.0
                            })))
                            .bg(if progress.error.is_some() {
                                theme.danger
                            } else if progress.phase == "ready" {
                                theme.success
                            } else {
                                theme.accent
                            }),
                    ),
            )
            .when_some(progress.current_package.clone(), |c, pkg| {
                c.child(
                    div()
                        .text_size(px(density.font_caption))
                        .text_color(theme.text_muted)
                        .child(format!("Current package: {pkg}")),
                )
            })
            .when_some(progress.error.clone(), |c, err| {
                c.child(banner(
                    "client-prog-err",
                    BannerTone::Danger,
                    err,
                    None,
                    None,
                    &theme,
                    &density,
                ))
            });
        let _ = &mut prog_card;
        root = root.child(prog_card);
    }

    let cache_text = format!(
        "{} cached packages ({})",
        view.cache.file_count,
        format_bytes(view.cache.total_bytes)
    );

    let options_card = card(&theme, &density)
        .child(section_title("Updates, Cache & Protocol", None, &theme, &density))
        .when(!is_external, |card| card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(checkbox(
                    "client-auto-update",
                    view.auto_update,
                    Some("Automatically update managed Roblox on launch".into()),
                    !loaded || busy || in_progress,
                    &theme,
                    &density,
                    on_action(cx, move |this, _w, cx| {
                        let next = !this
                            .bootstrapper
                            .view
                            .as_ref()
                            .is_some_and(|v| v.auto_update);
                        this.update_bootstrapper(
                            UpdateBootstrapperRequest {
                                auto_update: Some(next),
                                ..Default::default()
                            },
                            cx,
                        );
                    }),
                ))
                .child(info_tip(
                    ("client-auto-update-tip", 0),
                    "Checks official Roblox versions before launch. When enabled, RoLauncher updates Managed installations or runs the verified Official installer where supported.",
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )),
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(checkbox(
                    "client-protocol-reg",
                    view.protocol_registration_enabled,
                    Some("Register RoLauncher for Roblox browser links".into()),
                    !loaded || busy || in_progress,
                    &theme,
                    &density,
                    on_action(cx, move |this, _w, cx| {
                        let next = !this
                            .bootstrapper
                            .view
                            .as_ref()
                            .is_some_and(|v| v.protocol_registration_enabled);
                        this.update_bootstrapper(
                            UpdateBootstrapperRequest {
                                protocol_registration_enabled: Some(next),
                                ..Default::default()
                            },
                            cx,
                        );
                    }),
                ))
                .child(info_tip(
                    ("client-protocol-tip", 0),
                    "Register RoLauncher for Roblox browser links. Windows Default apps controls which application opens links. Turning this off restores the prior registration where RoLauncher still owns it.",
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )),
        )
        .when(
            view.protocol_registration_enabled && view.protocol_registration_owned != Some(true),
            |row| {
                row.child(info_row(
                    "Browser registration",
                    if view.protocol_registration_owned == Some(false) {
                        "Windows registration changed. Restore RoLauncher browser integration after the installer finishes. Check Windows Default apps if browser links still open elsewhere."
                    } else {
                        "Windows registration could not be verified. Check Windows Settings > Apps > Default apps."
                    },
                    &theme,
                    &density,
                ))
                .when(view.protocol_registration_owned == Some(false), |row| {
                    row.child(button(
                        "client-restore-browser-registration",
                        "Restore RoLauncher browser integration",
                        ButtonVariant::Secondary,
                        !loaded || busy || in_progress,
                        false,
                        &theme,
                        &density,
                        on_action(cx, |this, _w, cx| {
                            this.update_bootstrapper(
                                UpdateBootstrapperRequest {
                                    restore_protocol_registration: true,
                                    ..Default::default()
                                },
                                cx,
                            );
                        }),
                    ))
                })
            },
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(density.font_body))
                        .text_color(theme.text_secondary)
                        .child(format!("Download cache: {cache_text}")),
                )
                .child(button(
                    "client-clear-cache",
                    "Clear cache",
                    ButtonVariant::Secondary,
                    !loaded || busy || in_progress || view.cache.file_count == 0,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.confirm_clear_bootstrapper_cache(cx);
                    }),
                )),
        );

    root.child(options_card).into_any_element()
}

fn info_row(
    label: &str,
    value: &str,
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(density.font_caption))
                .text_color(theme.text_muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .text_size(px(density.font_caption))
                .text_color(theme.text_secondary)
                .child(value.to_string()),
        )
}
