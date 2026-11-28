use std::path::Path;

use forgebraid_core::discovery::{Catalogue, Group, Project};
use forgebraid_core::tree::{Node, NodeKind, tree, tree_of};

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

fn names(nodes: &[Node]) -> Vec<&str> {
    nodes.iter().map(|node| node.name.as_str()).collect()
}

#[test]
fn deep_nesting_makes_one_folder_per_level() {
    let catalogue = catalogue(&["a/b/c/d/e/f/g/leaf", "a/b/side"], &[]);
    let nodes = tree(&catalogue);
    assert_eq!(names(&nodes), ["a"]);
    let mut node = &nodes[0];
    let mut expected = String::from("a");
    for name in ["b", "c", "d", "e", "f", "g", "leaf"] {
        assert_eq!(node.relative, Path::new(&expected));
        if name == "c" {
            assert_eq!(node.projects, 2);
        }
        node = node
            .children
            .iter()
            .find(|child| child.name == name)
            .unwrap();
        expected = format!("{expected}/{name}");
    }
    assert_eq!(node.kind, NodeKind::Project(0));
    assert_eq!(node.projects, 1);
    assert!(node.children.is_empty());
    assert_eq!(nodes[0].projects, 2);
}

#[test]
fn a_project_at_a_group_path_stays_a_project() {
    let catalogue = catalogue(&["work", "work/api"], &["work"]);
    let nodes = tree(&catalogue);
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].kind, NodeKind::Project(0));
    assert_eq!(nodes[0].projects, 2);
    assert_eq!(nodes[0].children[0].kind, NodeKind::Project(1));
}

#[test]
fn nested_groups_are_marked() {
    let catalogue = catalogue(&["org/team/api", "org/solo"], &["org", "org/team"]);
    let nodes = tree(&catalogue);
    assert_eq!(nodes[0].kind, NodeKind::Group(0));
    assert_eq!(names(&nodes[0].children), ["solo", "team"]);
    assert_eq!(nodes[0].children[1].kind, NodeKind::Group(1));
}

#[test]
fn names_that_differ_only_in_case_stay_apart_in_a_stable_order() {
    let catalogue = catalogue(&["alpha", "beta", "Alpha", "ALPHA2", "Жук", "жаба"], &[]);
    let nodes = tree(&catalogue);
    assert_eq!(
        names(&nodes),
        ["Alpha", "alpha", "ALPHA2", "beta", "жаба", "Жук"]
    );
    assert_eq!(nodes[0].kind, NodeKind::Project(2));
    assert_eq!(nodes[1].kind, NodeKind::Project(0));
}

#[test]
fn filtering_out_a_parent_project_keeps_it_as_a_folder() {
    let catalogue = catalogue(&["work/api", "work/api/plugin", "work/web"], &["work"]);
    let nodes = tree_of(&catalogue, |project| project.relative.ends_with("plugin"));
    assert_eq!(nodes[0].kind, NodeKind::Group(0));
    assert_eq!(nodes[0].projects, 1);
    assert_eq!(names(&nodes[0].children), ["api"]);
    let api = &nodes[0].children[0];
    assert_eq!(api.kind, NodeKind::Folder);
    assert_eq!(api.projects, 1);
    assert_eq!(api.children[0].kind, NodeKind::Project(1));
}

#[test]
fn an_empty_catalogue_is_an_empty_tree() {
    assert!(tree(&catalogue(&[], &["lonely"])).is_empty());
}

#[test]
fn json_tags_the_node_kind() {
    let catalogue = catalogue(&["g/p", "f/q"], &["g"]);
    let value = serde_json::to_value(tree(&catalogue)).unwrap();
    assert_eq!(value[0]["name"], "f");
    assert_eq!(value[0]["kind"], serde_json::json!({"type": "folder"}));
    assert_eq!(
        value[1]["kind"],
        serde_json::json!({"type": "group", "index": 0})
    );
    assert_eq!(
        value[1]["children"][0]["kind"],
        serde_json::json!({"type": "project", "index": 0})
    );
    assert_eq!(
        value[1]["children"][0]["relative"],
        std::path::Path::new("g").join("p").to_str().unwrap()
    );
    assert_eq!(value[1]["projects"], 1);
}
