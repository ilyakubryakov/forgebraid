use iced::border;
use iced::font::Weight;
use iced::theme::palette::Pair;
use iced::widget::text::Wrapping;
use iced::widget::{Text, button, column, container, rule, text, text_input, tooltip};
use iced::{Color, Element, Fill, Font, Theme};

use crate::app::Message;
use crate::project_actions::display_error;

pub const SMALL: u32 = 12;
pub const BODY: u32 = 14;
pub const SECTION: u32 = 16;
pub const TITLE: u32 = 24;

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
    caption(label, SMALL).font(Font::MONOSPACE)
}

pub fn inline_path(path: String, position: tooltip::Position) -> Element<'static, Message> {
    tooltip(
        container(mono(path.clone()).wrapping(Wrapping::None))
            .width(Fill)
            .clip(true),
        container(mono(path)).max_width(540).padding(8),
        position,
    )
    .style(surface)
    .into()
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

fn blend(from: Color, to: Color, amount: f32) -> Color {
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

pub fn action<'a>(label: impl iced::widget::text::IntoFragment<'a>) -> button::Button<'a, Message> {
    button(text(label).size(SMALL)).padding([6, 8]).style(quiet)
}

pub fn input<'a>(placeholder: &str, value: &str) -> text_input::TextInput<'a, Message> {
    text_input(placeholder, value)
        .padding([6, 8])
        .size(BODY)
        .style(input_style)
}

pub fn input_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let palette = theme.extended_palette();
    let mut style = text_input::default(theme, status);
    style.border = border::rounded(3).width(1).color(match status {
        text_input::Status::Focused { .. } => palette.primary.base.color,
        text_input::Status::Hovered => palette.background.strong.color,
        _ => palette.background.weak.color,
    });
    style.placeholder = muted_color(theme);
    style.selection = palette.background.strong.color;
    style
}

pub fn quiet(theme: &Theme, status: button::Status) -> button::Style {
    selectable(theme, status, false)
}

pub fn selectable(theme: &Theme, status: button::Status, selected: bool) -> button::Style {
    let palette = theme.extended_palette();
    let pair = match status {
        _ if selected => Some(palette.background.strong),
        button::Status::Hovered | button::Status::Pressed => Some(palette.background.weaker),
        _ => None,
    };
    button::Style {
        background: pair.map(|pair| pair.color.into()),
        text_color: if status == button::Status::Disabled {
            muted_color(theme)
        } else {
            pair.map_or(palette.background.base.text, |pair| pair.text)
        },
        border: border::rounded(3),
        ..Default::default()
    }
}

pub fn primary(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = button::primary(theme, status);
    style.border.radius = 3.0.into();
    style
}

pub fn accent_rule(theme: &Theme) -> rule::Style {
    rule::Style {
        color: theme.extended_palette().primary.base.color,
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
    label: impl iced::widget::text::IntoFragment<'a>,
    tone: Tone,
) -> Element<'a, Message> {
    container(heading(label, SMALL).wrapping(Wrapping::None))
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
    container(
        column![
            heading(title, BODY),
            text(display_error(body.as_ref()))
                .font(Font::MONOSPACE)
                .size(SMALL)
                .wrapping(Wrapping::WordOrGlyph)
        ]
        .spacing(4),
    )
    .padding([8, 12])
    .width(Fill)
    .style(|theme| {
        let pair = Tone::Warning.pair(theme);
        container::Style::default()
            .background(pair.color)
            .color(pair.text)
    })
    .into()
}
