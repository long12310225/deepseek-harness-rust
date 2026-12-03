//! Choosing a registration directory and building its entry-skill candidate.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use dsh_upstream_skills::{
    BUNDLED_SKILL_RANK, InvocationPolicy, LocationRequest, ResourceBase, installed, pin_name,
    prepare_registration, prune_pins, publish, resolve_location,
};

fn location_request<'a>(
    sha256: &'a str,
    skills_dir: Option<&'a Path>,
    profile_pins: Option<&'a Path>,
    cache_root: &'a Path,
) -> LocationRequest<'a> {
    LocationRequest {
        name: "upstream",
        sha256,
        repository_directory: "multi",
        skills_dir,
        profile_pins,
        cache_root,
    }
}

#[test]
fn names_a_pin_after_the_first_sixteen_digits() {
    assert_eq!(
        pin_name("0123456789abcdef0123456789abcdef"),
        "skills-0123456789abcdef"
    );
    assert_eq!(pin_name("abc"), "skills-abc");
}

#[test]
fn uses_a_configured_skills_directory_and_refuses_a_missing_one() {
    let directory = tempfile::tempdir().expect("tempdir");
    let cache = tempfile::tempdir().expect("cache");
    let request = location_request(
        "0123456789abcdef",
        Some(directory.path()),
        None,
        cache.path(),
    );
    let location = resolve_location(&request).expect("configured");
    assert_eq!(location.directory, directory.path());
    assert_eq!(location.pins, None);

    let missing = directory.path().join("missing");
    let request = location_request("0123456789abcdef", Some(&missing), None, cache.path());
    let error = resolve_location(&request).expect_err("missing");
    assert_eq!(
        error.0,
        format!(
            "upstream: skillsDir {} is not a directory; set it to a directory holding the files of multi at their repository paths",
            missing.display()
        )
    );
}

#[test]
fn profile_pins_take_precedence_over_the_shared_cache() {
    let pins = tempfile::tempdir().expect("pins");
    let cache = tempfile::tempdir().expect("cache");
    let request = location_request("0123456789abcdef", None, Some(pins.path()), cache.path());
    let location = resolve_location(&request).expect("profile");
    assert_eq!(
        location.directory,
        pins.path().join("skills-0123456789abcdef")
    );
    assert_eq!(location.pins.as_deref(), Some(pins.path()));

    let request = location_request("0123456789abcdef", None, None, cache.path());
    let location = resolve_location(&request).expect("cache");
    assert_eq!(
        location.directory,
        cache
            .path()
            .join("upstream")
            .join("skills-0123456789abcdef")
    );
    assert_eq!(location.pins, None);
}

#[test]
fn builds_the_entry_candidate_and_definition() {
    let directory = tempfile::tempdir().expect("tempdir");
    let cache = tempfile::tempdir().expect("cache");
    let entry_path = directory.path().join("SKILL.md");
    std::fs::write(
        &entry_path,
        "---\nname: my-skill\ndescription: Use the tool\n---\nBody text.\n",
    )
    .expect("write");
    let request = location_request(
        "0123456789abcdef",
        Some(directory.path()),
        None,
        cache.path(),
    );
    let (location, candidate, definition) =
        prepare_registration("upstream", &entry_path, &request).expect("registration");
    assert_eq!(candidate.path, entry_path);
    assert_eq!(candidate.name, "my-skill");
    assert_eq!(candidate.description, "Use the tool");
    assert_eq!(
        candidate.invocation,
        InvocationPolicy {
            model_invocable: true,
            user_invocable: true
        }
    );
    assert_eq!(candidate.source, "bundled");
    assert_eq!(candidate.provider, "upstream");
    assert_eq!(candidate.rank, BUNDLED_SKILL_RANK);
    assert_eq!(candidate.locator, entry_path.to_string_lossy());
    assert_eq!(
        candidate.resource_base,
        ResourceBase::Directory(location.directory.clone())
    );
    assert_eq!(definition.content, "Body text.");
    assert_eq!(definition.name, "my-skill");
    assert_eq!(definition.resource_base, candidate.resource_base);
}

#[test]
fn a_bad_entry_refuses_the_registration() {
    let directory = tempfile::tempdir().expect("tempdir");
    let entry_path = directory.path().join("SKILL.md");
    std::fs::write(&entry_path, "no frontmatter").expect("write");
    let request = location_request(
        "0123456789abcdef",
        Some(directory.path()),
        None,
        directory.path(),
    );
    let error = prepare_registration("upstream", &entry_path, &request).expect_err("bad entry");
    assert!(error.to_string().contains("needs YAML frontmatter"));
}

#[tokio::test]
async fn publishes_files_by_renaming_a_staging_directory() {
    let parent = tempfile::tempdir().expect("tempdir");
    let directory = parent.path().join("skills-0123456789abcdef");
    let files = std::collections::BTreeMap::from([
        ("LICENSE".to_owned(), b"MIT\n".to_vec()),
        ("skills/a/SKILL.md".to_owned(), b"# a\n".to_vec()),
    ]);
    publish(&files, &directory, &CancellationToken::new())
        .await
        .expect("publish");
    assert!(installed(&directory));
    assert_eq!(
        std::fs::read(directory.join("skills/a/SKILL.md")).expect("read"),
        b"# a\n"
    );
    let names: Vec<String> = std::fs::read_dir(parent.path())
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec!["skills-0123456789abcdef"]);
}

#[tokio::test]
async fn keeps_a_destination_published_first_and_cleans_staging() {
    let parent = tempfile::tempdir().expect("tempdir");
    let directory = parent.path().join("skills-0123456789abcdef");
    std::fs::create_dir(&directory).expect("existing");
    std::fs::write(directory.join("LICENSE"), b"existing\n").expect("existing file");
    let files = std::collections::BTreeMap::from([("LICENSE".to_owned(), b"new\n".to_vec())]);
    publish(&files, &directory, &CancellationToken::new())
        .await
        .expect("publish");
    assert_eq!(
        std::fs::read(directory.join("LICENSE")).expect("read"),
        b"existing\n"
    );
    let names: Vec<String> = std::fs::read_dir(parent.path())
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec!["skills-0123456789abcdef"]);
}

#[tokio::test]
async fn refuses_to_publish_after_cancellation() {
    let parent = tempfile::tempdir().expect("tempdir");
    let directory = parent.path().join("skills-0123456789abcdef");
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let files = std::collections::BTreeMap::from([("LICENSE".to_owned(), b"MIT\n".to_vec())]);
    let error = publish(&files, &directory, &cancellation)
        .await
        .expect_err("cancelled");
    assert!(error.0.contains("cancelled"));
    assert!(!directory.exists());
    assert_eq!(
        std::fs::read_dir(parent.path()).expect("read dir").count(),
        0
    );
}

#[test]
fn prunes_the_other_pins_and_keeps_unrelated_entries() {
    let parent = tempfile::tempdir().expect("tempdir");
    let current = parent.path().join("skills-0123456789abcdef");
    let other = parent.path().join("skills-ffffffffffffffff");
    let unrelated = parent.path().join("notes");
    std::fs::create_dir(&current).expect("current");
    std::fs::create_dir(&other).expect("other");
    std::fs::create_dir(&unrelated).expect("unrelated");
    let mut warnings = Vec::new();
    prune_pins(parent.path(), &current, &mut |path, error| {
        warnings.push((path.to_path_buf(), error.to_string()));
    })
    .expect("prune");
    assert!(current.is_dir());
    assert!(!other.exists());
    assert!(unrelated.is_dir());
    assert!(warnings.is_empty());
}
