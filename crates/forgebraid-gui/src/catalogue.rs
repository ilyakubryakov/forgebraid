use std::borrow::Cow;
use std::fmt;
use std::path::Path;

use forgebraid_core::Project;
use forgebraid_core::agents::Agent;
use forgebraid_core::discovery::Marker;
use forgebraid_core::git::Status;
use forgebraid_core::remote::Ownership;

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Group,
    Name,
}

impl Sort {
    pub const ALL: [Self; 2] = [Self::Group, Self::Name];
}

impl fmt::Display for Sort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Group => "Group",
            Self::Name => "Name",
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub enum GitFilter {
    Dirty,
    AheadOrBehind,
    NoUpstream,
}

impl GitFilter {
    pub const ALL: [Self; 3] = [Self::Dirty, Self::AheadOrBehind, Self::NoUpstream];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dirty => "Dirty tree",
            Self::AheadOrBehind => "Ahead or behind",
            Self::NoUpstream => "No upstream",
        }
    }

    pub fn matches(self, status: &Status) -> bool {
        match self {
            Self::Dirty => !status.changes.is_clean(),
            Self::AheadOrBehind => status.ahead.unwrap_or(0) > 0 || status.behind.unwrap_or(0) > 0,
            Self::NoUpstream => status.branch.is_some() && status.upstream.is_none(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Filters {
    pub search: String,
    pub kind: ProjectKind,
    pub dirty: bool,
    pub ahead_or_behind: bool,
    pub no_upstream: bool,
    pub agents: Vec<Agent>,
}

impl Filters {
    pub fn git_mut(&mut self, filter: GitFilter) -> &mut bool {
        match filter {
            GitFilter::Dirty => &mut self.dirty,
            GitFilter::AheadOrBehind => &mut self.ahead_or_behind,
            GitFilter::NoUpstream => &mut self.no_upstream,
        }
    }

    pub fn git(&self, filter: GitFilter) -> bool {
        match filter {
            GitFilter::Dirty => self.dirty,
            GitFilter::AheadOrBehind => self.ahead_or_behind,
            GitFilter::NoUpstream => self.no_upstream,
        }
    }

    pub fn is_active(&self) -> bool {
        !self.search.trim().is_empty()
            || self.kind != ProjectKind::All
            || GitFilter::ALL.into_iter().any(|filter| self.git(filter))
            || !self.agents.is_empty()
    }

    fn matches(&self, project: &Project, terms: &[&str]) -> bool {
        (self.kind == ProjectKind::All || self.kind == ProjectKind::of(project))
            && self
                .agents
                .iter()
                .all(|agent| project.agents.iter().any(|setup| setup.agent == *agent))
            && GitFilter::ALL.into_iter().all(|filter| {
                !self.git(filter)
                    || project
                        .git
                        .as_ref()
                        .and_then(|git| git.status.as_ref())
                        .is_some_and(|status| filter.matches(status))
            })
            && matches_search(project, terms)
    }
}

pub fn matching_indices(projects: &[Project], filters: &Filters, sort: Sort) -> Vec<usize> {
    let query = filters.search.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut matches: Vec<_> = projects
        .iter()
        .enumerate()
        .filter(|(_, project)| filters.matches(project, &terms))
        .map(|(index, project)| {
            let group = match sort {
                Sort::Group => project.group.as_deref(),
                Sort::Name => None,
            }
            .map(|path| (path.to_string_lossy().to_lowercase(), path));
            (
                index,
                group,
                name(project).to_lowercase(),
                &project.relative,
            )
        })
        .collect();

    matches.sort_unstable_by(|left, right| {
        (&left.1, &left.2, left.3).cmp(&(&right.1, &right.2, right.3))
    });

    matches.into_iter().map(|(index, ..)| index).collect()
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
            assert_eq!(
                matching_indices(&projects, &filters, Sort::Group),
                [0],
                "{query}"
            );
        }
        for query in ["tools unknown", "abc123", "token=hidden"] {
            let filters = Filters {
                search: query.into(),
                ..Filters::default()
            };
            assert!(
                matching_indices(&projects, &filters, Sort::Group).is_empty(),
                "{query}"
            );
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
            (ProjectKind::All, vec![1, 0, 3, 2]),
            (ProjectKind::Work, vec![0]),
            (ProjectKind::NoGit, vec![1]),
            (ProjectKind::Personal, vec![2]),
            (ProjectKind::Local, vec![3]),
        ] {
            let filters = Filters {
                kind,
                ..Filters::default()
            };
            assert_eq!(matching_indices(&projects, &filters, Sort::Group), indices);
        }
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
        assert_eq!(
            matching_indices(&projects, &filters, Sort::Group),
            [5, 0, 1]
        );
        filters.dirty = true;
        assert_eq!(matching_indices(&projects, &filters, Sort::Group), [0, 1]);
        filters.agents = vec![Agent::ClaudeCode, Agent::Codex];
        assert_eq!(matching_indices(&projects, &filters, Sort::Group), [0]);
        filters = Filters {
            no_upstream: true,
            ..Filters::default()
        };
        assert_eq!(matching_indices(&projects, &filters, Sort::Group), [2]);
        filters.agents = vec![Agent::Antigravity];
        assert_eq!(matching_indices(&projects, &filters, Sort::Group), [2]);
    }

    #[test]
    fn sorts_groups_and_names_with_deterministic_ties() {
        let dir = tempfile::tempdir().unwrap();
        let projects = [
            project(dir.path(), "b/Alpha", Some("b")),
            project(dir.path(), "a/Zeta", Some("a")),
            project(dir.path(), "a/alpha", Some("a")),
            project(dir.path(), "zulu", None),
            project(dir.path(), "Nested/Branched", None),
            project(dir.path(), "A/gnu", Some("A")),
        ];
        let filters = Filters::default();
        assert_eq!(
            matching_indices(&projects, &filters, Sort::Group),
            [4, 3, 5, 2, 1, 0]
        );
        assert_eq!(
            matching_indices(&projects, &filters, Sort::Name),
            [2, 0, 4, 5, 1, 3]
        );
    }
}
