use std::time::Duration;

use iced::border;
use iced::font::Weight;
use iced::theme::palette::Pair;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{
    Text, button, column, container, pick_list, row, rule, scrollable, text, text_editor,
    text_input, tooltip,
};
use iced::{Border, Color, Element, Fill, Font, Pixels, Theme};

pub(super) use super::icons::Icon;

use crate::app::Message;
use crate::project_actions::display_error;

pub const SMALL: u32 = 12;
pub const BODY: u32 = 14;
pub const SECTION: u32 = 16;
pub const CHIP_ICON: u32 = 12;
pub const TITLE: u32 = 24;
const CONTROL_HEIGHT: u32 = 32;
const CONTROL_LINE: LineHeight = LineHeight::Absolute(Pixels(16.0));

pub fn heading<'a>(label: impl iced::widget::text::IntoFragment<'a>, size: u32) -> Text<'a> {
    text(label)
        .size(size)
        .font(Font {
            weight: Weight::Semibold,
            ..Font::DEFAULT
        })
        .wrapping(Wrapping::WordOrGlyph)
}

pub fn caption<'a>(label: impl iced::widget::text::IntoFragment<'a>, size: u32) -> Text<'a> {
    text(label)
        .size(size)
        .wrapping(Wrapping::WordOrGlyph)
        .style(muted)
}

pub fn mono<'a>(label: impl iced::widget::text::IntoFragment<'a>) -> Text<'a> {
    mono_text(label).style(muted)
}

pub fn mono_text<'a>(label: impl iced::widget::text::IntoFragment<'a>) -> Text<'a> {
    text(label)
        .size(SMALL)
        .font(Font::MONOSPACE)
        .wrapping(Wrapping::WordOrGlyph)
}

pub fn inline_path<'a>(
    path: impl Into<String>,
    position: tooltip::Position,
) -> Element<'a, Message> {
    let path = path.into();
    with_hint(
        container(mono_text(path.clone()).wrapping(Wrapping::None))
            .width(Fill)
            .clip(true),
        mono_text(path),
        position,
    )
}

pub fn with_hint<'a>(
    content: impl Into<Element<'a, Message>>,
    hint: Text<'a>,
    position: tooltip::Position,
) -> Element<'a, Message> {
    tooltip(content, container(hint).max_width(540), position)
        .padding(8)
        .gap(4)
        .delay(Duration::from_millis(450))
        .style(|theme| {
            surface(theme).border(
                border::rounded(3)
                    .width(1)
                    .color(theme.extended_palette().background.weak.color),
            )
        })
        .into()
}

pub fn status_line<'a>(
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'a>,
    size: u32,
) -> Element<'a, Message> {
    status_line_on(Face::Workspace, icon, label, size)
}

pub fn status_line_on<'a>(
    face: Face,
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'a>,
    size: u32,
) -> Element<'a, Message> {
    let color = move |theme: &Theme| face.muted_foreground(theme);
    row![
        icon.draw(BODY, color),
        text(label)
            .size(size)
            .wrapping(Wrapping::WordOrGlyph)
            .style(move |theme| text::Style {
                color: Some(color(theme))
            })
    ]
    .spacing(8)
    .align_y(iced::Center)
    .into()
}

pub fn empty<'a>(
    label: impl iced::widget::text::IntoFragment<'a>,
    size: u32,
) -> Element<'a, Message> {
    status_line(Icon::Empty, label, size)
}

fn muted(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(muted_color(theme)),
    }
}

fn muted_color(theme: &Theme) -> Color {
    let pair = theme.extended_palette().background.base;
    blend(pair.text, pair.color, 0.26)
}

pub(super) fn blend(from: Color, to: Color, amount: f32) -> Color {
    Color::from_rgb(
        from.r + (to.r - from.r) * amount,
        from.g + (to.g - from.g) * amount,
        from.b + (to.b - from.b) * amount,
    )
}

pub fn surface(theme: &Theme) -> container::Style {
    let pair = theme.extended_palette().background.weakest;
    container::Style::default()
        .background(pair.color)
        .color(pair.text)
}

pub fn separator() -> rule::Rule<'static, Theme> {
    rule::horizontal(1).style(rule::weak)
}

pub fn action<'a>(
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'a>,
) -> button::Button<'a, Message> {
    labeled_action(icon, label, BODY, Face::Workspace)
}

pub fn header_action<'a>(
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'a>,
) -> button::Button<'a, Message> {
    labeled_action(icon, label, SECTION, Face::Panel)
}

pub fn labeled_action<'a>(
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'a>,
    icon_size: u32,
    face: Face,
) -> button::Button<'a, Message> {
    button(
        row![
            icon.inherited(icon_size),
            text(label).size(SMALL).line_height(CONTROL_LINE)
        ]
        .spacing(6)
        .height(Fill)
        .align_y(iced::Center),
    )
    .height(CONTROL_HEIGHT)
    .padding([0, 8])
    .style(move |theme, status| face.button(theme, status))
}

pub fn icon_action<'a>(
    icon: Icon,
    name: &'static str,
    message: Message,
    height: f32,
    face: Face,
) -> Element<'a, Message> {
    with_hint(
        button(
            container(icon.inherited(BODY))
                .center_x(Fill)
                .center_y(Fill),
        )
        .width(height)
        .height(height)
        .padding(0)
        .style(move |theme, status| face.button(theme, status))
        .on_press(message),
        text(name).size(SMALL),
        tooltip::Position::Bottom,
    )
}

pub fn foreground(theme: &Theme) -> Color {
    theme.extended_palette().background.base.text
}

pub fn input<'a>(placeholder: &str, value: &str) -> text_input::TextInput<'a, Message> {
    text_input(placeholder, value)
        .padding([8, 8])
        .size(BODY)
        .line_height(CONTROL_LINE)
        .style(input_style)
}

fn field_border(theme: &Theme, focused: bool, hovered: bool) -> Border {
    let palette = theme.extended_palette();
    let color = if focused {
        Face::Workspace.role_ink(theme, palette.primary.base.color)
    } else if hovered {
        palette.background.strongest.color
    } else {
        palette.background.weak.color
    };
    border::rounded(3).width(1).color(color)
}

fn input_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let mut style = text_input::default(theme, status);
    style.border = field_border(
        theme,
        matches!(status, text_input::Status::Focused { .. }),
        status == text_input::Status::Hovered,
    );
    style.placeholder = muted_color(theme);
    style.selection = field_selection(theme, style.value);
    style
}

pub fn editor_style(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    let mut style = text_editor::default(theme, status);
    style.border = field_border(
        theme,
        matches!(status, text_editor::Status::Focused { .. }),
        status == text_editor::Status::Hovered,
    );
    style.placeholder = muted_color(theme);
    style.selection = field_selection(theme, style.value);
    style
}

fn field_selection(theme: &Theme, text: Color) -> Color {
    let palette = theme.extended_palette();
    let selection = palette.background.strong.color;
    [0.0, 0.25, 0.5, 0.75]
        .into_iter()
        .map(|amount| blend(selection, palette.background.base.color, amount))
        .find(|&color| text.is_readable_on(color))
        .unwrap_or_else(|| iced::theme::palette::readable(text, selection))
}

pub fn picker_style(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let mut style = pick_list::default(theme, status);
    style.border = field_border(
        theme,
        matches!(status, pick_list::Status::Opened { .. }),
        status == pick_list::Status::Hovered,
    );
    style.handle_color = muted_color(theme);
    style
}

pub const PICKER_LINE: LineHeight = CONTROL_LINE;

#[derive(Clone, Copy)]
pub enum Face {
    Workspace,
    Panel,
    Selection,
}

impl Face {
    pub fn selected(self, selected: bool) -> Self {
        if selected { Self::Selection } else { self }
    }

    fn pair(self, theme: &Theme) -> Pair {
        let background = &theme.extended_palette().background;
        match self {
            Self::Workspace => background.base,
            Self::Panel => background.weakest,
            Self::Selection => background.strong,
        }
    }

    pub fn foreground(self, theme: &Theme) -> Color {
        self.pair(theme).text
    }

    pub fn muted_foreground(self, theme: &Theme) -> Color {
        let pair = self.pair(theme);
        self.role_ink(theme, blend(pair.text, pair.color, 0.26))
    }

    pub fn role_ink(self, theme: &Theme, color: Color) -> Color {
        let background = self.pair(theme).color;
        if color.relative_contrast(background) >= 3.0 {
            color
        } else {
            Pair::new(background, color).text
        }
    }

    pub fn button(self, theme: &Theme, status: button::Status) -> button::Style {
        let pair = self.pair(theme);
        let background = match status {
            button::Status::Hovered => Some(blend(pair.color, pair.text, 0.09)),
            button::Status::Pressed => Some(blend(pair.color, pair.text, 0.17)),
            _ if matches!(self, Self::Selection) => Some(pair.color),
            _ => None,
        };
        button::Style {
            background: background.map(Into::into),
            text_color: if status == button::Status::Disabled {
                blend(pair.text, pair.color, 0.38)
            } else {
                pair.text
            },
            border: border::rounded(3),
            ..Default::default()
        }
    }
}

pub fn quiet(theme: &Theme, status: button::Status) -> button::Style {
    Face::Workspace.button(theme, status)
}

pub fn outlined(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = Face::Workspace.button(theme, status);
    let pair = theme.extended_palette().background.base;
    style.border = style
        .border
        .width(1)
        .color(blend(pair.color, pair.text, 0.24));
    style
}

pub fn primary(theme: &Theme, status: button::Status) -> button::Style {
    emphasized(
        theme,
        status,
        Face::Workspace,
        theme.extended_palette().primary.base.color,
    )
}

pub fn primary_header(theme: &Theme, status: button::Status) -> button::Style {
    emphasized(
        theme,
        status,
        Face::Panel,
        theme.extended_palette().primary.base.color,
    )
}

pub fn destructive(theme: &Theme, status: button::Status) -> button::Style {
    emphasized(
        theme,
        status,
        Face::Workspace,
        theme.extended_palette().danger.base.color,
    )
}

fn emphasized(theme: &Theme, status: button::Status, face: Face, color: Color) -> button::Style {
    let mut style = face.button(theme, status);
    let background = face.pair(theme).color;
    let amount = match status {
        button::Status::Disabled => 0.07,
        button::Status::Active => 0.14,
        button::Status::Hovered => 0.21,
        button::Status::Pressed => 0.28,
    };
    let fill = blend(background, color, amount);
    style.background = Some(fill.into());
    if status != button::Status::Disabled && style.text_color.relative_contrast(fill) < 4.5 {
        style.text_color =
            crate::theme::ensure_text_contrast(Pair::new(fill, style.text_color)).text;
    }
    style.border = style
        .border
        .width(1)
        .color(blend(background, color, amount + 0.23));
    style
}

pub fn scrollbar() -> Scrollbar {
    Scrollbar::new().width(8).scroller_width(6).spacing(2)
}

pub fn scroll_area<'a>(
    content: impl Into<Element<'a, Message>>,
) -> scrollable::Scrollable<'a, Message> {
    scrollable(content)
        .direction(Direction::Vertical(scrollbar()))
        .style(scroll_style)
}

fn scroll_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    use scrollable::Status::{Active, Dragged, Hovered};

    let palette = theme.extended_palette();
    let rail = |hovered, dragged| scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: if dragged {
                Face::Workspace.role_ink(theme, palette.primary.base.color)
            } else {
                let base = palette.background.base;
                blend(base.color, base.text, if hovered { 0.43 } else { 0.29 })
            }
            .into(),
            border: border::rounded(3),
        },
    };
    let (horizontal, vertical) = match status {
        Active { .. } => (rail(false, false), rail(false, false)),
        Hovered {
            is_horizontal_scrollbar_hovered,
            is_vertical_scrollbar_hovered,
            ..
        } => (
            rail(is_horizontal_scrollbar_hovered, false),
            rail(is_vertical_scrollbar_hovered, false),
        ),
        Dragged {
            is_horizontal_scrollbar_dragged,
            is_vertical_scrollbar_dragged,
            ..
        } => (
            rail(false, is_horizontal_scrollbar_dragged),
            rail(false, is_vertical_scrollbar_dragged),
        ),
    };
    scrollable::Style {
        horizontal_rail: horizontal,
        vertical_rail: vertical,
        gap: None,
        ..scrollable::default(theme, status)
    }
}

pub fn accent_rule(theme: &Theme) -> rule::Style {
    accent_rule_on(theme, Face::Workspace)
}

pub fn accent_rule_on(theme: &Theme, face: Face) -> rule::Style {
    rule::Style {
        color: face.role_ink(theme, theme.extended_palette().primary.base.color),
        ..rule::default(theme)
    }
}

#[derive(Clone, Copy)]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

impl Tone {
    pub fn pair(self, theme: &Theme) -> Pair {
        let palette = theme.extended_palette();
        match self {
            Self::Neutral => palette.background.weak,
            Self::Accent => palette.primary.weak,
            Self::Success => palette.success.weak,
            Self::Warning => palette.warning.weak,
            Self::Danger => palette.danger.weak,
        }
    }
}

pub fn badge<'a>(
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'a>,
    tone: Tone,
) -> Element<'a, Message> {
    container(
        row![
            icon.draw(CHIP_ICON, move |theme| tone.pair(theme).text),
            heading(label, SMALL).wrapping(Wrapping::None)
        ]
        .spacing(4)
        .align_y(iced::Center),
    )
    .padding([1, 4])
    .style(move |theme| {
        let pair = tone.pair(theme);
        container::Style::default()
            .background(pair.color)
            .color(pair.text)
            .border(border::rounded(3))
    })
    .into()
}

pub fn notice<'a>(
    title: impl iced::widget::text::IntoFragment<'a>,
    body: impl AsRef<str>,
) -> Element<'a, Message> {
    notice_with(Icon::Conflict, Tone::Warning, title, body)
}

pub fn error_notice<'a>(
    title: impl iced::widget::text::IntoFragment<'a>,
    body: impl AsRef<str>,
) -> Element<'a, Message> {
    notice_with(Icon::Error, Tone::Danger, title, body)
}

fn notice_with<'a>(
    icon: Icon,
    tone: Tone,
    title: impl iced::widget::text::IntoFragment<'a>,
    body: impl AsRef<str>,
) -> Element<'a, Message> {
    container(
        row![
            icon.draw(SECTION, move |theme| tone.pair(theme).text),
            column![
                heading(title, BODY),
                text(display_error(body.as_ref()))
                    .font(Font::MONOSPACE)
                    .size(SMALL)
                    .wrapping(Wrapping::WordOrGlyph)
            ]
            .spacing(4),
        ]
        .spacing(8),
    )
    .padding([8, 12])
    .width(Fill)
    .style(move |theme| {
        let pair = tone.pair(theme);
        container::Style::default()
            .background(pair.color)
            .color(pair.text)
            .border(border::rounded(3))
    })
    .into()
}

#[cfg(test)]
mod tests {
    use iced::theme::Palette;
    use iced::theme::palette::Extended;

    use super::*;

    #[test]
    fn bundled_palettes_keep_status_icons_and_diff_highlights_readable() {
        use crate::theme::ThemeChoice;

        for choice in [true, false]
            .into_iter()
            .flat_map(ThemeChoice::bundled_options)
        {
            let theme = choice.resolve(None).unwrap();
            let palette = theme.palette();
            for face in [Face::Workspace, Face::Panel, Face::Selection] {
                let background = face.pair(&theme).color;
                for color in [
                    palette.primary,
                    palette.success,
                    palette.warning,
                    palette.danger,
                ] {
                    let ink = face.role_ink(&theme, color);
                    assert!(
                        ink.relative_contrast(background) >= 3.0,
                        "{choice}: {color:?}"
                    );
                }
                assert!(
                    face.muted_foreground(&theme).relative_contrast(background) >= 3.0,
                    "{choice}"
                );
            }
            for tone in [Tone::Accent, Tone::Success, Tone::Warning, Tone::Danger] {
                let pair = tone.pair(&theme);
                assert!(
                    pair.text.relative_contrast(pair.color) >= 4.5,
                    "{choice}: {pair:?}"
                );
            }
        }
    }

    #[test]
    fn contrasting_panel_and_selection_keep_controls_readable() {
        let theme = Theme::custom_with_fn("Test palette", Palette::DARK, |palette| {
            let mut extended = Extended::generate(palette);
            extended.background.base = Pair::new(Color::BLACK, Color::WHITE);
            extended.background.weakest = Pair::new(Color::WHITE, Color::WHITE);
            extended.background.strong = Pair::new(Color::WHITE, Color::WHITE);
            extended
        });

        for face in [Face::Panel, Face::Selection] {
            let foreground = face.foreground(&theme);
            assert_eq!(
                foreground,
                face.button(&theme, button::Status::Active).text_color
            );
            assert!(foreground.is_readable_on(Color::WHITE));
        }

        let input = input_style(&theme, text_input::Status::Focused { is_hovered: false });
        let editor = editor_style(&theme, text_editor::Status::Focused { is_hovered: false });
        for (value, selection) in [
            (input.value, input.selection),
            (editor.value, editor.selection),
        ] {
            assert!(value.is_readable_on(selection));
            assert_ne!(selection, Color::BLACK);
        }
    }
}
