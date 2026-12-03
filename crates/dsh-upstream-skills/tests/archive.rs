//! Reading a commit archive: which files are kept, which archives are refused,
//! and how the kept files are digested.

use dsh_upstream_skills::{
    UpstreamSkillSelection, archive_url, digest_files, read_archive, write_files,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use tar::{Builder, EntryType, Header};

const ROOT: &str = "acme-skills-0123456789abcdef";

fn selection() -> UpstreamSkillSelection {
    UpstreamSkillSelection {
        repository: "acme/skills".to_owned(),
        commit: "0123456789abcdef".to_owned(),
        directory: "skills".to_owned(),
        exclude: vec!["skills/private.md".to_owned()],
        license: "LICENSE".to_owned(),
    }
}

enum Kind<'a> {
    File,
    Directory,
    Symlink(&'a str),
    HardLink(&'a str),
}

struct Entry<'a> {
    path: &'a str,
    kind: Kind<'a>,
    content: &'a [u8],
}

fn file<'a>(path: &'a str, content: &'a str) -> Entry<'a> {
    Entry {
        path,
        kind: Kind::File,
        content: content.as_bytes(),
    }
}

fn tarball(entries: &[Entry<'_>]) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = Builder::new(encoder);
    for entry in entries {
        let mut header = Header::new_gnu();
        header.set_mode(0o644);
        match &entry.kind {
            Kind::File => header.set_size(entry.content.len() as u64),
            Kind::Directory => {
                header.set_entry_type(EntryType::Directory);
                header.set_size(0);
            }
            Kind::Symlink(target) => {
                header.set_entry_type(EntryType::Symlink);
                header.set_size(0);
                header.set_link_name(target).expect("link name");
            }
            Kind::HardLink(target) => {
                header.set_entry_type(EntryType::Link);
                header.set_size(0);
                header.set_link_name(target).expect("link name");
            }
        }
        header.set_cksum();
        let name = entry.path.as_bytes();
        assert!(name.len() < 100, "fixture path fits the old header");
        header.as_old_mut().name.fill(0);
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_cksum();
        builder
            .append(&header, entry.content)
            .expect("append entry");
    }
    let encoder = builder.into_inner().expect("finish builder");
    encoder.finish().expect("finish gzip")
}

fn repository() -> Vec<u8> {
    tarball(&[
        file(&format!("{ROOT}/LICENSE"), "MIT\n"),
        Entry {
            path: &format!("{ROOT}/skills"),
            kind: Kind::Directory,
            content: b"",
        },
        file(&format!("{ROOT}/skills/alpha/SKILL.md"), "# alpha\n"),
        file(&format!("{ROOT}/skills/beta/SKILL.md"), "# beta\n"),
        file(&format!("{ROOT}/skills/private.md"), "secret\n"),
        file(&format!("{ROOT}/docs/readme.md"), "ignored\n"),
    ])
}

fn text(
    files: &std::collections::BTreeMap<String, Vec<u8>>,
) -> std::collections::BTreeMap<String, String> {
    files
        .iter()
        .map(|(path, content)| (path.clone(), String::from_utf8_lossy(content).into_owned()))
        .collect()
}

fn kept() -> std::collections::BTreeMap<String, String> {
    [
        ("LICENSE".to_owned(), "MIT\n".to_owned()),
        ("skills/alpha/SKILL.md".to_owned(), "# alpha\n".to_owned()),
        ("skills/beta/SKILL.md".to_owned(), "# beta\n".to_owned()),
    ]
    .into_iter()
    .collect()
}

fn with_license(entries: &[Entry<'_>]) -> Vec<u8> {
    let license_path = format!("{ROOT}/LICENSE");
    let mut all = vec![file(&license_path, "MIT\n")];
    all.extend(entries.iter().map(|entry| Entry {
        path: entry.path,
        kind: match &entry.kind {
            Kind::File => Kind::File,
            Kind::Directory => Kind::Directory,
            Kind::Symlink(target) => Kind::Symlink(target),
            Kind::HardLink(target) => Kind::HardLink(target),
        },
        content: entry.content,
    }));
    tarball(&all)
}

#[test]
fn keeps_regular_files_under_the_directory_and_the_license() {
    let files = read_archive(repository().as_slice(), &selection(), 1_000_000).expect("archive");
    assert_eq!(text(&files), kept());
}

#[test]
fn refuses_unsafe_paths_anywhere_in_the_archive() {
    for path in [
        format!("{ROOT}/skills/../../etc/passwd"),
        format!("{ROOT}/skills/./alpha/SKILL.md"),
        format!("{ROOT}//skills/alpha/SKILL.md"),
        format!("{ROOT}/skills/alpha\\SKILL.md"),
    ] {
        let archive = with_license(&[file(&path, "x")]);
        let error = read_archive(archive.as_slice(), &selection(), 1_000).expect_err("unsafe path");
        assert!(
            error
                .0
                .contains(&format!("the archive holds the unsafe path {path}")),
            "{error}"
        );
    }
}

#[test]
fn refuses_entries_outside_the_first_top_level_directory() {
    let archive = with_license(&[file("other/skills/alpha/SKILL.md", "x")]);
    let error = read_archive(archive.as_slice(), &selection(), 1_000).expect_err("outside root");
    assert_eq!(
        error.0,
        format!(
            "the archive holds other/skills/alpha/SKILL.md outside its top-level directory {ROOT}"
        )
    );
}

#[test]
fn refuses_a_kept_link_and_ignores_links_elsewhere() {
    let link = Entry {
        path: "unused",
        kind: Kind::Symlink("/etc/passwd"),
        content: b"",
    };
    let archive = with_license(&[Entry {
        path: &format!("{ROOT}/skills/alpha/SKILL.md"),
        kind: link.kind,
        content: b"",
    }]);
    let error = read_archive(archive.as_slice(), &selection(), 1_000).expect_err("symlink");
    assert_eq!(
        error.0,
        "the archive holds skills/alpha/SKILL.md as a SymbolicLink, not a regular file"
    );

    let archive = with_license(&[Entry {
        path: &format!("{ROOT}/skills/alpha/data"),
        kind: Kind::HardLink(&format!("{ROOT}/LICENSE")),
        content: b"",
    }]);
    let error = read_archive(archive.as_slice(), &selection(), 1_000).expect_err("hard link");
    assert_eq!(
        error.0,
        "the archive holds skills/alpha/data as a Link, not a regular file"
    );

    let archive = with_license(&[Entry {
        path: &format!("{ROOT}/docs/link"),
        kind: Kind::Symlink("/etc/passwd"),
        content: b"",
    }]);
    let files = read_archive(archive.as_slice(), &selection(), 1_000).expect("ignored link");
    assert_eq!(
        text(&files),
        std::collections::BTreeMap::from([("LICENSE".to_owned(), "MIT\n".to_owned())])
    );
}

#[test]
fn refuses_a_kept_path_that_appears_twice() {
    let archive = tarball(&[
        file(&format!("{ROOT}/LICENSE"), "MIT\n"),
        file(&format!("{ROOT}/LICENSE"), "other\n"),
    ]);
    let error = read_archive(archive.as_slice(), &selection(), 1_000).expect_err("duplicate");
    assert_eq!(error.0, "the archive holds LICENSE twice");
}

#[test]
fn accepts_kept_files_of_exactly_the_size_bound_and_refuses_one_more() {
    let bytes: u64 = kept().values().map(|content| content.len() as u64).sum();
    let archive = repository();
    assert_eq!(
        text(&read_archive(archive.as_slice(), &selection(), bytes).expect("exact bound")),
        kept()
    );
    let error = read_archive(archive.as_slice(), &selection(), bytes - 1).expect_err("over bound");
    assert_eq!(
        error.0,
        format!("the kept files of the archive exceed {} bytes", bytes - 1)
    );
    let big = "x".repeat(4096);
    let archive = with_license(&[file(&format!("{ROOT}/skills/big.md"), &big)]);
    let error = read_archive(archive.as_slice(), &selection(), 100).expect_err("oversized file");
    assert_eq!(error.0, "the kept files of the archive exceed 100 bytes");
}

#[test]
fn refuses_an_archive_without_the_license_file() {
    let archive = tarball(&[file(&format!("{ROOT}/skills/alpha/SKILL.md"), "x")]);
    let error = read_archive(archive.as_slice(), &selection(), 1_000).expect_err("no license");
    assert_eq!(error.0, "the archive holds no LICENSE");
}

#[test]
fn refuses_bytes_that_are_not_a_gzip_tar_archive() {
    let text = "not an archive, only text that is long enough to fill a header block".repeat(10);
    let error = read_archive(text.as_bytes(), &selection(), 1_000).expect_err("malformed");
    assert!(!error.0.is_empty());
}

#[test]
fn digests_each_file_as_its_path_length_and_content_in_path_order() {
    let files = std::collections::BTreeMap::from([
        ("skills/b.md".to_owned(), "é".as_bytes().to_vec()),
        ("LICENSE".to_owned(), b"x".to_vec()),
    ]);
    let mut hash = sha2::Sha256::new();
    use sha2::Digest as _;
    hash.update(b"LICENSE\0");
    hash.update(b"1\0");
    hash.update(b"x");
    hash.update("skills/b.md\0".as_bytes());
    hash.update(b"2\0");
    hash.update("é".as_bytes());
    let expected: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest_files(&files), expected);

    let reversed = std::collections::BTreeMap::from([
        ("skills/b.md".to_owned(), "é".as_bytes().to_vec()),
        ("LICENSE".to_owned(), b"x".to_vec()),
    ]);
    assert_eq!(digest_files(&files), digest_files(&reversed));

    let renamed = std::collections::BTreeMap::from([("LICENSE.md".to_owned(), b"x".to_vec())]);
    assert_ne!(digest_files(&files), digest_files(&renamed));
}

#[test]
fn writes_files_at_their_repository_paths() {
    let directory = tempfile::tempdir().expect("tempdir");
    let files = std::collections::BTreeMap::from([
        ("LICENSE".to_owned(), b"MIT\n".to_vec()),
        ("skills/a/SKILL.md".to_owned(), b"# a\n".to_vec()),
    ]);
    write_files(&files, directory.path()).expect("write");
    let mut written =
        std::fs::File::open(directory.path().join("skills/a/SKILL.md")).expect("open");
    let mut content = Vec::new();
    std::io::Read::read_to_end(&mut written, &mut content).expect("read");
    assert_eq!(content, b"# a\n");
    assert!(directory.path().join("LICENSE").exists());
}

#[test]
fn builds_the_archive_url_under_a_prefix() {
    let selection = selection();
    assert_eq!(
        archive_url("https://codeload.github.com", &selection),
        "https://codeload.github.com/acme/skills/tar.gz/0123456789abcdef"
    );
    assert_eq!(
        archive_url("https://codeload.github.com///", &selection),
        "https://codeload.github.com/acme/skills/tar.gz/0123456789abcdef"
    );
}
