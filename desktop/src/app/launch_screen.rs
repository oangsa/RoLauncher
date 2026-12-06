//! Shows a transient RoLauncher window while Roblox Player starts.

// Rust guideline compliant 2026-10-09
use super::RoLauncherApp;
use crate::platform::appearance::{
    AppearancePreference, animations_enabled, os_high_contrast_enabled,
};
use crate::theme::AppTheme;
use gpui::{
    Animation, AnimationExt, Bounds, Context, FontWeight, IntoElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use std::{path::Path, time::Duration};

const SETTING_FILE: &str = "launch-screen.txt";
const WIDTH: f32 = 396.0;
const PADDING: f32 = 30.0;
const INDICATOR_WIDTH: f32 = 88.0;

pub(super) fn load_enabled(data_dir: &Path) -> bool {
    !std::fs::read_to_string(data_dir.join(SETTING_FILE)).is_ok_and(|value| value.trim() == "off")
}

impl RoLauncherApp {
    /// Saves whether RoLauncher shows a loading screen while Player starts.
    pub(crate) fn set_launch_screen_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let result = std::fs::create_dir_all(&self.data_dir).and_then(|()| {
            std::fs::write(
                self.data_dir.join(SETTING_FILE),
                if enabled { "on" } else { "off" },
            )
        });
        if let Err(err) = result {
            self.show_error(
                format!("Unable to save the loading screen preference: {err}"),
                cx,
            );
            return;
        }
        self.launch_screen_enabled = enabled;
        self.sync_launch_screen(cx);
        cx.notify();
    }

    pub(super) fn sync_launch_screen(&mut self, cx: &mut Context<Self>) {
        if self.exiting.load(std::sync::atomic::Ordering::Acquire) || !self.launch_screen_enabled {
            self.close_launch_screen(cx);
            return;
        }

        let mut launches = Vec::new();
        if let Some(snapshot) = &self.snapshot {
            launches.extend(snapshot.accounts.iter().filter_map(|account| {
                if !account.desired_running || account.process.is_some() {
                    return None;
                }
                let message = match account.status.as_str() {
                    "queued" if !snapshot.network_suspended => "Waiting to start Roblox",
                    "launching" => {
                        if snapshot
                            .account_lifecycle
                            .get(&account.id)
                            .is_some_and(|status| status.phase == "waiting_for_ownership")
                        {
                            "Starting Roblox"
                        } else {
                            "Preparing Roblox"
                        }
                    }
                    _ => return None,
                };
                Some((
                    LaunchScreenKey::Account(account.id.clone()),
                    account.display_name().to_owned(),
                    message,
                ))
            }));
            launches.extend(snapshot.pending_browser_launches.iter().map(|id| {
                (
                    LaunchScreenKey::Browser(id.clone()),
                    "Browser launch".to_owned(),
                    "Starting Roblox",
                )
            }));
            if snapshot.browser_launch_pending && snapshot.pending_browser_launches.is_empty() {
                launches.push((
                    LaunchScreenKey::Browser(String::new()),
                    "Browser launch".to_owned(),
                    "Starting Roblox",
                ));
            }
        }

        self.launch_screens.retain(|key, handle| {
            if launches.iter().any(|(pending, _, _)| pending == key) {
                return true;
            }
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            false
        });

        for (key, title, message) in launches {
            if let Some(handle) = self.launch_screens.get(&key) {
                let _ = handle.update(cx, |screen, _, cx| {
                    if screen.message != message {
                        screen.message = message;
                        cx.notify();
                    }
                });
                continue;
            }
            let appearance = self.prefs.appearance;
            let mut bounds = Bounds::centered(None, size(px(WIDTH), px(146.0)), cx);
            let offset = px(24.0 * (self.launch_screens.len() % 8) as f32);
            bounds.origin.x += offset;
            bounds.origin.y += offset;
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(format!("RoLauncher - {title}").into()),
                    ..Default::default()
                }),
                focus: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            };
            if let Ok(handle) = cx.open_window(options, |_, cx| {
                cx.new(|_| LaunchScreen {
                    appearance,
                    message,
                })
            }) {
                self.launch_screens.insert(key, handle);
            }
        }
    }

    pub(super) fn close_launch_screen(&mut self, cx: &mut Context<Self>) {
        for (_, handle) in self.launch_screens.drain() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }
}

#[derive(Debug, Eq, Hash, PartialEq)]
pub(super) enum LaunchScreenKey {
    Account(String),
    Browser(String),
}

#[derive(Debug)]
pub(super) struct LaunchScreen {
    appearance: AppearancePreference,
    message: &'static str,
}

impl Render for LaunchScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = AppTheme::resolve(
            self.appearance,
            window.appearance(),
            os_high_contrast_enabled(),
        );
        let marker = div()
            .absolute()
            .left_0()
            .top_0()
            .h_full()
            .w(px(INDICATOR_WIDTH))
            .rounded(px(3.0))
            .bg(theme.accent);
        let movement = Animation::new(Duration::from_millis(1400)).repeat();
        let animate = animations_enabled() && !cx.reduce_motion();

        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(8.0))
            .px(px(PADDING))
            .border_1()
            .border_color(theme.border_strong)
            .bg(theme.bg_dialog)
            .font_family("Segoe UI Variable Text")
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.text_secondary)
                    .child("RoLauncher"),
            )
            .child(
                div()
                    .text_size(px(25.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .child(self.message),
            )
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .mt(px(8.0))
                    .h(px(4.0))
                    .rounded(px(3.0))
                    .bg(theme.bg_surface_elevated)
                    .map(|bar| {
                        if animate {
                            bar.child(marker.with_animation(
                                "launch-progress",
                                movement,
                                |marker, progress| {
                                    let track_width = WIDTH - 2.0 * (PADDING + 1.0);
                                    marker.left(px((track_width + INDICATOR_WIDTH) * progress
                                        - INDICATOR_WIDTH))
                                },
                            ))
                        } else {
                            bar.child(marker)
                        }
                    }),
            )
    }
}
