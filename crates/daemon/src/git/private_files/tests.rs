use crate::git::tests::git;
use crate::private_files::{Git, read, save_secret, write};
use lithium_testing::TestFolder;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

fn checkout() -> (TestFolder, Git) {
    let folder = TestFolder::new("private-files", 0);
    git(folder.path(), &["init", "-q"]);
    fs::write(folder.path().join(".gitignore"), ".env*\nprivate/\n").unwrap();
    (folder, Git::with_settings("/dev/null"))
}

#[tokio::test]
async fn a_secret_stays_out_of_a_tracked_file_even_under_another_capitalization() {
    let (folder, git_cmd) = checkout();
    let root = folder.path();
    fs::write(root.join(".env.LOCAL"), b"").unwrap();
    git(root, &["add", "-f", ".env.LOCAL"]);
    assert!(save_secret(&git_cmd, root, ".env.local", "COLOR", "red").await.is_err());
    assert!(fs::read(root.join(".env.LOCAL")).unwrap().is_empty());
}

#[tokio::test]
async fn an_ignored_link_does_not_share_the_file_it_points_to() {
    let (folder, git) = checkout();
    let outside = TestFolder::new("other-project", 0);
    fs::write(outside.path().join("other"), b"other").unwrap();
    symlink(outside.path().join("other"), folder.path().join(".env")).unwrap();
    assert!(read(&git, folder.path(), ".env").await.is_err());
}

#[tokio::test]
async fn syncing_over_a_local_edit_leaves_the_edit_intact() {
    let (folder, git) = checkout();
    let root = folder.path();
    fs::write(root.join(".env"), b"edited").unwrap();
    assert!(write(&git, root, ".env", Some(b"before"), b"remote").await.is_err());
    assert_eq!(fs::read(root.join(".env")).unwrap(), b"edited");
}

#[tokio::test]
async fn updating_a_secret_preserves_its_literal_value_and_the_rest_of_the_file() {
    let (folder, git) = checkout();
    let root = folder.path();
    let path = root.join(".env.local");
    fs::write(&path, b"OTHER=blue\r\nexport COLOR = 'old # value' # notes\r\nCOLOR_THEME=warm").unwrap();
    save_secret(&git, root, ".env.local", "COLOR", "$red # one").await.unwrap();
    assert!(fs::read(&path).unwrap() == b"OTHER=blue\r\nexport COLOR = '$red # one' # notes\r\nCOLOR_THEME=warm");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn an_assignment_inside_a_multiline_value_cannot_receive_a_secret() {
    let (folder, git) = checkout();
    let root = folder.path();
    let text = b"NOTES=\"first\nCOLOR=inside\nEND=last\"\n";
    fs::write(root.join(".env"), text).unwrap();
    assert!(save_secret(&git, root, ".env", "COLOR", "outside").await.is_err());
    assert_eq!(fs::read(root.join(".env")).unwrap(), text);
}
