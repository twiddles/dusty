use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dusty"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn help_and_version_work_without_a_terminal() {
    let version = run(&["--version"]);
    assert!(version.status.success());
    assert!(
        String::from_utf8(version.stdout.clone())
            .unwrap()
            .starts_with("dusty ")
    );
    assert_eq!(run(&["-version"]).stdout, version.stdout);
    let help = run(&["--help"]);
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    for flag in ["--threads", "--exclude", "--no-hidden"] {
        assert!(text.contains(flag));
    }
}

#[test]
fn invalid_cli_and_invalid_paths_have_distinct_exit_codes() {
    for args in [&["--exclude", "["][..], &["a", "b"], &["--threads", "many"]] {
        assert_eq!(run(args).status.code(), Some(2));
    }
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("file");
    std::fs::write(&file, []).unwrap();
    for path in [
        file,
        temp.path().join("./file"),
        temp.path().join("missing"),
    ] {
        let error = run(&["-threads=1", "-no-hidden", "--", path.to_str().unwrap()]);
        assert_eq!(error.status.code(), Some(1));
        let stderr = String::from_utf8(error.stderr).unwrap();
        assert!(
            stderr.contains(&*path.to_string_lossy()),
            "{path:?} produced {stderr:?}"
        );
    }
}

#[test]
fn top_reports_largest_files_with_filters_and_stable_ties() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir(root.join("nested")).unwrap();
    for (name, bytes) in [
        ("nested/first.bin", 65536),
        ("nested/third.bin", 2048),
        ("other.bin", 65536),
        (".hidden", 100000),
        ("omit.tmp", 100000),
    ] {
        std::fs::write(root.join(name), vec![123; bytes]).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("other.bin"), root.join("link")).unwrap();

    #[cfg(unix)]
    let _socket = std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
    let all = run(&[
        "--top",
        "99",
        "--no-hidden",
        "--exclude",
        "*.tmp",
        root.to_str().unwrap(),
    ]);
    assert_eq!(String::from_utf8(all.stdout).unwrap().lines().count(), 3);

    let result = run(&[
        "--top",
        "2",
        "--no-hidden",
        "--exclude",
        "*.tmp",
        root.to_str().unwrap(),
    ]);
    assert!(result.status.success());
    assert!(result.stderr.is_empty());
    let output = String::from_utf8(result.stdout).unwrap();
    let rows: Vec<_> = output.lines().collect();
    assert_eq!(rows.len(), 2);
    assert!(
        rows[0].ends_with(
            std::path::Path::new("nested")
                .join("first.bin")
                .to_str()
                .unwrap()
        )
    );
    assert!(rows[1].ends_with("other.bin"));
    assert!(!output.contains('\x1b'));
    for value in ["0", "-1", "many"] {
        assert_eq!(run(&["--top", value]).status.code(), Some(2));
    }
}
