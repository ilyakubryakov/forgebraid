use iced::advanced::{Layout, Shell, Widget, layout, renderer, widget};
use iced::widget::{mouse_area, rule};
use iced::{Element, Event, Length, Rectangle, Renderer, Size, Theme, mouse, window};

use crate::app::{Message, Splitter};

pub(super) fn view() -> Element<'static, Message> {
    mouse_area(Element::new(Handle))
        .interaction(mouse::Interaction::ResizingHorizontally)
        .on_double_click(Message::Splitter(Splitter::Reset))
        .into()
}

struct Handle;

#[derive(Default)]
struct Drag {
    active: bool,
}

impl Widget<Message, Theme, Renderer> for Handle {
    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<Drag>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(Drag::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(7.0), Length::Fill)
    }

    fn layout(
        &mut self,
        _: &mut widget::Tree,
        _: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.size().width, self.size().height)
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn iced::advanced::Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        let drag = tree.state.downcast_mut::<Drag>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(position) = cursor.position_over(layout.bounds()) {
                    drag.active = true;
                    shell.publish(Message::Splitter(Splitter::Press(position.x)));
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if drag.active => {
                shell.publish(Message::Splitter(Splitter::Move(position.x)));
            }
            Event::Mouse(
                mouse::Event::ButtonReleased(mouse::Button::Left) | mouse::Event::CursorLeft,
            )
            | Event::Window(window::Event::Unfocused)
                if drag.active =>
            {
                drag.active = false;
                shell.publish(Message::Splitter(Splitter::Release));
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        _: &widget::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        use renderer::Renderer as _;

        let bounds = layout.bounds();
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle {
                    x: (bounds.center_x() - 0.5).round(),
                    width: 1.0,
                    ..bounds
                },
                ..renderer::Quad::default()
            },
            rule::weak(theme).color,
        );
    }
}
