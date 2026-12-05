//! Single-account editor modal with saved-game quick pick, destination validation, and fallback policy.

use crate::app::{RoLauncherApp, on_action, on_select};
use crate::components::modal::modal_frame;
use crate::components::primitives::{ButtonVariant, button, checkbox, segmented_control};
use crate::components::text_input::TextInput;
use crate::domain::drafts::EditorDraft;
use crate::domain::models::Target;
use crate::state::ActiveModal;
use gpui::{AnyElement, Context, Entity, Window, div, prelude::*, px};

fn attach_destination_clear_hook(input: &Entity<TextInput>, cx: &mut Context<RoLauncherApp>) {
    let owner = cx.entity().downgrade();
    input.update(cx, |ti, _| {
        ti.set_on_change(move |_, _, cx| {
            let _ = owner.update(cx, |app, cx| {
                if let ActiveModal::AccountEditor(ed) = &mut app.modal
                    && (ed.game_profile_id.is_some()
                        || ed.saved_game_label.is_some()
                        || ed.selected_game_snapshot.is_some())
                {
                    ed.game_profile_id = None;
                    ed.saved_game_label = None;
                    ed.selected_game_snapshot = None;
                    cx.notify();
                }
            });
        });
    });
}

/// Builds modal inputs from an existing account record cleanly without retaining secrets.
pub fn open_for_account(
    app: &mut RoLauncherApp,
    account_id: &str,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) {
    let Some(acct) = app
        .snapshot
        .as_ref()
        .and_then(|s| s.accounts.iter().find(|a| a.id == account_id))
        .cloned()
    else {
        return;
    };

    let alias_val = acct.alias.clone();
    let place_val = acct
        .target
        .as_ref()
        .map(|t| t.place_id.to_string())
        .unwrap_or_default();
    let job_val = acct
        .target
        .as_ref()
        .and_then(|t| t.job_id.clone())
        .unwrap_or_default();
    let priv_val = acct
        .target
        .as_ref()
        .and_then(|t| t.private_server_link.clone())
        .unwrap_or_default();
    let group_val = acct.group.clone();
    let game_profile_id = acct.game_profile_id.clone();
    let auto_recovery = acct.auto_recovery;
    let fallback_policy = acct.fallback_policy.clone();

    let alias_input = app.new_text_input("Display alias", false, false, false, None, cx);
    alias_input.update(cx, |ti, cx| {
        ti.set_text(alias_val, cx);
        ti.focus_and_select_all(window, cx);
    });

    let place_input = app.new_text_input("Place ID (e.g. 1818)", false, false, false, None, cx);
    place_input.update(cx, |ti, cx| ti.set_text(place_val.clone(), cx));
    attach_destination_clear_hook(&place_input, cx);

    let job_input = app.new_text_input("Optional Job UUID", false, false, false, Some(true), cx);
    job_input.update(cx, |ti, cx| ti.set_text(job_val, cx));
    attach_destination_clear_hook(&job_input, cx);

    let private_input = app.new_text_input(
        "Optional https://www.roblox.com/...",
        false,
        false,
        false,
        None,
        cx,
    );
    private_input.update(cx, |ti, cx| ti.set_text(priv_val, cx));
    attach_destination_clear_hook(&private_input, cx);

    let group_input = app.new_text_input("Optional group name", false, false, false, None, cx);
    group_input.update(cx, |ti, cx| ti.set_text(group_val, cx));

    let matched_game = game_profile_id.as_deref().and_then(|gp_id| {
        app.snapshot
            .as_ref()
            .and_then(|s| s.game_profiles.iter().find(|g| g.id == gp_id))
    });
    let saved_game_label = matched_game.map(|gp| {
        let resolved_title = app
            .game_cache
            .display_name(gp.target.place_id)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let gname = gp.game_name.trim();
                if !gname.is_empty() {
                    gname.to_string()
                } else {
                    format!("Place {}", gp.target.place_id)
                }
            });
        format!("{} · {}", gp.name, resolved_title)
    });
    let selected_game_snapshot = matched_game.map(|gp| gp.target.clone());
    let choose_game_focus = cx.focus_handle().tab_index(0).tab_stop(true);

    app.modal = ActiveModal::AccountEditor(crate::state::AccountEditorModal {
        account_id: acct.id,
        username: acct.username,
        alias_input,
        place_input,
        job_input,
        private_input,
        group_input,
        game_profile_id,
        saved_game_label,
        selected_game_snapshot,
        choose_game_focus,
        auto_recovery,
        fallback_policy,
        error: None,
    });
    cx.notify();
}

pub fn render(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> AnyElement {
    let theme = app.theme(window);
    let density = app.density();
    let games = app
        .snapshot
        .as_ref()
        .map(|s| s.game_profiles.clone())
        .unwrap_or_default();
    let busy = app.busy;

    let ActiveModal::AccountEditor(ed) = &app.modal else {
        return div().into_any_element();
    };

    let username = ed.username.clone();
    let error = ed.error.clone();
    let game_profile_id = ed.game_profile_id.clone();
    let saved_game_label = ed.saved_game_label.clone();
    let choose_game_focus = ed.choose_game_focus.clone();
    let auto_recovery = ed.auto_recovery;
    let fallback_policy = ed.fallback_policy.clone();
    let alias_el = ed.alias_input.clone();
    let place_el = ed.place_input.clone();
    let job_el = ed.job_input.clone();
    let priv_el = ed.private_input.clone();
    let group_el = ed.group_input.clone();

    let live_saved_game = game_profile_id
        .as_deref()
        .and_then(|gid| games.iter().find(|g| g.id == gid));
    let (saved_primary, saved_secondary, saved_missing) = match (&game_profile_id, live_saved_game) {
        (Some(_), Some(gp)) => {
            let resolved = app
                .game_cache
                .display_name(gp.target.place_id)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let gname = gp.game_name.trim();
                    if !gname.is_empty() {
                        gname.to_string()
                    } else {
                        format!("Place {}", gp.target.place_id)
                    }
                });
            (
                format!("{} · {resolved}", gp.name),
                "Updates draft only; click Save changes below to keep this destination.".to_string(),
                false,
            )
        }
        (Some(id), None) => (
            saved_game_label.unwrap_or_else(|| format!("Saved game ({id}) no longer exists")),
            "This saved game was removed. Choose another saved game or switch to Custom destination."
                .to_string(),
            true,
        ),
        (None, _) => (
            "No saved game chosen".to_string(),
            "Choose a saved game or enter a custom Place ID below.".to_string(),
            false,
        ),
    };

    let choose_focus_for_btn = choose_game_focus.clone();
    let saved_game_card = crate::lookup::lookup_field(
        "ae-choose-game",
        saved_primary,
        saved_secondary,
        saved_missing,
        "Choose game…",
        busy,
        &choose_game_focus,
        &theme,
        &density,
        on_action(cx, move |this, window, cx| {
            crate::lookup::open_editor_game(this, Some(choose_focus_for_btn.clone()), window, cx);
        }),
        Some(button(
            "ae-custom-destination",
            "Custom destination",
            if game_profile_id.is_none() {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            busy || game_profile_id.is_none(),
            true,
            &theme,
            &density,
            on_action(cx, |this, _w, cx| {
                if let ActiveModal::AccountEditor(ed) = &mut this.modal {
                    ed.game_profile_id = None;
                    ed.saved_game_label = None;
                    ed.selected_game_snapshot = None;
                    ed.error = None;
                    cx.notify();
                }
            }),
        )),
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
        .child(field_block("Display alias", alias_el, &theme, &density))
        .child(field_block("Group", group_el, &theme, &density))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(field_label("Saved game", &theme, &density))
                .child(saved_game_card),
        )
        .child(field_block("Place ID", place_el, &theme, &density))
        .child(field_block("Server Job ID", job_el, &theme, &density))
        .child(field_block(
            "Private server link",
            priv_el,
            &theme,
            &density,
        ))
        .child(checkbox(
            "acct-ed-rejoin",
            auto_recovery,
            Some("Automatic rejoin if Roblox exits or disconnects".into()),
            busy,
            &theme,
            &density,
            on_action(cx, |this, _w, cx| {
                if let ActiveModal::AccountEditor(ed) = &mut this.modal {
                    ed.auto_recovery = !ed.auto_recovery;
                    cx.notify();
                }
            }),
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(field_label(
                    "If destination is unavailable",
                    &theme,
                    &density,
                ))
                .child(segmented_control(
                    "acct-ed-fallback",
                    &[
                        ("allow_public", "Join public server"),
                        ("stay", "Keep retrying"),
                        ("pause", "Stop and wait"),
                    ],
                    &fallback_policy,
                    busy,
                    &theme,
                    &density,
                    on_select(cx, |this, val, _w, cx| {
                        if let ActiveModal::AccountEditor(ed) = &mut this.modal {
                            ed.fallback_policy = val;
                            cx.notify();
                        }
                    }),
                )),
        )
        .into_any_element();

    let footer = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .child(button(
            "acct-ed-clear",
            "Clear destination",
            ButtonVariant::Danger,
            busy,
            false,
            &theme,
            &density,
            on_action(cx, |this, _w, cx| {
                this.submit_account_editor(true, cx);
            }),
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(button(
                    "acct-ed-cancel",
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
                    "acct-ed-save",
                    if busy { "Saving…" } else { "Save changes" },
                    ButtonVariant::Primary,
                    busy,
                    false,
                    &theme,
                    &density,
                    on_action(cx, |this, _w, cx| {
                        this.submit_account_editor(false, cx);
                    }),
                )),
        )
        .into_any_element();

    modal_frame(
        "account-editor-modal",
        "Edit account",
        Some(format!("@{username}").into()),
        600.0,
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

fn field_label(
    label: &str,
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
) -> gpui::Div {
    div()
        .text_size(px(density.font_caption))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.text_secondary)
        .child(label.to_string())
}

fn field_block(
    label: &str,
    el: impl IntoElement,
    theme: &crate::theme::AppTheme,
    density: &crate::theme::DensityTokens,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(field_label(label, theme, density))
        .child(el)
}

/// Validates and builds the `PATCH /v1/accounts/{id}` JSON payload from editor inputs.
pub fn validate_account_editor_patch(
    draft: &EditorDraft,
    group: &str,
    game_profile_id: Option<&str>,
    auto_recovery: bool,
    fallback_policy: &str,
    clear_target: bool,
) -> Result<(serde_json::Value, Option<Target>), String> {
    if draft.alias.chars().count() > 100 || draft.alias.chars().any(char::is_control) {
        return Err("Display alias: max 100 characters; no control characters.".into());
    }
    if group.chars().count() > 100 || group.chars().any(char::is_control) {
        return Err("Group: max 100 characters; no control characters.".into());
    }

    if clear_target {
        let mut map = serde_json::Map::new();
        map.insert("alias".into(), serde_json::json!(draft.alias));
        map.insert("group".into(), serde_json::json!(group));
        map.insert("auto_recovery".into(), serde_json::json!(auto_recovery));
        map.insert("fallback_policy".into(), serde_json::json!(fallback_policy));
        map.insert("clear_target".into(), serde_json::json!(true));
        return Ok((serde_json::Value::Object(map), None));
    }

    let empty_target = draft.place.trim().is_empty()
        && draft.job.trim().is_empty()
        && draft.private.trim().is_empty();
    let target = if empty_target {
        None
    } else {
        Some(draft.try_target().map_err(str::to_string)?)
    };
    let mut map = serde_json::Map::new();
    map.insert("alias".into(), serde_json::json!(draft.alias));
    map.insert("group".into(), serde_json::json!(group));
    map.insert("auto_recovery".into(), serde_json::json!(auto_recovery));
    map.insert("fallback_policy".into(), serde_json::json!(fallback_policy));
    match target.as_ref() {
        Some(t) => {
            map.insert("target".into(), serde_json::to_value(t).unwrap());
            if let Some(gp) = game_profile_id {
                map.insert("game_profile_id".into(), serde_json::json!(gp));
            }
        }
        None => {
            map.insert("clear_target".into(), serde_json::json!(true));
        }
    }
    Ok((serde_json::Value::Object(map), target))
}
