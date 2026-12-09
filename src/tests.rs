#[cfg(target_os = "linux")]
use std::ffi::OsStr;
use std::{
    fs,
    path::Path,
    sync::atomic::Ordering::Relaxed,
    thread,
    time::{Duration, Instant},
};

use crate::fs::Dir;
use clap::Parser;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend};
use tempfile::{TempDir, tempdir};

use crate::{
    Cli,
    app::{App, Work},
    delete,
    scan::{self, Progress},
    tree::{Kind, Node, Sort},
    view,
};

fn open(path: &Path) -> Dir {
    crate::fs::open_root(&path.canonicalize().unwrap()).unwrap()
}

fn fixture() -> TempDir {
    let root = tempdir().unwrap();
    let p = root.path();
    for dir in ["big/nested", ".hidden", "empty"] {
        fs::create_dir_all(p.join(dir)).unwrap();
    }
    for (file, size) in [
        ("a.txt", 100),
        ("big/b1.bin", 5000),
        ("big/b2.bin", 3000),
        ("big/nested/c.bin", 2000),
        (".hidden/h.bin", 700),
    ] {
        fs::write(p.join(file), vec![42; size]).unwrap();
    }
    root
}

fn opts(args: &[&str]) -> scan::Options {
    Cli::parse_from(
        ["dusty", "--threads", "2"]
            .into_iter()
            .chain(args.iter().copied()),
    )
    .options()
    .unwrap()
}

fn read(path: &Path, args: &[&str]) -> (Node, Progress) {
    let p = Progress::default();
    let n = scan::scan(Ok(open(path)), path, &opts(args), &p).unwrap();
    (n, p)
}

fn child<'a>(n: &'a Node, name: &str) -> &'a Node {
    n.children().iter().find(|c| c.name == name).unwrap()
}

#[test]
fn sizes_counts_and_live_progress_agree() {
    let tmp = fixture();
    let (root, p) = read(tmp.path(), &[]);
    let dir = open(tmp.path());
    let bytes = [
        "a.txt",
        "big/b1.bin",
        "big/b2.bin",
        "big/nested/c.bin",
        ".hidden/h.bin",
    ]
    .iter()
    .map(|s| scan::disk_size(&dir.symlink_metadata(s).unwrap()))
    .sum::<u64>();
    assert_eq!((root.size, root.items(), root.errors), (bytes, 9, 0));
    assert_eq!(
        (
            p.files.load(Relaxed),
            p.dirs.load(Relaxed),
            p.bytes.load(Relaxed)
        ),
        (5, 5, bytes)
    );
    assert_eq!(child(&root, "big").items(), 4);
    assert_eq!(child(&root, "empty").size, 0);
    assert_eq!(p.top.lock().unwrap()[0].0, "big");
}

#[test]
fn filters_prune_subtrees_and_match_names_at_every_depth() {
    let tmp = fixture();
    let (root, p) = read(
        tmp.path(),
        &["--no-hidden", "--exclude", "*.bin", "--exclude", "empty"],
    );
    assert_eq!(root.items(), 3);
    assert_eq!(p.files.load(Relaxed), 1);
    assert_eq!(child(&root, "big").items(), 1);
    assert_eq!(root.size, child(&root, "a.txt").size);
    assert_eq!(
        (scan::threads(1), scan::threads(2), scan::threads(500)),
        (1, 2, 128)
    );
    assert!((4..=128).contains(&scan::threads(0)));
}

#[cfg(unix)]
#[test]
fn links_stay_leaves_and_stale_ancestor_or_target_blocks_delete() {
    use std::os::unix::fs::symlink;
    let tmp = fixture();
    let outside = tempdir().unwrap();
    fs::write(outside.path().join("keep"), "contents").unwrap();
    symlink(tmp.path(), tmp.path().join("big/loop")).unwrap();
    let (tree, _) = read(tmp.path(), &[]);
    let link = child(child(&tree, "big"), "loop");
    assert_eq!((link.kind, link.items()), (Kind::Link, 0));

    let dir = open(tmp.path());
    fs::rename(tmp.path().join("big"), tmp.path().join("old")).unwrap();
    symlink(outside.path(), tmp.path().join("big")).unwrap();
    assert!(scan::open_directory(&dir, Path::new("big")).is_err());
    for permanent in [true, false] {
        assert!(
            delete::delete(
                &dir,
                tmp.path(),
                Path::new("big/keep"),
                Kind::File,
                permanent
            )
            .is_err()
        );
        assert!(
            delete::delete(
                &dir,
                tmp.path(),
                Path::new("big"),
                Kind::Directory,
                permanent
            )
            .is_err()
        );
    }
    delete::delete(&dir, tmp.path(), Path::new("big"), Kind::Link, true).unwrap();
    assert_eq!(
        fs::read_to_string(outside.path().join("keep")).unwrap(),
        "contents"
    );
}

#[cfg(unix)]
#[test]
fn permission_errors_propagate_only_to_ancestors() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = fixture();
    let path = tmp.path().join("big/nested/locked");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&path).is_ok() {
        return;
    } // root bypasses these mode bits
    let (tree, p) = read(tmp.path(), &[]);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!((tree.errors, p.errors.load(Relaxed)), (1, 1));
    assert!(child(child(child(&tree, "big"), "nested"), "locked").unreadable);
    assert_eq!(
        (child(&tree, "big").errors, child(&tree, "empty").errors),
        (1, 0)
    );
}

#[test]
fn permanent_delete_removes_read_only_files() {
    let tmp = fixture();
    let file = tmp.path().join("big/nested/c.bin");
    let mut mode = fs::metadata(&file).unwrap().permissions();
    mode.set_readonly(true);
    fs::set_permissions(file, mode).unwrap();
    delete::delete(
        &open(tmp.path()),
        tmp.path(),
        Path::new("big"),
        Kind::Directory,
        true,
    )
    .unwrap();
    assert!(!tmp.path().join("big").exists());
    assert!(tmp.path().join("a.txt").exists());
}

fn settle(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.work.is_some() {
        assert!(Instant::now() < deadline, "worker timed out");
        app.poll();
        thread::sleep(Duration::from_millis(2));
    }
}

fn app(path: &Path) -> App {
    let mut app = App::new(path.to_path_buf(), open(path), opts(&[]), false);
    settle(&mut app);
    app
}

fn key(app: &mut App, key: KeyCode) {
    assert!(!app.handle(Event::Key(KeyEvent::new(key, KeyModifiers::NONE))));
}

fn screen(app: &App, width: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(width, 24)).unwrap();
    t.draw(|f| view::render(f, app, &view::Theme::default()))
        .unwrap();
    let cells = t.backend().buffer().content();
    cells
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn navigate_sort_and_render() {
    use KeyCode::*;
    let tmp = fixture();
    let mut app = app(tmp.path());
    assert!(screen(&app, 80).contains("Total"));
    assert!(screen(&app, 40).contains("big/"));
    key(&mut app, Char('?'));
    assert!(screen(&app, 80).contains("Navigate"));
    key(&mut app, Char('j')); // dismiss help without moving
    key(&mut app, Enter); // big
    key(&mut app, Char('j'));
    key(&mut app, Left);
    key(&mut app, Char('n'));
    key(&mut app, Char('n'));
    let b = app.browser.as_ref().unwrap();
    assert_eq!(b.order, Sort::NameDesc);
    assert_eq!(b.selected().unwrap().name, "big");
    key(&mut app, Enter);
    assert_eq!(app.browser.as_ref().unwrap().cursor, 1);
    key(&mut app, Char('~'));
    key(&mut app, End);
    key(&mut app, PageDown);
    assert_eq!(app.browser.as_ref().unwrap().cursor, 3);
    key(&mut app, Home);
    app.handle(Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.browser.as_ref().unwrap().cursor, 3);
    key(&mut app, PageUp);
    key(&mut app, Up);
    assert_eq!(app.browser.as_ref().unwrap().cursor, 0);
}

#[test]
fn rescan_and_delete_update_selection_totals_and_sort_order() {
    use KeyCode::*;
    let tmp = fixture();
    let mut app = app(tmp.path());
    key(&mut app, Enter);
    let name = app
        .browser
        .as_ref()
        .unwrap()
        .selected()
        .unwrap()
        .name
        .clone();
    fs::write(tmp.path().join("big/new"), vec![7; 16384]).unwrap();
    key(&mut app, Char('r'));
    settle(&mut app);
    let b = app.browser.as_ref().unwrap();
    assert_eq!(b.selected().unwrap().name, name);
    assert_eq!((b.root.items(), b.current().items()), (10, 5));
    key(&mut app, Home); // largest is the new file
    key(&mut app, Char('d'));
    assert!(screen(&app, 80).contains(delete::TRASH));
    key(&mut app, Esc);
    assert!(tmp.path().join("big/new").exists());
    key(&mut app, Char('D'));
    key(&mut app, Char('y'));
    assert!(matches!(app.work, Some(Work::Delete { .. })));
    assert!(screen(&app, 80).contains("Deleting"));
    settle(&mut app);
    let (tree, _) = read(tmp.path(), &[]);
    let b = app.browser.as_ref().unwrap();
    assert!(!tmp.path().join("big/new").exists());
    assert_eq!((b.root.size, b.root.items()), (tree.size, 9));
    assert!(!app.status.as_ref().unwrap().failed);
    key(&mut app, Left);
    assert_eq!(
        app.browser.as_ref().unwrap().selected().unwrap().name,
        "big"
    );
}

#[test]
fn cancelling_a_rescan_keeps_the_view_and_the_next_comparison_baseline() {
    use KeyCode::*;
    let tmp = fixture();
    let mut app = app(tmp.path());
    app.resize(9);
    key(&mut app, Enter); // big
    key(&mut app, End);
    let b = app.browser.as_ref().unwrap();
    let selected = b.selected().unwrap().name.clone();
    let position = (b.cursor, b.scroll);
    let before = (b.root.size, b.root.items());
    assert!(b.scroll > 0);

    let added = tmp.path().join("big/nested/new");
    fs::write(&added, vec![17; 16_384]).unwrap();
    let delta = scan::disk_size(&open(tmp.path()).symlink_metadata("big/nested/new").unwrap());
    key(&mut app, Char('r'));
    assert!(screen(&app, 60).contains("Esc cancel"));
    key(&mut app, Esc);
    assert!(screen(&app, 60).contains("Cancelling rescan"));
    settle(&mut app);
    assert!(screen(&app, 60).contains("Rescan cancelled"));
    let b = app.browser.as_ref().unwrap();
    assert_eq!(b.relative_path(), Path::new("big"));
    assert_eq!(b.selected().unwrap().name, selected);
    assert_eq!((b.cursor, b.scroll), position);
    assert_eq!((b.root.size, b.root.items()), before);

    key(&mut app, Char('r'));
    settle(&mut app);
    assert!(screen(&app, 60).contains(&format!("+{} · +1 item", view::size(delta))));
    assert_eq!(app.browser.as_ref().unwrap().root.size, before.0 + delta);
    fs::remove_file(added).unwrap();
    key(&mut app, Char('r'));
    settle(&mut app);
    assert!(screen(&app, 60).contains(&format!("−{} · −1 item", view::size(delta))));
    key(&mut app, Char('r'));
    settle(&mut app);
    assert!(screen(&app, 60).contains("size and item count unchanged"));
}

#[test]
fn cancelled_scanner_returns_before_reading_entries() {
    let tmp = fixture();
    let progress = Progress::default();
    progress.cancel();
    let result = scan::scan(Ok(open(tmp.path())), tmp.path(), &opts(&[]), &progress);
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    assert_eq!(progress.dirs.load(Relaxed), 0);
}

#[test]
fn a_failed_permanent_delete_refreshes_the_browser_and_keeps_its_error() {
    use KeyCode::*;
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("gone");
    fs::write(&file, "contents").unwrap();
    let mut app = app(tmp.path());
    key(&mut app, Char('D'));
    fs::remove_file(file).unwrap();
    key(&mut app, Char('y'));
    settle(&mut app);
    assert!(app.browser.as_ref().unwrap().root.children().is_empty());
    assert!(app.status.as_ref().unwrap().failed);
    assert!(screen(&app, 80).contains("Delete failed"));
}

#[test]
fn large_permanent_delete_requires_exact_name_with_spaces() {
    use KeyCode::*;
    let tmp = tempdir().unwrap();
    fs::write(tmp.path().join("My Docs"), "test").unwrap();
    let mut app = app(tmp.path());
    app.browser
        .as_mut()
        .unwrap()
        .root
        .dir
        .as_mut()
        .unwrap()
        .children[0]
        .size = (1 << 30) + 1;
    key(&mut app, Char('D'));
    key(&mut app, Char('y'));
    key(&mut app, Enter);
    assert!(app.confirm.is_some() && app.work.is_none());
    key(&mut app, Esc);
    key(&mut app, Char('D'));
    for c in "My Dox".chars() {
        key(&mut app, Char(c));
    }
    key(&mut app, Backspace);
    for c in "cs".chars() {
        key(&mut app, Char(c));
    }
    key(&mut app, Enter);
    settle(&mut app);
    assert!(app.browser.as_ref().unwrap().root.children().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_names_keep_their_identity() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempdir().unwrap();
    for name in [OsStr::from_bytes(b"x\xff"), OsStr::from_bytes(b"x\xfe")] {
        fs::write(tmp.path().join(name), "x").unwrap();
    }
    let mut app = app(tmp.path());
    let b = app.browser.as_ref().unwrap();
    let victim = b.selected_path(tmp.path()).unwrap();
    key(&mut app, KeyCode::Char('D'));
    key(&mut app, KeyCode::Char('y'));
    settle(&mut app);
    assert!(!victim.exists());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn deeply_nested_scan_with_one_worker() {
    let tmp = tempdir().unwrap();
    let mut dir = open(tmp.path());
    for _ in 0..1200 {
        dir.create_dir("a").unwrap();
        dir = dir.open_dir("a").unwrap();
    }
    dir.write("leaf", b"data").unwrap();
    let options = Cli::parse_from(["dusty", "--threads", "1"])
        .options()
        .unwrap();
    let p = Progress::default();
    let root = scan::scan(Ok(open(tmp.path())), tmp.path(), &options, &p).unwrap();
    assert_eq!((root.items(), root.errors), (1201, 0));
    assert_eq!(p.dirs.load(Relaxed), 1201);
}

#[test]
fn reports_disk_allocation_on_unix_and_logical_size_on_windows() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("sparse");
    let file = fs::File::create(&path).unwrap();
    file.set_len(1 << 24).unwrap();
    drop(file);
    let metadata = fs::symlink_metadata(&path).unwrap();
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::fs::MetadataExt;
        metadata.blocks() * 512
    };
    #[cfg(windows)]
    let bytes = metadata.len();
    fs::hard_link(&path, tmp.path().join("second")).unwrap();
    let (tree, _) = read(tmp.path(), &[]);
    assert_eq!((tree.size, tree.items()), (2 * bytes, 2));
}

#[cfg(windows)]
#[test]
fn junctions_are_leaves_and_can_be_removed_without_touching_contents() {
    let tmp = tempdir().unwrap();
    fs::create_dir(tmp.path().join("scan")).unwrap();
    fs::create_dir(tmp.path().join("outside")).unwrap();
    fs::write(tmp.path().join("outside/keep"), b"keep").unwrap();
    let link = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J", r"scan\link", "outside"])
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        link.status.success(),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let root = tmp.path().join("scan").canonicalize().unwrap();
    let (tree, _) = read(&root, &[]);
    assert_eq!((child(&tree, "link").kind, tree.items()), (Kind::Link, 1));
    assert!(scan::open_directory(&open(&root), Path::new("link")).is_err());
    delete::delete(&open(&root), &root, Path::new("link"), Kind::Link, true).unwrap();
    assert!(tmp.path().join("outside/keep").exists());
}

#[cfg(windows)]
#[test]
fn recycling_a_verbatim_filename_preserves_its_normalized_sibling() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::write(root.join("name"), "keep").unwrap();
    fs::write(root.join("name."), "exact").unwrap();
    let dir = open(&root);
    assert!(delete::delete(&dir, &root, Path::new("name."), Kind::File, false).is_err());
    delete::delete(&dir, &root, Path::new("name."), Kind::File, true).unwrap();
    assert_eq!(fs::read_to_string(root.join("name")).unwrap(), "keep");
}

fn finish_find(app: &mut App) {
    while app.finder.as_ref().unwrap().pending() {
        app.poll();
    }
}

#[test]
fn find_scopes_to_current_directory_and_reveals_the_exact_file() {
    use KeyCode::*;
    let tmp = fixture();
    fs::write(tmp.path().join("outside.bin"), b"x").unwrap();
    fs::write(tmp.path().join("big/nested/b1.bin"), vec![0; 40000]).unwrap();
    let mut app = app(tmp.path());
    key(&mut app, Enter); // big
    key(&mut app, Char('n'));
    let previous = app
        .browser
        .as_ref()
        .unwrap()
        .selected()
        .unwrap()
        .name
        .clone();
    key(&mut app, Char('/'));
    finish_find(&mut app);
    assert_eq!(app.finder.as_ref().unwrap().matches, 4);

    app.handle(Event::Paste("OUTSIDE".into()));
    finish_find(&mut app);
    key(&mut app, Enter);
    assert!(screen(&app, 40).contains("No files match"));
    key(&mut app, Esc);
    assert_eq!(
        app.browser.as_ref().unwrap().selected().unwrap().name,
        previous
    );

    key(&mut app, Char('/'));
    app.handle(Event::Paste("B1.BIN".into()));
    finish_find(&mut app);
    assert_eq!(app.finder.as_ref().unwrap().matches, 2);
    key(&mut app, Enter);
    let b = app.browser.as_ref().unwrap();
    assert_eq!(
        b.selected_path(tmp.path()).unwrap(),
        tmp.path().join("big/nested/b1.bin")
    );
    key(&mut app, Left);
    assert_eq!(
        app.browser.as_ref().unwrap().selected().unwrap().name,
        "nested"
    );
}

#[test]
fn find_keeps_largest_matches_across_batches_and_restarts_on_edit() {
    use crate::finder::Finder;
    let mut root = Node::new("root".into(), Kind::Directory);
    let mut directory = Node::new("sub".into(), Kind::Directory);
    for i in (0..10000).rev() {
        let mut file = Node::new(format!("file-{i:05}").into(), Kind::File);
        file.size = i % 5;
        directory.dir.as_mut().unwrap().children.push(file);
    }
    root.dir.as_mut().unwrap().children.push(directory);
    let mut finder = Finder::new(3);
    finder.advance(&root);
    assert!(finder.pending());
    finder.set_query("no results".into());
    finder.advance(&root);
    finder.set_query("FiLe-".into());
    while finder.pending() {
        finder.advance(&root);
    }
    assert_eq!(finder.matches, 10000);
    let hits: Vec<_> = finder
        .results()
        .map(|(n, p)| (n, p.file_name().unwrap().to_str().unwrap()))
        .collect();
    assert_eq!(
        hits,
        [(4, "file-00004"), (4, "file-00009"), (4, "file-00014")]
    );
}

#[test]
fn excluded_contents_are_visible_in_directory_confirmation_and_rescans() {
    use KeyCode::*;
    let tmp = tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("folder/nested")).unwrap();
    let hidden = tmp.path().join("folder/nested/.keep");
    fs::write(&hidden, "keep").unwrap();
    let mut app = App::new(
        tmp.path().into(),
        open(tmp.path()),
        opts(&["--no-hidden"]),
        false,
    );
    settle(&mut app);
    assert_eq!(app.browser.as_ref().unwrap().root.skipped(), 1);
    key(&mut app, Char('d'));
    assert!(screen(&app, 70).contains("whole directory"));
    key(&mut app, Esc);
    key(&mut app, Char('D'));
    assert!(app.confirm.as_ref().unwrap().typed.is_some());
    key(&mut app, Char('y'));
    key(&mut app, Enter);
    assert!(app.work.is_none());
    assert!(hidden.exists());
    key(&mut app, Esc);
    key(&mut app, Enter);
    fs::remove_file(hidden).unwrap();
    key(&mut app, Char('r'));
    settle(&mut app);
    assert_eq!(app.browser.as_ref().unwrap().root.skipped(), 0);
    assert!(screen(&app, 80).contains("Scanned totals · size and item count unchanged"));
    key(&mut app, Left);
    key(&mut app, Char('D'));
    assert!(app.confirm.as_ref().unwrap().typed.is_none());
}

#[test]
fn read_only_allows_exploration_and_blocks_both_delete_actions() {
    use KeyCode::*;
    let tmp = fixture();
    let mut app = App::new(tmp.path().into(), open(tmp.path()), opts(&[]), true);
    settle(&mut app);
    assert!(screen(&app, 40).contains("Read-only"));
    for k in ['d', 'D'] {
        key(&mut app, Char(k));
        assert!(app.confirm.is_none() && app.work.is_none());
        assert!(app.status.as_ref().unwrap().message.contains("Read-only"));
    }
    key(&mut app, Char('/'));
    app.handle(Event::Paste("c.bin".into()));
    finish_find(&mut app);
    key(&mut app, Enter);
    assert_eq!(
        app.browser.as_ref().unwrap().selected().unwrap().name,
        "c.bin"
    );
    assert!(tmp.path().join("big/nested/c.bin").exists());
}
