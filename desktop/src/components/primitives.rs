//! Shared styled buttons, cards, status pills, banners, toggles, checkboxes, and segmented pickers.

use crate::theme::{AppTheme, DensityTokens};
use gpui::{
    AnimationExt, AnyElement, App, Div, Element, ElementId, Hsla, IntoElement, MouseButton,
    RenderOnce, SharedString, SpringAnimation, SpringConfig, Stateful, Window, div, prelude::*, px,
    rems,
};
use std::{cell::Cell, rc::Rc};

/// Visual prominence variant for clickable action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Danger,
    Subtle,
}

/// Semantic severity tone for inline alerts and feedback banners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerTone {
    Info,
    Success,
    Warning,
    Danger,
}

/// Renders an accessible button with hover, active, disabled, and keyboard Enter/Space handling.
#[allow(clippy::too_many_arguments)]
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    compact_override: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    text_button(
        button_surface(
            id,
            variant,
            disabled,
            compact_override,
            theme,
            density,
            on_press,
        )
        .aria_label(label.clone()),
        disabled,
        label,
        if compact_override {
            density.font_caption
        } else {
            density.font_body
        },
    )
}

/// Glyph from the Windows navigation font.
pub fn icon(glyph: &'static str, size: f32) -> Div {
    div()
        .font_family("Segoe Fluent Icons")
        .font_weight(gpui::FontWeight::NORMAL)
        .text_size(px(size))
        .child(glyph)
}

#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    compact: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = *theme;
    let label = label.into();
    let font_size = density.font_caption;
    press_button(
        button_surface(id, variant, disabled, compact, &theme, density, on_press)
            .aria_label(label.clone())
            .w(px(button_height(density, compact)))
            .px(px(0.0))
            .flex_shrink_0()
            .tooltip(move |_, cx| {
                cx.new(|_| IconTooltip {
                    label: label.clone(),
                    theme,
                    font_size,
                })
                .into()
            }),
        disabled,
        move |scale| icon(glyph, 16.0 * scale),
    )
}

pub fn text_button(
    surface: Stateful<Div>,
    disabled: bool,
    label: impl Into<SharedString>,
    font_size: f32,
) -> AnyElement {
    let label = label.into();
    press_button(surface, disabled, move |scale| {
        div().text_size(px(font_size * scale)).child(label.clone())
    })
}

/// Animates button content while its background and hit target stay in place.
pub fn press_button(
    surface: Stateful<Div>,
    disabled: bool,
    content: impl Fn(f32) -> Div + 'static,
) -> AnyElement {
    if disabled {
        surface.child(content(1.0)).into_any_element()
    } else {
        ButtonPress { surface, content }.into_any_element()
    }
}

#[derive(IntoElement)]
struct ButtonPress<F: Fn(f32) -> Div + 'static> {
    surface: Stateful<Div>,
    content: F,
}

impl<F: Fn(f32) -> Div + 'static> RenderOnce for ButtonPress<F> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let content = self.content;
        if cx.reduce_motion() {
            return self.surface.child(content(1.0));
        }
        let id = Element::id(&self.surface).expect("button must have an ID");
        let interaction = window
            .use_keyed_state(id, cx, |_, _| Rc::new((Cell::new(false), Cell::new(false))))
            .read(cx)
            .clone();
        let target = if interaction.0.get() {
            0.94
        } else if interaction.1.get() {
            1.035
        } else {
            1.0
        };
        let hold = interaction.clone();
        let hover = interaction.clone();
        let release = move |_: &gpui::MouseUpEvent, window: &mut Window, _: &mut App| {
            if interaction.0.replace(false) {
                window.refresh();
            }
        };

        // Reserve full-size content geometry, then center the animated copy over it.
        let measure = content(1.0).opacity(0.0);
        self.surface
            .on_hover(move |inside, window, _| {
                if hover.1.replace(*inside) != *inside {
                    window.refresh();
                }
            })
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                hold.0.set(true);
                window.refresh();
            })
            .capture_any_mouse_up({
                let release = release.clone();
                move |event, window, cx| {
                    if event.button == MouseButton::Left {
                        release(event, window, cx);
                    }
                }
            })
            .on_mouse_up_out(MouseButton::Left, release)
            .child(
                div().relative().flex_1().min_w_0().child(measure).child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .with_spring(
                            "button-content-scale",
                            SpringAnimation::new(SpringConfig::new(1800.0, 85.0, 1.0))
                                .to(target)
                                .with_epsilon(0.001),
                            move |clip, scale| clip.child(content(scale)),
                        ),
                ),
            )
    }
}

struct IconTooltip {
    label: SharedString,
    theme: AppTheme,
    font_size: f32,
}

impl gpui::Render for IconTooltip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(300.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(self.theme.border_strong)
            .bg(self.theme.bg_dialog)
            .text_size(px(self.font_size))
            .text_color(self.theme.text_primary)
            .child(self.label.clone())
    }
}

fn button_height(density: &DensityTokens, compact: bool) -> f32 {
    if compact {
        density.compact_control_h
    } else {
        density.control_h
    }
}

pub fn button_surface(
    id: impl Into<ElementId>,
    variant: ButtonVariant,
    disabled: bool,
    compact_override: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let (bg, bg_hover, fg, border) = match variant {
        ButtonVariant::Primary => (
            theme.accent,
            theme.accent_hover,
            theme.accent_fg,
            theme.accent,
        ),
        ButtonVariant::Secondary => (
            theme.bg_surface_elevated,
            theme.bg_surface_hover,
            theme.text_primary,
            theme.border_strong,
        ),
        ButtonVariant::Danger => (
            theme.bg_surface_elevated,
            theme.bg_surface_hover,
            theme.danger,
            theme.border_strong,
        ),
        ButtonVariant::Subtle => (
            gpui::transparent_black(),
            theme.bg_surface_hover,
            theme.text_secondary,
            gpui::transparent_black(),
        ),
    };

    let px_pad = if compact_override {
        8.0
    } else {
        density.control_pad
    };
    let text_size = if compact_override {
        density.font_caption
    } else {
        density.font_body
    };

    let mut base = div()
        .id(id)
        .role(gpui::Role::Button)
        .tab_stop(!disabled)
        .flex()
        .items_center()
        .justify_center()
        .h(px(button_height(density, compact_override)))
        .px(px(px_pad))
        .rounded(px(8.0))
        .border_1()
        .border_color(if disabled {
            theme.border_subtle
        } else {
            border
        })
        .bg(if disabled && variant == ButtonVariant::Primary {
            theme.text_muted
        } else {
            bg
        })
        .text_color(if disabled && variant != ButtonVariant::Primary {
            theme.text_muted
        } else {
            fg
        })
        .text_size(px(text_size))
        .whitespace_nowrap();

    if !disabled {
        base = base
            .cursor_pointer()
            .hover(move |style| style.bg(bg_hover))
            .active(|style| style.opacity(0.85))
            .focus(|style| style.border_color(theme.border_focus))
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.prevent_default();
            })
            .on_click(move |_, window, cx| {
                on_press(window, cx);
            });
    } else {
        base = base.opacity(0.6);
    }

    base
}

/// Renders a surface card container with consistent border radius, background, and padding.
pub fn card(theme: &AppTheme, density: &DensityTokens) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(density.item_gap))
        .p(px(density.card_pad))
        .rounded(px(10.0))
        .border_1()
        .border_color(theme.border_subtle)
        .bg(theme.bg_surface)
}

/// Renders a subtle section title header inside pages and dialogs.
pub fn section_title(
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    theme: &AppTheme,
    density: &DensityTokens,
) -> Div {
    let mut wrap = div().flex().flex_col().gap(px(2.0)).child(
        div()
            .text_size(px(density.font_section))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(theme.text_primary)
            .child(title.into()),
    );
    if let Some(sub) = subtitle {
        wrap = wrap.child(
            div()
                .text_size(px(density.font_caption))
                .text_color(theme.text_secondary)
                .line_height(rems(1.35))
                .child(sub),
        );
    }
    wrap
}

/// Keeps adjacent form fields aligned when one label has a help button.
pub fn form_field(
    label: &'static str,
    help: Option<AnyElement>,
    input: impl IntoElement,
    theme: &AppTheme,
    density: &DensityTokens,
) -> Div {
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .min_h(px(density.compact_control_h))
                .text_size(px(density.font_caption))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(label)
                .when_some(help, |row, tip| row.child(tip)),
        )
        .child(input)
}

/// Aligns a setting's label and description with its control.
pub fn settings_row(
    label: &'static str,
    description: impl Into<SharedString>,
    help: Option<AnyElement>,
    control: impl IntoElement,
    theme: &AppTheme,
    density: &DensityTokens,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(density.item_gap))
        .child(
            settings_text(label, description.into(), help, theme, density)
                .min_w(px(180.0))
                .max_w_full(),
        )
        .child(
            div()
                .flex()
                .ml_auto()
                .max_w_full()
                .flex_shrink_0()
                .items_center()
                .self_center()
                .child(control),
        )
}

fn settings_text(
    label: &'static str,
    description: SharedString,
    help: Option<AnyElement>,
    theme: &AppTheme,
    density: &DensityTokens,
) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(density.font_body))
                .line_height(px(density.font_body + 5.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(label)
                .when_some(help, |row, tip| row.child(tip)),
        )
        .when(!description.is_empty(), |label| {
            label.child(
                div()
                    .mt(px(3.0))
                    .text_size(px(density.font_caption))
                    .line_height(px(density.font_caption + 4.0))
                    .text_color(theme.text_secondary)
                    .child(description),
            )
        })
}

/// Separates adjacent settings with a subtle divider.
pub fn settings_rows(
    rows: impl IntoIterator<Item = Div>,
    theme: &AppTheme,
    density: &DensityTokens,
) -> Div {
    let mut rows = rows.into_iter().peekable();
    let mut group = div().flex().flex_col();
    let mut first = true;
    while let Some(row) = rows.next() {
        group = group.child(
            row.when(!first, |row| {
                row.pt(px(density.row_py))
                    .border_t_1()
                    .border_color(theme.border_subtle)
            })
            .when(rows.peek().is_some(), |row| row.pb(px(density.row_py))),
        );
        first = false;
    }
    group
}

/// Renders a pill badge with custom colors.
pub fn badge(
    label: impl Into<SharedString>,
    fg: Hsla,
    bg: Hsla,
    border: Hsla,
    density: &DensityTokens,
) -> Div {
    div()
        .flex()
        .items_center()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(density.font_caption))
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label.into())
}

/// Renders an account or Discord bot status pill badge using canonical theme colors.
pub fn status_badge(
    raw_status: &str,
    label: impl Into<SharedString>,
    theme: &AppTheme,
    density: &DensityTokens,
) -> Div {
    let (bg, border, fg) = theme.status_colors(raw_status);
    badge(label, fg, bg, border, density)
}

/// Boxed click callback used by notification banners.
pub type BoxedAction = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Renders a semantic feedback/notice banner with optional primary action and dismiss button.
pub fn banner(
    id: impl Into<ElementId>,
    tone: BannerTone,
    message: impl Into<SharedString>,
    action: Option<(&'static str, BoxedAction)>,
    on_dismiss: Option<BoxedAction>,
    theme: &AppTheme,
    density: &DensityTokens,
) -> AnyElement {
    let (bg, border, fg) = match tone {
        BannerTone::Info => (theme.info_bg, theme.info_border, theme.info),
        BannerTone::Success => (theme.success_bg, theme.success_border, theme.success),
        BannerTone::Warning => (theme.warning_bg, theme.warning_border, theme.warning),
        BannerTone::Danger => (theme.danger_bg, theme.danger_border, theme.danger),
    };

    let mut row = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(density.font_body))
                .text_color(fg)
                .child(message.into()),
        );

    let mut actions = div().flex().flex_row().items_center().gap(px(8.0));
    let mut has_actions = false;
    if let Some((act_label, act_fn)) = action {
        has_actions = true;
        actions = actions.child(button(
            "banner-action",
            act_label,
            ButtonVariant::Secondary,
            false,
            true,
            theme,
            density,
            act_fn,
        ));
    }
    if let Some(dismiss_fn) = on_dismiss {
        has_actions = true;
        actions = actions.child(button(
            "banner-dismiss",
            "Dismiss",
            ButtonVariant::Subtle,
            false,
            true,
            theme,
            density,
            dismiss_fn,
        ));
    }
    if has_actions {
        row = row.child(actions);
    }

    row.into_any_element()
}

/// Renders an accessible checkbox control with optional text label.
pub fn checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    label: Option<SharedString>,
    disabled: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let box_el = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(18.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(if checked {
            theme.accent
        } else {
            theme.border_strong
        })
        .bg(if checked {
            theme.accent
        } else {
            theme.bg_input
        })
        .text_color(theme.accent_fg)
        .text_size(px(density.font_caption))
        .font_weight(gpui::FontWeight::BOLD)
        .child(if checked { "✓" } else { "" });

    let mut row = div()
        .id(id)
        .role(gpui::Role::CheckBox)
        .aria_toggled(if checked {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .tab_stop(!disabled)
        .flex()
        .flex_row()
        .items_center()
        .min_h(px(density.compact_control_h))
        .rounded(px(4.0))
        .gap(px(8.0))
        .child(box_el);

    if let Some(lbl) = label {
        row = row.aria_label(lbl.clone()).child(
            div()
                .text_size(px(density.font_body))
                .text_color(if disabled {
                    theme.text_muted
                } else {
                    theme.text_primary
                })
                .child(lbl),
        );
    }

    if !disabled {
        row = row
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg_surface_hover))
            .focus(|style| style.bg(theme.bg_surface_hover))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(move |_, window, cx| on_toggle(window, cx));
    } else {
        row = row.opacity(0.6);
    }

    row
}

/// Places a checkbox on the trailing edge of a settings row.
#[allow(clippy::too_many_arguments)]
pub fn settings_checkbox(
    id: &'static str,
    label: &'static str,
    description: impl Into<SharedString>,
    help: Option<AnyElement>,
    checked: bool,
    disabled: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    div().child(
        checkbox(id, checked, None, disabled, theme, density, on_toggle)
            .aria_label(label)
            .w_full()
            .min_h(px(density.control_h))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(6.0))
            .flex_row_reverse()
            .gap(px(density.item_gap))
            .child(settings_text(
                label,
                description.into(),
                help,
                theme,
                density,
            )),
    )
}

/// Renders a horizontal group of mutually exclusive choices.
pub fn segmented_control(
    id_prefix: &'static str,
    options: &[(&str, &str)],
    selected_value: &str,
    disabled: bool,
    theme: &AppTheme,
    density: &DensityTokens,
    on_select: impl Fn(String, &mut Window, &mut App) + 'static,
) -> AnyElement {
    SegmentedControl {
        id: id_prefix,
        options: options
            .iter()
            .map(|&(value, label)| (value.to_owned(), SharedString::from(label.to_owned())))
            .collect(),
        selected: selected_value.to_owned(),
        disabled,
        theme: *theme,
        density: density.clone(),
        on_select,
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct SegmentedControl<F: Fn(String, &mut Window, &mut App) + 'static> {
    id: &'static str,
    options: Vec<(String, SharedString)>,
    selected: String,
    disabled: bool,
    theme: AppTheme,
    density: DensityTokens,
    on_select: F,
}

impl<F: Fn(String, &mut Window, &mut App) + 'static> RenderOnce for SegmentedControl<F> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            options,
            selected,
            disabled,
            theme,
            density,
            on_select,
        } = self;
        let on_select = Rc::new(on_select);
        let height = px(density.control_h + 4.0);
        let padding = px(density.control_pad + 2.0);
        let gap = px(4.0);
        let mut left = px(0.0);
        let mut selection = None;
        let font_size = px(density.font_body);
        let font = window.text_style().font();
        let mut row = div().relative().flex().items_center().gap(gap).h(height);
        let mut buttons = Vec::with_capacity(options.len());
        for (idx, (value, label)) in options.into_iter().enumerate() {
            let active = value == selected;
            let run = gpui::TextRun {
                len: label.len(),
                font: font.clone(),
                color: theme.text_primary,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            // Reserve room for the hover scale and the button's hit target.
            let width = (window
                .text_system()
                .shape_line(label.clone(), font_size, &[run], None)
                .width
                * 1.04)
                .ceil()
                + padding * 2.0
                + px(2.0);
            if active {
                selection = Some((left, width));
            }
            left += width + gap;
            let on_select = on_select.clone();
            buttons.push(text_button(
                button_surface(
                    (id, idx),
                    ButtonVariant::Subtle,
                    disabled,
                    false,
                    &theme,
                    &density,
                    move |window, cx| {
                        if !active {
                            on_select(value.clone(), window, cx);
                        }
                    },
                )
                .aria_label(label.clone())
                .aria_selected(active)
                .h(height)
                .w(width)
                .flex_shrink_0()
                .px(padding)
                .rounded(px(5.0))
                .when(active && !disabled, |button| {
                    button.text_color(theme.text_primary)
                }),
                disabled,
                label,
                density.font_body,
            ));
        }
        if let Some((left, width)) = selection {
            let highlight = div()
                .absolute()
                .top_0()
                .h(height)
                .rounded(px(5.0))
                .border_1()
                .border_color(theme.border_focus)
                .bg(theme.accent_subtle);
            let highlight = if cx.reduce_motion() {
                highlight.left(left).w(width).into_any_element()
            } else {
                let spring = || SpringAnimation::new(SpringConfig::new(1600.0, 80.0, 1.0));
                div()
                    .absolute()
                    .top_0()
                    .h(height)
                    .child(highlight.left_0().with_spring(
                        "segmented-highlight-width",
                        spring().to(width).with_epsilon(0.25),
                        |highlight, width| highlight.w(width),
                    ))
                    .with_spring(
                        "segmented-highlight-position",
                        spring().to(left).with_epsilon(0.25),
                        |position, left| position.left(left),
                    )
                    .into_any_element()
            };
            row = row.child(highlight);
        }
        div()
            .id(id)
            .role(gpui::Role::Group)
            .aria_label(id)
            .self_start()
            .max_w_full()
            .overflow_x_scroll()
            .p(px(3.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.bg_input)
            .child(row.children(buttons))
    }
}

/// Renders a labeled stat card for Overview / Resources summaries.
pub fn stat_card(
    title: impl Into<SharedString>,
    value: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    accent_color: Option<Hsla>,
    theme: &AppTheme,
    density: &DensityTokens,
) -> Div {
    card(theme, density)
        .flex_1()
        .min_w(px(146.0))
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(density.font_caption))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(title.into()),
        )
        .child(
            div()
                .text_size(px(density.font_title + 8.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(accent_color.unwrap_or(theme.text_primary))
                .child(value.into()),
        )
        .child(
            div()
                .text_size(px(density.font_caption))
                .text_color(theme.text_muted)
                .child(detail.into()),
        )
}
