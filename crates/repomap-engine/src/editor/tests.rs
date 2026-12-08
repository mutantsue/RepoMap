use std::path::{Path, PathBuf};

use repomap_core::Config;

use super::{Origin, choose, plan, project_file, split};

fn file() -> PathBuf {
    PathBuf::from("/work/my project/src/a.rs")
}

#[test]
fn words_split_on_spaces_and_respect_quotes() {
    assert_eq!(split("code --wait").unwrap(), ["code", "--wait"]);
    assert_eq!(
        split("\"/opt/My Editor/bin/ed\" -a 'x y' \"\"").unwrap(),
        ["/opt/My Editor/bin/ed", "-a", "x y", ""]
    );
    assert!(split("ed \"open").is_err());
}

#[test]
fn templates_replace_placeholders_in_each_word() {
    let launch = plan(
        "ed --at {line}:{column} --file={file}",
        Origin::Config,
        &file(),
        Some(12),
        None,
    )
    .unwrap();
    assert_eq!(launch.program, "ed");
    assert_eq!(
        launch.args,
        ["--at", "12:1", "--file=/work/my project/src/a.rs"]
    );
    assert!(launch.at_line);
}

#[test]
fn known_editors_get_their_line_syntax() {
    let at = |template: &str| plan(template, Origin::Given, &file(), Some(7), None).unwrap();
    let path = "/work/my project/src/a.rs";
    assert_eq!(at("code").args, ["--goto", &format!("{path}:7:1")]);
    assert_eq!(
        at("code --reuse-window").args,
        ["--reuse-window", "--goto", &format!("{path}:7:1")]
    );
    assert_eq!(at("subl").args, [format!("{path}:7:1")]);
    assert_eq!(at("/opt/idea/bin/idea.sh").args, ["--line", "7", path]);
    assert_eq!(at("nvim").args, ["+7", path]);
    assert!(at("nvim").terminal);
    assert!(!at("code").terminal);
    assert_eq!(at("kate").args, ["-l", "7", path]);
    assert_eq!(at("notepad++.exe").args, ["-n7", path]);
    let unknown = at("someeditor");
    assert_eq!(unknown.args, [path]);
    assert!(!unknown.at_line);
    // Without a line, a known editor just gets the file.
    let no_line = plan("code", Origin::Given, &file(), None, None).unwrap();
    assert_eq!(no_line.args, [path]);
}

#[test]
fn the_first_configured_source_wins() {
    let mut config = Config::default();
    let env = |key: &str| (key == "EDITOR").then(|| "vim".to_owned());
    let launch = choose(None, &config, env, &file(), Some(3)).unwrap();
    assert_eq!(
        (launch.program.as_str(), launch.origin),
        ("vim", Origin::Environment)
    );
    config.editor.command = "code".to_owned();
    let launch = choose(None, &config, env, &file(), Some(3)).unwrap();
    assert_eq!(launch.origin, Origin::Config);
    let launch = choose(Some("subl"), &config, env, &file(), Some(3)).unwrap();
    assert_eq!(
        (launch.program.as_str(), launch.origin),
        ("subl", Origin::Given)
    );
    // An empty override falls through.
    let launch = choose(Some("  "), &config, env, &file(), Some(3)).unwrap();
    assert_eq!(launch.origin, Origin::Config);
    config.editor.command.clear();
    let launch = choose(None, &config, |_| None, &file(), Some(3)).unwrap();
    assert_eq!(launch.origin, Origin::System);
    assert!(!launch.at_line);
}

#[test]
fn only_files_inside_the_project_can_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("p");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(dir.path().join("secret.txt"), "x").unwrap();
    let opened = project_file(&root, "src/a.rs").unwrap();
    assert!(opened.ends_with(Path::new("src").join("a.rs")));
    assert!(project_file(&root, "../secret.txt").is_err());
    assert!(project_file(&root, "src/missing.rs").is_err());
    assert!(project_file(&root, "src").is_err());
    let absolute = dir.path().join("secret.txt");
    assert!(project_file(&root, absolute.to_str().unwrap()).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), root.join("link.txt")).unwrap();
        assert!(project_file(&root, "link.txt").is_err());
    }
}
