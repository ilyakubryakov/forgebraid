use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

use forgebraid_core::Project;
use forgebraid_core::agents::Agent;
use forgebraid_core::discovery::Marker;
use forgebraid_core::git::Status;
use forgebraid_core::remote::{Ownership, RemoteLocation};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProjectKind {
    #[default]
    All,
    Personal,
    Work,
    Local,
    NoGit,
}

impl ProjectKind {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Personal,
        Self::Work,
        Self::Local,
        Self::NoGit,
    ];

    pub fn of(project: &Project) -> Self {
        if project.git.as_ref().is_some_and(|git| !git.remotes_known) {
            return Self::Work;
        }
        match project.ownership {
            Some(Ownership::Personal) => Self::Personal,
            Some(Ownership::Work) => Self::Work,
            Some(Ownership::Local) => Self::Local,
            None if project.git.is_some() || project.markers.contains(&Marker::Git) => Self::Work,
            None => Self::NoGit,
        }
    }
}

impl fmt::Display for ProjectKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::All => "All projects",
            Self::Personal => "Personal",
            Self::Work => "Work",
            Self::Local => "Local",
            Self::NoGit => "No Git",
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub enum GitFilter {
    Dirty,
    AheadOrBehind,
    NoUpstream,
    UpstreamGone,
}

impl GitFilter {
    pub const ALL: [Self; 4] = [
        Self::Dirty,
        Self::AheadOrBehind,
        Self::NoUpstream,
        Self::UpstreamGone,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dirty => "Dirty tree",
            Self::AheadOrBehind => "Ahead or behind",
            Self::NoUpstream => "No upstream",
            Self::UpstreamGone => "Upstream gone",
        }
    }

    pub fn matches(self, status: &Status) -> bool {
        match self {
            Self::Dirty => !status.changes.is_clean(),
            Self::AheadOrBehind => status.ahead.unwrap_or(0) > 0 || status.behind.unwrap_or(0) > 0,
            Self::NoUpstream => status.branch.is_some() && status.upstream.is_none(),
            Self::UpstreamGone => status.upstream_gone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum GroupFilter {
    #[default]
    All,
    Ungrouped,
    Group(PathBuf),
}

impl GroupFilter {
    fn of(group: Option<&Path>) -> Self {
        group.map_or(Self::Ungrouped, |path| Self::Group(path.to_owned()))
    }
}

impl fmt::Display for GroupFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => f.write_str("All groups"),
            Self::Ungrouped => f.write_str("Ungrouped"),
            Self::Group(path) => write!(f, "{}", path.display()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum HostingFilter {
    #[default]
    All,
    Host(String),
}

impl fmt::Display for HostingFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => f.write_str("All hosts"),
            Self::Host(host) => f.write_str(host),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum Collection {
    #[default]
    All,
    Favorites,
    Recent,
    Attention,
    Active,
}

impl Collection {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Favorites,
        Self::Recent,
        Self::Attention,
        Self::Active,
    ];
}

impl fmt::Display for Collection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::All => "All projects",
            Self::Favorites => "Favorites",
            Self::Recent => "Recent",
            Self::Attention => "Needs attention",
            Self::Active => "Active agents",
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GitSignal {
    Conflicts(u32),
    Incomplete,
    UpstreamGone,
    NoUpstream,
    Dirty,
    Ahead(u32),
    Behind(u32),
}

impl fmt::Display for GitSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflicts(count) => write!(f, "Conflicts: {count}"),
            Self::Incomplete => f.write_str("Incomplete Git status"),
            Self::UpstreamGone => f.write_str("Upstream gone"),
            Self::NoUpstream => f.write_str("No upstream"),
            Self::Dirty => f.write_str("Uncommitted changes"),
            Self::Ahead(count) => write!(f, "Ahead {count}"),
            Self::Behind(count) => write!(f, "Behind {count}"),
        }
    }
}

pub fn git_signals(project: &Project) -> impl Iterator<Item = GitSignal> {
    let git = project.git.as_ref();
    let status = git.and_then(|state| state.status.as_ref());
    let errors = git.is_some_and(|state| {
        !state.errors.is_empty() || !state.remotes_known || state.status.is_none()
    });
    let count = status.map_or(0, |status| status.changes.conflicted);
    [
        (count > 0).then_some(GitSignal::Conflicts(count)),
        errors.then_some(GitSignal::Incomplete),
        status
            .is_some_and(Status::upstream_gone)
            .then_some(GitSignal::UpstreamGone),
        (git.is_some_and(|state| !state.remotes.is_empty())
            && status.is_some_and(|state| GitFilter::NoUpstream.matches(state)))
        .then_some(GitSignal::NoUpstream),
        status
            .is_some_and(|state| !state.changes.is_clean() && count == 0)
            .then_some(GitSignal::Dirty),
        status
            .and_then(|s| s.ahead)
            .filter(|&n| n > 0)
            .map(GitSignal::Ahead),
        status
            .and_then(|s| s.behind)
            .filter(|&n| n > 0)
            .map(GitSignal::Behind),
    ]
    .into_iter()
    .flatten()
}

#[derive(Debug, Default)]
pub struct Filters {
    pub collection: Collection,
    pub search: String,
    pub kind: ProjectKind,
    pub group: GroupFilter,
    pub hosting: HostingFilter,
    pub dirty: bool,
    pub ahead_or_behind: bool,
    pub no_upstream: bool,
    pub upstream_gone: bool,
    pub agents: Vec<Agent>,
    pub no_agents: bool,
    pub tags: BTreeSet<String>,
}

impl Filters {
    pub fn git_mut(&mut self, filter: GitFilter) -> &mut bool {
        match filter {
            GitFilter::Dirty => &mut self.dirty,
            GitFilter::AheadOrBehind => &mut self.ahead_or_behind,
            GitFilter::NoUpstream => &mut self.no_upstream,
            GitFilter::UpstreamGone => &mut self.upstream_gone,
        }
    }

    pub fn git(&self, filter: GitFilter) -> bool {
        match filter {
            GitFilter::Dirty => self.dirty,
            GitFilter::AheadOrBehind => self.ahead_or_behind,
            GitFilter::NoUpstream => self.no_upstream,
            GitFilter::UpstreamGone => self.upstream_gone,
        }
    }

    pub fn is_active(&self) -> bool {
        self.collection != Collection::All || !self.search.trim().is_empty() || self.has_options()
    }

    pub fn has_options(&self) -> bool {
        self.kind != ProjectKind::All
            || self.group != GroupFilter::All
            || self.hosting != HostingFilter::All
            || GitFilter::ALL.into_iter().any(|filter| self.git(filter))
            || !self.agents.is_empty()
            || self.no_agents
            || !self.tags.is_empty()
    }

    fn matches(&self, project: &Project, group: Option<&Path>, terms: &[&str]) -> bool {
        let status = project.git.as_ref().and_then(|git| git.status.as_ref());
        (self.kind == ProjectKind::All || self.kind == ProjectKind::of(project))
            && match &self.group {
                GroupFilter::All => true,
                GroupFilter::Ungrouped => group.is_none(),
                GroupFilter::Group(path) => group == Some(path),
            }
            && match &self.hosting {
                HostingFilter::All => true,
                HostingFilter::Host(host) => hosts(project).any(|item| item == host),
            }
            && self
                .agents
                .iter()
                .all(|agent| project.agents.iter().any(|setup| setup.agent == *agent))
            && [GitFilter::Dirty, GitFilter::AheadOrBehind]
                .into_iter()
                .all(|filter| {
                    !self.git(filter) || status.is_some_and(|status| filter.matches(status))
                })
            && (!self.no_upstream && !self.upstream_gone
                || status.is_some_and(|status| {
                    self.no_upstream && GitFilter::NoUpstream.matches(status)
                        || self.upstream_gone && GitFilter::UpstreamGone.matches(status)
                }))
            && matches_search(project, terms)
    }
}

pub struct Placement {
    pub group: Option<PathBuf>,
}

pub fn placements(projects: &[Project]) -> Vec<Placement> {
    let by_relative: HashMap<_, _> = projects
        .iter()
        .map(|project| (project.relative.as_path(), project))
        .collect();
    projects
        .iter()
        .map(|project| {
            let mut child = project;
            while let Some(parent) = child
                .nested_in
                .as_deref()
                .and_then(|relative| by_relative.get(relative).copied())
                .filter(|parent| {
                    child.relative != parent.relative
                        && child.relative.starts_with(&parent.relative)
                })
            {
                child = parent;
            }
            Placement {
                group: child.group.clone(),
            }
        })
        .collect()
}

fn hosts(project: &Project) -> impl Iterator<Item = &str> {
    project
        .git
        .iter()
        .flat_map(|git| &git.remotes)
        .flat_map(|remote| remote.locations())
        .filter_map(|location| match location {
            RemoteLocation::Hosted { host, .. } => Some(host.as_str()),
            _ => None,
        })
}

pub fn group_options(placements: &[Placement]) -> Vec<GroupFilter> {
    std::iter::once(GroupFilter::All)
        .chain(
            placements
                .iter()
                .map(|placement| GroupFilter::of(placement.group.as_deref())),
        )
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub fn hosting_options(projects: &[Project]) -> Vec<HostingFilter> {
    std::iter::once(HostingFilter::All)
        .chain(
            projects
                .iter()
                .flat_map(hosts)
                .map(|host| HostingFilter::Host(host.to_owned())),
        )
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub fn matching_indices(
    projects: &[Project],
    placements: &[Placement],
    filters: &Filters,
) -> Vec<usize> {
    let query = filters.search.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    projects
        .iter()
        .enumerate()
        .filter_map(|(index, project)| {
            filters
                .matches(project, placements[index].group.as_deref(), &terms)
                .then_some(index)
        })
        .collect()
}

fn matches_search(project: &Project, terms: &[&str]) -> bool {
    if terms.is_empty() {
        return true;
    }

    let path = project.path.to_string_lossy().to_lowercase();
    let relative = project.relative.to_string_lossy().to_lowercase();
    let name = name(project).to_lowercase();
    let remotes: Vec<_> = project
        .git
        .iter()
        .flat_map(|git| &git.remotes)
        .flat_map(|remote| {
            std::iter::once(remote.name.to_lowercase()).chain(
                std::iter::once(&remote.url)
                    .chain(&remote.push_urls)
                    .map(|url| remote_address(url).to_lowercase()),
            )
        })
        .collect();
    terms.iter().all(|term| {
        name.contains(term)
            || path.contains(term)
            || relative.contains(term)
            || remotes.iter().any(|remote| remote.contains(term))
    })
}

pub fn name(project: &Project) -> Cow<'_, str> {
    project
        .relative
        .file_name()
        .unwrap_or(project.relative.as_os_str())
        .to_string_lossy()
}

pub fn remote_address(url: &str) -> String {
    let url = url.trim();
    if let Some((scheme, rest)) = url.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return url.to_owned();
        }
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap_or_default();
        return if path.is_empty() {
            format!("{scheme}://{host}")
        } else {
            format!("{scheme}://{host}/{path}")
        };
    }
    url.to_owned()
}

pub fn group_label(group: Option<&Path>) -> String {
    group.map_or_else(
        || String::from("Ungrouped"),
        |path| path.display().to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use forgebraid_core::agents::AgentSetup;
    use forgebraid_core::git::{Changes, CheckoutKind, GitState, Remote};
    use forgebraid_core::remote::RemoteLocation;

    fn matching_indices(projects: &[Project], filters: &Filters) -> Vec<usize> {
        super::matching_indices(projects, &placements(projects), filters)
    }

    fn project(root: &Path, relative: &str, group: Option<&str>) -> Project {
        Project {
            path: root.join(relative),
            relative: relative.into(),
            group: group.map(Into::into),
            nested_in: None,
            markers: Vec::new(),
            agents: Vec::new(),
            git: None,
            ownership: None,
        }
    }

    fn with_git(mut project: Project, ownership: Ownership, status: Option<Status>) -> Project {
        project.markers.push(Marker::Git);
        project.ownership = Some(ownership);
        project.git = Some(GitState {
            checkout: CheckoutKind::Repository,
            status,
            remotes: Vec::new(),
            remotes_known: true,
            errors: Vec::new(),
        });
        project
    }

    #[test]
    fn tree_and_attention_filter_prioritize_conflicts_and_keep_sync_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = with_git(
            project(dir.path(), "app", None),
            Ownership::Local,
            Some(Status::default()),
        );
        assert!(git_signals(&app).next().is_none());
        let status = app.git.as_mut().unwrap().status.as_mut().unwrap();
        status.ahead = Some(3);
        status.behind = Some(2);
        status.changes.conflicted = 2;
        assert_eq!(
            git_signals(&app).collect::<Vec<_>>(),
            [
                GitSignal::Conflicts(2),
                GitSignal::Ahead(3),
                GitSignal::Behind(2)
            ]
        );
        app.git.as_mut().unwrap().status = None;
        assert_eq!(git_signals(&app).next(), Some(GitSignal::Incomplete));
    }

    #[test]
    fn searches_name_path_and_any_remote_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Projects Space");
        let mut forge = with_git(
            project(&root, "Tools/Écho", Some("Tools")),
            Ownership::Work,
            None,
        );
        forge.git.as_mut().unwrap().remotes = [
            ("origin", "git@code.example:team/echo.git"),
            (
                "mirror",
                "https://account:abc123@backup.example:8443/team/echo.git?token=hidden",
            ),
        ]
        .into_iter()
        .map(|(name, url)| Remote {
            name: name.into(),
            url: url.into(),
            location: RemoteLocation::parse(url),
            push_urls: vec!["ssh://git@destination.example/team/echo.git".into()],
            push_locations: vec![RemoteLocation::parse(
                "ssh://git@destination.example/team/echo.git",
            )],
        })
        .collect();
        let projects = [forge, project(&root, "tools/second", Some("tools"))];

        for query in [
            "ÉCHO",
            "projects space tools/écho",
            "  MIRROR  backup.example:8443  ",
            "Écho CODE.EXAMPLE",
            "destination.example",
        ] {
            let filters = Filters {
                search: query.into(),
                ..Filters::default()
            };
            assert_eq!(matching_indices(&projects, &filters), [0], "{query}");
        }
        for query in ["tools unknown", "abc123", "token=hidden"] {
            let filters = Filters {
                search: query.into(),
                ..Filters::default()
            };
            assert!(matching_indices(&projects, &filters).is_empty(), "{query}");
        }
    }

    #[test]
    fn distinguishes_project_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let projects = [
            with_git(project(dir.path(), "office", None), Ownership::Work, None),
            project(dir.path(), "notes", None),
            with_git(
                project(dir.path(), "studio", None),
                Ownership::Personal,
                None,
            ),
            with_git(project(dir.path(), "sandbox", None), Ownership::Local, None),
        ];

        for (kind, indices) in [
            (ProjectKind::All, vec![0, 1, 2, 3]),
            (ProjectKind::Work, vec![0]),
            (ProjectKind::NoGit, vec![1]),
            (ProjectKind::Personal, vec![2]),
            (ProjectKind::Local, vec![3]),
        ] {
            let filters = Filters {
                kind,
                ..Filters::default()
            };
            assert_eq!(matching_indices(&projects, &filters), indices);
        }
    }

    #[test]
    fn git_with_missing_ownership_or_unknown_remotes_is_work() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name| with_git(project(dir.path(), name, None), Ownership::Local, None);
        let mut missing = make("missing-ownership");
        missing.ownership = None;
        let mut unknown = make("unknown-remotes");
        unknown.git.as_mut().unwrap().remotes_known = false;
        let projects = [missing, unknown, make("known-local")];
        let filters = Filters {
            kind: ProjectKind::Work,
            ..Filters::default()
        };
        assert_eq!(ProjectKind::of(&projects[0]), ProjectKind::Work);
        assert_eq!(ProjectKind::of(&projects[1]), ProjectKind::Work);
        assert_eq!(matching_indices(&projects, &filters), [0, 1]);
    }

    #[test]
    fn combines_git_and_agent_filters() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name, status, agents: &[Agent]| {
            let mut project = with_git(project(dir.path(), name, None), Ownership::Work, status);
            project.agents = agents
                .iter()
                .map(|&agent| AgentSetup {
                    agent,
                    files: Vec::new(),
                })
                .collect();
            project
        };
        let changed = Status {
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            ahead: Some(0),
            behind: Some(2),
            changes: Changes {
                untracked: 1,
                ..Changes::default()
            },
            ..Status::default()
        };
        let projects = [
            make(
                "alpha",
                Some(changed.clone()),
                &[Agent::ClaudeCode, Agent::Codex],
            ),
            make("beta", Some(changed), &[Agent::Codex]),
            make(
                "gamma",
                Some(Status {
                    branch: Some("topic".into()),
                    ..Status::default()
                }),
                &[Agent::Antigravity],
            ),
            make("detached", Some(Status::default()), &[]),
            make("error", None, &[]),
            make(
                "ahead",
                Some(Status {
                    branch: Some("main".into()),
                    upstream: Some("origin/main".into()),
                    ahead: Some(1),
                    ..Status::default()
                }),
                &[],
            ),
            make(
                "unborn",
                Some(Status {
                    branch: Some("new".into()),
                    head: Some("abc".into()),
                    upstream: Some("base".into()),
                    ..Status::default()
                }),
                &[],
            ),
        ];

        let mut filters = Filters {
            kind: ProjectKind::Work,
            ahead_or_behind: true,
            ..Filters::default()
        };
        assert_eq!(matching_indices(&projects, &filters), [0, 1, 5]);
        filters.dirty = true;
        assert_eq!(matching_indices(&projects, &filters), [0, 1]);
        filters.agents = vec![Agent::ClaudeCode, Agent::Codex];
        assert_eq!(matching_indices(&projects, &filters), [0]);
        filters = Filters {
            no_upstream: true,
            ..Filters::default()
        };
        assert_eq!(matching_indices(&projects, &filters), [2]);
        filters.agents = vec![Agent::Antigravity];
        assert_eq!(matching_indices(&projects, &filters), [2]);
        filters.agents.clear();
        filters.no_upstream = false;
        filters.upstream_gone = true;
        assert_eq!(matching_indices(&projects, &filters), [6]);
        filters.no_upstream = true;
        assert_eq!(matching_indices(&projects, &filters), [2, 6]);
    }

    #[test]
    fn groups_and_filters_nested_projects_by_the_top_level_parent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut child = project(root, "tools/beta/nested/zebra", None);
        child.nested_in = Some("tools/beta".into());
        let mut grandchild = project(root, "tools/beta/nested/zebra/alpha", None);
        grandchild.nested_in = Some("tools/beta/nested/zebra".into());
        let projects = [
            project(root, "tools/delta", Some("tools")),
            child,
            grandchild,
            project(root, "tools/beta", Some("tools")),
            project(root, "ungrouped", None),
        ];
        let placements = placements(&projects);
        assert_eq!(placements[1].group.as_deref(), Some(Path::new("tools")));
        assert_eq!(placements[2].group.as_deref(), Some(Path::new("tools")));
        assert_eq!(
            group_options(&placements),
            [
                GroupFilter::All,
                GroupFilter::Ungrouped,
                GroupFilter::Group("tools".into())
            ]
        );
        let mut filters = Filters {
            group: GroupFilter::Group("tools".into()),
            ..Filters::default()
        };
        assert_eq!(matching_indices(&projects, &filters), [0, 1, 2, 3]);
        filters.search = "zebra".into();
        assert_eq!(matching_indices(&projects, &filters), [1, 2]);
    }

    #[test]
    fn hosting_filter_includes_push_hosts_and_excludes_local_paths() {
        let dir = tempfile::tempdir().unwrap();
        let mut forge = with_git(project(dir.path(), "forge", None), Ownership::Work, None);
        let url = "ssh://git@forge.example/team/project";
        let push_url = "git@mirror.example:team/project";
        forge.git.as_mut().unwrap().remotes.push(Remote {
            name: "origin".into(),
            url: url.into(),
            location: RemoteLocation::parse(url),
            push_urls: vec![push_url.into(), "../local".into()],
            push_locations: vec![
                RemoteLocation::parse(push_url),
                RemoteLocation::parse("../local"),
            ],
        });
        let projects = [forge, project(dir.path(), "notes", None)];
        assert_eq!(
            hosting_options(&projects),
            [
                HostingFilter::All,
                HostingFilter::Host("forge.example".into()),
                HostingFilter::Host("mirror.example".into())
            ]
        );
        let filters = Filters {
            hosting: HostingFilter::Host("mirror.example".into()),
            ..Filters::default()
        };
        assert_eq!(matching_indices(&projects, &filters), [0]);
    }
}
