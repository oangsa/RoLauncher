//! Reusable GPUI lookup field and modal dialog shared across RoLauncher workflows.
//!
//! The parent view or editor owns the committed value; an open lookup session owns only a
//! draft selection, query, sort column, and page index. Closing via Cancel, Escape, or
//! backdrop drops the draft cleanly. Confirming validates stable IDs against the current
//! runtime snapshot before updating the parent draft or selection.

use crate::app::{RoLauncherApp, on_action, on_select};
use crate::components::modal::modal_frame;
use crate::components::primitives::{
    ButtonVariant, button, button_surface, segmented_control, text_button,
};
use crate::components::text_input::{TextInput, TextInputOptions};
use crate::domain::models::{format_account_status, format_destination_kind, format_group};
use crate::lookup_model::{
    Availability, Column, FixtureSource, LoadState, LookupKind, LookupModel, RequestToken, Row,
    SelectionMode, SessionId, SessionIds, SortDirection,
};
use crate::state::ActiveModal;
use crate::theme::{AppTheme, DensityTokens};
use gpui::{
    AnyElement, App, Context, Div, ElementId, Entity, FocusHandle, KeyDownEvent, Role,
    SharedString, TextAlign, Window, div, prelude::*, px,
};

/// Where a confirmed lookup selection is delivered.
#[derive(Clone, PartialEq, Eq)]
pub enum Purpose {
    EditorGame,
}

/// One open lookup dialog instance with an un-reusable [`SessionId`].
pub struct Session {
    pub id: SessionId,
    pub purpose: Purpose,
    pub model: LookupModel,
    pub search: Entity<TextInput>,
    pub scope: FocusHandle,
    pub return_focus: Option<FocusHandle>,
    pub pending_focus: bool,
    pub pending_token: Option<RequestToken>,
    pub title: SharedString,
    pub subtitle: Option<SharedString>,
}

/// App-owned host for at most one active lookup modal above pages or parent dialogs.
#[derive(Default)]
pub struct LookupHost {
    pub session: Option<Session>,
    ids: SessionIds,
}

/// Reusable lookup field summary card with a tracked-focus trigger and optional extra actions.
#[allow(clippy::too_many_arguments)]
pub fn lookup_field(
    trigger_id: impl Into<ElementId>,
    primary: impl Into<SharedString>,
    secondary: impl Into<SharedString>,
    warning: bool,
    trigger_label: impl Into<SharedString>,
    trigger_disabled: bool,
    trigger_focus: &FocusHandle,
    theme: &AppTheme,
    density: &DensityTokens,
    on_choose: impl Fn(&mut Window, &mut App) + 'static,
    extra_actions: Option<AnyElement>,
) -> Div {
    let trigger_label: SharedString = trigger_label.into();
    let choose_btn = text_button(
        button_surface(
            trigger_id,
            ButtonVariant::Secondary,
            trigger_disabled,
            true,
            theme,
            density,
            on_choose,
        )
        .track_focus(trigger_focus)
        .aria_label(trigger_label.clone()),
        trigger_disabled,
        trigger_label,
        density.font_caption,
    );

    let mut actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(choose_btn);
    if let Some(extra) = extra_actions {
        actions = actions.child(extra);
    }

    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if warning {
            theme.warning_border
        } else {
            theme.border_subtle
        })
        .bg(if warning {
            theme.warning_bg
        } else {
            theme.bg_surface_elevated
        })
        .child(
            div()
                .flex_1()
                .min_w(px(200.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(density.font_body))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if warning {
                            theme.warning
                        } else {
                            theme.text_primary
                        })
                        .truncate()
                        .child(primary.into()),
                )
                .child(
                    div()
                        .text_size(px(density.font_caption))
                        .text_color(theme.text_muted)
                        .child(secondary.into()),
                ),
        )
        .child(actions)
}

struct Screen {
    theme: AppTheme,
    density: DensityTokens,
    kind: LookupKind,
    mode: SelectionMode,
    columns: Vec<Column>,
    sort_column: usize,
    direction: SortDirection,
    page: usize,
    pages: usize,
    total: usize,
    page_size: usize,
    range_text: String,
    query: String,
    selected_count: usize,
    selected_label: Option<String>,
    dataset_empty: bool,
    stale_ignored: u32,
}

fn placeholder_for(kind: LookupKind) -> &'static str {
    match kind {
        LookupKind::Accounts => "Search accounts…",
        LookupKind::SavedGames => "Search saved games…",
        LookupKind::Windows => "Search game windows…",
    }
}

fn dialog_title(purpose: &Purpose) -> &'static str {
    match purpose {
        Purpose::EditorGame => "Choose saved game",
    }
}

fn dialog_subtitle(purpose: &Purpose) -> &'static str {
    match purpose {
        Purpose::EditorGame => {
            "Selecting updates the Account Editor draft. Click Save changes on the editor to keep it."
        }
    }
}

/// Reusable column definition for Free account lookup tables.
#[allow(dead_code)]
pub fn account_columns() -> Vec<Column> {
    vec![
        Column::new("Account", 1.35),
        Column::new("Username", 1.2),
        Column::new("Group", 0.9).fixed(130.0),
        Column::new("Status", 0.7).fixed(96.0),
    ]
}

/// Reusable column definition for saved-game lookup tables.
pub fn game_columns() -> Vec<Column> {
    vec![
        Column::new("Saved name", 1.2),
        Column::new("Roblox game", 1.4),
        Column::new("Destination", 0.8).fixed(126.0),
    ]
}

/// Projects Free runtime accounts into lookup rows without edition-specific fields.
#[allow(dead_code)]
pub fn build_account_rows(app: &RoLauncherApp) -> Vec<Row> {
    let Some(snapshot) = app.snapshot.as_ref() else {
        return Vec::new();
    };
    snapshot
        .accounts
        .iter()
        .map(|account| {
            let availability = if account.status == "running" {
                Availability::Available
            } else {
                Availability::Stopped
            };
            Row::new(
                account.id.clone(),
                account.display_name().to_owned(),
                vec![
                    account.display_name().to_owned(),
                    format!("@{}", account.username),
                    format_group(&account.group).to_owned(),
                    format_account_status(&account.status).to_owned(),
                ],
                availability,
            )
        })
        .collect()
}

/// Projects saved game profiles into lookup rows.
pub fn build_game_rows(app: &RoLauncherApp) -> Vec<Row> {
    let Some(snapshot) = app.snapshot.as_ref() else {
        return Vec::new();
    };
    snapshot
        .game_profiles
        .iter()
        .map(|game| {
            let resolved_name = app
                .game_cache
                .display_name(game.target.place_id)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if !game.game_name.trim().is_empty() {
                        game.game_name.clone()
                    } else {
                        format!("Place {}", game.target.place_id)
                    }
                });
            Row::new(
                game.id.clone(),
                game.name.clone(),
                vec![
                    game.name.clone(),
                    resolved_name,
                    format_destination_kind(Some(&game.target)).to_owned(),
                ],
                Availability::Available,
            )
        })
        .collect()
}

/// Opens the single-select Saved-game lookup stacked above the mounted Account Editor.
pub fn open_editor_game(
    app: &mut RoLauncherApp,
    return_focus: Option<FocusHandle>,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) {
    let committed: Vec<String> = match &app.modal {
        ActiveModal::AccountEditor(ae) => ae.game_profile_id.iter().cloned().collect(),
        _ => return,
    };
    let model = LookupModel::new(
        LookupKind::SavedGames,
        SelectionMode::Single,
        FixtureSource::new(game_columns(), build_game_rows(app)),
        10,
        &committed,
    );
    let waiting_snapshot = app.snapshot.is_none();
    open_with_model(
        app,
        Purpose::EditorGame,
        model,
        waiting_snapshot,
        return_focus,
        window,
        cx,
    );
    cx.notify();
}

fn dataset(app: &RoLauncherApp, purpose: &Purpose) -> (Vec<Column>, Vec<Row>) {
    match purpose {
        Purpose::EditorGame => (game_columns(), build_game_rows(app)),
    }
}

fn open_with_model(
    app: &mut RoLauncherApp,
    purpose: Purpose,
    mut model: LookupModel,
    waiting_snapshot: bool,
    return_focus: Option<FocusHandle>,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) {
    let kind = model.kind;
    let session_id = app.lookup.ids.issue();
    let pending_token = if waiting_snapshot {
        Some(model.begin_load(session_id))
    } else {
        None
    };
    let search = new_search_input(session_id, placeholder_for(kind), cx);
    let scope = cx.focus_handle();
    let fallback_focus = window.focused(cx);
    let title = dialog_title(&purpose).into();
    let subtitle = Some(dialog_subtitle(&purpose).into());
    app.open_menu = None;
    app.lookup.session = Some(Session {
        id: session_id,
        purpose,
        model,
        search: search.clone(),
        scope,
        return_focus: return_focus.or(fallback_focus),
        pending_focus: true,
        pending_token,
        title,
        subtitle,
    });
    focus_search(&search, window, cx);
}

/// Refreshes any open lookup session when the supervisor snapshot updates.
pub fn refresh_active_session(app: &mut RoLauncherApp, cx: &mut Context<RoLauncherApp>) {
    let purpose = match app.lookup.session.as_ref() {
        Some(session) => session.purpose.clone(),
        None => return,
    };
    let (columns, rows) = dataset(app, &purpose);
    if let Some(session) = app.lookup.session.as_mut() {
        session.model.source.columns = columns;
        session.model.source.rows = rows;
        if let Some(token) = session.pending_token.take() {
            let sid = session.id;
            session.model.apply_success(Some(sid), &token);
        }
        if session.model.invalid.is_some() && session.model.validate_selection().is_ok() {
            session.model.invalid = None;
        }
        cx.notify();
    }
}

fn new_search_input(
    session_id: SessionId,
    placeholder: &'static str,
    cx: &mut Context<RoLauncherApp>,
) -> Entity<TextInput> {
    let owner = cx.entity().downgrade();
    cx.new(|cx| {
        let mut input = TextInput::new(
            cx,
            TextInputOptions {
                placeholder: placeholder.into(),
                ..Default::default()
            },
        );
        input.set_on_change(move |text, _, cx| {
            let _ = owner.update(cx, |app, cx| {
                let Some(session) = app.lookup.session.as_mut() else {
                    return;
                };
                if session.id != session_id {
                    return;
                }
                session.model.set_query(text.to_owned());
                cx.notify();
            });
        });
        input
    })
}

fn focus_search(search: &Entity<TextInput>, window: &mut Window, cx: &mut Context<RoLauncherApp>) {
    search.update(cx, |input, cx| input.focus_and_select_all(window, cx));
}

/// Focuses the lookup search field right after the lookup mounts cleanly.
pub fn ensure_focus(app: &mut RoLauncherApp, window: &mut Window, cx: &mut Context<RoLauncherApp>) {
    let search = app.lookup.session.as_mut().and_then(|session| {
        if session.pending_focus {
            session.pending_focus = false;
            Some(session.search.clone())
        } else {
            None
        }
    });
    if let Some(search) = search {
        focus_search(&search, window, cx);
    }
}

/// Closes the lookup dialog without altering parent state and restores trigger focus.
pub fn close(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> bool {
    let Some(session) = app.lookup.session.take() else {
        return false;
    };
    if let Some(focus) = session.return_focus {
        window.focus(&focus, cx);
    }
    cx.notify();
    true
}

/// Handles Escape for the active lookup before parent modals see it.
pub fn dismiss(
    app: &mut RoLauncherApp,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) -> bool {
    close(app, window, cx)
}

/// Drops any lookup session without touching focus when the parent modal closes.
pub fn reset(app: &mut RoLauncherApp) {
    app.lookup.session = None;
}

pub fn set_query(
    app: &mut RoLauncherApp,
    text: impl Into<String>,
    cx: &mut Context<RoLauncherApp>,
) {
    let text = text.into();
    let search = app.lookup.session.as_mut().map(|session| {
        session.model.set_query(text.clone());
        session.search.clone()
    });
    if let Some(search) = search {
        search.update(cx, |input, cx| input.set_text(text, cx));
        cx.notify();
    }
}

pub fn set_page_size(app: &mut RoLauncherApp, size: usize) {
    if let Some(session) = &mut app.lookup.session {
        session.model.set_page_size(size);
    }
}

pub fn toggle_sort(app: &mut RoLauncherApp, column: usize) {
    if let Some(session) = &mut app.lookup.session {
        session.model.toggle_sort(column);
    }
}

/// Validates and confirms the current lookup draft selection.
pub fn confirm(app: &mut RoLauncherApp, window: &mut Window, cx: &mut Context<RoLauncherApp>) {
    let Some(session) = &mut app.lookup.session else {
        return;
    };
    let ids = match session.model.validate_selection() {
        Ok(ids) => ids,
        Err(message) => {
            session.model.invalid = Some(message);
            cx.notify();
            return;
        }
    };
    commit_ids(app, ids, window, cx);
}

/// Explicitly confirms one row via its per-row `Select` button.
pub fn confirm_row(
    app: &mut RoLauncherApp,
    id: String,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) {
    let Some(session) = &mut app.lookup.session else {
        return;
    };
    let selectable = session
        .model
        .source
        .rows
        .iter()
        .find(|row| row.id == id)
        .is_some_and(|row| row.selectable);
    if !selectable {
        session.model.invalid = Some("That choice is not available right now.".to_owned());
        cx.notify();
        return;
    }
    session.model.select(&id);
    commit_ids(app, vec![id], window, cx);
}

fn commit_ids(
    app: &mut RoLauncherApp,
    ids: Vec<String>,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) {
    let Some(purpose) = app
        .lookup
        .session
        .as_ref()
        .map(|session| session.purpose.clone())
    else {
        return;
    };
    match apply_selection(app, &purpose, ids, cx) {
        Ok(()) => {
            close(app, window, cx);
        }
        Err(message) => {
            if let Some(session) = &mut app.lookup.session {
                session.model.invalid = Some(message);
            }
            cx.notify();
        }
    }
}

fn apply_selection(
    app: &mut RoLauncherApp,
    purpose: &Purpose,
    ids: Vec<String>,
    cx: &mut Context<RoLauncherApp>,
) -> Result<(), String> {
    match purpose {
        Purpose::EditorGame => {
            let id = ids
                .first()
                .ok_or_else(|| "Choose a saved game first.".to_owned())?;
            let game = app
                .snapshot
                .as_ref()
                .and_then(|s| s.game_profiles.iter().find(|g| &g.id == id))
                .cloned()
                .ok_or_else(|| {
                    "The selected saved game is no longer available. Choose another item or switch to Custom destination."
                        .to_owned()
                })?;
            let pid = game.target.place_id;
            let cached_preview = app.game_cache.resolved.get(&pid).cloned();
            let resolved_game_name = cached_preview
                .as_ref()
                .map(|m| m.name.trim().to_string())
                .filter(|n| !n.is_empty())
                .or_else(|| {
                    let gname = game.game_name.trim();
                    (!gname.is_empty()).then(|| gname.to_string())
                })
                .unwrap_or_else(|| format!("Place {pid}"));
            let saved_label = format!("{} · {}", game.name, resolved_game_name);

            let ActiveModal::AccountEditor(editor) = &mut app.modal else {
                return Err("The Account Editor is no longer open.".to_owned());
            };
            editor.game_profile_id = Some(game.id.clone());
            editor.saved_game_label = Some(saved_label);
            editor.selected_game_snapshot = Some(game.target.clone());
            editor.error = None;
            editor.place_input.update(cx, |input, cx| {
                input.set_text(game.target.place_id.to_string(), cx);
            });
            editor.job_input.update(cx, |input, cx| {
                input.set_text(game.target.job_id.clone().unwrap_or_default(), cx);
            });
            editor.private_input.update(cx, |input, cx| {
                input.set_text(
                    game.target.private_server_link.clone().unwrap_or_default(),
                    cx,
                );
            });
            Ok(())
        }
    }
}

fn is_activation(event: &KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "enter" | "space")
}

fn trap_tab(
    app: &mut RoLauncherApp,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<RoLauncherApp>,
) {
    let key = &event.keystroke;
    if key.key != "tab"
        || key.modifiers.control
        || key.modifiers.alt
        || key.modifiers.platform
        || key.modifiers.function
    {
        return;
    }
    let (scope, search) = match app.lookup.session.as_ref() {
        Some(session) => (session.scope.clone(), session.search.clone()),
        None => return,
    };
    for _ in 0..96 {
        if !scope.contains_focused(window, cx) {
            window.focus(&scope, cx);
            continue;
        }
        if key.modifiers.shift {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if scope.contains_focused(window, cx) && !scope.is_focused(window) {
            break;
        }
    }
    if !scope.contains_focused(window, cx) {
        focus_search(&search, window, cx);
    }
    cx.stop_propagation();
}

fn sized<E: gpui::Styled>(element: E, column: &Column) -> E {
    if let Some(width) = column.fixed_width {
        element.w(px(width)).flex_shrink_0()
    } else {
        element
            .flex_basis(px(0.0))
            .flex_grow(column.grow)
            .min_w(px(0.0))
    }
}

fn header(
    screen: &Screen,
    column: &Column,
    index: usize,
    cx: &Context<RoLauncherApp>,
) -> AnyElement {
    let active = screen.sort_column == index;
    let arrow = if active {
        match screen.direction {
            SortDirection::Ascending => " ↑",
            SortDirection::Descending => " ↓",
        }
    } else {
        ""
    };
    let label = format!("{}{}", column.title, arrow);
    let cell = div()
        .min_w(px(0.0))
        .truncate()
        .text_size(px(screen.density.font_caption))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(if active {
            screen.theme.text_primary
        } else {
            screen.theme.text_muted
        })
        .child(label);
    if !column.sortable {
        return sized(cell, column).into_any_element();
    }
    let direction = screen.direction;
    let wrapper = sized(
        div()
            .id(("lookup-sort", index))
            .role(Role::Button)
            .tab_index(0)
            .flex()
            .items_center()
            .min_w(px(0.0))
            .rounded(px(4.0))
            .focus(|style| style.bg(screen.theme.bg_surface_hover))
            .cursor_pointer()
            .aria_label(format!(
                "Sort by {}. Currently {}.",
                column.title,
                if active {
                    direction.label()
                } else {
                    "unsorted"
                }
            ))
            .on_click(cx.listener(move |app, _, _, cx| {
                toggle_sort(app, index);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(cx.listener(move |app, event, _, cx| {
                if is_activation(event) {
                    toggle_sort(app, index);
                    cx.stop_propagation();
                    cx.notify();
                }
            })),
        column,
    );
    wrapper.child(cell).into_any_element()
}

fn table(
    screen: &Screen,
    page_rows: &[(usize, Row, bool)],
    cx: &Context<RoLauncherApp>,
) -> gpui::Stateful<Div> {
    let action_width = if screen.mode == SelectionMode::Single {
        86.0
    } else {
        0.0
    };
    let indicator_width = 22.0;
    let mut header_row = div()
        .id("lookup-header")
        .role(Role::Row)
        .aria_label("Column headers")
        .flex()
        .items_center()
        .gap(px(10.0))
        .h(px(32.0))
        .px(px(8.0))
        .border_b_1()
        .border_color(screen.theme.border_subtle)
        .child(div().w(px(indicator_width)).flex_shrink_0());
    for (index, column) in screen.columns.iter().enumerate() {
        header_row = header_row.child(header(screen, column, index, cx));
    }
    if action_width > 0.0 {
        header_row = header_row.child(div().w(px(action_width)).flex_shrink_0());
    }

    let mut body = div()
        .id("lookup-rows")
        .role(Role::Table)
        .aria_label(format!("{} table", screen.kind.plural()))
        .flex()
        .flex_col()
        .child(header_row);

    for (index, row, selected) in page_rows {
        let id = row.id.clone();
        let label = row.label.clone();
        let selectable = row.selectable;
        let selected = *selected;
        let row_number = *index + 1;
        let mode = screen.mode;
        let mut cells = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .flex_1()
            .min_w(px(0.0));
        for (cell_index, column) in screen.columns.iter().enumerate() {
            let text = row.cells.get(cell_index).cloned().unwrap_or_default();
            let mut cell = div()
                .id(("lookup-cell", row_number * 16 + cell_index))
                .role(Role::Cell)
                .aria_label(text.clone())
                .aria_column_index(cell_index + 1)
                .aria_column_count(screen.columns.len())
                .min_w(px(0.0))
                .truncate()
                .text_size(px(screen.density.font_body))
                .text_color(if cell_index == 0 {
                    screen.theme.text_primary
                } else {
                    screen.theme.text_secondary
                })
                .child(text);
            if cell_index + 1 == screen.columns.len() {
                cell = cell.text_color(match row.availability {
                    Availability::Available => screen.theme.text_secondary,
                    Availability::Stopped => screen.theme.text_muted,
                    Availability::Unavailable => screen.theme.warning,
                });
            }
            cells = cells.child(sized(cell, column));
        }

        let mut row_element =
            div()
                .id(("lookup-row", row_number))
                .tab_index(0)
                .role(Role::Row)
                .aria_label(label.clone())
                .aria_selected(selected)
                .aria_row_index(row_number)
                .aria_row_count(screen.total.max(1))
                .flex()
                .items_center()
                .gap(px(10.0))
                .min_h(px(42.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(gpui::transparent_black())
                .when(selected, |row| row.bg(screen.theme.accent_subtle))
                .when(selectable, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.bg(screen.theme.bg_surface_hover))
                        .focus(|style| style.border_color(screen.theme.border_focus))
                })
                .when(!selectable, |row| row.opacity(0.62))
                .child(
                    div()
                        .w(px(indicator_width))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if screen.mode == SelectionMode::Multi {
                            div()
                                .w(px(15.0))
                                .h(px(15.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(if selected {
                                    screen.theme.accent
                                } else {
                                    screen.theme.border_strong
                                })
                                .bg(if selected {
                                    screen.theme.accent
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .text_color(screen.theme.accent_fg)
                                .child(if selected { "✓" } else { "" })
                        } else {
                            div()
                                .w(px(15.0))
                                .h(px(15.0))
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(if selected {
                                    screen.theme.accent
                                } else {
                                    screen.theme.border_strong
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(div().w(px(7.0)).h(px(7.0)).rounded(px(4.0)).bg(
                                    if selected {
                                        screen.theme.accent
                                    } else {
                                        gpui::transparent_black()
                                    },
                                ))
                        }),
                )
                .child(cells);

        if action_width > 0.0 {
            let id_for_button = id.clone();
            let button_label = if selectable { "Select" } else { "Unavailable" };
            let action = text_button(
                button_surface(
                    ("lookup-select", row_number),
                    if selected {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    !selectable,
                    true,
                    &screen.theme,
                    &screen.density,
                    on_action(cx, move |app, window, cx| {
                        confirm_row(app, id_for_button.clone(), window, cx);
                    }),
                )
                .aria_label(format!("Select {label}")),
                !selectable,
                button_label,
                screen.density.font_caption,
            );
            row_element = row_element.child(
                div()
                    .id(("lookup-select-wrap", row_number))
                    .w(px(action_width))
                    .flex_shrink_0()
                    .child(action),
            );
        }

        if selectable {
            let id_for_click = id.clone();
            row_element = row_element.on_click(cx.listener(move |app, _, _, cx| {
                toggle_draft(app, &id_for_click, mode);
                cx.stop_propagation();
                cx.notify();
            }));
            let id_for_key = id.clone();
            row_element = row_element.on_key_down(cx.listener(move |app, event, _, cx| {
                if is_activation(event) {
                    toggle_draft(app, &id_for_key, mode);
                    cx.stop_propagation();
                    cx.notify();
                }
            }));
        }

        body = body.child(row_element);
    }
    body
}

fn toggle_draft(app: &mut RoLauncherApp, id: &str, mode: SelectionMode) {
    let Some(session) = &mut app.lookup.session else {
        return;
    };
    let selectable = session
        .model
        .source
        .rows
        .iter()
        .find(|row| row.id == id)
        .is_some_and(|row| row.selectable);
    if !selectable {
        return;
    }
    match mode {
        SelectionMode::Single => session.model.select(id),
        SelectionMode::Multi => session.model.toggle(id),
    }
}

fn empty_state(screen: &Screen, cx: &Context<RoLauncherApp>) -> Div {
    let (title, detail) = if screen.dataset_empty {
        match screen.kind {
            LookupKind::Accounts => (
                "No accounts yet",
                "Add an account in Accounts, then return here to choose it.",
            ),
            LookupKind::SavedGames => (
                "No saved games yet",
                "Create a saved game in Games, then return here to choose it.",
            ),
            LookupKind::Windows => (
                "No game windows yet",
                "Start an account with a game window, then return here to choose it.",
            ),
        }
    } else {
        match screen.kind {
            LookupKind::Accounts => (
                "No matching accounts",
                "Try a different display name or username.",
            ),
            LookupKind::SavedGames => (
                "No matching saved games",
                "Try a different saved name or Roblox game title.",
            ),
            LookupKind::Windows => (
                "No matching windows",
                "Try a different account name or window state.",
            ),
        }
    };
    let mut panel = div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .py(px(42.0))
        .px(px(24.0))
        .text_align(TextAlign::Center)
        .child(
            div()
                .text_size(px(screen.density.font_body))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(screen.theme.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_size(px(screen.density.font_caption))
                .text_color(screen.theme.text_muted)
                .child(detail),
        );
    if !screen.query.trim().is_empty() {
        panel = panel.child(button(
            "lookup-clear-search",
            "Clear search",
            ButtonVariant::Secondary,
            false,
            true,
            &screen.theme,
            &screen.density,
            on_action(cx, |app, _, cx| {
                set_query(app, String::new(), cx);
            }),
        ));
    }
    panel
}

fn state_panel(screen: &Screen, title: &str, detail: &str, action: Option<AnyElement>) -> Div {
    let mut panel = div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .py(px(44.0))
        .px(px(24.0))
        .text_align(TextAlign::Center)
        .child(
            div()
                .text_size(px(screen.density.font_body))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(screen.theme.text_primary)
                .child(title.to_owned()),
        )
        .child(
            div()
                .max_w(px(460.0))
                .text_size(px(screen.density.font_caption))
                .text_color(screen.theme.text_muted)
                .child(detail.to_owned()),
        );
    if let Some(action) = action {
        panel = panel.child(action);
    }
    panel
}

/// Renders the active lookup dialog as the top layer above pages and parent modals.
pub fn render(
    app: &RoLauncherApp,
    window: &Window,
    cx: &Context<RoLauncherApp>,
) -> Option<AnyElement> {
    let session = app.lookup.session.as_ref()?;
    let model = &session.model;
    let page = model.page();
    let theme = app.theme(window);
    let density = app.density();
    let columns = model.columns().to_vec();
    let rows: Vec<(usize, Row, bool)> = page
        .indices
        .iter()
        .map(|index| {
            let row = &model.source.rows[*index];
            (*index, row.clone(), model.is_selected(&row.id))
        })
        .collect();
    let selected_label = model.selected_ids().first().and_then(|id| {
        model
            .source
            .rows
            .iter()
            .find(|row| &row.id == id)
            .map(|row| row.label.clone())
    });
    let screen = Screen {
        theme,
        density,
        kind: model.kind,
        mode: model.mode,
        columns,
        sort_column: model.sort_column,
        direction: model.direction,
        page: page.page,
        pages: page.pages,
        total: page.total,
        page_size: page.page_size,
        range_text: page.range_text(),
        query: model.query.clone(),
        selected_count: model.selected_count(),
        selected_label,
        dataset_empty: model.dataset_empty(),
        stale_ignored: model.stale_ignored,
    };
    let title = session.title.clone();
    let subtitle = session.subtitle.clone();
    let search = session.search.clone();
    let scope = session.scope.clone();
    let invalid = model.invalid.clone();
    let load = model.load.clone();
    let ready = matches!(load, LoadState::Ready);

    let on_close = on_action(cx, |app, window, cx| {
        close(app, window, cx);
    });

    let mut body = div().flex().flex_col().gap(px(8.0));
    body = body.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w(px(220.0)).child(search))
            .when(
                screen.mode == SelectionMode::Multi && ready && screen.total > 0,
                |bar| {
                    bar.child(button(
                        "lookup-select-visible-page",
                        "Select visible page",
                        ButtonVariant::Secondary,
                        false,
                        true,
                        &screen.theme,
                        &screen.density,
                        on_action(cx, |app, _, cx| {
                            if let Some(session) = &mut app.lookup.session {
                                let ids: Vec<String> = session
                                    .model
                                    .page()
                                    .indices
                                    .iter()
                                    .filter_map(|idx| {
                                        let r = &session.model.source.rows[*idx];
                                        r.selectable.then(|| r.id.clone())
                                    })
                                    .collect();
                                for id in ids {
                                    if !session.model.is_selected(&id) {
                                        session.model.toggle(&id);
                                    }
                                }
                            }
                            cx.notify();
                        }),
                    ))
                    .child(button(
                        "lookup-clear-draft",
                        "Clear selection",
                        ButtonVariant::Subtle,
                        screen.selected_count == 0,
                        true,
                        &screen.theme,
                        &screen.density,
                        on_action(cx, |app, _, cx| {
                            if let Some(session) = &mut app.lookup.session {
                                session.model.clear_draft();
                            }
                            cx.notify();
                        }),
                    ))
                },
            )
            .child(
                div()
                    .text_size(px(screen.density.font_caption))
                    .text_color(screen.theme.text_muted)
                    .child(if ready {
                        format!(
                            "{} {}",
                            screen.total,
                            if screen.total == 1 {
                                screen.kind.noun()
                            } else {
                                screen.kind.plural()
                            }
                        )
                    } else {
                        "—".to_owned()
                    }),
            ),
    );

    if let Some(message) = invalid {
        body = body.child(
            div()
                .p(px(8.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(screen.theme.warning_border)
                .bg(screen.theme.warning_bg)
                .text_size(px(screen.density.font_caption))
                .text_color(screen.theme.warning)
                .child(message),
        );
    }

    if screen.stale_ignored > 0 && ready {
        body = body.child(
            div()
                .p(px(7.0))
                .rounded(px(6.0))
                .bg(screen.theme.info_bg)
                .border_1()
                .border_color(screen.theme.info_border)
                .text_size(px(screen.density.font_caption))
                .text_color(screen.theme.info)
                .child("A stale response was ignored so current results remain intact."),
        );
    }

    let content: AnyElement = match load {
        LoadState::Loading => state_panel(
            &screen,
            "Loading…",
            "Waiting for the latest list from the supervisor. Your current choice is unchanged.",
            None,
        )
        .into_any_element(),
        LoadState::Failed(message) => state_panel(
            &screen,
            "Couldn’t load this list",
            &message,
            Some(button(
                "lookup-retry",
                "Try again",
                ButtonVariant::Secondary,
                false,
                false,
                &screen.theme,
                &screen.density,
                on_action(cx, |app, _, cx| {
                    app.refresh_snapshot_tick(false, cx);
                    refresh_active_session(app, cx);
                }),
            )),
        )
        .into_any_element(),
        LoadState::Unauthorized => state_panel(
            &screen,
            "Sign in again to choose",
            "Your session expired or was denied. Check the supervisor connection and reopen this lookup.",
            None,
        )
        .into_any_element(),
        LoadState::Ready => {
            if screen.total == 0 {
                empty_state(&screen, cx).into_any_element()
            } else {
                table(&screen, &rows, cx).into_any_element()
            }
        }
    };
    body = body.child(content);

    let pagination = if ready && screen.total > 0 {
        let page_label = format!("Page {} of {}", screen.page + 1, screen.pages);
        let page_size_label = screen.page_size.to_string();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(screen.density.font_caption))
                    .text_color(screen.theme.text_muted)
                    .child(format!("Showing {}", screen.range_text)),
            )
            .child(button(
                "lookup-first",
                "First",
                ButtonVariant::Secondary,
                screen.page == 0,
                true,
                &screen.theme,
                &screen.density,
                on_action(cx, |app, _, cx| {
                    if let Some(session) = &mut app.lookup.session {
                        session.model.first_page();
                    }
                    cx.notify();
                }),
            ))
            .child(button(
                "lookup-prev",
                "Previous",
                ButtonVariant::Secondary,
                screen.page == 0,
                true,
                &screen.theme,
                &screen.density,
                on_action(cx, |app, _, cx| {
                    if let Some(session) = &mut app.lookup.session {
                        session.model.previous_page();
                    }
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .text_size(px(screen.density.font_caption))
                    .text_color(screen.theme.text_secondary)
                    .child(page_label),
            )
            .child(button(
                "lookup-next",
                "Next",
                ButtonVariant::Secondary,
                screen.page + 1 >= screen.pages,
                true,
                &screen.theme,
                &screen.density,
                on_action(cx, |app, _, cx| {
                    if let Some(session) = &mut app.lookup.session {
                        session.model.next_page();
                    }
                    cx.notify();
                }),
            ))
            .child(button(
                "lookup-last",
                "Last",
                ButtonVariant::Secondary,
                screen.page + 1 >= screen.pages,
                true,
                &screen.theme,
                &screen.density,
                on_action(cx, |app, _, cx| {
                    if let Some(session) = &mut app.lookup.session {
                        session.model.last_page();
                    }
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(screen.density.font_caption))
                    .text_color(screen.theme.text_muted)
                    .child("Rows")
                    .child(segmented_control(
                        "lookup-page-size",
                        &[("10", "10"), ("25", "25"), ("50", "50")],
                        &page_size_label,
                        false,
                        &screen.theme,
                        &screen.density,
                        on_select(cx, |app, value, _, cx| {
                            if let Ok(size) = value.parse::<usize>() {
                                set_page_size(app, size);
                            }
                            cx.notify();
                        }),
                    )),
            )
    } else {
        div()
    };

    let selected_text = match (&screen.selected_label, screen.mode) {
        (Some(label), SelectionMode::Single) => format!("Selected: {label}"),
        _ => {
            if screen.selected_count == 0 {
                match screen.kind {
                    LookupKind::Accounts => "No account chosen".to_owned(),
                    LookupKind::SavedGames => "No game chosen".to_owned(),
                    LookupKind::Windows => "No windows chosen".to_owned(),
                }
            } else {
                format!("{} selected", screen.selected_count)
            }
        }
    };
    let confirm_label = match (screen.mode, screen.kind) {
        (SelectionMode::Multi, LookupKind::Accounts) => "Add selected accounts",
        (SelectionMode::Multi, LookupKind::Windows) => "Confirm windows",
        (SelectionMode::Multi, LookupKind::SavedGames) => "Add selected games",
        (SelectionMode::Single, LookupKind::Accounts) => "Select account",
        (SelectionMode::Single, LookupKind::SavedGames) => "Select game",
        (SelectionMode::Single, LookupKind::Windows) => "Use selected",
    };
    let footer = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(pagination)
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(screen.density.font_caption))
                        .text_color(screen.theme.text_secondary)
                        .child(selected_text),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(button(
                            "lookup-cancel",
                            "Cancel",
                            ButtonVariant::Secondary,
                            false,
                            false,
                            &screen.theme,
                            &screen.density,
                            on_action(cx, |app, window, cx| {
                                close(app, window, cx);
                            }),
                        ))
                        .child(button(
                            "lookup-confirm",
                            confirm_label,
                            ButtonVariant::Primary,
                            !ready || screen.selected_count == 0,
                            false,
                            &screen.theme,
                            &screen.density,
                            on_action(cx, |app, window, cx| {
                                confirm(app, window, cx);
                            }),
                        )),
                ),
        );

    let dialog = modal_frame(
        "lookup-modal",
        title.clone(),
        subtitle,
        900.0,
        true,
        &screen.theme,
        &screen.density,
        on_close,
        body.into_any_element(),
        footer.into_any_element(),
    );

    Some(
        div()
            .id("lookup-scope")
            .role(Role::Dialog)
            .aria_label(title)
            .absolute()
            .inset_0()
            .track_focus(&scope)
            .tab_group()
            .on_key_down(cx.listener(trap_tab))
            .child(dialog)
            .into_any_element(),
    )
}
