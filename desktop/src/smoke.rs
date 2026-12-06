//! Headless-driven live GPUI smoke verification gated behind `--features ui-smoke`.
//!
//! Exercises the real GPUI window, navigation shell, modals, REST/SSE API client,
//! Resource Monitor, cookie batching, presets, saved games, Discord controls, backups,
//! update channel/handoff safety, themes and responsive window bounds.

use crate::app::RoLauncherApp;
use crate::domain::cookie_batch::parse_cookie_lines;
use crate::domain::filter::matches_account;
use crate::domain::resources::sort_instances;
use crate::platform::appearance::{AppearancePreference, load_appearance};
use crate::platform::window::initial_window_bounds;
use crate::state::{ActiveModal, CustomizationCategory, NavTab, OpenMenu, RobloxSection};
use crate::updater::downloader::CachedInstaller as DownloadedInstaller;
use gpui::{AnyWindowHandle, AsyncApp, Context, WeakEntity, Window, px, size};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Starts the automated GPUI smoke runner when `ROLAUNCHER_UI_SMOKE_DIR` is set.
pub fn maybe_start(window: &mut Window, cx: &mut Context<RoLauncherApp>) {
    let Some(dir) = std::env::var_os("ROLAUNCHER_UI_SMOKE_DIR") else {
        return;
    };
    let output_dir = PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&output_dir);
    let bridge_only = std::env::var("ROLAUNCHER_UI_BRIDGE_SMOKE").as_deref() == Ok("1");
    let fastflags_only = std::env::var("ROLAUNCHER_UI_FASTFLAGS_SMOKE").as_deref() == Ok("1");
    let customization_only =
        std::env::var("ROLAUNCHER_UI_CUSTOMIZATION_SMOKE").as_deref() == Ok("1");
    let bootstrapper_only = std::env::var("ROLAUNCHER_UI_BOOTSTRAPPER_SMOKE").as_deref() == Ok("1");
    let win_handle = window.window_handle();

    cx.spawn(async move |this, cx| {
        let outcome = if bridge_only {
            run_bridge_smoke(&this, cx).await
        } else if fastflags_only {
            run_fastflags_engine_smoke(&this, win_handle, cx).await
        } else if customization_only {
            run_customization_engine_smoke(&this, win_handle, cx).await
        } else if bootstrapper_only {
            run_bootstrapper_engine_smoke(&this, win_handle, cx).await
        } else {
            run_full_smoke(&this, win_handle, cx).await
        };

        let result_path = output_dir.join("result.txt");
        match outcome {
            Ok(msg) => {
                let _ = std::fs::write(&result_path, msg);
            }
            Err(err) => {
                let _ = std::fs::write(&result_path, format!("FAILED: {err}"));
            }
        }

        let _ = this.update(cx, |app, _cx| {
            app.exiting.store(true, Ordering::Release);
            app.cleanup_on_exit();
        });
        let _ = win_handle.update(cx, |_, window, cx| {
            window.remove_window();
            cx.quit();
        });
    })
    .detach();
}

async fn run_bridge_smoke(
    this: &WeakEntity<RoLauncherApp>,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    wait_until(cx, Duration::from_secs(10), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.is_some() && !app.refresh_in_flight
        })
        .unwrap_or(false)
    })
    .await?;

    let (api, bootstrap_version) = this
        .read_with(cx, |app, _| {
            (app.api.clone(), app.bootstrap.version.clone())
        })
        .map_err(|e| format!("bridge read failed: {e}"))?;

    let snap = api.status(false).await?;
    check(
        snap.accounts.is_empty(),
        "Bridge fixture has no real accounts.",
    )?;
    check(
        bootstrap_version == env!("ROLAUNCHER_SHELL_VERSION"),
        &format!(
            "Runtime version '{bootstrap_version}' must match shell '{}'.",
            env!("ROLAUNCHER_SHELL_VERSION")
        ),
    )?;

    Ok("GPUI bridge passed: inherited pipe bootstrap, authenticated Rust API and clean desktop exit.".to_string())
}

async fn run_fastflags_engine_smoke(
    this: &WeakEntity<RoLauncherApp>,
    win_handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    wait_until(cx, Duration::from_secs(10), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.is_some() && !app.refresh_in_flight && app.fastflags.loaded
        })
        .unwrap_or(false)
    })
    .await?;

    // Exercise all 12 tabs across desktop and minimum responsive viewports.
    win_handle
        .update(cx, |_, window, _cx| {
            window.resize(size(px(840.0), px(590.0)));
            window.refresh();
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(60))
        .await;
    for tab in NavTab::ALL {
        this.update(cx, |app, cx| app.switch_tab(tab, cx))
            .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(45))
            .await;
    }

    win_handle
        .update(cx, |_, window, _cx| {
            window.resize(size(px(1440.0), px(920.0)));
            window.refresh();
        })
        .map_err(|e| e.to_string())?;
    this.update(cx, |app, cx| app.switch_tab(NavTab::Roblox, cx))
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(160))
        .await;

    this.update(cx, |app, cx| {
        crate::domain::fastflags::apply_msaa_preset(
            &mut app.fastflags.draft_flags,
            crate::domain::fastflags::MsaaPreset::X2,
        );
        crate::domain::fastflags::apply_renderer_preset(
            &mut app.fastflags.draft_flags,
            crate::domain::fastflags::RendererPreset::Vulkan,
        );
        crate::domain::fastflags::apply_dpi_preset(
            &mut app.fastflags.draft_flags,
            crate::domain::fastflags::DpiScalingPreset::PreserveFullResolution,
        );
        app.fastflags.draft_sync_enabled = true;
        app.sync_json_editor_from_draft(cx);
    })
    .map_err(|e| e.to_string())?;
    let unsaved = this
        .read_with(cx, |app, _| app.fastflags.has_unsaved_changes())
        .map_err(|e| e.to_string())?;
    check(
        unsaved,
        "Roblox FastFlags draft should report unsaved changes.",
    )?;

    if let Some(cap_dir) = std::env::var_os("ROLAUNCHER_UI_CAPTURE_DIR") {
        let cap_dir = PathBuf::from(cap_dir);
        let _ = std::fs::create_dir_all(&cap_dir);
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox.png"));
        });
        this.update(cx, |app, cx| {
            app.customization.section = RobloxSection::FastFlagEditor;
            app.fastflags.show_json_editor = true;
            if let Some(handle) = app.tab_scroll_handles.get(&NavTab::Roblox) {
                handle.set_offset(gpui::point(px(0.0), px(-420.0)));
            }
            cx.notify();
        })
        .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox-json.png"));
        });
    }

    // Validate JSON with an unsupported flag -> quarantined in unsupported_draft, then cleared & saved.
    this.update(cx, |app, cx| {
        app.fastflags.json_editor_input.update(cx, |ti, cx| {
            ti.set_text(
                r#"{"FIntDebugForceMSAASamples": 2, "FFlagUnsupportedTestFlag": true}"#,
                cx,
            );
        });
        app.apply_json_editor_to_draft(cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    let quarantined = this
        .read_with(cx, |app, _| {
            app.fastflags
                .unsupported_draft
                .contains_key("FFlagUnsupportedTestFlag")
                && app
                    .fastflags
                    .draft_flags
                    .get("FIntDebugForceMSAASamples")
                    .map(String::as_str)
                    == Some("2")
        })
        .map_err(|e| e.to_string())?;
    check(
        quarantined,
        "Unsupported imported FastFlags must remain reviewable in unsupported_draft.",
    )?;

    this.update(cx, |app, cx| {
        app.clear_unsupported_draft_flags(cx);
        app.save_fastflags(cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| app.create_fastflag_backup(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    if let Some(cap_dir) = std::env::var_os("ROLAUNCHER_UI_CAPTURE_DIR") {
        let cap_dir = PathBuf::from(cap_dir);
        this.update(cx, |app, cx| {
            if let Some(handle) = app.tab_scroll_handles.get(&NavTab::Roblox) {
                handle.set_offset(gpui::point(px(0.0), px(-900.0)));
            }
            cx.notify();
        })
        .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox-editor-backups.png"));
        });
    }

    let ff_backup_name = this
        .read_with(cx, |app, _| app.fastflags.selected_backup.clone())
        .map_err(|e| e.to_string())?;
    check(
        ff_backup_name.is_some(),
        "FastFlag backup creation must populate selected_backup.",
    )?;
    this.update(cx, |app, cx| {
        app.restore_fastflag_backup_confirmed(ff_backup_name.unwrap(), cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    this.update(cx, |app, cx| app.reset_fastflags_confirmed(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    let reset_ok = this
        .read_with(cx, |app, _| app.fastflags.draft_flags.is_empty())
        .map_err(|e| e.to_string())?;
    check(reset_ok, "FastFlags reset must clear draft flags.")?;

    Ok("GPUI FastFlags smoke passed: real Rust API, isolated install discovery, presets, JSON quarantine, save, backup/restore, reset, and clean desktop exit.".to_string())
}

async fn run_bootstrapper_engine_smoke(
    this: &WeakEntity<RoLauncherApp>,
    win_handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    wait_until(cx, Duration::from_secs(10), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.is_some() && !app.refresh_in_flight && app.bootstrapper.loaded
        })
        .unwrap_or(false)
    })
    .await?;

    win_handle
        .update(cx, |_, window, _cx| {
            window.resize(size(px(1240.0), px(900.0)));
            window.refresh();
        })
        .map_err(|e| e.to_string())?;

    this.update(cx, |app, cx| {
        app.switch_tab(NavTab::Roblox, cx);
        app.customization.section = RobloxSection::Client;
        cx.notify();
    })
    .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(200))
        .await;

    // Toggle InstallMode::Managed and verify unified installation target updates.
    this.update(cx, |app, cx| {
        app.update_bootstrapper(
            crate::domain::bootstrapper::UpdateBootstrapperRequest {
                install_mode: Some("managed".to_string()),
                auto_update: Some(false),
                ..Default::default()
            },
            cx,
        );
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    let managed_ok = this
        .read_with(cx, |app, _| {
            app.bootstrapper.view.as_ref().is_some_and(|v| {
                v.install_mode == "managed"
                    && !v.auto_update
                    && v.active_installation.active_version.as_deref()
                        == Some("version-fixturebs01")
            })
        })
        .map_err(|e| e.to_string())?;
    check(
        managed_ok,
        "Bootstrapper UI must reflect Managed mode and managed active_version.",
    )?;

    if let Some(cap_dir) = std::env::var_os("ROLAUNCHER_UI_CAPTURE_DIR") {
        let cap_dir = PathBuf::from(cap_dir);
        let _ = std::fs::create_dir_all(&cap_dir);
        let _ = win_handle.update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                app.set_appearance(AppearancePreference::Dark, window, cx);
            });
        });
        cx.background_executor()
            .timer(Duration::from_millis(220))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox-client-dark.png"));
        });

        let _ = win_handle.update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                app.set_appearance(AppearancePreference::Light, window, cx);
            });
        });
        cx.background_executor()
            .timer(Duration::from_millis(220))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox-client-light.png"));
        });
    }

    // Clear cache and restore ExistingOfficial mode cleanly.
    this.update(cx, |app, cx| {
        app.clear_bootstrapper_cache_confirmed(cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| {
        app.update_bootstrapper(
            crate::domain::bootstrapper::UpdateBootstrapperRequest {
                install_mode: Some("existing_official".to_string()),
                auto_update: Some(true),
                ..Default::default()
            },
            cx,
        );
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    Ok("GPUI Bootstrapper smoke passed: Settings -> Roblox -> Client, Managed mode switch, unified target, cache clear, and clean desktop exit.".to_string())
}

async fn run_customization_engine_smoke(
    this: &WeakEntity<RoLauncherApp>,
    win_handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    wait_until(cx, Duration::from_secs(10), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.is_some() && !app.refresh_in_flight && app.customization.loaded
        })
        .unwrap_or(false)
    })
    .await?;

    let fixture_dir = PathBuf::from(
        std::env::var_os("ROLAUNCHER_UI_CUSTOMIZATION_FIXTURE_DIR")
            .ok_or_else(|| "Missing ROLAUNCHER_UI_CUSTOMIZATION_FIXTURE_DIR".to_string())?,
    );
    let cursor_path = fixture_dir
        .join("cursor.png")
        .to_string_lossy()
        .into_owned();
    let font_path = fixture_dir.join("font.ttf").to_string_lossy().into_owned();
    let sound_path = fixture_dir.join("jump.mp3").to_string_lossy().into_owned();

    win_handle
        .update(cx, |_, window, _cx| {
            window.resize(size(px(1440.0), px(920.0)));
            window.refresh();
        })
        .map_err(|e| e.to_string())?;
    this.update(cx, |app, cx| {
        app.switch_tab(NavTab::Roblox, cx);
        app.customization.section = RobloxSection::Customization;
        app.customization.category = CustomizationCategory::Cursor;
        cx.notify();
    })
    .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(160))
        .await;

    // Import cursor, font, and MP3 sound via real API.
    this.update(cx, |app, cx| {
        app.import_customization_asset_path("cursor_arrow", &cursor_path, cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| {
        app.import_customization_asset_path("font_custom", &font_path, cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| {
        app.import_customization_asset_path("sound_jump", &sound_path, cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| {
        app.customization.draft_sync_enabled = true;
        cx.notify();
    })
    .map_err(|e| e.to_string())?;

    let unsaved = this
        .read_with(cx, |app, _| app.customization.has_unsaved_changes())
        .map_err(|e| e.to_string())?;
    check(
        unsaved,
        "Customization draft should report unsaved changes.",
    )?;

    if let Some(cap_dir) = std::env::var_os("ROLAUNCHER_UI_CAPTURE_DIR") {
        let cap_dir = PathBuf::from(cap_dir);
        let _ = std::fs::create_dir_all(&cap_dir);
        cx.background_executor()
            .timer(Duration::from_millis(220))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(
                window,
                &cap_dir.join("settings-roblox-customization-cursor.png"),
            );
        });

        this.update(cx, |app, cx| {
            app.customization.category = CustomizationCategory::Fonts;
            cx.notify();
        })
        .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(220))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(
                window,
                &cap_dir.join("settings-roblox-customization-fonts.png"),
            );
        });

        this.update(cx, |app, cx| {
            app.customization.category = CustomizationCategory::Sounds;
            cx.notify();
        })
        .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(220))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(
                window,
                &cap_dir.join("settings-roblox-customization-sounds.png"),
            );
        });
    }

    // Save & apply, create backup, reset to defaults, restore backup, and reset cleanly.
    this.update(cx, |app, cx| app.save_customization(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| app.create_customization_backup(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    let backup_name = this
        .read_with(cx, |app, _| app.customization.selected_backup.clone())
        .map_err(|e| e.to_string())?;
    check(
        backup_name.is_some(),
        "Customization backup creation must populate selected_backup.",
    )?;

    this.update(cx, |app, cx| app.reset_customization_confirmed(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| {
        app.restore_customization_backup_confirmed(backup_name.unwrap(), cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| app.reset_customization_confirmed(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    let reset_ok = this
        .read_with(cx, |app, _| app.customization.draft_slots.is_empty())
        .map_err(|e| e.to_string())?;
    check(reset_ok, "Customization reset must clear draft slots.")?;

    Ok("GPUI Customization smoke passed: real Rust API, cursor/font/sound import, previews, save/apply, backup/restore, reset, and clean desktop exit.".to_string())
}

async fn run_full_smoke(
    this: &WeakEntity<RoLauncherApp>,
    win_handle: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    wait_until(cx, Duration::from_secs(12), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.as_ref().is_some_and(|s| s.accounts.len() == 3)
                && !app.refresh_in_flight
                && app.discord_view.is_some()
                && app.activity_loaded
        })
        .unwrap_or(false)
    })
    .await?;

    // 1. Verify all 12 navigation tabs and animation settling cleanly across viewports.
    for tab in NavTab::ALL {
        this.update(cx, |app, cx| app.switch_tab(tab, cx))
            .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(220))
            .await;
        let active = this
            .read_with(cx, |app, _| (app.active_tab, app.tab_anim_progress))
            .map_err(|e| e.to_string())?;
        check(active.0 == tab, &format!("Tab {tab:?} failed to activate."))?;
        check(
            (active.1 - 1.0).abs() < 0.01,
            &format!(
                "Tab {tab:?} transition failed to settle (progress {}).",
                active.1
            ),
        )?;
    }

    // Wheel input scrolls smoothly and clicking the current page retains the offset.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Dashboard, cx))
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(60))
        .await;
    let handle = this
        .read_with(cx, |app, _| {
            app.tab_scroll_handles[&NavTab::Dashboard].clone()
        })
        .map_err(|e| e.to_string())?;
    let expected_y = win_handle
        .update(cx, |_, window, cx| {
            let expected_y = -(6.0 * window.line_height()).min(handle.max_offset().y);
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: handle.bounds().origin + gpui::point(px(48.0), px(72.0)),
                    delta: gpui::ScrollDelta::Lines(gpui::point(0.0, -6.0)),
                    ..Default::default()
                }),
                cx,
            );
            expected_y
        })
        .map_err(|e| e.to_string())?;
    check(
        expected_y < px(-10.0),
        "Dashboard should have content below the viewport.",
    )?;
    if crate::platform::appearance::animations_enabled() {
        check(
            handle.offset().y > expected_y,
            "Wheel input jumped to its destination before animating.",
        )?;
    }
    wait_until(cx, Duration::from_secs(2), |_| {
        (handle.offset().y - expected_y).abs() < px(1.0)
    })
    .await?;
    this.update(cx, |app, cx| app.switch_tab(NavTab::Dashboard, cx))
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(40))
        .await;
    let retained_y = this
        .read_with(cx, |app, _| {
            app.tab_scroll_handles
                .get(&NavTab::Dashboard)
                .map(|h| f32::from(h.offset().y))
                .unwrap_or(0.0)
        })
        .map_err(|e| e.to_string())?;
    check(
        retained_y < -10.0,
        &format!("Clicking active Dashboard tab must retain scroll offset (got {retained_y})."),
    )?;

    // Exercise wide and minimum bounds before the remaining interaction checks.
    win_handle
        .update(cx, |_, window, _cx| {
            window.resize(size(px(1700.0), px(940.0)));
            window.refresh();
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(80))
        .await;
    win_handle
        .update(cx, |_, window, _cx| {
            window.resize(size(px(840.0), px(590.0)));
            window.refresh();
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(80))
        .await;
    for tab in NavTab::ALL {
        this.update(cx, |app, cx| app.switch_tab(tab, cx))
            .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(35))
            .await;
    }
    let min_vp = win_handle
        .update(cx, |_, window, _| window.viewport_size())
        .map_err(|e| e.to_string())?;
    check(
        (px(820.0)..=px(860.0)).contains(&min_vp.width)
            && (px(540.0)..=px(610.0)).contains(&min_vp.height),
        &format!("Window could not resize to the compact minimum: {min_vp:?}"),
    )?;
    win_handle
        .update(cx, |_, window, cx| {
            window.resize(initial_window_bounds(cx).0.get_bounds().size);
            window.refresh();
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(60))
        .await;

    this.update(cx, |app, cx| app.switch_tab(NavTab::Accounts, cx))
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(220))
        .await;
    let (table_scroll, page_scroll) = this
        .update(cx, |app, cx| {
            let page_scroll = &app.tab_scroll_handles[&NavTab::Accounts];
            page_scroll.set_offset(gpui::point(px(0.0), -page_scroll.max_offset().y));
            cx.notify();
            (app.accounts_scroll.clone(), page_scroll.clone())
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(80))
        .await;
    let hidden_width = table_scroll.max_offset().x;
    check(
        hidden_width > px(100.0),
        "Narrow Accounts fixture must overflow horizontally.",
    )?;
    win_handle
        .update(cx, |_, window, cx| {
            let bounds = table_scroll.bounds();
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: bounds.origin + gpui::point(px(120.0), px(75.0)),
                    delta: gpui::ScrollDelta::Lines(gpui::point(-100.0, 0.0)),
                    modifiers: gpui::Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                cx,
            );
        })
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(2), |_| {
        table_scroll.offset().x <= -hidden_width + px(1.0)
    })
    .await
    .map_err(|_| {
        format!(
            "Horizontal wheel must reach Accounts actions (offset {}, expected {}).",
            table_scroll.offset().x,
            -hidden_width
        )
    })?;

    let old_y = page_scroll.offset().y;
    check(
        old_y < px(0.0),
        "Narrow Accounts fixture must overflow vertically.",
    )?;
    win_handle
        .update(cx, |_, window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: table_scroll.bounds().origin + gpui::point(px(120.0), px(15.0)),
                    delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 2.0)),
                    ..Default::default()
                }),
                cx,
            );
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(80))
        .await;
    check(
        page_scroll.offset().y > old_y,
        "Ordinary wheel over the Accounts header must reach the page scroll.",
    )?;

    win_handle
        .update(cx, |_, window, cx| {
            let position = gpui::point(
                table_scroll.bounds().right() - px(35.0),
                table_scroll.bounds().top() - px(28.0),
            );
            table_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        })
        .map_err(|e| e.to_string())?;
    check(
        table_scroll.offset().x <= -hidden_width + px(1.0),
        "Show actions must reach the right edge without a horizontal wheel.",
    )?;

    let window_size = win_handle
        .update(cx, |_, window, _| {
            let old_size = window.viewport_size();
            window.resize(gpui::size(px(1600.0), px(900.0)));
            window.refresh();
            old_size
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(180))
        .await;
    let viewport = win_handle
        .update(cx, |_, window, _| window.viewport_size())
        .map_err(|e| e.to_string())?;
    let (page_bounds, scroll_offset, inset) = this
        .read_with(cx, |app, _| {
            let page = &app.tab_scroll_handles[&NavTab::Accounts];
            (
                page.bounds(),
                page.offset(),
                px(2.0 * app.density().card_pad + 1.0),
            )
        })
        .map_err(|e| e.to_string())?;
    let table_bounds = table_scroll.bounds();
    let bottom_gap = page_bounds.bottom() - table_bounds.bottom() - inset;
    check(
        bottom_gap.abs() <= px(4.0),
        &format!(
            "Accounts viewport {viewport:?}, page {page_bounds:?}, table {table_bounds:?}, scroll {scroll_offset:?}, bottom gap {bottom_gap:?}."
        ),
    )?;
    win_handle
        .update(cx, |_, window, _| window.resize(window_size))
        .map_err(|e| e.to_string())?;

    let active_windows = this
        .update(cx, |app, cx| {
            let mut snap = app.snapshot.clone().expect("fixture snapshot loaded");
            snap.browser_launch_pending = true;
            snap.pending_browser_launches = vec!["browser-1".into(), "browser-2".into()];
            app.apply_snapshot(snap, cx);
            cx.windows()
        })
        .map_err(|e| e.to_string())?;
    check(
        active_windows.len() == 3,
        "Each pending browser launch must open its own loading window.",
    )?;
    if let Some(dir) = std::env::var_os("ROLAUNCHER_UI_CAPTURE_DIR")
        && let Some(splash) = active_windows
            .into_iter()
            .find(|handle| handle.window_id() != win_handle.window_id())
    {
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let _ = splash.update(cx, |_, window, _| {
            capture_window_png(window, &dir.join("launch-screen.png"))
        });
    }
    this.update(cx, |app, cx| app.set_launch_screen_enabled(false, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(2), |cx| {
        this.read_with(cx, |_, cx| cx.windows().len() == 1)
            .unwrap_or(false)
    })
    .await?;
    let active_windows = this
        .update(cx, |app, cx| {
            let mut snap = app.snapshot.clone().expect("fixture snapshot loaded");
            snap.browser_launch_pending = false;
            snap.pending_browser_launches.clear();
            snap.accounts[0].desired_running = true;
            snap.accounts[0].status = "launching".into();
            snap.accounts[0].process = None;
            app.set_launch_screen_enabled(true, cx);
            app.apply_snapshot(snap, cx);
            cx.windows().len()
        })
        .map_err(|e| e.to_string())?;
    check(
        active_windows == 2,
        "Account launch must open the loading window.",
    )?;
    let api = this
        .read_with(cx, |app, _| app.api.clone())
        .map_err(|e| e.to_string())?;
    let idle = api.status(false).await?;
    this.update(cx, |app, cx| app.apply_snapshot(idle, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(2), |cx| {
        this.read_with(cx, |_, cx| cx.windows().len() == 1)
            .unwrap_or(false)
    })
    .await?;

    // 2. Cookie parsing + deduplication + error/malformed envelope handling.
    let api = this
        .read_with(cx, |app, _| app.api.clone())
        .map_err(|e| e.to_string())?;
    this.update(cx, |app, cx| {
        app.switch_tab(NavTab::Accounts, cx);
        app.cookie_batch_input.update(cx, |ti, cx| {
            ti.set_text(
                " fixture-cookie-a\r\n\nfixture-cookie-b\nfixture-cookie-a ",
                cx,
            );
        });
        app.submit_cookie_textbox_import(cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    let (cleared, import_count_ok) = this
        .read_with(cx, |app, cx| {
            (
                app.cookie_batch_input.read(cx).text().is_empty(),
                app.feedback
                    .as_ref()
                    .is_some_and(|f| f.text.starts_with("Imported 2 account")),
            )
        })
        .map_err(|e| e.to_string())?;
    check(
        cleared && import_count_ok,
        "Cookie batch import should deduplicate and clear input.",
    )?;

    for bad in ["fixture-malformed", "fixture-failure"] {
        this.update(cx, |app, cx| {
            app.run_cookie_import(vec![Zeroizing::new(bad.to_string())], false, cx);
        })
        .map_err(|e| e.to_string())?;
        wait_not_busy(this, cx).await?;
        let fb = this
            .read_with(cx, |app, _| {
                app.feedback
                    .as_ref()
                    .map(|f| f.text.clone())
                    .unwrap_or_default()
            })
            .map_err(|e| e.to_string())?;
        check(
            !fb.is_empty(),
            &format!("Import {bad} must produce explicit error feedback."),
        )?;
    }
    check(
        parse_cookie_lines(" a \n\n b \n a ").len() == 2,
        "parse_cookie_lines must preserve unique nonblank items.",
    )?;

    // 3. Dashboard state + pagination clamping.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Dashboard, cx))
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(60))
        .await;
    let dash_ok = this
        .read_with(cx, |app, _| {
            let s = app.snapshot.as_ref()?;
            let running = s.accounts.iter().filter(|a| a.status == "running").count();
            let backoff = s.accounts.iter().filter(|a| a.status == "backoff").count();
            let attn = s
                .accounts
                .iter()
                .filter(|a| a.status == "needs_attention")
                .count();
            let best = s
                .accounts
                .iter()
                .map(|a| a.longest_streak_seconds)
                .max()
                .unwrap_or(0);
            Some((
                s.accounts.len(),
                running,
                backoff,
                attn,
                best,
                app.activities.len(),
            ))
        })
        .map_err(|e| e.to_string())?;
    check(
        dash_ok == Some((3, 1, 1, 1, 10800, 1)),
        &format!("Dashboard summary mismatch: {dash_ok:?}"),
    )?;

    // 4. Phase 1 Resource Monitor SSE + sorting integration.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Resources, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(6), |cx| {
        this.read_with(cx, |app, _| app.resource_snapshot.is_some())
            .unwrap_or(false)
    })
    .await?;
    let res_ok = this
        .read_with(cx, |app, _| {
            let r = app.resource_snapshot.as_ref()?;
            let sorted = sort_instances(&r.accounts, &app.resource_sort_by, app.resource_sort_desc);
            Some((
                r.aggregates.running_instances,
                r.system
                    .cpu_percent
                    .is_some_and(|v| (v - 24.5).abs() < 0.01),
                r.system
                    .ram_utilization_percent
                    .is_some_and(|v| (v - 50.0).abs() < 0.01),
                (r.aggregates.cpu_percent - 8.5).abs() < 0.01,
                app.resource_history.len(),
                sorted.first().and_then(|a| a.pid),
                r.system.gpu_availability.clone(),
            ))
        })
        .map_err(|e| e.to_string())?;
    check(
        res_ok
            == Some((
                1,
                true,
                true,
                true,
                12,
                Some(12000),
                "unavailable".to_string(),
            )),
        &format!("Resource Monitor fixture mismatch: {res_ok:?}"),
    )?;

    // 5. Updates, beta channel toggle, and modal relaunch safety check.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Updates, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(6), |cx| {
        this.read_with(cx, |app, _| {
            app.update_view.is_some() && !app.update_checking
        })
        .unwrap_or(false)
    })
    .await?;
    this.update(cx, |app, cx| app.set_beta_updates(true, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(6), |cx| {
        this.read_with(cx, |app, _| {
            app.update_view.as_ref().is_some_and(|u| u.prerelease)
                && !app.busy
                && !app.update_checking
        })
        .unwrap_or(false)
    })
    .await?;
    this.update(cx, |app, cx| app.set_beta_updates(false, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(6), |cx| {
        this.read_with(cx, |app, _| {
            app.update_view.as_ref().is_some_and(|u| !u.prerelease)
                && !app.busy
                && !app.update_checking
        })
        .unwrap_or(false)
    })
    .await?;

    // Open modal blocks installer relaunch safely without exiting.
    this.update(cx, |app, cx| {
        app.cached_installer = Some(DownloadedInstaller {
            version: "9.9.9".to_string(),
            installer_path: PathBuf::from("FIXTURE_NOT_EXECUTED"),
            sha256: "0".repeat(64),
        });
        app.modal = ActiveModal::Changelog;
        cx.notify();
    })
    .map_err(|e| e.to_string())?;
    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| app.handle_update_primary_action(window, cx));
        })
        .map_err(|e| e.to_string())?;
    let still_open = this
        .read_with(cx, |app, _| {
            !app.update_installing && !app.exiting.load(Ordering::Acquire)
        })
        .map_err(|e| e.to_string())?;
    check(
        still_open,
        "Open modal must block update relaunch without closing.",
    )?;
    this.update(cx, |app, cx| {
        app.cached_installer = None;
        app.close_modal_clearing_secrets(cx);
    })
    .map_err(|e| e.to_string())?;

    // 6. Account filtering, hidden-selection pruning, single/bulk editors, and quick stop.
    this.update(cx, |app, cx| {
        app.switch_tab(NavTab::Accounts, cx);
        app.selected_account_ids.insert("0".to_string());
        app.account_search_input
            .update(cx, |ti, cx| ti.set_text("@SAMPLE_1", cx));
        app.prune_hidden_selection_for_query("@SAMPLE_1", cx);
    })
    .map_err(|e| e.to_string())?;
    let pruned_empty = this
        .read_with(cx, |app, _| app.selected_account_ids.is_empty())
        .map_err(|e| e.to_string())?;
    check(
        pruned_empty,
        "Search filter must prune hidden account selection.",
    )?;

    this.update(cx, |app, cx| {
        app.select_visible_accounts(cx);
        app.run_selected_account_command("stop", cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    // Clear filters & validate account editor atomic validation + API reject + save.
    this.update(cx, |app, cx| {
        app.account_search_input
            .update(cx, |ti, cx| ti.set_text("", cx));
        app.prune_hidden_selection(cx);
    })
    .map_err(|e| e.to_string())?;
    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                crate::dialogs::account_editor::open_for_account(app, "0", window, cx);
                if let ActiveModal::AccountEditor(ae) = &mut app.modal {
                    ae.alias_input
                        .update(cx, |ti, cx| ti.set_text("Studio account", cx));
                    ae.place_input
                        .update(cx, |ti, cx| ti.set_text("incomplete", cx));
                }
                app.submit_account_editor(false, cx);
            });
        })
        .map_err(|e| e.to_string())?;
    let invalid_blocked = this
        .read_with(
            cx,
            |app, _| matches!(&app.modal, ActiveModal::AccountEditor(ae) if ae.error.is_some()),
        )
        .map_err(|e| e.to_string())?;
    check(
        invalid_blocked,
        "Invalid destination must keep AccountEditor open with error.",
    )?;

    this.update(cx, |app, cx| {
        if let ActiveModal::AccountEditor(ae) = &mut app.modal {
            ae.place_input.update(cx, |ti, cx| ti.set_text("1818", cx));
        }
        app.submit_account_editor(false, cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot
                .as_ref()
                .and_then(|s| s.accounts.first())
                .is_some_and(|a| a.alias == "Studio account")
        })
        .unwrap_or(false)
    })
    .await?;

    // REJECT stays in modal cleanly.
    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                crate::dialogs::account_editor::open_for_account(app, "0", window, cx);
                if let ActiveModal::AccountEditor(ae) = &mut app.modal {
                    ae.alias_input
                        .update(cx, |ti, cx| ti.set_text("REJECT", cx));
                }
                app.submit_account_editor(false, cx);
            });
        })
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    let reject_kept = this
        .read_with(
            cx,
            |app, _| matches!(&app.modal, ActiveModal::AccountEditor(ae) if ae.error.is_some()),
        )
        .map_err(|e| e.to_string())?;
    check(
        reject_kept,
        "API 409 rejection must keep AccountEditor open with error.",
    )?;
    this.update(cx, |app, cx| app.close_modal_clearing_secrets(cx))
        .map_err(|e| e.to_string())?;

    // Bulk editor: save group Crew + alias expansion + fallback pause + rejoin on ["0", "2"].
    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                crate::dialogs::bulk_editor::open_for_ids(
                    app,
                    vec!["0".to_string(), "2".to_string()],
                    window,
                    cx,
                );
                if let ActiveModal::BulkEditor(bm) = &mut app.modal {
                    bm.apply_alias = true;
                    bm.alias_input
                        .update(cx, |ti, cx| ti.set_text("Crew {index}", cx));
                    bm.apply_group = true;
                    bm.group_input.update(cx, |ti, cx| ti.set_text("Crew", cx));
                    bm.apply_target = true;
                    bm.place_input.update(cx, |ti, cx| ti.set_text("1818", cx));
                    bm.apply_rejoin = true;
                    bm.rejoin = true;
                    bm.apply_fallback = true;
                    bm.fallback = "pause".to_string();
                }
                app.submit_bulk_editor(cx);
            });
        })
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.as_ref().is_some_and(|s| {
                s.accounts
                    .iter()
                    .any(|a| a.id == "0" && a.alias == "Crew 1" && a.group == "Crew")
                    && s.accounts
                        .iter()
                        .any(|a| a.id == "2" && a.alias == "Crew 2" && a.fallback_policy == "pause")
            })
        })
        .unwrap_or(false)
    })
    .await?;

    // 7. Saved Games create/edit + Account saved-game assignment + Presets lookup filters & review/apply.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Games, cx))
        .map_err(|e| e.to_string())?;
    let place_input = win_handle
        .update(cx, |_, window, cx| {
            this.update(cx, |app, cx| {
                crate::dialogs::game_editor::open(app, None, window, cx);
                match &app.modal {
                    ActiveModal::GameEditor(ge) => Some(ge.place_input.clone()),
                    _ => None,
                }
            })
        })
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?
        .ok_or("Saved game editor did not open.")?;
    win_handle
        .update(cx, |_, window, cx| {
            place_input.update(cx, |input, cx| {
                gpui::EntityInputHandler::replace_text_in_range(input, None, "123", window, cx);
            });
        })
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| app.game_cache.resolved.contains_key(&123))
            .unwrap_or(false)
    })
    .await?;
    if let Some(dir) = std::env::var_os("ROLAUNCHER_UI_SYNC_CAPTURE_DIR") {
        let path = PathBuf::from(dir).join("add-saved-game.png");
        let _ = win_handle.update(cx, |_, window, _| capture_window_png(window, &path));
    }
    this.update(cx, |app, cx| app.submit_game_editor(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.as_ref().is_some_and(|s| {
                s.game_profiles.iter().any(|g| {
                    g.name == "Private fixture"
                        && g.game_name == "Private fixture"
                        && g.target.place_id == 123
                })
            })
        })
        .unwrap_or(false)
    })
    .await?;

    // Presets lookup with status + rejoin filters & preset save/apply.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Presets, cx))
        .map_err(|e| e.to_string())?;
    let lookup_ok = win_handle
        .update(cx, |_, window, cx| {
            this.update(cx, |app, cx| {
                crate::dialogs::preset_lookup::open(app, window, cx);
                let mut ok = false;
                if let ActiveModal::PresetLookup(pm) = &mut app.modal {
                    pm.chosen_ids.insert("0".to_string());
                    pm.search_input
                        .update(cx, |ti, cx| ti.set_text("sample_1", cx));
                    let s = app.snapshot.as_ref().unwrap();
                    let visible: Vec<_> = s
                        .accounts
                        .iter()
                        .filter(|a| matches_account(a, "sample_1", "", "", None))
                        .collect();
                    ok = visible.len() == 1;
                    for a in visible {
                        pm.chosen_ids.insert(a.id.clone());
                    }
                    app.preset_draft_account_ids = pm.chosen_ids.clone();
                }
                app.close_modal_clearing_secrets(cx);
                ok
            })
        })
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    check(
        lookup_ok,
        "PresetLookup sample_1 search should match exactly 1 account.",
    )?;
    let draft_count = this
        .read_with(cx, |app, _| app.preset_draft_account_ids.len())
        .map_err(|e| e.to_string())?;
    check(
        draft_count == 2,
        &format!("Preset lookup must preserve 2 chosen accounts (got {draft_count})."),
    )?;
    this.update(cx, |app, cx| {
        app.save_preset_by_id(
            None,
            "Startup team".to_string(),
            vec!["0".into(), "2".into()],
            cx,
        );
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot.as_ref().is_some_and(|s| s.profiles.len() == 1)
        })
        .unwrap_or(false)
    })
    .await?;
    let pid = this
        .read_with(cx, |app, _| {
            app.snapshot.as_ref().unwrap().profiles[0].id.clone()
        })
        .map_err(|e| e.to_string())?;
    this.update(cx, |app, cx| app.run_preset_action(&pid, "apply", true, cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    // 8. Discord bot controls & secret redaction + Backups + Appearance/Density/Window + Token/Login.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Discord, cx))
        .map_err(|e| e.to_string())?;
    let token_empty = this
        .read_with(cx, |app, cx| {
            app.discord_bot_token_input.read(cx).text().is_empty()
        })
        .map_err(|e| e.to_string())?;
    check(
        token_empty,
        "Bot token input must stay empty when saved remotely.",
    )?;

    for enabled in [false, true] {
        this.update(cx, |app, cx| app.set_discord_presence(enabled, cx))
            .map_err(|e| e.to_string())?;
        wait_not_busy(this, cx).await?;
        wait_until(cx, Duration::from_secs(4), |cx| {
            this.read_with(cx, |app, _| {
                app.discord_view
                    .as_ref()
                    .is_some_and(|view| view.presence_enabled == enabled)
            })
            .unwrap_or(false)
        })
        .await?;
    }

    for action in ["start", "stop", "restart"] {
        this.update(cx, |app, cx| app.control_discord_bot(action, cx))
            .map_err(|e| e.to_string())?;
        wait_not_busy(this, cx).await?;
        let state = this
            .read_with(cx, |app, _| {
                app.discord_view
                    .as_ref()
                    .and_then(|d| d.bot.as_ref())
                    .map(|b| b.connection_state.clone())
                    .unwrap_or_default()
            })
            .map_err(|e| e.to_string())?;
        let want = if action == "stop" {
            "offline"
        } else {
            "online"
        };
        check(
            state == want,
            &format!("Bot action '{action}' expected '{want}', got '{state}'."),
        )?;
    }

    this.update(cx, |app, cx| app.create_backup(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| !app.backups.is_empty())
            .unwrap_or(false)
    })
    .await?;

    // Theme persistence.
    let data_dir = this
        .read_with(cx, |app, _| app.data_dir.clone())
        .map_err(|e| e.to_string())?;
    win_handle
        .update(cx, |_, window, cx| {
            this.update(cx, |app, cx| {
                app.set_appearance(AppearancePreference::Dark, window, cx);
            })
            .map_err(|e| e.to_string())
        })
        .map_err(|e| e.to_string())??;
    check(
        load_appearance(&data_dir) == AppearancePreference::Dark,
        "Appearance preference must persist to data_directory.",
    )?;
    win_handle
        .update(cx, |_, window, cx| {
            this.update(cx, |app, cx| {
                app.set_appearance(AppearancePreference::Light, window, cx);
                app.set_appearance(AppearancePreference::System, window, cx);
            })
            .map_err(|e| e.to_string())
        })
        .map_err(|e| e.to_string())??;

    // Window & Game settings round-trip + login bridge command + token redaction cleanup.
    this.update(cx, |app, cx| app.set_close_to_tray(false, cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    this.update(cx, |app, cx| app.set_close_to_tray(true, cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    this.update(cx, |app, cx| {
        app.set_game_settings("highest".into(), "friend".into(), cx)
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    this.update(cx, |app, cx| {
        app.set_game_settings("smart".into(), "random".into(), cx)
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                app.open_api_token_modal(window, cx);
                app.close_modal_clearing_secrets(cx);
            });
        })
        .map_err(|e| e.to_string())?;
    let modal_cleared = this
        .read_with(cx, |app, _| matches!(app.modal, ActiveModal::None))
        .map_err(|e| e.to_string())?;
    check(modal_cleared, "Token modal must close cleanly.")?;

    // Verify PresetLookup combined status & rejoin filtering matches account filter contract.
    this.read_with(cx, |app, _| {
        let s = app.snapshot.as_ref().unwrap();
        let status_only = s
            .accounts
            .iter()
            .filter(|a| matches_account(a, "", "running", "", None))
            .count();
        let combined = s
            .accounts
            .iter()
            .filter(|a| matches_account(a, "sample_1", "running", "", None))
            .count();
        let rejoin_off = s
            .accounts
            .iter()
            .filter(|a| matches_account(a, "", "", "off", None))
            .count();
        (status_only, combined, rejoin_off)
    })
    .map_err(|e| e.to_string())
    .and_then(|(s1, c, r)| {
        check(
            s1 >= 1 && c == 0 && r == 1,
            &format!("PresetLookup filters mismatch: s1={s1} c={c} r={r}"),
        )
    })?;

    // Delete stopped account 1 cleanly while rejecting active account delete with 409.
    api.delete_account("1").await?;
    check(
        api.delete_account("0").await.is_err(),
        "Deleting running account must fail with 409.",
    )?;

    // 9. Settings -> Roblox FastFlags presets, editor, unsupported draft quarantine, save, backup/restore, reset.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Roblox, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(6), |cx| {
        this.read_with(cx, |app, _| app.fastflags.loaded && app.bootstrapper.loaded)
            .unwrap_or(false)
    })
    .await?;

    this.update(cx, |app, cx| {
        app.customization.section = RobloxSection::Client;
        app.start_bootstrapper_install(false, cx);
    })
    .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| {
            matches!(app.modal, ActiveModal::RobloxOperation)
                && app
                    .bootstrapper
                    .view
                    .as_ref()
                    .is_some_and(|view| view.progress.is_active())
        })
        .unwrap_or(false)
    })
    .await?;
    if let Some(dir) = std::env::var_os("ROLAUNCHER_UI_SYNC_CAPTURE_DIR") {
        cx.background_executor()
            .timer(Duration::from_millis(160))
            .await;
        let path = PathBuf::from(dir).join("roblox-operation.png");
        let _ = win_handle.update(cx, |_, window, _| capture_window_png(window, &path));
    }
    this.update(cx, |app, cx| {
        app.close_modal_clearing_secrets(cx);
        app.customization.section = RobloxSection::Graphics;
        app.open_bootstrapper_progress(cx);
        app.cancel_bootstrapper_operation(cx);
    })
    .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| {
            matches!(app.modal, ActiveModal::RobloxOperation)
                && !app.bootstrapper.polling
                && app
                    .bootstrapper
                    .view
                    .as_ref()
                    .is_some_and(|view| view.progress.phase == "cancelled")
        })
        .unwrap_or(false)
    })
    .await?;
    this.update(cx, |app, cx| app.close_modal_clearing_secrets(cx))
        .map_err(|e| e.to_string())?;

    this.update(cx, |app, cx| {
        crate::domain::fastflags::apply_msaa_preset(
            &mut app.fastflags.draft_flags,
            crate::domain::fastflags::MsaaPreset::X2,
        );
        crate::domain::fastflags::apply_renderer_preset(
            &mut app.fastflags.draft_flags,
            crate::domain::fastflags::RendererPreset::Vulkan,
        );
        app.fastflags.draft_sync_enabled = true;
        app.sync_json_editor_from_draft(cx);
    })
    .map_err(|e| e.to_string())?;
    let unsaved = this
        .read_with(cx, |app, _| app.fastflags.has_unsaved_changes())
        .map_err(|e| e.to_string())?;
    check(
        unsaved,
        "Roblox FastFlags draft should report unsaved changes.",
    )?;

    // Verify wheel input scrolls the editor while the Roblox page stays in place.
    let (editor, page_scroll) = this
        .update(cx, |app, cx| {
            app.customization.section = RobloxSection::FastFlagEditor;
            app.fastflags.show_json_editor = true;
            let editor = app.fastflags.json_editor_input.clone();
            editor.update(cx, |input, cx| {
                input.set_text(format!("[\n{}\n0\n]", "  1,\n".repeat(80)), cx);
            });
            cx.notify();
            (editor, app.tab_scroll_handles[&NavTab::Roblox].clone())
        })
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(2), |cx| {
        editor.read_with(cx, |editor, _| editor.scroll_viewport().is_some())
    })
    .await
    .map_err(|_| "FastFlag JSON editor did not render.".to_owned())?;
    win_handle
        .update(cx, |_, window, cx| {
            let (bounds, _) = editor.read(cx).scroll_viewport().unwrap();
            let offset = page_scroll.offset();
            let y = offset.y + page_scroll.bounds().top() + px(24.0) - bounds.top();
            page_scroll.set_offset(gpui::point(
                offset.x,
                y.max(-page_scroll.max_offset().y).min(px(0.0)),
            ));
            window.refresh();
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(120))
        .await;
    let page_offset = page_scroll.offset();
    win_handle
        .update(cx, |_, window, cx| {
            let (bounds, _) = editor.read(cx).scroll_viewport().unwrap();
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: bounds.origin + gpui::point(px(24.0), px(24.0)),
                    delta: gpui::ScrollDelta::Lines(gpui::point(0.0, -6.0)),
                    ..Default::default()
                }),
                cx,
            );
        })
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(2), |cx| {
        editor.read_with(cx, |editor, _| {
            editor
                .scroll_viewport()
                .is_some_and(|(_, offset)| offset > px(0.0))
        })
    })
    .await
    .map_err(|_| "FastFlag JSON editor did not scroll.".to_owned())?;
    check(
        page_scroll.offset() == page_offset,
        "JSON editor wheel input moved the Roblox page.",
    )?;
    this.update(cx, |app, cx| app.sync_json_editor_from_draft(cx))
        .map_err(|e| e.to_string())?;

    // Capture screenshot of Settings -> Roblox if requested.
    if let Some(cap_dir) = std::env::var_os("ROLAUNCHER_UI_CAPTURE_DIR") {
        let cap_dir = PathBuf::from(cap_dir);
        let _ = std::fs::create_dir_all(&cap_dir);
        cx.background_executor()
            .timer(Duration::from_millis(120))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox.png"));
        });
        this.update(cx, |app, cx| {
            app.fastflags.show_json_editor = true;
            cx.notify();
        })
        .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(120))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox-json.png"));
        });
    }

    // Validate JSON with an unsupported flag -> quarantined in unsupported_draft, then removed.
    this.update(cx, |app, cx| {
        app.fastflags.json_editor_input.update(cx, |ti, cx| {
            ti.set_text(
                r#"{"FIntDebugForceMSAASamples": 2, "FFlagUnsupportedTestFlag": true}"#,
                cx,
            );
        });
        app.apply_json_editor_to_draft(cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    let quarantined = this
        .read_with(cx, |app, _| {
            app.fastflags
                .unsupported_draft
                .contains_key("FFlagUnsupportedTestFlag")
                && app
                    .fastflags
                    .draft_flags
                    .get("FIntDebugForceMSAASamples")
                    .map(String::as_str)
                    == Some("2")
        })
        .map_err(|e| e.to_string())?;
    check(
        quarantined,
        "Unsupported imported FastFlags must remain reviewable in unsupported_draft.",
    )?;
    this.update(cx, |app, cx| {
        app.clear_unsupported_draft_flags(cx);
        app.save_fastflags(cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;

    this.update(cx, |app, cx| app.create_fastflag_backup(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    let ff_backup_name = this
        .read_with(cx, |app, _| app.fastflags.selected_backup.clone())
        .map_err(|e| e.to_string())?;
    check(
        ff_backup_name.is_some(),
        "FastFlag backup creation must populate selected_backup.",
    )?;
    this.update(cx, |app, cx| {
        app.restore_fastflag_backup_confirmed(ff_backup_name.unwrap(), cx);
    })
    .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    this.update(cx, |app, cx| app.reset_fastflags_confirmed(cx))
        .map_err(|e| e.to_string())?;
    wait_not_busy(this, cx).await?;
    let reset_ok = this
        .read_with(cx, |app, _| app.fastflags.draft_flags.is_empty())
        .map_err(|e| e.to_string())?;
    check(reset_ok, "FastFlags reset must clear draft flags.")?;

    // 10. Shared LookupDialog (search, sort, pagination, cancel, confirm, manual detach), contextual help, and Settings navigation.
    let mut created_game_ids = Vec::new();
    for idx in 1..=12u64 {
        let id = format!("lookup-smoke-game-{idx:02}");
        let gp = crate::domain::models::GameProfile {
            id: id.clone(),
            name: format!("Saved Game {idx:02}"),
            game_name: format!("Fixture Place {idx:02}"),
            thumbnail_url: None,
            target: crate::domain::models::Target {
                place_id: 2000 + idx,
                job_id: None,
                private_server_link: None,
            },
        };
        api.save_game_profile(&gp).await?;
        created_game_ids.push(id);
    }
    this.update(cx, |app, cx| app.refresh_snapshot_tick(false, cx))
        .map_err(|e| e.to_string())?;
    wait_until(cx, Duration::from_secs(4), |cx| {
        this.read_with(cx, |app, _| {
            app.snapshot
                .as_ref()
                .is_some_and(|s| s.game_profiles.len() >= 12)
        })
        .unwrap_or(false)
    })
    .await?;

    // Open AccountEditor + nested LookupDialog for saved-game selection.
    this.update(cx, |app, cx| app.switch_tab(NavTab::Accounts, cx))
        .map_err(|e| e.to_string())?;
    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                crate::dialogs::account_editor::open_for_account(app, "0", window, cx);
                crate::lookup::open_editor_game(app, None, window, cx);
            });
        })
        .map_err(|e| e.to_string())?;
    cx.background_executor()
        .timer(Duration::from_millis(80))
        .await;

    // Exercise pagination, page-size switch, sort toggle, search, and Cancel preserving editor draft.
    let lookup_checks = this
        .update(cx, |app, cx| -> Result<(), String> {
            let session =
                app.lookup.session.as_mut().ok_or_else(|| {
                    "LookupDialog should be mounted over AccountEditor.".to_string()
                })?;
            check(
                session.model.page().pages >= 2,
                "LookupDialog with 12+ saved games must paginate at page_size=10.",
            )?;
            session.model.next_page();
            check(
                session.model.page == 1,
                "LookupDialog next_page must advance.",
            )?;
            session.model.previous_page();
            check(
                session.model.page == 0,
                "LookupDialog previous_page must return to page 0.",
            )?;
            crate::lookup::set_page_size(app, 25);
            let pages_25 = app
                .lookup
                .session
                .as_ref()
                .map(|s| s.model.page().pages)
                .unwrap_or(0);
            check(pages_25 == 1, "page_size=25 should fit 12+ rows on 1 page.")?;
            crate::lookup::set_page_size(app, 10);
            crate::lookup::toggle_sort(app, 0);
            let is_desc = app.lookup.session.as_ref().is_some_and(|s| {
                s.model.direction == crate::lookup_model::SortDirection::Descending
            });
            check(is_desc, "toggle_sort(0) should flip to Descending.")?;
            crate::lookup::set_query(app, "Saved Game 12", cx);
            let matched = app
                .lookup
                .session
                .as_ref()
                .map(|s| s.model.page().total)
                .unwrap_or(0);
            check(matched == 1, "Lookup search must filter to Saved Game 12.")?;
            if let Some(session) = app.lookup.session.as_mut() {
                session.model.select("lookup-smoke-game-12");
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    lookup_checks?;

    // Capture LookupDialog screenshot if requested, then Cancel and verify parent draft unchanged.
    let sync_cap_dir = std::env::var_os("ROLAUNCHER_UI_SYNC_CAPTURE_DIR").map(PathBuf::from);
    if let Some(cap_dir) = sync_cap_dir.as_ref() {
        let _ = std::fs::create_dir_all(cap_dir);
        win_handle
            .update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.set_appearance(AppearancePreference::Dark, window, cx);
                    crate::lookup::set_query(app, "", cx);
                });
                window.resize(size(px(1240.0), px(920.0)));
                window.refresh();
            })
            .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("lookup-saved-game.png"));
        });
    }

    let before_cancel_gp = this
        .read_with(cx, |app, _| match &app.modal {
            ActiveModal::AccountEditor(ae) => ae.game_profile_id.clone(),
            _ => None,
        })
        .map_err(|e| e.to_string())?;
    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                let closed = crate::lookup::dismiss(app, window, cx);
                let _ = closed;
            });
        })
        .map_err(|e| e.to_string())?;
    let cancel_preserved = this
        .read_with(cx, |app, _| {
            app.lookup.session.is_none()
                && matches!(&app.modal, ActiveModal::AccountEditor(ae) if ae.game_profile_id == before_cancel_gp)
        })
        .map_err(|e| e.to_string())?;
    check(
        cancel_preserved,
        "Dismissing LookupDialog must preserve AccountEditor and its parent draft.",
    )?;

    // Re-open, select Saved Game 12, confirm -> updates AccountEditor draft, then manual edit detaches binding.
    win_handle
        .update(cx, |_, window, cx| {
            let _ = this.update(cx, |app, cx| {
                crate::lookup::open_editor_game(app, None, window, cx);
                if let Some(session) = app.lookup.session.as_mut() {
                    session.model.select("lookup-smoke-game-12");
                }
                crate::lookup::confirm(app, window, cx);
            });
        })
        .map_err(|e| e.to_string())?;
    let confirmed_ok = this
        .read_with(cx, |app, cx| match &app.modal {
            ActiveModal::AccountEditor(ae) => {
                ae.game_profile_id.as_deref() == Some("lookup-smoke-game-12")
                    && ae.place_input.read(cx).text() == "2012"
            }
            _ => false,
        })
        .map_err(|e| e.to_string())?;
    check(
        confirmed_ok,
        "Confirming LookupDialog must update AccountEditor saved game draft and Place ID.",
    )?;

    if let Some(cap_dir) = sync_cap_dir.as_ref() {
        cx.background_executor()
            .timer(Duration::from_millis(160))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("account-editor.png"));
        });
    }

    // Manual Place ID edit must detach the saved-game binding without mutating the saved game.
    let place_input = this
        .read_with(cx, |app, _| match &app.modal {
            ActiveModal::AccountEditor(ae) => Some(ae.place_input.clone()),
            _ => None,
        })
        .map_err(|e| e.to_string())?;
    if let Some(place_input) = place_input {
        win_handle
            .update(cx, |_, window, cx| {
                place_input.update(cx, |ti, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(ti, None, "9", window, cx);
                });
            })
            .map_err(|e| e.to_string())?;
    }
    let detached_ok = this
        .read_with(cx, |app, _| match &app.modal {
            ActiveModal::AccountEditor(ae) => {
                ae.game_profile_id.is_none() && ae.saved_game_label.is_none()
            }
            _ => false,
        })
        .map_err(|e| e.to_string())?;
    check(
        detached_ok,
        "Manual Place ID edit must detach saved-game binding from AccountEditor draft.",
    )?;

    this.update(cx, |app, cx| app.close_modal_clearing_secrets(cx))
        .map_err(|e| e.to_string())?;

    // Exercise contextual help info_tip toggle and Settings navigation (+ optional screenshots).
    this.update(cx, |app, cx| {
        app.switch_tab(NavTab::General, cx);
        app.open_menu = Some(OpenMenu::Info("close-behavior", 0));
        cx.notify();
    })
    .map_err(|e| e.to_string())?;
    let tip_open = this
        .read_with(cx, |app, _| {
            app.open_menu == Some(OpenMenu::Info("close-behavior", 0))
        })
        .map_err(|e| e.to_string())?;
    check(tip_open, "Contextual info_tip menu should open cleanly.")?;

    if let Some(cap_dir) = sync_cap_dir.as_ref() {
        win_handle
            .update(cx, |_, window, cx| {
                window.resize(initial_window_bounds(cx).0.get_bounds().size);
                window.refresh();
            })
            .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(160))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-general-help.png"));
        });

        let captures: &[(NavTab, Option<RobloxSection>, bool, &str)] = &[
            (NavTab::Accounts, None, false, "accounts.png"),
            (NavTab::Resources, None, false, "resources.png"),
            (NavTab::Joining, None, false, "settings-joining.png"),
            (
                NavTab::Roblox,
                Some(RobloxSection::Graphics),
                false,
                "settings-roblox-graphics.png",
            ),
            (
                NavTab::Roblox,
                Some(RobloxSection::FastFlagEditor),
                false,
                "settings-roblox-advanced.png",
            ),
            (
                NavTab::Roblox,
                Some(RobloxSection::Customization),
                false,
                "settings-roblox-customization.png",
            ),
            (
                NavTab::Roblox,
                Some(RobloxSection::Customization),
                true,
                "settings-roblox-customization-backups.png",
            ),
            (NavTab::Discord, None, false, "settings-discord.png"),
            (NavTab::Backups, None, false, "settings-backups.png"),
            (NavTab::Updates, None, false, "settings-updates.png"),
        ];
        for &(tab, section, cust_adv, filename) in captures {
            this.update(cx, |app, cx| {
                app.open_menu = None;
                app.switch_tab(tab, cx);
                if let Some(sec) = section {
                    app.customization.section = sec;
                    app.customization.show_advanced = cust_adv;
                }
                cx.notify();
            })
            .map_err(|e| e.to_string())?;
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = win_handle.update(cx, |_, window, _| {
                capture_window_png(window, &cap_dir.join(filename));
            });
        }
        // Also capture Light theme on Settings -> Roblox -> Graphics to verify theme tokens.
        win_handle
            .update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.set_appearance(AppearancePreference::Light, window, cx);
                    app.switch_tab(NavTab::Roblox, cx);
                    app.customization.section = RobloxSection::Graphics;
                    cx.notify();
                });
            })
            .map_err(|e| e.to_string())?;
        cx.background_executor()
            .timer(Duration::from_millis(200))
            .await;
        let _ = win_handle.update(cx, |_, window, _| {
            capture_window_png(window, &cap_dir.join("settings-roblox-graphics-light.png"));
        });
        win_handle
            .update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.set_appearance(AppearancePreference::System, window, cx);
                });
            })
            .map_err(|e| e.to_string())?;
    }

    for id in created_game_ids {
        let _ = api.delete_game_profile(&id).await;
    }

    Ok("GPUI smoke passed: all 12 destinations, narrow Accounts actions, startup window lifecycle, animations/scroll retention, resize viewports, Resource Monitor SSE & sorting, 50-cookie batching/errors, account & bulk editors, nested saved-game LookupDialog (search/sort/pagination/cancel/confirm), contextual help, saved games, presets & lookup filters, Roblox FastFlags & Customization, Discord Rich Presence and bot controls, backups, light/dark/system themes, update safety, token zeroization, and account deletion.".to_string())
}

#[cfg(windows)]
fn capture_window_png(window: &Window, dest: &std::path::Path) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

    let Some(hwnd) = crate::platform::window::hwnd_from_window(window) else {
        let _ = std::fs::write(
            dest.with_extension("err.txt"),
            "hwnd_from_window returned None",
        );
        return;
    };
    unsafe {
        let mut rect: RECT = std::mem::zeroed();
        let (width, height, x_off, y_off) = if GetWindowRect(hwnd, &mut rect) != 0
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            (
                rect.right - rect.left,
                rect.bottom - rect.top,
                rect.left,
                rect.top,
            )
        } else if GetClientRect(hwnd, &mut rect) != 0
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            (rect.right - rect.left, rect.bottom - rect.top, 0, 0)
        } else {
            let _ = std::fs::write(dest.with_extension("err.txt"), "empty window rect");
            return;
        };

        let screen_dc = GetDC(std::ptr::null_mut());
        let (dc, is_screen) = if !screen_dc.is_null() {
            (screen_dc, true)
        } else {
            (GetDC(hwnd), false)
        };
        if dc.is_null() {
            let _ = std::fs::write(dest.with_extension("err.txt"), "null dc");
            return;
        }
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, width, height);
        if mem.is_null() || bmp.is_null() {
            if !mem.is_null() {
                DeleteDC(mem);
            }
            if !bmp.is_null() {
                DeleteObject(bmp);
            }
            ReleaseDC(
                if is_screen {
                    std::ptr::null_mut()
                } else {
                    hwnd
                },
                dc,
            );
            let _ = std::fs::write(dest.with_extension("err.txt"), "failed creating mem/bmp");
            return;
        }
        let prev = SelectObject(mem, bmp);
        // PW_RENDERFULLCONTENT (2) captures GPUI's DirectComposition surface without occlusion.
        let mut ok = PrintWindow(hwnd, mem, 2) != 0;
        if !ok {
            ok = BitBlt(mem, 0, 0, width, height, dc, x_off, y_off, SRCCOPY) != 0;
        }
        SelectObject(mem, prev);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
        let rows = if ok {
            GetDIBits(
                dc,
                bmp,
                0,
                height as u32,
                pixels.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(
            if is_screen {
                std::ptr::null_mut()
            } else {
                hwnd
            },
            dc,
        );
        if rows != height {
            let _ = std::fs::write(
                dest.with_extension("err.txt"),
                format!("capture failed: ok={ok}, rows={rows}, height={height}, width={width}"),
            );
            return;
        }
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        if let Err(err) = image::save_buffer(
            dest,
            &pixels,
            width as u32,
            height as u32,
            image::ColorType::Rgba8,
        ) {
            let _ = std::fs::write(
                dest.with_extension("err.txt"),
                format!("save_buffer: {err}"),
            );
        }
    }
}

#[cfg(not(windows))]
fn capture_window_png(_window: &Window, _dest: &std::path::Path) {}

fn check(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(msg.to_string()) }
}

async fn wait_not_busy(this: &WeakEntity<RoLauncherApp>, cx: &mut AsyncApp) -> Result<(), String> {
    wait_until(cx, Duration::from_secs(8), |cx| {
        this.read_with(cx, |app, _| !app.busy && !app.saving)
            .unwrap_or(false)
    })
    .await
}

async fn wait_until<F>(cx: &mut AsyncApp, timeout: Duration, mut pred: F) -> Result<(), String>
where
    F: FnMut(&mut AsyncApp) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred(cx) {
            return Ok(());
        }
        cx.background_executor()
            .timer(Duration::from_millis(35))
            .await;
    }
    Err("Timed out waiting for GPUI smoke condition".to_string())
}
