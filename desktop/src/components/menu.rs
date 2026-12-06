//! Floating menus shared by workspace controls.

use crate::app::RoLauncherApp;
use crate::components::primitives::{
    ButtonVariant, button_surface, icon, icon_button, press_button,
};
use crate::components::scroll::scroll_y;
use crate::state::OpenMenu;
use crate::theme::{AppTheme, DensityTokens};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Empty, SharedString, Window, anchored,
    container_query, deferred, div, prelude::*, px,
};
use std::rc::Rc;
use std::time::{Duration, Instant};

const MENU_MOTION_DURATION: Duration = Duration::from_millis(120);

/// Trailing help with a hover tooltip and a popover for click or keyboard use.
pub fn info_tip(
    id: (&'static str, usize),
    help: impl Into<SharedString>,
    open_menu: Option<OpenMenu>,
    theme: &AppTheme,
    density: &DensityTokens,
    cx: &Context<RoLauncherApp>,
) -> impl IntoElement {
    let menu = OpenMenu::Info(id.0, id.1);
    let help = help.into();
    let open = open_menu == Some(menu);
    let entity = cx.entity();
    let trigger = icon_button(
        "info-icon",
        "\u{e946}",
        help.clone(),
        ButtonVariant::Subtle,
        false,
        true,
        theme,
        density,
        move |_, cx| {
            cx.stop_propagation();
            entity.update(cx, |app, cx| {
                app.open_menu = (app.open_menu != Some(menu)).then_some(menu);
                cx.notify();
            });
        },
    );
    div()
        .id(format!("help-{}-{}", id.0, id.1))
        .relative()
        .flex_shrink_0()
        .child(trigger)
        .when(open, |tip| {
            tip.child(popover(
                true,
                popover_box(theme)
                    .w(px(275.0))
                    .p(px(10.0))
                    .text_size(px(density.font_caption))
                    .text_color(theme.text_primary)
                    .child(help),
            ))
        })
}

#[allow(clippy::too_many_arguments)]
pub fn settings_dropdown(
    label: &'static str,
    menu: OpenMenu,
    open_menu: Option<OpenMenu>,
    options: &[(&str, &str)],
    value: &str,
    disabled: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    cx: &Context<RoLauncherApp>,
    on_select: impl Fn(&mut RoLauncherApp, String, &mut Window, &mut Context<RoLauncherApp>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let current = options
        .iter()
        .find(|(key, _)| *key == value)
        .or_else(|| options.first())
        .map_or("No backups available", |(_, label)| *label)
        .to_owned();
    let open = !disabled && open_menu == Some(menu);
    let entity = cx.entity();
    let option_entity = entity.clone();
    let theme = *theme;
    let density = *density;
    let options = options
        .iter()
        .map(|&(key, label)| (key.to_owned(), label.to_owned(), key == value))
        .collect::<Vec<_>>();
    let on_select = Rc::new(on_select);
    let font_size = density.font_body;
    let chevron_size = density.font_caption;
    div()
        .id(format!("{menu:?}"))
        .relative()
        .w(px(density.dropdown_w))
        .max_w_full()
        .child(press_button(
            button_surface(
                "dropdown-trigger",
                ButtonVariant::Secondary,
                disabled,
                false,
                &theme,
                &density,
                move |_, cx| {
                    cx.stop_propagation();
                    entity.update(cx, |app, cx| {
                        app.open_menu = (app.open_menu != Some(menu)).then_some(menu);
                        cx.notify();
                    });
                },
            )
            .aria_label(label)
            .aria_value(current.clone())
            .aria_expanded(open)
            .w_full()
            .bg(theme.bg_input)
            .when(open, |el| el.border_color(theme.border_focus)),
            disabled,
            move |scale| {
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(font_size * scale))
                            .child(current.clone()),
                    )
                    .child(icon("\u{e70d}", chevron_size * scale).flex_shrink_0())
            },
        ))
        .child(
            container_query(move |size, window, cx| {
                let state = window.use_keyed_state("dropdown-motion", cx, |_, _| DropdownMotion {
                    open: false,
                    start: 0.0,
                    changed_at: Instant::now(),
                    activated: None,
                });
                let now = Instant::now();
                let reduced_motion = cx.reduce_motion();
                let (visibility, activated) = state.update(cx, |state, _| {
                    if state.open != open {
                        state.start = state.visibility(now);
                        state.open = open;
                        state.changed_at = now;
                        if open {
                            state.activated = None;
                        }
                    }
                    let visibility = if reduced_motion {
                        if open { 1.0 } else { 0.0 }
                    } else {
                        state.visibility(now)
                    };
                    (visibility, state.activated)
                });
                if !open && visibility == 0.0 {
                    return Empty.into_any_element();
                }
                if !reduced_motion && (open && visibility < 1.0 || !open && visibility > 0.0) {
                    window.request_animation_frame();
                }

                let options_menu = popover_box(&theme).w(size.width).children(
                    options
                        .into_iter()
                        .enumerate()
                        .map(|(index, (key, label, selected))| {
                            let highlighted = activated.map_or(selected, |active| active == index);
                            let on_select = Rc::clone(&on_select);
                            let option_entity = option_entity.clone();
                            let state = state.clone();
                            let row = menu_item_surface(
                                ("dropdown-option", index),
                                !open,
                                &theme,
                                &density,
                                move |_, window, cx| {
                                    cx.stop_propagation();
                                    option_entity.update(cx, |app, cx| {
                                        if app.open_menu != Some(menu) {
                                            return;
                                        }
                                        state.update(cx, |state, _| state.activated = Some(index));
                                        app.open_menu = None;
                                        if !selected {
                                            on_select(app, key.clone(), window, cx);
                                        }
                                        cx.notify();
                                    });
                                },
                            )
                            .text_color(theme.text_primary)
                            .role(gpui::Role::ListBoxOption)
                            .aria_label(label.clone())
                            .aria_selected(highlighted)
                            .when(highlighted, |row| row.bg(theme.accent_subtle));
                            press_button(row, !open, move |scale| {
                                div()
                                    .flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(8.0))
                                    .text_size(px(density.font_body * scale))
                                    .child(div().flex_1().min_w_0().child(label.clone()))
                                    .when(highlighted, |content| {
                                        content.child(
                                            icon("\u{e73e}", density.font_caption).flex_shrink_0(),
                                        )
                                    })
                            })
                        }),
                );
                deferred(
                    anchored()
                        .snap_to_window()
                        .child(menu_frame(div().child(scroll_y(options_menu)), visibility)),
                )
                .into_any_element()
            })
            .absolute()
            .left_0()
            .top_full()
            .mt(px(4.0))
            .h(px(0.0)),
        )
}

struct DropdownMotion {
    open: bool,
    start: f32,
    changed_at: Instant,
    activated: Option<usize>,
}

impl DropdownMotion {
    fn visibility(&self, now: Instant) -> f32 {
        let progress = (now.duration_since(self.changed_at).as_secs_f32()
            / MENU_MOTION_DURATION.as_secs_f32())
        .min(1.0);
        let target = if self.open { 1.0 } else { 0.0 };
        self.start + (target - self.start) * ease_menu_motion(progress)
    }
}

pub fn popover(align_right: bool, menu: gpui::Stateful<gpui::Div>) -> impl IntoElement {
    deferred(
        div()
            .absolute()
            .top_full()
            .mt(px(4.0))
            .when(align_right, |el| el.right_0())
            .when(!align_right, |el| el.left_0())
            .child(
                anchored()
                    .snap_to_window()
                    .child(menu_enter(div().child(scroll_y(menu)))),
            ),
    )
}

fn menu_enter(menu: gpui::Div) -> AnyElement {
    if crate::platform::appearance::animations_enabled() {
        menu.with_animation(
            "menu-enter",
            Animation::new(MENU_MOTION_DURATION).with_easing(ease_menu_motion),
            menu_frame,
        )
        .into_any_element()
    } else {
        menu.into_any_element()
    }
}

fn ease_menu_motion(progress: f32) -> f32 {
    1.0 - (1.0 - progress).powi(3)
}

fn menu_frame(menu: gpui::Div, visibility: f32) -> gpui::Div {
    menu.relative()
        .top(px(-4.0 * (1.0 - visibility)))
        .opacity(visibility)
}

pub fn popover_box(theme: &crate::theme::AppTheme) -> gpui::Stateful<gpui::Div> {
    div()
        .id("menu")
        .w(px(230.0))
        .max_h(px(280.0))
        .p(px(4.0))
        .occlude()
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border_strong)
        .bg(theme.bg_surface)
        .shadow_md()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .on_click(|_, _, cx| cx.stop_propagation())
}

pub fn menu_item(
    id: impl Into<gpui::ElementId>,
    label: String,
    disabled: bool,
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    menu_item_surface(id, disabled, theme, density, on_click)
        .child(div().flex_1().min_w_0().child(label))
}

fn menu_item_surface(
    id: impl Into<gpui::ElementId>,
    disabled: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let mut item = div()
        .id(id)
        .role(gpui::Role::MenuItem)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .min_h(px(density.compact_control_h))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(5.0))
        .text_size(px(density.font_body))
        .text_color(if disabled {
            theme.text_muted
        } else {
            theme.text_primary
        });
    if !disabled {
        item = item
            .tab_stop(true)
            .cursor_pointer()
            .hover(|s| s.bg(theme.bg_surface_hover))
            .focus(|s| s.bg(theme.bg_surface_hover))
            .on_click(on_click);
    }
    item
}
