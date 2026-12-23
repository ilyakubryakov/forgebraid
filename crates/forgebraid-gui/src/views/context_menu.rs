use std::path::Path;

use iced::advanced::{
    Clipboard, Layout, Shell, Widget, layout, overlay, renderer,
    widget::{Operation, Tree, tree},
};
use iced::keyboard::{Event as KeyEvent, Key, key::Named};
use iced::widget::{
    button, column, container, mouse_area, pin, responsive, row, space, stack, text, tooltip,
};
use iced::{Element, Event, Fill, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse};

use crate::app::{
    App, MENU_MAX_HEIGHT, MENU_ROW_HEIGHT, MENU_SCROLL, Menu, MenuAction, MenuMessage, MenuRow,
    Message, is_menu_key,
};

use super::design::*;

pub(super) fn target<'a>(
    path: &'a Path,
    content: impl Into<Element<'a, Message>>,
    selected: bool,
) -> Element<'a, Message> {
    stack![
        content.into(),
        Element::new(Hit::Project {
            path,
            translation: Vector::ZERO,
            selected
        }),
    ]
    .into()
}

pub(super) fn layer<'a>(
    app: &'a App,
    menu: Option<&'a Menu>,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    let base = Element::new(Workspace {
        content,
        menu_open: menu.is_some() || app.palette.is_some(),
    });
    let Some(menu) = menu else {
        return stack![base].into();
    };
    stack![
        base,
        mouse_area(space().width(Fill).height(Fill))
            .on_press(message(MenuMessage::Dismiss))
            .on_right_press(message(MenuMessage::Dismiss))
            .on_middle_press(message(MenuMessage::Dismiss))
            .on_scroll(|_| message(MenuMessage::Dismiss))
            .interaction(mouse::Interaction::Idle),
        responsive(move |size| panel(app, menu, size)),
        Element::new(Hit::Menu),
    ]
    .into()
}

struct Workspace<'a> {
    content: Element<'a, Message>,
    menu_open: bool,
}

impl Widget<Message, Theme, Renderer> for Workspace<'_> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let cursor = if self.menu_open {
            mouse::Cursor::Unavailable
        } else {
            cursor
        };
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if !self.menu_open {
            self.content.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.menu_open {
            mouse::Interaction::None
        } else {
            self.content
                .as_widget()
                .mouse_interaction(tree, layout, cursor, viewport, renderer)
        }
    }

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        if self.menu_open {
            None
        } else {
            self.content
                .as_widget_mut()
                .overlay(tree, layout, renderer, viewport, translation)
        }
    }
}

fn panel<'a>(app: &'a App, menu: &'a Menu, size: Size) -> Element<'a, Message> {
    let rows = app.menu_rows(menu);
    let height = (rows.len() as f32 * MENU_ROW_HEIGHT + 8.0).min(MENU_MAX_HEIGHT);
    let width = 252.0;
    let x = menu
        .anchor
        .x
        .clamp(4.0, (size.width - width - 4.0).max(4.0));
    let y = menu
        .anchor
        .y
        .clamp(4.0, (size.height - height - 4.0).max(4.0));
    let entries = column(rows.into_iter().enumerate().map(|(index, entry)| {
        match entry {
            MenuRow::Heading(label) => container(caption(label, SMALL))
                .height(MENU_ROW_HEIGHT)
                .align_y(iced::Center)
                .padding([0, 8])
                .into(),
            MenuRow::Item {
                label,
                action,
                disabled,
            } => {
                let child = matches!(action, MenuAction::Submenu(_));
                let danger = action == MenuAction::Remove;
                let highlighted = menu.highlighted == Some(index);
                let face = Face::Panel.selected(highlighted);
                let item = button(
                    row![
                        text(label).size(BODY).width(Fill),
                        child.then(|| Icon::Collapsed.draw(SMALL, foreground)),
                    ]
                    .align_y(iced::Center),
                )
                .width(Fill)
                .height(MENU_ROW_HEIGHT)
                .padding([0, 8])
                .clip(true)
                .style(move |theme, status| {
                    if danger {
                        let status = if highlighted && status == button::Status::Active {
                            button::Status::Hovered
                        } else {
                            status
                        };
                        destructive(theme, status)
                    } else {
                        face.button(theme, status)
                    }
                })
                .on_press_maybe(
                    disabled
                        .is_none()
                        .then_some(message(MenuMessage::Activate(action))),
                );
                match disabled {
                    Some(reason) => with_hint(
                        item,
                        caption(reason, SMALL),
                        tooltip::Position::FollowCursor,
                    ),
                    None => item.into(),
                }
            }
        }
    }))
    .width(Fill);
    let menu = container(
        scroll_area(container(entries).padding(4))
            .id(MENU_SCROLL)
            .width(Fill),
    )
    .width(width)
    .max_height(MENU_MAX_HEIGHT)
    .style(|theme| {
        surface(theme).border(
            iced::border::rounded(4)
                .width(1)
                .color(theme.extended_palette().background.strong.color),
        )
    });
    pin(mouse_area(menu)
        .on_press(message(MenuMessage::Ignore))
        .on_right_press(message(MenuMessage::Ignore))
        .on_middle_press(message(MenuMessage::Ignore))
        .on_scroll(|_| message(MenuMessage::Ignore))
        .interaction(mouse::Interaction::Idle))
    .position(Point::new(x, y))
    .into()
}

fn message(message: MenuMessage) -> Message {
    Message::ContextMenu(message)
}

enum Hit<'a> {
    Project {
        path: &'a Path,
        translation: Vector,
        selected: bool,
    },
    Menu,
}

impl Widget<Message, Theme, Renderer> for Hit<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Fill, Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _: &Tree,
        _: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
    }

    fn overlay<'a>(
        &'a mut self,
        _: &'a mut Tree,
        _: Layout<'a>,
        _: &Renderer,
        _: &Rectangle,
        offset: Vector,
    ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        // Scrollables translate the cursor into content coordinates in update.
        if let Self::Project { translation, .. } = self {
            *translation = offset;
        }
        None
    }

    fn update(
        &mut self,
        _: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let next = match self {
            Self::Project {
                path,
                translation,
                selected,
            } => {
                let bounds = layout.bounds();
                let origin = if matches!(
                    event,
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
                ) {
                    let Some(point) = cursor
                        .position_over(bounds)
                        .filter(|point| viewport.contains(*point))
                    else {
                        return;
                    };
                    point
                } else if *selected && is_menu_key(event) {
                    Point::new(
                        bounds.x + (bounds.width - 4.0).clamp(0.0, 120.0),
                        (bounds.y + bounds.height).clamp(viewport.y, viewport.y + viewport.height),
                    )
                } else {
                    return;
                };
                MenuMessage::Open(path.to_path_buf(), origin + *translation)
            }
            Self::Menu => match event {
                Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. })
                    if modifiers.is_empty() =>
                {
                    match key {
                        Key::Named(Named::Escape | Named::ContextMenu) => MenuMessage::Dismiss,
                        Key::Named(Named::ArrowDown) => MenuMessage::Step(1),
                        Key::Named(Named::ArrowUp) => MenuMessage::Step(-1),
                        Key::Named(Named::ArrowLeft) => MenuMessage::Parent,
                        Key::Named(Named::ArrowRight) => MenuMessage::Child,
                        Key::Named(Named::Enter) => MenuMessage::Enter,
                        _ => return,
                    }
                }
                _ if is_menu_key(event) => MenuMessage::Dismiss,
                _ => return,
            },
        };
        shell.publish(message(next));
        shell.capture_event();
    }
}

#[cfg(test)]
mod tests {
    use iced::advanced::clipboard;
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::scrollable::scroll_to;
    use iced::keyboard::{
        Location, Modifiers,
        key::{Code, Physical},
    };
    use iced::widget::scrollable::{self, AbsoluteOffset};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use super::*;
    use crate::app::tests::{marked_project, test_args, test_scan};

    fn key(named: Named, code: Code, modifiers: Modifiers) -> Event {
        let key = Key::Named(named);
        Event::Keyboard(KeyEvent::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    #[test]
    fn scrolled_target_opens_at_the_pointer_and_keyboard_opens_at_the_row() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "project");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let mut renderer = iced::futures::executor::block_on(Renderer::new(
            iced::Font::DEFAULT,
            iced::Pixels(14.0),
            Some("tiny-skia"),
        ))
        .unwrap();
        let target = || target(&project, space().width(Fill).height(24), true);
        let make_view = || {
            scrollable::Scrollable::new(iced::widget::column![
                space().height(100),
                target(),
                space().height(200)
            ])
            .id("test-scroll")
            .width(Fill)
            .height(Fill)
        };
        let mut ui = UserInterface::build(
            make_view(),
            Size::new(420.0, 200.0),
            Cache::new(),
            &mut renderer,
        );
        ui.operate(
            &renderer,
            &mut scroll_to::<()>(
                "test-scroll".into(),
                AbsoluteOffset {
                    x: None,
                    y: Some(80.0),
                },
            ),
        );
        let pointer = Point::new(14.0, 30.0);
        let mut messages = Vec::new();
        let mut clipboard = clipboard::Null;
        let row_anchor = Point::new(120.0, 100.0 + 24.0 - 80.0);
        for (event, anchor) in [
            (
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
                pointer,
            ),
            (
                key(Named::ContextMenu, Code::ContextMenu, Modifiers::empty()),
                row_anchor,
            ),
            (key(Named::F10, Code::F10, Modifiers::SHIFT), row_anchor),
        ] {
            ui.update(
                &[event],
                mouse::Cursor::Available(pointer),
                &mut renderer,
                &mut clipboard,
                &mut messages,
            );
            assert_eq!(messages.len(), 1);
            let _ = app.update(messages.pop().unwrap());
            assert_eq!(app.context_menu.as_ref().unwrap().anchor, anchor);
        }
    }

    #[test]
    fn outside_press_dismisses_the_menu_without_clicking_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "project");
        let other = marked_project(dir.path(), "zeta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let _ = app.update(message(MenuMessage::Open(
            project.clone(),
            Point::new(10.0, 10.0),
        )));
        let mut renderer = iced::futures::executor::block_on(Renderer::new(
            iced::Font::DEFAULT,
            iced::Pixels(14.0),
            Some("tiny-skia"),
        ))
        .unwrap();
        let mut messages = Vec::new();
        {
            let content =
                mouse_area(space().width(Fill).height(Fill)).on_press(Message::Select(other));
            let view = layer(&app, app.context_menu.as_ref(), content.into());
            let mut ui =
                UserInterface::build(view, Size::new(860.0, 500.0), Cache::new(), &mut renderer);
            ui.update(
                &[Event::Mouse(mouse::Event::ButtonPressed(
                    mouse::Button::Left,
                ))],
                mouse::Cursor::Available(Point::new(800.0, 300.0)),
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
        }
        assert_eq!(messages.len(), 1);
        let _ = app.update(messages.pop().unwrap());
        assert!(app.context_menu.is_none());
        assert_eq!(app.selected().unwrap().path, project);
    }
}
