use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use tidyvault_core::actions::{recycle_duplicates, RemoveRequest};
use tidyvault_core::{run_scan, Cache, Phase, ScanOptions, ScanResult};

fn write(p: &Path, data: &[u8]) -> PathBuf {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
    p.to_path_buf()
}

fn opts(root: &Path) -> ScanOptions {
    ScanOptions {
        roots: vec![root.to_path_buf()],
        threads: 2,
        ..Default::default()
    }
}

fn scan(o: &ScanOptions, cache: &mut Cache) -> ScanResult {
    run_scan(o, cache, &AtomicBool::new(false), |_| {}).unwrap()
}

fn group_paths(r: &ScanResult) -> Vec<Vec<String>> {
    let mut v: Vec<Vec<String>> = r
        .groups
        .iter()
        .map(|g| {
            let mut p: Vec<String> = g
                .files
                .iter()
                .map(|f| {
                    Path::new(&f.path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            p.sort();
            p
        })
        .collect();
    v.sort();
    v
}

/// Big enough to need a separate full hash, identical start and end, different middle.
fn big(fill: u8, middle: u8) -> Vec<u8> {
    let mut v = vec![fill; 1024 * 1024];
    v[512 * 1024] = middle;
    v
}

#[test]
fn finds_exact_duplicates_and_ignores_lookalikes() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("a/book.pdf"), b"same content");
    write(&r.join("b/book copy.pdf"), b"same content");
    write(&r.join("b/other.pdf"), b"diff content"); // same size, different bytes
    write(&r.join("m/movie1.mkv"), &big(7, 1));
    write(&r.join("m/movie2.mkv"), &big(7, 1));
    write(&r.join("m/movie3.mkv"), &big(7, 2)); // same size + partial hash, different middle
    write(&r.join("empty1.txt"), b"");
    write(&r.join("empty2.txt"), b"");

    let mut cache = Cache::open_in_memory().unwrap();
    let res = scan(&opts(r), &mut cache);
    assert_eq!(
        group_paths(&res),
        vec![
            vec!["book copy.pdf", "book.pdf"],
            vec!["movie1.mkv", "movie2.mkv"]
        ]
    );
    assert_eq!(res.files_scanned, 6, "zero-byte files are ignored");
    assert_eq!(res.duplicate_files, 2);
    assert_eq!(res.wasted_bytes, 12 + 1024 * 1024);
    // Biggest waste first.
    assert!(res.groups[0].files[0].path.ends_with("movie1.mkv"));
    assert!(res.groups[0].files[0].modified.is_some());
}

#[test]
fn rescans_use_the_cache() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("x/1.mkv"), &big(1, 1));
    write(&r.join("y/2.mkv"), &big(1, 1));
    let mut cache = Cache::open_in_memory().unwrap();
    let first = scan(&opts(r), &mut cache);
    assert_eq!(first.groups.len(), 1);
    assert_eq!(first.cache_hits, 0);
    assert!(first.bytes_hashed > 0);

    let second = scan(&opts(r), &mut cache);
    assert_eq!(second.groups.len(), 1);
    assert_eq!(second.cache_hits, 2);
    assert_eq!(second.files_hashed, 0);
    assert_eq!(second.bytes_hashed, 0);
}

#[test]
fn filters_by_type_size_and_depth() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("a.EPUB"), b"1234567890");
    write(&r.join("sub/a.epub"), b"1234567890");
    write(&r.join("c.pdf"), b"1234567890");
    write(&r.join("d.pdf"), b"1234567890");
    write(&r.join("s1.epub"), b"xy");
    write(&r.join("s2.epub"), b"xy");

    let mut cache = Cache::open_in_memory().unwrap();
    let mut o = opts(r);
    o.extensions = vec![".epub".into()];
    assert_eq!(
        group_paths(&scan(&o, &mut cache)),
        vec![vec!["a.EPUB", "a.epub"], vec!["s1.epub", "s2.epub"]]
    );

    o.min_size = 5;
    assert_eq!(
        group_paths(&scan(&o, &mut cache)),
        vec![vec!["a.EPUB", "a.epub"]]
    );

    o.recursive = false;
    o.include_library = false;
    assert!(
        scan(&o, &mut cache).groups.is_empty(),
        "sub/ is not scanned"
    );
}

#[test]
fn new_batch_is_compared_against_earlier_batches() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("batch1/book.pdf"), b"the same book");
    write(&r.join("batch2/book (1).pdf"), b"the same book");
    let mut cache = Cache::open_in_memory().unwrap();

    let first = scan(&opts(&r.join("batch1")), &mut cache);
    assert!(first.groups.is_empty());

    let second = scan(&opts(&r.join("batch2")), &mut cache);
    assert_eq!(group_paths(&second), vec![vec!["book (1).pdf", "book.pdf"]]);
    assert_eq!(second.library_files_compared, 1);
    let lib = second.groups[0]
        .files
        .iter()
        .find(|f| f.from_library)
        .unwrap();
    assert!(lib.path.contains("batch1"));

    // Turned off: batch2 alone has no duplicates.
    let mut o = opts(&r.join("batch2"));
    o.include_library = false;
    assert!(scan(&o, &mut cache).groups.is_empty());

    // A library file that was deleted meanwhile is forgotten.
    fs::remove_file(r.join("batch1/book.pdf")).unwrap();
    assert!(scan(&opts(&r.join("batch2")), &mut cache).groups.is_empty());
}

#[cfg(unix)]
#[test]
fn hard_links_are_not_reported_as_waste() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let a = write(&r.join("a.pdf"), b"linked content");
    fs::hard_link(&a, r.join("b.pdf")).unwrap();
    let mut cache = Cache::open_in_memory().unwrap();
    assert!(scan(&opts(r), &mut cache).groups.is_empty());

    write(&r.join("c.pdf"), b"linked content");
    let res = scan(&opts(r), &mut cache);
    assert_eq!(res.groups.len(), 1);
    assert_eq!(res.groups[0].files.len(), 3);
    assert_eq!(res.wasted_bytes, 14, "two links count as one copy");
}

#[test]
fn hidden_and_system_folders_are_skipped() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("a.pdf"), b"content!");
    write(&r.join("$RECYCLE.BIN/b.pdf"), b"content!");
    #[cfg(unix)]
    write(&r.join(".hidden/c.pdf"), b"content!");
    let mut cache = Cache::open_in_memory().unwrap();
    assert!(scan(&opts(r), &mut cache).groups.is_empty());
}

#[test]
fn cancel_returns_quickly_and_reports_it() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("a.pdf"), b"content!");
    write(&r.join("b.pdf"), b"content!");
    let mut cache = Cache::open_in_memory().unwrap();
    let res = run_scan(&opts(r), &mut cache, &AtomicBool::new(true), |_| {}).unwrap();
    assert!(res.cancelled);
    assert!(res.groups.is_empty());
}

#[test]
fn reports_progress_and_finishes_with_done() {
    let d = tempfile::tempdir().unwrap();
    write(&d.path().join("a.pdf"), b"content!");
    let last = Mutex::new(None);
    let mut cache = Cache::open_in_memory().unwrap();
    run_scan(&opts(d.path()), &mut cache, &AtomicBool::new(false), |p| {
        *last.lock().unwrap() = Some(p.phase);
    })
    .unwrap();
    assert_eq!(*last.lock().unwrap(), Some(Phase::Done));
}

#[test]
fn missing_root_is_an_error() {
    let mut cache = Cache::open_in_memory().unwrap();
    let o = opts(Path::new("/definitely/not/here"));
    assert!(run_scan(&o, &mut cache, &AtomicBool::new(false), |_| {}).is_err());
}

#[test]
fn recycle_refuses_unsafe_requests() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let a = write(&r.join("a.pdf"), b"content!");
    let b = write(&r.join("b.pdf"), b"content!");
    let req = |path: &Path, keep: &Path, size| RemoveRequest {
        path: path.to_string_lossy().into(),
        keep_path: keep.to_string_lossy().into(),
        size,
        modified: None,
        keep_modified: None,
    };
    let out = recycle_duplicates(
        &[
            req(&a, &a, 8),                  // same file
            req(&a, &r.join("gone.pdf"), 8), // kept copy missing
            req(&a, &b, 9),                  // size changed
        ],
        &mut Cache::open_in_memory().unwrap(),
    );
    assert!(out.iter().all(|o| !o.ok && o.error.is_some()), "{out:?}");
    assert!(a.exists() && b.exists());

    // Kept copy rewritten with different content of the same length after the scan.
    let mut r = req(&a, &b, 8);
    r.keep_modified = Some(1);
    let out = recycle_duplicates(&[r], &mut Cache::open_in_memory().unwrap());
    assert!(!out[0].ok, "{out:?}");
    assert!(a.exists());
}

#[cfg(unix)]
#[test]
fn library_files_respect_hidden_filter() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("batch1/.secret/book.pdf"), b"same book");
    write(&r.join("batch2/book.pdf"), b"same book");
    let mut cache = Cache::open_in_memory().unwrap();
    let mut o = opts(&r.join("batch1"));
    o.include_hidden = true;
    scan(&o, &mut cache);
    // Second batch scanned without hidden files: the hidden library copy must not show up.
    assert!(scan(&opts(&r.join("batch2")), &mut cache).groups.is_empty());
    let mut o = opts(&r.join("batch2"));
    o.include_hidden = true;
    assert_eq!(scan(&o, &mut cache).groups.len(), 1);
}

mod merge_and_undo {
    use super::*;
    use tidyvault_core::actions::{hardlink_duplicates, undo_batch};
    use tidyvault_core::fileid::file_identity;

    fn req(path: &Path, keep: &Path) -> RemoveRequest {
        RemoveRequest {
            path: path.to_string_lossy().into(),
            keep_path: keep.to_string_lossy().into(),
            size: fs::metadata(path).unwrap().len(),
            modified: None,
            keep_modified: None,
        }
    }

    #[test]
    fn hardlink_merge_then_undo() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let a = write(&r.join("x/a.pdf"), b"identical bytes");
        let b = write(&r.join("y/b.pdf"), b"identical bytes");
        let mut cache = Cache::open_in_memory().unwrap();
        assert_eq!(scan(&opts(r), &mut cache).groups.len(), 1);

        let out = hardlink_duplicates(&[req(&a, &b)], &mut cache);
        assert!(out[0].ok, "{out:?}");
        assert_eq!(file_identity(&a), file_identity(&b));
        assert_eq!(fs::read(&a).unwrap(), b"identical bytes");
        assert!(
            scan(&opts(r), &mut cache).groups.is_empty(),
            "linked copies are not waste"
        );
        // No temp files left behind.
        assert_eq!(fs::read_dir(r.join("x")).unwrap().count(), 1);

        // Linking again is a no-op and is not logged.
        assert!(hardlink_duplicates(&[req(&a, &b)], &mut cache)[0].ok);
        let history = cache.history(10).unwrap();
        assert_eq!(history.len(), 1);

        let undone = undo_batch(&mut cache, history[0].batch_id).unwrap();
        assert!(undone[0].ok, "{undone:?}");
        assert_ne!(file_identity(&a), file_identity(&b));
        assert_eq!(fs::read(&a).unwrap(), b"identical bytes");
        assert!(cache.history(10).unwrap()[0].items[0].undone);
        // Undoing twice does nothing.
        assert!(undo_batch(&mut cache, history[0].batch_id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn hardlink_refuses_when_kept_copy_changed() {
        let d = tempfile::tempdir().unwrap();
        let a = write(&d.path().join("a.pdf"), b"same");
        let b = write(&d.path().join("b.pdf"), b"same");
        let mut r = req(&a, &b);
        r.keep_modified = Some(1);
        let out = hardlink_duplicates(&[r], &mut Cache::open_in_memory().unwrap());
        assert!(!out[0].ok);
        assert_ne!(file_identity(&a), file_identity(&b));
    }

    #[test]
    fn hardlink_refuses_when_contents_differ_despite_same_size_and_mtime() {
        let d = tempfile::tempdir().unwrap();
        let a = write(&d.path().join("a.pdf"), b"original");
        let b = write(&d.path().join("b.pdf"), b"original");
        let r = req(&a, &b);
        let mtime = fs::metadata(&a).unwrap().modified().unwrap();
        fs::write(&a, b"EDITED!!").unwrap(); // same length
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let out = hardlink_duplicates(&[r], &mut Cache::open_in_memory().unwrap());
        assert!(!out[0].ok, "{out:?}");
        assert_eq!(fs::read(&a).unwrap(), b"EDITED!!");
    }

    #[test]
    fn undo_restores_the_right_copy_when_a_path_was_recycled_twice() {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let d = tempfile::tempdir_in(home).unwrap();
        let a = d.path().join("a.pdf");
        let b = write(&d.path().join("b.pdf"), b"version1");
        let mut cache = Cache::open_in_memory().unwrap();
        write(&a, b"version1");
        assert!(recycle_duplicates(&[req(&a, &b)], &mut cache)[0].ok);
        let first = cache.history(1).unwrap()[0].batch_id;
        // Recycle-bin timestamps have one-second resolution.
        std::thread::sleep(std::time::Duration::from_millis(2100));
        fs::write(&b, b"version2").unwrap();
        write(&a, b"version2");
        assert!(recycle_duplicates(&[req(&a, &b)], &mut cache)[0].ok);
        let out = undo_batch(&mut cache, first).unwrap();
        assert!(out[0].ok, "{out:?}");
        assert_eq!(fs::read(&a).unwrap(), b"version1");
    }

    #[test]
    fn recycle_then_undo_restores_the_file() {
        // Use a folder in the home directory so the user's Trash is on the same filesystem.
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let d = tempfile::tempdir_in(home).unwrap();
        let a = write(&d.path().join("a.pdf"), b"restore me");
        let b = write(&d.path().join("b.pdf"), b"restore me");
        let mut cache = Cache::open_in_memory().unwrap();
        assert!(recycle_duplicates(&[req(&a, &b)], &mut cache)[0].ok);
        assert!(!a.exists());
        let batch = cache.history(1).unwrap()[0].batch_id;
        let out = undo_batch(&mut cache, batch).unwrap();
        assert!(out[0].ok, "{out:?}");
        assert_eq!(fs::read(&a).unwrap(), b"restore me");
    }
}

#[cfg(unix)]
#[test]
fn undo_recycle_finds_file_logged_under_another_path_spelling() {
    // Like a Windows 8.3 short name: the logged folder path is an alias of the real one.
    use tidyvault_core::actions::undo_batch;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = tempfile::tempdir_in(home).unwrap();
    let real = d.path().join("real");
    let a = write(&real.join("a.pdf"), b"alias me");
    write(&real.join("b.pdf"), b"alias me");
    std::os::unix::fs::symlink(&real, d.path().join("alias")).unwrap();
    let via_alias = d.path().join("alias/a.pdf");
    let mut cache = Cache::open_in_memory().unwrap();
    let req = RemoveRequest {
        path: via_alias.to_string_lossy().into(),
        keep_path: d.path().join("alias/b.pdf").to_string_lossy().into(),
        size: 8,
        modified: None,
        keep_modified: None,
    };
    assert!(recycle_duplicates(&[req], &mut cache)[0].ok);
    assert!(!a.exists());
    let batch = cache.history(1).unwrap()[0].batch_id;
    let out = undo_batch(&mut cache, batch).unwrap();
    assert!(out[0].ok, "{out:?}");
    assert!(a.exists());
}

mod organize {
    use super::*;
    use std::collections::HashMap;
    use tidyvault_core::actions::undo_batch;
    use tidyvault_core::organize::{
        apply_moves, plan_organize, MoveRequest, MoveStatus, OrganizeOptions,
    };

    fn options(src: &Path, dest: &Path) -> OrganizeOptions {
        let mut templates = HashMap::new();
        templates.insert(
            "ebooks".to_string(),
            "Ebooks/{author}/{author} - {title}.{ext}".to_string(),
        );
        templates.insert(
            "video".to_string(),
            "Movies/{title} ({year})/{name}.{ext}".to_string(),
        );
        OrganizeOptions {
            roots: vec![src.to_path_buf()],
            recursive: true,
            destination: dest.to_path_buf(),
            templates,
            ..Default::default()
        }
    }

    fn accept(plan: &[tidyvault_core::organize::PlannedMove]) -> Vec<MoveRequest> {
        plan.iter()
            .filter(|m| m.status == MoveStatus::Ready)
            .map(|m| MoveRequest {
                from: m.from.clone(),
                to: m.to.clone(),
                size: m.size,
                modified: m.modified,
            })
            .collect()
    }

    fn rel(dest: &Path, p: &str) -> String {
        Path::new(p)
            .strip_prefix(dest)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    }

    #[test]
    fn preview_apply_and_undo() {
        let d = tempfile::tempdir().unwrap();
        let (src, dest) = (d.path().join("in"), d.path().join("lib"));
        write(&src.join("misc/Frank Herbert - Dune.pdf"), b"dune");
        write(&src.join("misc/deeper/Arrival.2016.1080p.mkv"), b"movie");
        write(&src.join("notes.txt"), b"not organized"); // no template for "other"

        let plan =
            plan_organize(&options(&src, &dest), &AtomicBool::new(false), |_, _| {}).unwrap();
        let mut targets: Vec<String> = plan.iter().map(|m| rel(&dest, &m.to)).collect();
        targets.sort();
        assert_eq!(
            targets,
            vec![
                "Ebooks/Frank Herbert/Frank Herbert - Dune.pdf",
                "Movies/Arrival (2016)/Arrival.2016.1080p.mkv"
            ]
        );
        assert!(
            src.join("misc/Frank Herbert - Dune.pdf").exists(),
            "preview changes nothing"
        );

        let mut cache = Cache::open_in_memory().unwrap();
        let out = apply_moves(&accept(&plan), std::slice::from_ref(&src), &mut cache);
        assert!(out.iter().all(|o| o.ok), "{out:?}");
        assert_eq!(
            fs::read(dest.join("Ebooks/Frank Herbert/Frank Herbert - Dune.pdf")).unwrap(),
            b"dune"
        );
        assert!(!src.join("misc").exists(), "emptied folders are removed");
        assert!(src.join("notes.txt").exists() && src.exists());

        // Planning the library again: everything is already in place.
        let again =
            plan_organize(&options(&dest, &dest), &AtomicBool::new(false), |_, _| {}).unwrap();
        assert!(
            again.iter().all(|m| m.status == MoveStatus::AlreadyThere),
            "{again:?}"
        );

        let batch = cache.history(1).unwrap()[0].batch_id;
        let undone = undo_batch(&mut cache, batch).unwrap();
        assert!(undone.iter().all(|o| o.ok), "{undone:?}");
        assert_eq!(
            fs::read(src.join("misc/deeper/Arrival.2016.1080p.mkv")).unwrap(),
            b"movie"
        );
        assert!(!dest
            .join("Ebooks/Frank Herbert/Frank Herbert - Dune.pdf")
            .exists());
    }

    #[test]
    fn name_clashes_get_a_suffix_and_duplicates_are_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let (src, dest) = (d.path().join("in"), d.path().join("lib"));
        write(&src.join("a/Ann - Book.pdf"), b"first edition");
        write(&src.join("b/Ann - Book.pdf"), b"second edition");
        write(&src.join("c/Bob - Same.pdf"), b"identical");
        write(&dest.join("Ebooks/Bob/Bob - Same.pdf"), b"identical");

        let plan =
            plan_organize(&options(&src, &dest), &AtomicBool::new(false), |_, _| {}).unwrap();
        // Paths use '\\' on Windows; compare with '/'.
        let by_from = |s: &str| {
            plan.iter()
                .find(|m| m.from.replace('\\', "/").contains(s))
                .unwrap()
                .clone()
        };
        assert_eq!(
            rel(&dest, &by_from("a/Ann").to),
            "Ebooks/Ann/Ann - Book.pdf"
        );
        assert_eq!(
            rel(&dest, &by_from("b/Ann").to),
            "Ebooks/Ann/Ann - Book (2).pdf"
        );
        assert_eq!(by_from("c/Bob").status, MoveStatus::Duplicate);
    }

    #[test]
    fn apply_refuses_to_overwrite_and_rechecks_files() {
        let d = tempfile::tempdir().unwrap();
        let (src, dest) = (d.path().join("in"), d.path().join("lib"));
        write(&src.join("Ann - Book.pdf"), b"book");
        let plan =
            plan_organize(&options(&src, &dest), &AtomicBool::new(false), |_, _| {}).unwrap();
        let reqs = accept(&plan);
        write(Path::new(&reqs[0].to), b"appeared meanwhile");
        let out = apply_moves(&reqs, &[], &mut Cache::open_in_memory().unwrap());
        assert!(!out[0].ok);
        assert_eq!(
            fs::read(Path::new(&reqs[0].to)).unwrap(),
            b"appeared meanwhile"
        );
        assert!(src.join("Ann - Book.pdf").exists());
    }

    #[test]
    fn bad_template_is_rejected_before_anything_happens() {
        let d = tempfile::tempdir().unwrap();
        let mut o = options(d.path(), d.path());
        o.templates.insert("ebooks".into(), "../{title}".into());
        assert!(plan_organize(&o, &AtomicBool::new(false), |_, _| {}).is_err());
    }
}
