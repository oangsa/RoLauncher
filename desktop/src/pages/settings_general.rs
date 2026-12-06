//! General settings page: appearance theme and close-to-tray behavior.

use crate::app::{RoLauncherApp, on_action};
use crate::components::menu::{info_tip, settings_dropdown};
use crate::components::primitives::{
    ButtonVariant, button, card, section_title, settings_row, settings_rows,
};
use crate::platform::appearance::AppearancePreference;
use crate::state::OpenMenu;
use gpui::{AnyElement, Context, Window, div, prelude::*, px};

/// Renders the General settings tab.
pub fn render(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let busy = app.busy;
    let close_to_tray = app.snapshot.as_ref().is_none_or(|s| s.close_to_tray);
    let appearance = app.prefs.appearance;

    let theme_picker = settings_dropdown(
        "Theme",
        OpenMenu::SettingsTheme,
        app.open_menu,
        &[("system", "System"), ("light", "Light"), ("dark", "Dark")],
        appearance.as_str(),
        false,
        &theme,
        &density,
        cx,
        |this, value, window, cx| {
            this.set_appearance(AppearancePreference::parse(&value), window, cx);
        },
    );
    let close_picker = settings_dropdown(
        "On close",
        OpenMenu::SettingsClose,
        app.open_menu,
        &[("tray", "Minimize to tray"), ("exit", "Close completely")],
        if close_to_tray { "tray" } else { "exit" },
        busy || app.snapshot.is_none(),
        &theme,
        &density,
        cx,
        |this, value, _, cx| this.set_close_to_tray(value == "tray", cx),
    );
    let appearance_card = card(&theme, &density)
        .child(section_title("Appearance", None, &theme, &density))
        .child(settings_rows(
            [settings_row(
                "Theme",
                "Use the Windows theme or choose a mode.",
                None,
                theme_picker,
                &theme,
                &density,
            )],
            &theme,
            &density,
        ));
    let window_card = card(&theme, &density)
        .child(section_title("Window", None, &theme, &density))
        .child(settings_rows(
            [settings_row(
                "On close",
                "Minimizing to the tray keeps automatic rejoin running.",
                Some(
                    info_tip(
                        ("close-behavior", 0),
                        "Roblox stays open when RoLauncher exits.",
                        app.open_menu,
                        &theme,
                        &density,
                        cx,
                    )
                    .into_any_element(),
                ),
                close_picker,
                &theme,
                &density,
            )],
            &theme,
            &density,
        ))
        .child(div().flex().flex_row().pt(px(4.0)).child(button(
            "general-exit-btn",
            "Exit RoLauncher",
            ButtonVariant::Danger,
            busy,
            false,
            &theme,
            &density,
            on_action(cx, |this, window, cx| {
                this.request_exit(window, cx);
            }),
        )));

    div()
        .flex()
        .flex_col()
        .gap(px(density.section_gap))
        .child(appearance_card)
        .child(window_card)
        .into_any_element()
}
