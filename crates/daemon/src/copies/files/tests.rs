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

#[test]
fn a_copy_never_combines_distinct_directories_on_a_case_folding_volume() {
    let target = TestFolder::new("copy", 0);
    fs::create_dir(target.path().join("σ")).unwrap();
    let aliases = target.path().join("ς").exists();
    fs::remove_dir(target.path().join("σ")).unwrap();
    let mut blobs = Blobs::new();
    let file = Entry::keep(b"data".to_vec(), false, false, &mut blobs);
    let manifest = Manifest::from([("σ/one".into(), file.clone()), ("ς/two".into(), file)]);
    let result = materialize(target.path(), &manifest, &blobs);
    if aliases {
        assert!(result.is_err());
        assert!(!target.path().join("σ/one").exists());
    } else {
        result.unwrap();
        assert!(target.path().join("σ/one").is_file());
        assert!(target.path().join("ς/two").is_file());
        assert!(!target.path().join("σ/two").exists());
    }
}

#[test]
fn missing_git_cannot_silently_drop_a_nested_repository() {
    let source = TestFolder::new("workspace", 0);
    let offline = Git::with_settings("/dev/null").with_variables(&[("PATH", source.path().as_os_str())]);
    fs::write(source.path().join("note"), "plain").unwrap();
    let nested = source.path().join("app");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("code"), "changes").unwrap();
    assert!(capture(&offline, source.path(), &[]).unwrap().0.contains_key("app/code"));
    git(&nested, &["init", "-q"]);
    assert!(capture(&offline, source.path(), &[]).is_err());
}
