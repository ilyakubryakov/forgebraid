use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::discovery::{Catalogue, Project};
use crate::lossy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "index", rename_all = "snake_case")]
pub enum NodeKind {
    Folder,
    /// Index into `Catalogue::groups`.
    Group(usize),
    /// Index into `Catalogue::projects`.
    Project(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Node {
    pub name: String,
    #[serde(serialize_with = "lossy::path")]
    pub relative: PathBuf,
    pub kind: NodeKind,
    /// Projects in this subtree, the node itself included.
    pub projects: usize,
    pub children: Vec<Node>,
}

/// The catalogue as a folder tree under the projects root. Folders between the root
/// and a project become `Folder` nodes, a project inside another project is its
/// child, and children are sorted by name ignoring case.
pub fn tree(catalogue: &Catalogue) -> Vec<Node> {
    tree_of(catalogue, |_| true)
}

/// Like [`tree`], but only with the projects `keep` accepts and the folders that
/// lead to them.
pub fn tree_of(catalogue: &Catalogue, keep: impl Fn(&Project) -> bool) -> Vec<Node> {
    let mut root = Builder::default();
    for (index, project) in catalogue.projects.iter().enumerate() {
        if keep(project) {
            root.insert(&project.relative, NodeKind::Project(index));
        }
    }
    let groups: BTreeMap<&Path, usize> = catalogue
        .groups
        .iter()
        .enumerate()
        .map(|(index, group)| (group.relative.as_path(), index))
        .collect();
    root.finish(Path::new(""), &groups)
}

#[derive(Default)]
struct Builder {
    project: Option<usize>,
    children: BTreeMap<OsString, Builder>,
}

impl Builder {
    fn insert(&mut self, relative: &Path, kind: NodeKind) {
        let mut node = self;
        for component in relative.components() {
            node = node
                .children
                .entry(component.as_os_str().to_owned())
                .or_default();
        }
        if let NodeKind::Project(index) = kind {
            node.project = Some(index);
        }
    }

    fn finish(self, relative: &Path, groups: &BTreeMap<&Path, usize>) -> Vec<Node> {
        let mut nodes: Vec<Node> = self
            .children
            .into_iter()
            .map(|(os_name, child)| {
                let relative = relative.join(&os_name);
                let name = os_name.to_string_lossy().into_owned();
                let kind = match (child.project, groups.get(relative.as_path())) {
                    (Some(index), _) => NodeKind::Project(index),
                    (None, Some(index)) => NodeKind::Group(*index),
                    (None, None) => NodeKind::Folder,
                };
                let own = usize::from(child.project.is_some());
                let children = child.finish(&relative, groups);
                Node {
                    projects: own + children.iter().map(|node| node.projects).sum::<usize>(),
                    name,
                    relative,
                    kind,
                    children,
                }
            })
            .collect();
        nodes.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.relative.cmp(&b.relative))
        });
        nodes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::Group;

    fn project(relative: &str) -> Project {
        Project {
            path: Path::new("/r").join(relative),
            relative: relative.into(),
            group: None,
            nested_in: None,
            markers: vec![],
            agents: vec![],
            git: None,
            ownership: None,
        }
    }

    fn catalogue(projects: &[&str], groups: &[&str]) -> Catalogue {
        Catalogue {
            root: "/r".into(),
            projects: projects.iter().map(|relative| project(relative)).collect(),
            groups: groups
                .iter()
                .map(|relative| Group {
                    relative: relative.into(),
                    agents: vec![],
                })
                .collect(),
            unreadable: vec![],
            skipped_symlinks: vec![],
        }
    }

    #[test]
    fn builds_folders_groups_and_nested_projects() {
        let catalogue = catalogue(
            &[
                "work/b-api",
                "work/A-web",
                "solo",
                "work/b-api/plugin",
                "deep/x/y",
            ],
            &["work"],
        );
        let nodes = tree(&catalogue);
        let names: Vec<_> = nodes.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["deep", "solo", "work"]);
        let work = &nodes[2];
        assert_eq!(work.kind, NodeKind::Group(0));
        assert_eq!(work.projects, 3);
        assert_eq!(work.children[0].name, "A-web");
        let api = &work.children[1];
        assert_eq!(api.kind, NodeKind::Project(0));
        assert_eq!(api.projects, 2);
        assert_eq!(api.children[0].relative, Path::new("work/b-api/plugin"));
        assert_eq!(nodes[0].kind, NodeKind::Folder);
        assert_eq!(nodes[0].children[0].kind, NodeKind::Folder);
        assert_eq!(nodes[0].children[0].children[0].kind, NodeKind::Project(4));
    }

    #[test]
    fn filtering_keeps_only_paths_to_matches() {
        let catalogue = catalogue(&["a/one", "a/two", "b/three"], &[]);
        let nodes = tree_of(&catalogue, |project| project.relative.ends_with("two"));
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].projects, 1);
        assert_eq!(nodes[0].children.len(), 1);
        assert_eq!(nodes[0].children[0].kind, NodeKind::Project(1));
        assert!(tree_of(&catalogue, |_| false).is_empty());
    }
}
