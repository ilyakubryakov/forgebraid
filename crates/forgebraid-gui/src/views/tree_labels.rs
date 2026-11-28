use iced::advanced::{Layout, Widget, layout, renderer, widget::Tree};
use iced::widget::Text;
use iced::{Element, Length, Point, Rectangle, Renderer, Size, Theme, mouse};

use crate::app::Message;

use super::tags;

const GAP: f32 = 4.0;

pub(super) struct Labels<'a> {
    name: Element<'a, Message>,
    chips: Vec<Element<'static, Message>>,
    overflow: Element<'static, Message>,
    shown: usize,
}

impl<'a> Labels<'a> {
    pub(super) fn new(name: Text<'a>, chips: Vec<Element<'static, Message>>) -> Self {
        let overflow = overflow(chips.len());
        Self {
            name: name.into(),
            chips,
            overflow,
            shown: 0,
        }
    }

    fn children_elements(&self) -> impl Iterator<Item = &Element<'_, Message>> {
        std::iter::once(&self.name)
            .chain(self.chips.iter())
            .chain(std::iter::once(&self.overflow))
    }
}

fn overflow(count: usize) -> Element<'static, Message> {
    tags::chip(format!("+{count}"), None)
}

impl Widget<Message, Theme, Renderer> for Labels<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn children(&self) -> Vec<Tree> {
        self.children_elements().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children_custom(
            &self.children_elements().collect::<Vec<_>>(),
            |state, widget| {
                state.diff(*widget);
            },
            |widget| Tree::new(*widget),
        );
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.max();
        let (name_tree, rest) = tree.children.split_first_mut().unwrap();
        let (overflow_tree, chip_trees) = rest.split_last_mut().unwrap();
        let mut name_limit = size.width;
        let count = self.chips.len();
        let mut overflow_node = None;
        if count > 0 {
            self.overflow = overflow(count);
            let node = self.overflow.as_widget_mut().layout(
                overflow_tree,
                renderer,
                &layout::Limits::NONE,
            );
            if node.size().width + GAP <= size.width {
                name_limit -= node.size().width + GAP;
                overflow_node = Some(node);
            }
        }
        let name = self.name.as_widget_mut().layout(
            name_tree,
            renderer,
            &layout::Limits::new(Size::ZERO, Size::new(name_limit, size.height)),
        );
        let mut x = name.size().width;
        let center = |node: &layout::Node| ((size.height - node.size().height) / 2.0).max(0.0);
        let name_y = center(&name);
        let mut nodes = vec![name.move_to(Point::new(0.0, name_y))];
        self.shown = 0;
        if let Some(mut more) = overflow_node {
            for (chip, chip_tree) in self.chips.iter_mut().zip(chip_trees) {
                let node = chip
                    .as_widget_mut()
                    .layout(chip_tree, renderer, &layout::Limits::NONE);
                let end = x + GAP + node.size().width;
                let remaining = count - self.shown - 1;
                let next = (remaining > 0).then(|| {
                    let mut widget = overflow(remaining);
                    let mut state = Tree::new(&widget);
                    let layout =
                        widget
                            .as_widget_mut()
                            .layout(&mut state, renderer, &layout::Limits::NONE);
                    (widget, state, layout)
                });
                if end
                    + next
                        .as_ref()
                        .map_or(0.0, |(_, _, node)| GAP + node.size().width)
                    > size.width
                {
                    break;
                }
                let y = center(&node);
                nodes.push(node.move_to(Point::new(x + GAP, y)));
                x = end;
                self.shown += 1;
                if let Some((widget, state, node)) = next {
                    self.overflow = widget;
                    *overflow_tree = state;
                    more = node;
                }
            }
            if self.shown < count {
                let y = center(&more);
                nodes.push(more.move_to(Point::new(x + GAP, y)));
            }
        }
        layout::Node::with_children(size, nodes)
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
        use renderer::Renderer as _;

        let mut children = layout.children();
        if let Some(name) = children.next()
            && let Some(clip) = name.bounds().intersection(viewport)
        {
            renderer.with_layer(clip, |renderer| {
                self.name.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    name,
                    cursor,
                    &clip,
                );
            });
        }
        for ((child, chip), state) in children
            .by_ref()
            .take(self.shown)
            .zip(&self.chips)
            .zip(&tree.children[1..])
        {
            chip.as_widget()
                .draw(state, renderer, theme, style, child, cursor, viewport);
        }
        if let Some(overflow) = children.next() {
            self.overflow.as_widget().draw(
                tree.children.last().unwrap(),
                renderer,
                theme,
                style,
                overflow,
                cursor,
                viewport,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use iced::advanced::renderer::Headless;
    use iced::widget::{text, text::Wrapping};

    use super::*;

    #[test]
    fn tree_labels_fit_at_full_width_and_show_overflow_at_narrow_width() {
        let renderer = iced::futures::executor::block_on(Renderer::new(
            iced::Font::DEFAULT,
            iced::Pixels(14.0),
            Some("tiny-skia"),
        ))
        .unwrap();
        let labels = [
            tags::chip("a short tag", None),
            tags::chip("a long tag to collapse", None),
        ];
        let mut labels = Labels::new(
            text("a long project name").wrapping(Wrapping::None),
            labels.into(),
        );
        let mut tree = Tree::new(&labels as &dyn Widget<Message, Theme, Renderer>);
        let limits = |width| layout::Limits::new(Size::ZERO, Size::new(width, 28.0));
        let wide = labels.layout(&mut tree, &renderer, &limits(400.0));
        assert_eq!(labels.shown, 2);
        assert_eq!(wide.children().len(), 3);
        let narrow = labels.layout(&mut tree, &renderer, &limits(70.0));
        assert_eq!(labels.shown, 0);
        assert_eq!(narrow.children().len(), 2);
        assert!(
            narrow
                .children()
                .iter()
                .all(|node| node.bounds().x + node.size().width <= 70.0)
        );
    }
}
