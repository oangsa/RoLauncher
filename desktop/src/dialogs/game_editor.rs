//! Create / edit saved Roblox game destination dialog with automatic game details.

use crate::app::{RoLauncherApp, on_action};
use crate::components::modal::modal_frame;
use crate::components::primitives::{ButtonVariant, button, form_field};
use crate::components::thumbnail::render_thumbnail_box;
use crate::domain::drafts::EditorDraft;
use crate::domain::models::{GameLookupResponse, GameProfile};
use crate::state::{ActiveModal, GameEditorModal};
use gpui::{AnyElement, Context, Window, div, prelude::*, px};
use std::time::Duration;

/// Opens the Saved Game dialog for creating a new game (`existing = None`) or editing one.
pub fn open(
    app: &mut RoLauncherApp,
    existing: Option<&GameProfile>,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) {
    let id = existing
        .map(|g| g.id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let name = existing.map(|g| g.name.clone()).unwrap_or_default();
    let place = existing
        .map(|g| g.target.place_id.to_string())
        .unwrap_or_default();
    let job = existing
        .and_then(|g| g.target.job_id.clone())
        .unwrap_or_default();
    let priv_link = existing
        .and_then(|g| g.target.private_server_link.clone())
        .unwrap_or_default();

    let name_input = app.new_text_input(
        "Defaults to the Roblox game name",
        false,
        false,
        false,
        None,
        cx,
    );
    name_input.update(cx, |ti, cx| {
        ti.set_text(name, cx);
        if existing.is_some() {
            ti.focus_and_select_all(window, cx);
        }
    });
    let place_input = app.new_text_input("Place ID", false, false, false, None, cx);
    let owner = cx.entity().downgrade();
    place_input.update(cx, |ti, cx| {
        ti.set_text(place.clone(), cx);
        if existing.is_none() {
            ti.focus_and_select_all(window, cx);
        }
        ti.set_on_change(move |text, _, cx| {
            let place = place_id(text);
            let _ = owner.update(cx, |app, cx| request_preview(app, place, cx));
        });
    });
    let job_input = app.new_text_input("Optional Job UUID", false, false, false, Some(true), cx);
    job_input.update(cx, |ti, cx| ti.set_text(job, cx));
    let private_input = app.new_text_input(
        "Optional private server link",
        false,
        false,
        false,
        None,
        cx,
    );
    private_input.update(cx, |ti, cx| ti.set_text(priv_link, cx));

    if let Some(url) = place_id(&place)
        .and_then(|id| app.game_cache.resolved.get(&id))
        .and_then(|metadata| metadata.thumbnail_url.as_deref())
    {
        app.thumbnails.clear_failed(url);
    }
    app.open_menu = None;
    app.modal = ActiveModal::GameEditor(GameEditorModal {
        id,
        is_new: existing.is_none(),
        name_input,
        place_input,
        job_input,
        private_input,
        preview_place: None,
        preview_task: None,
        preview_failed: false,
        error: None,
    });
    request_preview(app, place_id(&place), cx);
}

fn place_id(text: &str) -> Option<u64> {
    let text = text.trim();
    text.parse()
        .ok()
        .filter(|&place| place > 0 && text.bytes().all(|b| b.is_ascii_digit()))
}

fn request_preview(app: &mut RoLauncherApp, place: Option<u64>, cx: &mut Context<RoLauncherApp>) {
    let ActiveModal::GameEditor(editor) = &mut app.modal else {
        return;
    };
    if app.saving || editor.preview_place == place {
        return;
    }
    editor.preview_place = place;
    editor.preview_task = None;
    editor.preview_failed = false;
    editor.error = None;
    if let Some(place) = place.filter(|place| !app.game_cache.resolved.contains_key(place)) {
        let api = app.api.clone();
        editor.preview_task = Some(cx.spawn(async move |this, cx| {
            // Wait for a pause in typing before requesting details for a place ID.
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let metadata = api.game_details(place).await.ok();
            let _ = this.update(cx, |app, cx| {
                if let ActiveModal::GameEditor(editor) = &mut app.modal
                    && editor.preview_place == Some(place)
                {
                    editor.preview_failed = metadata.is_none();
                }
                if let Some(metadata) = &metadata {
                    app.game_cache.resolved.insert(place, metadata.clone());
                    if let Some(url) = &metadata.thumbnail_url {
                        app.ensure_thumbnail_loaded(url.clone(), cx);
                    }
                }
                cx.notify();
            });
            metadata
        }));
    }
    cx.notify();
}

pub fn render(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let busy = app.busy;

    let ActiveModal::GameEditor(ge) = &app.modal else {
        return div().into_any_element();
    };

    let is_new = ge.is_new;
    let error = ge.error.clone();
    let place = place_id(ge.place_input.read(cx).text());
    let lookup = place
        .and_then(|place| app.game_cache.resolved.get(&place))
        .cloned();
    let preview_failed = ge.preview_place == place && ge.preview_failed;
    let name_el = ge.name_input.clone();
    let place_el = ge.place_input.clone();
    let job_el = ge.job_input.clone();
    let priv_el = ge.private_input.clone();
    if let Some(url) = lookup.as_ref().and_then(|l| l.thumbnail_url.as_ref())
        && app.thumbnails.get(url).is_none()
    {
        app.ensure_thumbnail_loaded(url.clone(), cx);
    }

    let preview = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border_subtle)
        .bg(theme.bg_surface_elevated)
        .child(render_thumbnail_box(
            &app.thumbnails,
            lookup.as_ref().and_then(|l| l.thumbnail_url.as_deref()),
            48.0,
            &theme,
        ))
        .child(
            div().flex_1().flex().flex_col().gap(px(2.0)).child(
                div()
                    .text_size(px(density.font_body))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text_primary)
                    .child(
                        lookup
                            .as_ref()
                            .map(|metadata| metadata.name.clone())
                            .unwrap_or_else(|| match (place, preview_failed) {
                                (None, _) => "Enter a Place ID to load game details.".into(),
                                (_, true) => {
                                    "Game details unavailable. You can still save this place."
                                        .into()
                                }
                                _ => "Loading game details…".into(),
                            }),
                    ),
            ),
        );

    let body = div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .when_some(error, |col, err| {
            col.child(
                div()
                    .p(px(10.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(theme.danger_border)
                    .bg(theme.danger_bg)
                    .text_size(px(density.font_caption))
                    .text_color(theme.danger)
                    .child(err),
            )
        })
        .child(form_field("Place ID", None, place_el, &theme, &density))
        .child(preview)
        .child(form_field(
            "Saved game name (optional)",
            None,
            name_el,
            &theme,
            &density,
        ))
        .child(form_field(
            "Job UUID (optional)",
            None,
            job_el,
            &theme,
            &density,
        ))
        .child(form_field(
            "Private server link (optional)",
            None,
            priv_el,
            &theme,
            &density,
        ))
        .into_any_element();

    let footer = div()
        .flex()
        .flex_row()
        .gap(px(8.0))
        .child(button(
            "game-ed-cancel",
            "Cancel",
            ButtonVariant::Secondary,
            busy,
            false,
            &theme,
            &density,
            on_action(cx, |this, _w, cx| {
                this.close_modal_clearing_secrets(cx);
            }),
        ))
        .child(button(
            "game-ed-save",
            if busy { "Saving…" } else { "Save game" },
            ButtonVariant::Primary,
            busy,
            false,
            &theme,
            &density,
            on_action(cx, |this, _w, cx| {
                this.submit_game_editor(cx);
            }),
        ))
        .into_any_element();

    modal_frame(
        "game-editor-modal",
        if is_new {
            "Add saved game"
        } else {
            "Edit saved game"
        },
        None,
        560.0,
        !busy,
        &theme,
        &density,
        on_action(cx, |this, _w, cx| {
            this.close_modal_clearing_secrets(cx);
        }),
        body,
        footer,
    )
}

/// Validates and converts modal inputs into a backend-ready [`GameProfile`].
pub fn build_game_profile(ge: &GameEditorModal, cx: &gpui::App) -> Result<GameProfile, String> {
    let name = ge.name_input.read(cx).text().trim().to_string();
    if name.len() > 100 || name.chars().any(char::is_control) {
        return Err("Use up to 100 bytes and no control characters in the saved game name.".into());
    }
    let draft = EditorDraft {
        alias: String::new(),
        place: ge.place_input.read(cx).text().to_string(),
        job: ge.job_input.read(cx).text().to_string(),
        private: ge.private_input.read(cx).text().to_string(),
    };
    let target = draft.try_target().map_err(str::to_string)?;
    Ok(GameProfile {
        id: ge.id.clone(),
        name,
        game_name: format!("Place {}", target.place_id),
        target,
        thumbnail_url: None,
    })
}

/// Applies resolved metadata and fills an empty display name.
pub fn apply_metadata(profile: &mut GameProfile, metadata: Option<GameLookupResponse>) {
    if let Some(metadata) = metadata {
        let name = metadata.name.trim();
        if !name.is_empty() {
            profile.game_name = name.to_owned();
        }
        profile.thumbnail_url = metadata.thumbnail_url;
    }
    if profile.name.is_empty() {
        profile.name =
            if profile.game_name.len() <= 100 && !profile.game_name.chars().any(char::is_control) {
                profile.game_name.clone()
            } else {
                format!("Place {}", profile.target.place_id)
            };
    }
}
