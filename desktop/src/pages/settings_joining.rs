//! Game joining preferences and Roblox multi-instance / background cleanup configuration.

use crate::app::{RoLauncherApp, on_action};
use crate::components::menu::{info_tip, settings_dropdown};
use crate::components::primitives::{
    badge, card, section_title, settings_checkbox, settings_row, settings_rows,
};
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

    let server_for_join = server_selection.clone();
    let join_for_server = join_type.clone();

    let join_picker = settings_dropdown(
        "Join type",
        OpenMenu::SettingsJoinType,
        app.open_menu,
        &[("friend", "Friend"), ("random", "Random")],
        &join_type,
        busy || !ready,
        &theme,
        &density,
        cx,
        move |this, value, _, cx| this.set_game_settings(server_for_join.clone(), value, cx),
    );
    let server_picker = settings_dropdown(
        "Server selection",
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
        move |this, value, _, cx| this.set_game_settings(value, join_for_server.clone(), cx),
    );
    let joining_card = card(&theme, &density)
        .child(section_title("Joining", None, &theme, &density))
        .child(settings_rows([
            settings_row(
                "Join type",
                "Friend joins managed accounts together when possible. Random joins independently.",
                None, join_picker, &theme, &density,
            ),
            settings_row(
                "Server selection",
                "Smart looks for low ping and space. Lowest and Highest use player count.",
                Some(info_tip(
                    ("joining", 1),
                    "Job IDs and private links take priority. Searches time out after two minutes.",
                    app.open_menu, &theme, &density, cx,
                ).into_any_element()),
                server_picker, &theme, &density,
            ),
        ], &theme, &density));

    let instances_card = card(&theme, &density)
        .child(section_title("Roblox instances", None, &theme, &density))
        .child(settings_rows([
            settings_checkbox(
                "multi-instance", "Allow multiple Roblox instances",
                "Restart RoLauncher to apply changes.",
                Some(info_tip(
                    ("joining", 2),
                    "Clearing this option limits RoLauncher to one managed Roblox client. Running clients stay open.",
                    app.open_menu, &theme, &density, cx,
                ).into_any_element()),
                multi_enabled, busy || !ready, &theme, &density,
                on_action(cx, move |this, _, cx| this.set_multi_instance(!multi_enabled, cx)),
            ),
            settings_checkbox(
                "startup-cleanup-check", "Close conflicting background clients",
                "May close hidden Roblox clients outside RoLauncher.",
                Some(info_tip(
                    ("joining", 3),
                    "Windows only. Runs at startup or when Start is blocked. Visible Roblox windows stay open.",
                    app.open_menu, &theme, &density, cx,
                ).into_any_element()),
                startup_cleanup, busy || !ready, &theme, &density,
                on_action(cx, move |this, _, cx| this.set_startup_cleanup(!startup_cleanup, cx)),
            ),
        ], &theme, &density))
        .when(ready && multi_enabled != active_multi, |card| {
            card.child(badge(
                "Restart RoLauncher", theme.warning, theme.warning_bg, theme.warning_border, &density,
            ).self_start())
        });

    div()
        .flex()
        .flex_col()
        .gap(px(density.section_gap))
        .child(joining_card)
        .child(instances_card)
        .into_any_element()
}
