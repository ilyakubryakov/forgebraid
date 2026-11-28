use std::fs;

use super::super::tests::{marked_project, task_output, test_args, test_scan};
use super::*;

fn open(root: &Path, tags_path: &Path) -> App {
    let (mut app, _) = App::new(test_args(root), None);
    test_scan(&mut app);
    app.tag_state = TagState::new(Some(tags_path.to_owned()));
    write(&mut app, TagMessage::Reload);
    app
}

fn send(app: &mut App, message: TagMessage) -> Task<Message> {
    app.update(Message::Tags(message))
}

fn write(app: &mut App, message: TagMessage) {
    let result = task_output(send(app, message));
    let _ = app.update(result);
}

fn rescan(app: &mut App) {
    let scanned = task_output(app.update(Message::Refresh));
    let tags = task_output(app.update(scanned));
    let _ = app.update(tags);
}

#[test]
fn filters_require_every_selected_tag_and_the_search_terms() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("projects");
    let first = marked_project(&root, "tools/editor-match");
    let second = marked_project(&root, "tools/formatter-match");
    let third = marked_project(&root, "tools/editor-other");
    let path = dir.path().join("tags.toml");
    tags::update(&path, |tags| {
        tags.assign(&first, "Open")?;
        tags.assign(&first, "Rust")?;
        tags.assign(&second, "Open")?;
        tags.assign(&third, "Open")?;
        tags.assign(&third, "Rust")
    })
    .unwrap();
    let mut app = open(&root, &path);
    let _ = send(&mut app, TagMessage::Filter("Open".into()));
    assert_eq!(app.visible_count(), 3);
    let _ = send(&mut app, TagMessage::Filter("Rust".into()));
    assert_eq!(app.visible_count(), 2);
    let _ = app.update(Message::Search("match".into()));
    assert_eq!(app.visible_count(), 1);
    assert_eq!(
        app.tree[0].children[0].relative,
        Path::new("tools/editor-match")
    );
    assert_eq!(app.selected().unwrap().path, first);
    assert_eq!(app.tag_state.data.counts["Open"], 3);
    assert_eq!(app.tag_state.data.counts["Rust"], 2);
    let _ = send(&mut app, TagMessage::Filter("Rust".into()));
    assert_eq!(app.visible_count(), 2);
    let _ = app.update(Message::ClearFilters);
    assert_eq!(app.visible_count(), 3);
    assert!(!app.filters.is_active());
}

#[test]
fn creates_assigns_and_removes_tags_from_the_project_overview() {
    let dir = tempfile::tempdir().unwrap();
    let project = marked_project(dir.path(), "editor");
    let other = marked_project(dir.path(), "other");
    let path = dir.path().join("tags.toml");
    tags::update(&path, |tags| tags.create("Existing", None)).unwrap();
    let mut app = open(dir.path(), &path);
    let target = TagTarget::Project(project.clone());

    let _ = app.update(Message::Tab(ProjectTab::Git));
    let _ = app.update(Message::Select(other));
    let _ = send(&mut app, TagMessage::EditProject(project.clone()));
    assert_eq!(app.tab, ProjectTab::Overview);
    assert_eq!(app.selected().unwrap().path, project);

    let _ = send(
        &mut app,
        TagMessage::Name(target.clone(), " New tag ".into()),
    );
    let _ = send(
        &mut app,
        TagMessage::Colour(target.clone(), Some(Colour::Orange)),
    );
    write(&mut app, TagMessage::Add(target));
    assert_eq!(app.tag_state.data.tags.of(&project), ["New tag"]);
    assert!(
        app.tag_state
            .project_draft(&project)
            .unwrap()
            .name
            .is_empty()
    );
    write(
        &mut app,
        TagMessage::Assign(project.clone(), "existing".into()),
    );
    assert_eq!(
        app.tag_state.data.tags.of(&project),
        ["Existing", "New tag"]
    );
    write(
        &mut app,
        TagMessage::Remove(project.clone(), "Existing".into()),
    );
    let stored = Tags::load(&path).unwrap();
    assert_eq!(stored.of(&project), ["New tag"]);
    assert_eq!(stored.tags["New tag"].colour, Some(Colour::Orange));
    assert_eq!(stored.counts()["Existing"], 0);
    assert_eq!(app.tag_state.data.tags, stored);
}

#[test]
fn management_edits_are_reflected_in_filters_and_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let project = marked_project(dir.path(), "editor");
    marked_project(dir.path(), "other");
    let missing = dir.path().join("gone");
    let path = dir.path().join("tags.toml");
    tags::update(&path, |tags| {
        tags.assign(&project, "Before")?;
        tags.assign(&missing, "Before")
    })
    .unwrap();
    let mut app = open(dir.path(), &path);

    let _ = send(&mut app, TagMessage::Filter("Before".into()));
    assert_eq!(app.visible_count(), 1);
    let _ = send(&mut app, TagMessage::Open);
    let _ = send(
        &mut app,
        TagMessage::Name(TagTarget::Catalogue, "Independent".into()),
    );
    write(&mut app, TagMessage::Add(TagTarget::Catalogue));
    let _ = send(&mut app, TagMessage::StartRename("Before".into()));
    let _ = send(&mut app, TagMessage::RenameName("After".into()));
    write(&mut app, TagMessage::Rename);
    assert_eq!(app.tag_state.data.tags.of(&project), ["After"]);
    assert!(app.filters.tags.contains("After"));
    assert_eq!(app.visible_count(), 1);
    assert_eq!(app.tag_state.data.counts["After"], 2);
    write(
        &mut app,
        TagMessage::SetColour("After".into(), Some(Colour::Teal)),
    );
    assert_eq!(
        app.tag_state.data.tags.tags["After"].colour,
        Some(Colour::Teal)
    );

    let absent = missing.to_str().unwrap().to_owned();
    assert_eq!(app.tag_state.data.missing, std::slice::from_ref(&absent));
    write(&mut app, TagMessage::Forget(absent));
    assert!(app.tag_state.data.missing.is_empty());
    assert_eq!(app.tag_state.data.counts["After"], 1);

    assert_eq!(send(&mut app, TagMessage::Delete).units(), 0);
    let _ = send(&mut app, TagMessage::AskDelete("After".into()));
    assert!(Tags::load(&path).unwrap().has(&project, "After"));
    write(&mut app, TagMessage::Delete);
    assert!(app.tag_state.data.tags.of(&project).is_empty());
    assert!(app.filters.tags.is_empty());
    assert_eq!(app.visible_count(), 2);
    assert_eq!(
        Tags::load(&path).unwrap().tags.keys().collect::<Vec<_>>(),
        ["Independent"]
    );
}

#[test]
fn parse_failure_disables_editing_and_rescan_can_recover() {
    let dir = tempfile::tempdir().unwrap();
    let project = marked_project(dir.path(), "editor");
    let path = dir.path().join("tags.toml");
    let malformed = "[tags\n";
    fs::write(&path, malformed).unwrap();
    let mut app = open(dir.path(), &path);
    let target = TagTarget::Project(project.clone());

    assert!(
        app.tag_state
            .load_error
            .as_deref()
            .unwrap()
            .contains("invalid tags file")
    );
    assert!(!app.tag_state.can_edit());
    assert_eq!(
        send(&mut app, TagMessage::Name(target.clone(), "New".into())).units(),
        0
    );
    assert_eq!(send(&mut app, TagMessage::Add(target.clone())).units(), 0);
    assert_eq!(fs::read_to_string(&path).unwrap(), malformed);

    fs::remove_file(&path).unwrap();
    tags::update(&path, |tags| tags.assign(&project, "From CLI")).unwrap();
    rescan(&mut app);
    assert!(app.tag_state.can_edit());
    assert_eq!(app.tag_state.data.tags.of(&project), ["From CLI"]);

    let _ = send(&mut app, TagMessage::Name(target.clone(), "Other".into()));
    fs::write(&path, malformed).unwrap();
    write(&mut app, TagMessage::Add(target));
    assert!(
        app.tag_state
            .update_error
            .as_deref()
            .unwrap()
            .contains("invalid tags file")
    );
    assert!(app.tag_state.load_error.is_some());
    assert!(!app.tag_state.can_edit());
    assert_eq!(fs::read_to_string(&path).unwrap(), malformed);
}

#[test]
fn update_errors_keep_the_draft_and_the_worker_reads_live_tags() {
    let dir = tempfile::tempdir().unwrap();
    let project = marked_project(dir.path(), "editor");
    let path = dir.path().join("tags.toml");
    let mut app = open(dir.path(), &path);
    let target = TagTarget::Project(project.clone());
    let _ = send(&mut app, TagMessage::Name(target.clone(), "work".into()));
    let job = send(&mut app, TagMessage::Add(target.clone()));
    assert!(app.blocks_close());
    assert!(app.has_project_operations());
    let move_project = Message::Manage(management::Message::Move(project.clone()));
    assert_eq!(app.update(move_project).units(), 0);
    assert!(app.management.is_none());
    let failed = task_output(job);
    let _ = app.update(failed);
    assert!(!app.blocks_close());
    assert!(
        app.tag_state
            .update_error
            .as_deref()
            .unwrap()
            .contains("reserved")
    );
    assert!(app.tag_state.can_edit());
    assert_eq!(app.tag_state.project_draft(&project).unwrap().name, "work");

    tags::update(&path, |tags| tags.assign(&project, "From CLI")).unwrap();
    let _ = send(
        &mut app,
        TagMessage::Name(target.clone(), "From the GUI".into()),
    );
    write(&mut app, TagMessage::Add(target));
    assert!(app.tag_state.update_error.is_none());
    assert_eq!(
        app.tag_state.data.tags.of(&project),
        ["From CLI", "From the GUI"]
    );
}

#[test]
fn deleting_a_tag_requires_reconfirmation_if_the_assignment_count_changes() {
    let dir = tempfile::tempdir().unwrap();
    let first = marked_project(dir.path(), "editor");
    let second = marked_project(dir.path(), "other");
    let path = dir.path().join("tags.toml");
    tags::update(&path, |tags| tags.assign(&first, "Shared")).unwrap();
    let mut app = open(dir.path(), &path);

    let _ = send(&mut app, TagMessage::Open);
    let _ = send(&mut app, TagMessage::AskDelete("Shared".into()));
    tags::update(&path, |tags| tags.assign(&second, "Shared")).unwrap();
    write(&mut app, TagMessage::Delete);
    assert!(
        app.tag_state
            .update_error
            .as_deref()
            .unwrap()
            .contains("confirm again")
    );
    assert_eq!(app.tag_state.data.counts["Shared"], 2);
    assert!(app.tag_state.delete.is_none());
    let _ = send(&mut app, TagMessage::AskDelete("Shared".into()));
    write(&mut app, TagMessage::Delete);
    assert!(app.tag_state.data.tags.tags.is_empty());
}

#[test]
fn a_stale_project_row_cannot_create_a_tag_for_a_folder_that_moved() {
    let dir = tempfile::tempdir().unwrap();
    let project = marked_project(dir.path(), "editor");
    let path = dir.path().join("tags.toml");
    let mut app = open(dir.path(), &path);
    let target = TagTarget::Project(project.clone());
    let _ = send(
        &mut app,
        TagMessage::Name(target.clone(), "For the editor".into()),
    );
    fs::rename(project, dir.path().join("moved")).unwrap();
    write(&mut app, TagMessage::Add(target));
    assert!(
        app.tag_state
            .update_error
            .as_deref()
            .unwrap()
            .contains("cannot read")
    );
    assert!(app.tag_state.data.tags.tags.is_empty());
    assert!(app.tag_state.data.missing.is_empty());
    assert!(!path.exists());
}

#[test]
fn a_case_rename_cannot_bypass_zero_project_delete_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let project = marked_project(dir.path(), "editor");
    let path = dir.path().join("tags.toml");
    tags::update(&path, |tags| tags.create("Shared", None)).unwrap();
    let mut app = open(dir.path(), &path);

    let _ = send(&mut app, TagMessage::Open);
    let _ = send(&mut app, TagMessage::AskDelete("Shared".into()));
    tags::update(&path, |tags| {
        tags.rename("Shared", "SHARED")?;
        tags.assign(&project, "SHARED")
    })
    .unwrap();
    write(&mut app, TagMessage::Delete);
    assert!(
        app.tag_state
            .update_error
            .as_deref()
            .unwrap()
            .contains("confirm again")
    );
    assert_eq!(app.tag_state.data.tags.of(&project), ["SHARED"]);
}

#[test]
fn delete_does_not_remove_a_different_case_variant_from_a_hand_edited_file() {
    let dir = tempfile::tempdir().unwrap();
    marked_project(dir.path(), "editor");
    let path = dir.path().join("tags.toml");
    let ambiguous = "[tags.ALIAS]\n[tags.Alias]\n";
    fs::write(&path, ambiguous).unwrap();
    let mut app = open(dir.path(), &path);

    let _ = send(&mut app, TagMessage::Open);
    let _ = send(&mut app, TagMessage::AskDelete("Alias".into()));
    write(&mut app, TagMessage::Delete);
    assert!(app.tag_state.update_error.is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), ambiguous);
}
