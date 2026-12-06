//! Progress and controls for a Roblox client operation.

use crate::app::{RoLauncherApp, on_action};
use crate::components::modal::modal_frame;
use crate::components::primitives::{BannerTone, ButtonVariant, banner, button, section_title};
use crate::domain::bootstrapper::{BootstrapperProgressView, format_bytes, phase_label};
use gpui::{AnyElement, Context, Window, div, prelude::*, px};

pub(super) fn render(
    app: &RoLauncherApp,
    window: &Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let state = &app.bootstrapper;
    let empty = BootstrapperProgressView::default();
    let progress = state
        .view
        .as_ref()
        .filter(|_| !state.starting)
        .map_or(&empty, |view| &view.progress);
    let active = progress.is_active();
    let working = active || state.starting;
    let fraction = progress.fraction();
    let percent = (fraction * 100.0).round() as u32;
    let detail = if progress.total_bytes > 0 {
        format!(
            "{} / {} · {}/{} packages ({percent}%)",
            format_bytes(progress.bytes_downloaded),
            format_bytes(progress.total_bytes),
            progress.packages_done,
            progress.packages_total,
        )
    } else if progress.packages_total > 0 {
        format!(
            "{}/{} packages ({percent}%)",
            progress.packages_done, progress.packages_total
        )
    } else {
        progress.message.clone()
    };
    let body = div()
        .flex()
        .flex_col()
        .gap(px(density.item_gap))
        .child(section_title(
            if state.starting {
                "Starting…"
            } else {
                phase_label(&progress.phase)
            },
            (!detail.is_empty()).then(|| detail.into()),
            &theme,
            &density,
        ))
        .when(working || progress.phase == "ready", |body| {
            body.child(
                div()
                    .id("client-progress-bar")
                    .role(gpui::Role::ProgressIndicator)
                    .aria_label("Roblox client progress")
                    .when(
                        progress.total_bytes > 0 || progress.packages_total > 0,
                        |bar| {
                            bar.aria_numeric_value(percent.into())
                                .aria_max_numeric_value(100.0)
                        },
                    )
                    .w_full()
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .bg(theme.bg_surface_elevated)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(if progress.phase == "ready" {
                                1.0
                            } else {
                                fraction.max(0.04)
                            }))
                            .bg(if progress.phase == "ready" {
                                theme.success
                            } else {
                                theme.accent
                            }),
                    ),
            )
        })
        .when_some(
            progress.current_package.as_ref().filter(|_| active),
            |body, package| {
                body.child(
                    div()
                        .text_size(px(density.font_caption))
                        .text_color(theme.text_muted)
                        .child(format!("Current package: {package}")),
                )
            },
        )
        .when_some(
            progress.error.as_ref().or(state.progress_error.as_ref()),
            |body, error| {
                body.child(banner(
                    "client-progress-error",
                    BannerTone::Danger,
                    error.clone(),
                    None,
                    None,
                    &theme,
                    &density,
                ))
            },
        )
        .into_any_element();

    let footer = div()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap(px(8.0))
        .when(active && !state.polling, |row| {
            row.child(button(
                "client-retry-progress",
                "Retry status",
                ButtonVariant::Secondary,
                false,
                false,
                &theme,
                &density,
                on_action(cx, |this, _, cx| this.start_bootstrapper_progress_poll(cx)),
            ))
        })
        .when(active && progress.cancellable, |row| {
            row.child(button(
                "client-op-cancel",
                if state.cancel_pending {
                    "Cancelling…"
                } else {
                    "Cancel operation"
                },
                ButtonVariant::Danger,
                state.cancel_pending,
                false,
                &theme,
                &density,
                on_action(cx, |this, _, cx| this.cancel_bootstrapper_operation(cx)),
            ))
        })
        .child(button(
            "client-close-progress",
            if working { "Run in background" } else { "Done" },
            ButtonVariant::Primary,
            false,
            false,
            &theme,
            &density,
            on_action(cx, |this, _, cx| this.close_modal_clearing_secrets(cx)),
        ))
        .into_any_element();

    modal_frame(
        "roblox-operation-modal",
        "Roblox client operation",
        None,
        520.0,
        true,
        &theme,
        &density,
        on_action(cx, |this, _, cx| this.close_modal_clearing_secrets(cx)),
        body,
        footer,
    )
}
