use iced::advanced::graphics::core::svg as core_svg;
use iced::advanced::{Layout, Widget, layout, renderer, svg::Renderer as _, widget};
use iced::widget::{Svg, svg};
use iced::{Color, Element, Length, Rectangle, Renderer, Size, Theme, mouse};

use crate::app::Message;

macro_rules! embedded_icons {
    ($($name:ident => $file:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(super) enum Icon {
            $($name),+
        }

        impl Icon {
            pub(super) fn draw(self, size: u32, color: impl Fn(&Theme) -> Color + 'static) -> Svg<'static> {
                svg(self.handle()).width(size).height(size).style(move |theme, _| svg::Style {
                    color: Some(color(theme)),
                })
            }

            pub(super) fn inherited(self, size: u32) -> Element<'static, Message> {
                Element::new(InheritedIcon { handle: self.handle(), size: size as f32 })
            }

            fn handle(self) -> svg::Handle {
                match self {
                    $(Self::$name => {
                        static HANDLE: std::sync::LazyLock<svg::Handle> =
                            std::sync::LazyLock::new(|| svg::Handle::from_memory(
                                include_bytes!(concat!("../../assets/icons/", $file, ".svg")).as_slice()
                            ));
                        HANDLE.clone()
                    }),+
                }
            }
        }
    };
}

embedded_icons! {
    Settings => "settings",
    Refresh => "refresh-cw",
    New => "folder-plus",
    Adopt => "folder-input",
    Journal => "book-open",
    Build => "hammer",
    Back => "arrow-left",
    Overview => "layout-dashboard",
    Git => "git-branch",
    Agent => "bot",
    References => "link",
    Stage => "plus",
    Unstage => "minus",
    Commit => "git-commit-horizontal",
    Fetch => "cloud-download",
    Pull => "arrow-down-to-line",
    Push => "arrow-up-to-line",
    Diff => "file-diff",
    Editor => "square-pen",
    Terminal => "terminal",
    Resume => "play",
    Review => "clipboard-list",
    Move => "folder-output",
    Rollback => "undo-2",
    Verify => "circle-check",
    Save => "save",
    Close => "x",
    Remove => "trash-2",
    Copy => "copy",
    Folder => "folder",
    FolderOpen => "folder-open",
    Group => "folders",
    Project => "box",
    NestedRepo => "git-fork",
    Work => "briefcase-business",
    Dirty => "file-pen",
    Ahead => "arrow-up",
    Behind => "arrow-down",
    Conflict => "triangle-alert",
    Empty => "inbox",
    Error => "circle-alert",
    Expanded => "chevron-down",
    Collapsed => "chevron-right",
    Filters => "list-filter",
    Search => "search",
    Personal => "user-round",
    All => "list",
    RemoteGone => "unlink",
    File => "file",
    Local => "hard-drive",
    Pending => "loader-circle",
    Confirm => "check",
    Plan => "list-checks",
}

struct InheritedIcon {
    handle: svg::Handle,
    size: f32,
}

impl Widget<Message, Theme, Renderer> for InheritedIcon {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.size), Length::Fixed(self.size))
    }

    fn layout(
        &mut self,
        _: &mut widget::Tree,
        _: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.size, self.size)
    }

    fn draw(
        &self,
        _: &widget::Tree,
        renderer: &mut Renderer,
        _: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        renderer.draw_svg(
            core_svg::Svg {
                handle: self.handle.clone(),
                color: Some(style.text_color),
                rotation: iced::Radians(0.0),
                opacity: 1.0,
            },
            layout.bounds(),
            *viewport,
        );
    }
}
