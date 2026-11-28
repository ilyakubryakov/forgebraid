use iced::widget::{Svg, svg};
use iced::{Color, Theme};

macro_rules! embedded_icons {
    ($($name:ident => $file:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(super) enum Icon {
            $($name),+
        }

        impl Icon {
            pub(super) fn draw(self, size: u32, color: impl Fn(&Theme) -> Color + 'static) -> Svg<'static> {
                let handle = match self {
                    $(Self::$name => {
                        static HANDLE: std::sync::LazyLock<svg::Handle> =
                            std::sync::LazyLock::new(|| svg::Handle::from_memory(
                                include_bytes!(concat!("../../assets/icons/", $file, ".svg")).as_slice()
                            ));
                        HANDLE.clone()
                    }),+
                };
                svg(handle).width(size).height(size).style(move |theme, _| svg::Style {
                    color: Some(color(theme)),
                })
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
