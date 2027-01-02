use super::*;
use crate::git::tests::git;
use lithium_testing::TestFolder;
use std::fs;

#[test]
fn a_nested_repository_keeps_its_own_ignored_and_private_files_out_of_the_copy() {
    let source = TestFolder::new("copy", 0);
    git(source.path(), &["init", "-q"]);
    fs::write(source.path().join(".gitignore"), "app/\n").unwrap();
    let nested = source.path().join("app");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    fs::write(nested.join(".gitignore"), "ignored\n").unwrap();
    fs::write(nested.join("ignored"), b"ignored").unwrap();
    fs::write(nested.join(".env"), b"private").unwrap();
    fs::write(nested.join("config"), b"private").unwrap();
    fs::write(nested.join("new"), b"new").unwrap();
    let (manifest, bytes, _) =
        capture(&Git::with_settings("/dev/null"), source.path(), &["app/config".into()]).unwrap();
    assert_eq!(manifest.keys().collect::<Vec<_>>(), [".gitignore", "app/.gitignore", "app/new"]);
    assert!(!bytes.values().any(|contents| contents == b"private" || contents == b"ignored"));
}

#[test]
fn a_copy_omits_an_unrelated_repositorys_files_and_history() {
    let source = TestFolder::new("outer", 0);
    let outside = TestFolder::new("outside", 0);
    git(outside.path(), &["init", "-q"]);
    fs::write(outside.path().join("unrelated.txt"), "outside").unwrap();
    git(outside.path(), &["add", "unrelated.txt"]);
    git(
        outside.path(),
        &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-q", "-m", "Unrelated"],
    );
    git(outside.path(), &["worktree", "add", "--detach", source.path().join("foreign").to_str().unwrap()]);
    let (files, bytes, repositories) = capture(&Git::with_settings("/dev/null"), source.path(), &[]).unwrap();
    assert!(files.is_empty() && bytes.is_empty() && repositories.is_empty());
}
