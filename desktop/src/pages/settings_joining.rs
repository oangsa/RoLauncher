//! Game joining preferences and Roblox multi-instance / background cleanup configuration.

use crate::app::{RoLauncherApp, on_action};
use crate::components::menu::{info_tip, settings_dropdown};
use crate::components::primitives::{badge, card, checkbox, section_title, segmented_control};
use crate::state::OpenMenu;
use gpui::{AnyElement, Context, Window, div, prelude::*, px};

/// Renders the Game joining settings tab.
pub fn render(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let busy = app.busy;
    let snap = app.snapshot.as_ref();

    let server_selection = snap
        .map(|s| s.server_selection.clone())
        .unwrap_or_else(|| "smart".to_string());
    let join_type = snap
        .map(|s| s.join_type.clone())
        .unwrap_or_else(|| "random".to_string());
    let multi_enabled = snap.is_none_or(|s| s.multi_instance_enabled);
    let active_multi = snap.is_none_or(|s| s.active_multi_instance);
    let startup_cleanup = snap.is_some_and(|s| s.external_background_cleanup_enabled);
    let ready = snap.is_some();

    let entity_multi = cx.entity();
    let server_for_join = server_selection.clone();
    let join_for_server = join_type.clone();

    let joining_card = card(&theme, &density)
        .child(section_title("Joining", None, &theme, &density))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(density.font_caption))
                                .text_color(theme.text_secondary)
                                .child("Join type"),
                        )
                        .child(info_tip(
                            ("joining", 0),
                            "Friend joins managed accounts in the same game when access and space allow. Random joins independently.",
                            app.open_menu,
                            &theme,
                            &density,
                            cx,
                        )),
                )
                .child(settings_dropdown(
                    OpenMenu::SettingsJoinType,
                    app.open_menu,
                    &[("friend", "Friend"), ("random", "Random")],
                    &join_type,
                    busy || !ready,
                    &theme,
                    &density,
                    cx,
                    move |this, value, _window, cx| {
                        let srv = server_for_join.clone();
                        this.set_game_settings(srv, value, cx);
                    },
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(density.font_caption))
                                .text_color(theme.text_secondary)
                                .child("Server"),
                        )
                        .child(info_tip(
                            ("joining", 1),
                            "Smart looks for low ping and space. Lowest and Highest use player count. Job IDs and private links take priority. Searches time out after two minutes.",
                            app.open_menu,
                            &theme,
                            &density,
                            cx,
                        )),
                )
                .child(settings_dropdown(
                    OpenMenu::SettingsServer,
                    app.open_menu,
                    &[
                        ("smart", "Smart"),
                        ("lowest", "Lowest"),
                        ("highest", "Highest"),
                    ],
                    &server_selection,
                    busy || !ready,
                    &theme,
                    &density,
                    cx,
                    move |this, value, _window, cx| {
                        let jt = join_for_server.clone();
                        this.set_game_settings(value, jt, cx);
                    },
                )),
        );

    let restart_pending = ready && multi_enabled != active_multi;
    let instances_card = card(&theme, &density)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title("Roblox instances", None, &theme, &density))
                .child(info_tip(
                    ("joining", 2),
                    "Restart RoLauncher after changing this setting. Off allows one managed Roblox client. Running clients stay open.",
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )),
        )
        .when(restart_pending, |c| {
            c.child(badge(
                "Restart RoLauncher",
                theme.warning,
                theme.warning_bg,
                theme.warning_border,
                &density,
            ))
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(density.font_caption))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child("Multiple instances"),
                )
                .child(segmented_control(
                    "multi-instance",
                    &[("on", "On"), ("off", "Off")],
                    if multi_enabled { "on" } else { "off" },
                    busy || !ready,
                    &theme,
                    &density,
                    move |value, _window, cx| {
                        let on = value == "on";
                        entity_multi.update(cx, |this, cx| {
                            this.set_multi_instance(on, cx);
                        });
                    },
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(checkbox(
                    "startup-cleanup-check",
                    startup_cleanup,
                    Some("Close conflicting background clients".into()),
                    busy || !ready,
                    &theme,
                    &density,
                    on_action(cx, move |this, _window, cx| {
                        this.set_startup_cleanup(!startup_cleanup, cx);
                    }),
                ))
                .child(info_tip(
                    ("joining", 3),
                    "Windows only. Runs at startup or when Start is blocked. Visible Roblox windows stay open.",
                    app.open_menu,
                    &theme,
                    &density,
                    cx,
                )),
        )
        .child(
            div()
                .pl(px(24.0))
                .text_size(px(density.font_caption))
                .text_color(theme.text_muted)
                .child("May close hidden Roblox clients outside RoLauncher."),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(density.section_gap))
        .child(joining_card)
        .child(instances_card)
        .into_any_element()
}
