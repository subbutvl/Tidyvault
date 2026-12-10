//! End-to-end tests for Similar files.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use tidyvault_core::similar::{find_similar, SimilarOptions};

fn write_epub(path: &Path, title: &str, author: &str) {
    let opf = format!(
        r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0">
        <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
          <dc:title>{title}</dc:title><dc:creator>{author}</dc:creator>
        </metadata></package>"#
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let o =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, body) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#,
        ),
        ("content.opf", opf.as_str()),
    ] {
        zip.start_file(name, o).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn put(dir: &Path, rel: &str, bytes: usize) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, vec![b'x'; bytes]).unwrap();
}

#[test]
fn finds_the_same_work_in_other_formats_and_qualities() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    // Books: one EPUB with real tags, the same book named by file name in other formats.
    write_epub(&d.join("books/a/dm.epub"), "Dune Messiah", "Frank Herbert");
    put(d, "books/b/Frank Herbert - Dune Messiah.pdf", 300);
    put(
        d,
        "books/c/Herbert, Frank - Dune Messiah (1969) [retail].mobi",
        200,
    );
    // Same title, different author: a different book.
    put(d, "books/Jane Doe - Dune Messiah.pdf", 100);
    // A book with no twin.
    put(d, "books/Ted Chiang - Exhalation.epub", 100);

    // Movies: same film in two qualities; a different film with the same title and year far apart.
    put(d, "movies/Arrival.2016.1080p.BluRay.x264.mkv", 900);
    put(d, "movies/old/Arrival (2016) [720p] WEB-DL.mp4", 400);
    put(d, "movies/Arrival.1990.DVDRip.avi", 300);
    // Episodes of a show are not copies of each other.
    put(d, "tv/Show.Name.S01E01.720p.mkv", 100);
    put(d, "tv/Show.Name.S01E02.720p.mkv", 100);
    put(d, "tv/Show Name - 1x02 - Other release.mp4", 120);

    // Comics: same issue as CBR and CBZ; volume 1 is something else.
    put(d, "comics/Saga 012 (2013) (Digital).cbr", 500);
    put(d, "comics/x/Saga #12.cbz", 450);
    put(d, "comics/Saga Vol. 01.cbz", 450);

    // Audio: chapters of one audiobook are not matched with each other.
    put(d, "audio/Dune/Dune - Part 01.mp3", 50);
    put(d, "audio/Dune/Dune - Part 02.mp3", 50);
    // The same audiobook as a single M4B in two places.
    put(d, "audio/Frank Herbert - Children of Dune.m4b", 80);
    put(d, "audio/copy/Frank Herbert - Children of Dune.m4b", 70);

    let res = find_similar(
        &SimilarOptions {
            roots: vec![d.to_path_buf()],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    let summary: Vec<(String, Vec<String>)> = res
        .groups
        .iter()
        .map(|g| {
            let mut names: Vec<String> = g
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
            names.sort();
            (g.category.clone(), names)
        })
        .collect();
    let find = |name: &str| {
        res.groups
            .iter()
            .find(|g| g.files.iter().any(|f| f.path.ends_with(name)))
    };

    let books = find("dm.epub").expect("books matched");
    assert_eq!(books.files.len(), 3, "{summary:?}");
    assert_eq!(books.reason, "same title and author");
    assert!(books.label.starts_with("Dune Messiah"));
    // EPUB is the preferred format to keep.
    assert!(books.files[books.suggested_keep].path.ends_with("dm.epub"));
    assert!(find("Jane Doe - Dune Messiah.pdf").is_none(), "{summary:?}");
    assert!(find("Exhalation.epub").is_none());

    let movie = find("Arrival.2016.1080p.BluRay.x264.mkv").expect("movie matched");
    assert_eq!(movie.files.len(), 2, "{summary:?}");
    assert_eq!(movie.label, "Arrival (2016)");
    let kept = &movie.files[movie.suggested_keep];
    assert_eq!(kept.quality.as_deref(), Some("1080p BluRay"));
    assert_eq!(movie.extra_bytes, 400);
    assert!(find("Arrival.1990.DVDRip.avi").is_none());

    let ep = find("Show Name - 1x02 - Other release.mp4").expect("episode matched");
    assert_eq!(ep.files.len(), 2, "{summary:?}");
    assert_eq!(ep.label, "Show Name · S1E2");
    assert!(find("Show.Name.S01E01.720p.mkv").is_none());

    let comic = find("Saga #12.cbz").expect("comic matched");
    assert_eq!(comic.files.len(), 2, "{summary:?}");
    assert_eq!(comic.reason, "same series and issue");
    assert!(find("Saga Vol. 01.cbz").is_none());

    assert!(find("Dune - Part 01.mp3").is_none(), "{summary:?}");
    let audio = find("Children of Dune.m4b").expect("audiobook matched");
    assert_eq!(audio.files.len(), 2);

    assert_eq!(res.groups.len(), 5, "{summary:?}");
    // Largest savings first.
    assert!(res
        .groups
        .windows(2)
        .all(|w| w[0].extra_bytes >= w[1].extra_bytes));
}

#[cfg(unix)]
#[test]
fn hard_links_are_one_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    put(d, "a/Ted Chiang - Exhalation.epub", 100);
    std::fs::create_dir_all(d.join("b")).unwrap();
    std::fs::hard_link(
        d.join("a/Ted Chiang - Exhalation.epub"),
        d.join("b/Ted Chiang - Exhalation.epub"),
    )
    .unwrap();
    let res = find_similar(
        &SimilarOptions {
            roots: vec![d.to_path_buf()],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert!(res.groups.is_empty());
}

#[test]
fn only_chosen_kinds_and_bad_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    put(d, "Arrival.2016.1080p.mkv", 10);
    put(d, "x/Arrival.2016.720p.mkv", 10);
    let res = find_similar(
        &SimilarOptions {
            roots: vec![d.to_path_buf()],
            categories: vec!["ebooks".into()],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert_eq!(res.files_scanned, 0);
    assert!(res.groups.is_empty());
    assert!(find_similar(
        &SimilarOptions {
            roots: vec![d.join("missing")],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .is_err());
}

#[test]
fn similar_removal_keeps_a_different_sized_copy() {
    use tidyvault_core::actions::{check_removable, check_removable_similar, RemoveRequest};
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    put(d, "Dune.pdf", 300);
    put(d, "Dune.epub", 100);
    let req = RemoveRequest {
        path: d.join("Dune.pdf").to_string_lossy().into(),
        keep_path: d.join("Dune.epub").to_string_lossy().into(),
        size: 300,
        modified: None,
        keep_modified: None,
        keep_size: None,
        folder: false,
    };
    assert!(
        check_removable(&req).is_err(),
        "exact-duplicate check wants equal sizes"
    );
    assert!(check_removable_similar(&req).is_ok());
    let gone = RemoveRequest {
        keep_path: d.join("missing.epub").to_string_lossy().into(),
        ..req.clone()
    };
    assert!(check_removable_similar(&gone).is_err());
    let same = RemoveRequest {
        keep_path: req.path.clone(),
        ..req.clone()
    };
    assert!(check_removable_similar(&same).is_err());
    // The kept copy was swapped for a different file since the search.
    let swapped = RemoveRequest {
        keep_size: Some(99),
        ..req.clone()
    };
    assert!(check_removable_similar(&swapped).is_err());
    let known = RemoveRequest {
        keep_size: Some(100),
        ..req.clone()
    };
    assert!(check_removable_similar(&known).is_ok());
    let changed = RemoveRequest { size: 299, ..req };
    assert!(check_removable_similar(&changed).is_err());
}

/// A minimal MP4 that says it lasts `secs` seconds.
fn mp4(secs: u32) -> Vec<u8> {
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&600u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&(secs * 600).to_be_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(&(16 + mvhd.len() as u32).to_be_bytes());
    out.extend_from_slice(b"moov");
    out.extend_from_slice(&(8 + mvhd.len() as u32).to_be_bytes());
    out.extend_from_slice(b"mvhd");
    out.extend_from_slice(&mvhd);
    out
}

#[test]
fn close_titles_match_and_lengths_split() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let put_bytes = |rel: &str, b: Vec<u8>| {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    };
    // A typo in one copy's name.
    put(d, "books/Stephen King - The Shawshank Redemption.epub", 100);
    put(d, "old/Stephen King - Shawshank Redemtion.pdf", 300);
    // Sequels never merge.
    put(d, "movies/Saw II (2005).mkv", 10);
    put(d, "movies/Saw III (2006).mkv", 10);
    // Same title and year: two copies of the theatrical cut and one much longer cut.
    put_bytes("movies/Blade Runner (1982) 1080p.mp4", mp4(117 * 60));
    put_bytes("x/Blade Runner (1982) 720p.mp4", mp4(117 * 60 + 20));
    put_bytes("y/Blade Runner (1982) Final Cut.mp4", mp4(140 * 60));

    let res = find_similar(
        &SimilarOptions {
            roots: vec![d.to_path_buf()],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    let find = |name: &str| {
        res.groups
            .iter()
            .find(|g| g.files.iter().any(|f| f.path.ends_with(name)))
    };
    let books = find("Shawshank Redemtion.pdf").expect("typo matched");
    assert_eq!(books.files.len(), 2);
    assert!(books.fuzzy);
    assert!(
        books.reason.starts_with("similar title"),
        "{}",
        books.reason
    );
    assert!(find("Saw II (2005).mkv").is_none());
    let br = find("Blade Runner (1982) 1080p.mp4").expect("same cut matched");
    assert_eq!(br.files.len(), 2, "{:?}", br.files);
    assert!(br.reason.ends_with("same length"), "{}", br.reason);
    assert_eq!(br.files[0].duration_ms, Some(117 * 60 * 1000));
    assert!(!br.fuzzy);
    assert!(find("Final Cut.mp4").is_none());
}

#[test]
fn audiobook_folders_are_one_copy() {
    use tidyvault_core::actions::{check_removable_similar, RemoveRequest};
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    put(d, "audio/Frank Herbert - Dune/01.mp3", 100);
    put(d, "audio/Frank Herbert - Dune/02.mp3", 100);
    put(d, "audio/Frank Herbert - Dune/cover.jpg", 7);
    put(d, "backup/Frank Herbert - Dune/Part 1.mp3", 120);
    put(d, "backup/Frank Herbert - Dune/Part 2.mp3", 120);
    put(d, "backup/Frank Herbert - Dune/Part 3.mp3", 120);
    put(d, "single/Frank Herbert - Dune.m4b", 300);
    // A folder holding another folder is never taken as one copy.
    put(d, "nested/Frank Herbert - Dune/01.mp3", 100);
    put(d, "nested/Frank Herbert - Dune/02.mp3", 100);
    put(d, "nested/Frank Herbert - Dune/extra/notes.txt", 1);
    // A folder of M4Bs holds separate books, not chapters.
    put(d, "books/Frank Herbert - Dune Messiah.m4b", 50);
    put(d, "books/Frank Herbert - Children of Dune.m4b", 50);

    let res = find_similar(
        &SimilarOptions {
            roots: vec![d.to_path_buf()],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    let summary: Vec<Vec<String>> = res
        .groups
        .iter()
        .map(|g| g.files.iter().map(|f| f.path.clone()).collect())
        .collect();
    assert_eq!(res.groups.len(), 1, "{summary:?}");
    let g = &res.groups[0];
    assert_eq!(g.category, "audio");
    assert_eq!(g.files.len(), 3, "{summary:?}");
    let folders: Vec<_> = g.files.iter().filter(|f| f.folder).collect();
    assert_eq!(folders.len(), 2);
    let audio = folders.iter().find(|f| f.path.contains("audio")).unwrap();
    assert_eq!(audio.size, 207, "cover counts with the folder");
    assert_eq!(audio.file_count, Some(2));
    assert!(g.files[g.suggested_keep].path.ends_with("Dune.m4b"));

    // Removing a folder: allowed while it holds what the search saw, keeping the M4B.
    let keep = g.files.iter().find(|f| !f.folder).unwrap();
    let req = RemoveRequest {
        path: audio.path.clone(),
        keep_path: keep.path.clone(),
        size: audio.size,
        modified: audio.modified,
        keep_modified: keep.modified,
        keep_size: Some(keep.size),
        folder: true,
    };
    assert!(check_removable_similar(&req).is_ok());
    // Not as a plain file.
    assert!(check_removable_similar(&RemoveRequest {
        folder: false,
        ..req.clone()
    })
    .is_err());
    // Keeping a folder works too, compared by its contents.
    let backup = folders.iter().find(|f| f.path.contains("backup")).unwrap();
    assert!(check_removable_similar(&RemoveRequest {
        keep_path: backup.path.clone(),
        keep_size: Some(backup.size),
        keep_modified: backup.modified,
        ..req.clone()
    })
    .is_ok());
    // A new file in the folder, or a subfolder: refused.
    put(d, "audio/Frank Herbert - Dune/03.mp3", 100);
    assert!(check_removable_similar(&req).is_err());
    std::fs::remove_file(d.join("audio/Frank Herbert - Dune/03.mp3")).unwrap();
    std::fs::create_dir(d.join("audio/Frank Herbert - Dune/sub")).unwrap();
    assert!(check_removable_similar(&req).is_err());
}

#[test]
fn audiobooks_on_discs_are_one_copy() {
    use tidyvault_core::actions::{check_removable_similar, RemoveRequest};
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    put(d, "audio/Frank Herbert - Dune/CD1/01.mp3", 100);
    put(d, "audio/Frank Herbert - Dune/CD1/02.mp3", 100);
    put(d, "audio/Frank Herbert - Dune/CD2/01.mp3", 100);
    put(d, "audio/Frank Herbert - Dune/cover.jpg", 7);
    // One track per disc: still one book, not two single-file books.
    put(d, "other/Frank Herbert - Dune/Disc 1/a.mp3", 150);
    put(d, "other/Frank Herbert - Dune/Disc 2/b.mp3", 150);
    put(d, "single/Frank Herbert - Dune.m4b", 300);

    let res = find_similar(
        &SimilarOptions {
            roots: vec![d.to_path_buf()],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    let summary: Vec<Vec<String>> = res
        .groups
        .iter()
        .map(|g| g.files.iter().map(|f| f.path.clone()).collect())
        .collect();
    assert_eq!(res.groups.len(), 1, "{summary:?}");
    let g = &res.groups[0];
    assert_eq!(g.files.len(), 3, "{summary:?}");
    let audio = g.files.iter().find(|f| f.path.contains("audio")).unwrap();
    assert!(audio.folder);
    assert!(
        audio.path.ends_with("Frank Herbert - Dune"),
        "{}",
        audio.path
    );
    assert_eq!(audio.file_count, Some(3));
    assert_eq!(audio.size, 307);
    let other = g.files.iter().find(|f| f.path.contains("other")).unwrap();
    assert!(other.folder);
    assert_eq!(other.file_count, Some(2));

    let keep = g.files.iter().find(|f| !f.folder).unwrap();
    let req = RemoveRequest {
        path: audio.path.clone(),
        keep_path: keep.path.clone(),
        size: audio.size,
        modified: audio.modified,
        keep_modified: keep.modified,
        keep_size: Some(keep.size),
        folder: true,
    };
    assert!(check_removable_similar(&req).is_ok());
    // A new track on a disc changes the folder.
    put(d, "audio/Frank Herbert - Dune/CD2/02.mp3", 100);
    assert!(check_removable_similar(&req).is_err());
    std::fs::remove_file(d.join("audio/Frank Herbert - Dune/CD2/02.mp3")).unwrap();
    assert!(check_removable_similar(&req).is_ok());
    // A folder that is not a disc: refused.
    std::fs::create_dir(d.join("audio/Frank Herbert - Dune/Extras")).unwrap();
    assert!(check_removable_similar(&req).is_err());

    // Searching only inside one disc folder: that disc stays on its own, nothing above it
    // is ever taken.
    let res = find_similar(
        &SimilarOptions {
            roots: vec![d.join("audio/Frank Herbert - Dune/CD1")],
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert!(res
        .groups
        .iter()
        .flat_map(|g| &g.files)
        .all(|f| f.path.contains("CD1")));
}
