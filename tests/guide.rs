use std::{collections::HashSet, fs, path::Path, process::Command};

fn cli(home: &Path, args: &[&str]) -> String {
    let output = command(home, args).output().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn command(home: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_simon-says"));
    cmd.current_dir(home).env("HOME", home).args(args);
    cmd
}

#[test]
fn follow_every_embedded_guide_reference_outside_a_checkout() {
    let home = tempfile::tempdir().unwrap();
    let mut seen = HashSet::new();
    let mut pending = vec!["guide".to_owned()];
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let page = cli(home.path(), &path.split_whitespace().collect::<Vec<_>>());
        assert!(page.contains(env!("CARGO_PKG_VERSION")));
        assert!(
            page.contains("\n\n") && !page.contains("](#") && !page.contains("](../"),
            "{path}"
        );
        for code in page.split('`').skip(1).step_by(2) {
            if let Some(reference) = code.strip_prefix("simon-says guide ") {
                pending.push(format!("guide {reference}"));
            }
        }
    }
    assert!(seen.contains("guide authoring gates"));
    assert!(seen.contains("guide recovery"));
    assert!(fs::read_dir(home.path()).unwrap().next().is_none());
    for args in [
        &["guide", "missing"][..],
        &["guide", "authoring", "missing"],
        &["guide", "testing", "extra"],
    ] {
        let output = command(home.path(), args).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("simon-says guide"));
    }
}

#[test]
fn one_skill_for_either_client_or_both() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let claude = home.join(".claude/skills/simon-says/SKILL.md");
    let codex = home.join(".agents/skills/simon-says/SKILL.md");
    cli(home, &["skills", "install", "codex"]);
    assert!(!claude.exists());
    let skill = fs::read_to_string(&codex).unwrap();
    assert!(skill.contains("`simon-says guide`"));
    for _ in 0..2 {
        cli(home, &["skills", "install", "both"]);
        assert_eq!(fs::read_to_string(&claude).unwrap(), skill);
        assert_eq!(fs::read_to_string(&codex).unwrap(), skill);
    }
    cli(home, &["skills", "uninstall", "claude"]);
    assert!(!claude.exists() && codex.exists());
    let note = codex.with_file_name("notes.md");
    fs::write(&note, "my notes").unwrap();
    for _ in 0..2 {
        cli(home, &["skills", "uninstall", "both"]);
        assert!(!claude.exists() && !codex.exists());
        assert_eq!(fs::read_to_string(&note).unwrap(), "my notes");
    }
}

#[test]
fn custom_skill_stays_intact_and_blocks_changes_to_either_client() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let custom = home.join(".agents/skills/simon-says/SKILL.md");
    fs::create_dir_all(custom.parent().unwrap()).unwrap();
    fs::write(&custom, "mine").unwrap();
    let claude = home.join(".claude/skills/simon-says/SKILL.md");
    for action in ["install", "uninstall"] {
        let output = command(home, &["skills", action, "both"]).output().unwrap();
        assert!(!output.status.success());
        assert_eq!(fs::read_to_string(&custom).unwrap(), "mine");
        assert_eq!(claude.exists(), action == "uninstall");
        if action == "install" {
            cli(home, &["skills", "install", "claude"]);
        }
    }
}

#[cfg(unix)]
#[test]
fn removal_never_follows_a_linked_skill_directory() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    cli(home, &["skills", "install", "codex"]);
    let path = home.join(".agents/skills/simon-says");
    let other = home.join("saved");
    fs::rename(&path, &other).unwrap();
    std::os::unix::fs::symlink(&other, path).unwrap();
    let output = command(home, &["skills", "uninstall", "codex"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(other.join("SKILL.md").exists());
}
