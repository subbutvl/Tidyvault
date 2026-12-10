//! End-to-end tests for Organize: read real EPUB / PDF / CBZ files, plan, move, undo.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use tidyvault_core::actions::undo_batch;
use tidyvault_core::metadata::{read_metadata, MetaSource};
use tidyvault_core::organize::{
    apply_moves, plan_organize, MoveRequest, OrganizeOptions, PlanStatus,
};
use tidyvault_core::Cache;

fn write_zip(path: &Path, files: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, body) in files {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn write_epub(path: &Path, title: &str, author: &str) {
    let opf = format!(
        r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0">
        <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
          <dc:title>{title}</dc:title><dc:creator opf:role="aut">{author}</dc:creator>
          <dc:date>2002-06-01</dc:date>
        </metadata></package>"#
    );
    write_zip(
        path,
        &[
            ("mimetype", "application/epub+zip"),
            (
                "META-INF/container.xml",
                r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            ("OEBPS/content.opf", &opf),
        ],
    );
}

/// A small but valid PDF whose Info object sits in the middle of the file, so it can only be
/// found through the xref table (not in the first 256 KB or the last 64 KB).
fn write_pdf(path: &Path, title: &str, author: &str) {
    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let pad = |n: usize| -> Vec<u8> {
        let body = "0".repeat(n);
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes()
    };
    // 1: catalog, 2: pages, 3: big padding stream, 4: info, 5: more padding
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Outlines << /Title (Chapter One) >> >>".to_vec(),
        b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
        pad(300 * 1024),
        format!("<< /Title ({title}) /Author ({author}) /Producer (test) >>").into_bytes(),
        pad(100 * 1024),
    ];
    for (i, body) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    std::fs::write(path, out).unwrap();
}

fn templates() -> BTreeMap<String, String> {
    [
        ("ebooks", "Ebooks/{author}/{title}"),
        ("comics", "Comics/{series}/{series} {number}"),
        ("video", "Movies/{title} ({year})/{title} ({year})"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect()
}

#[test]
fn reads_embedded_information() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("whatever.epub");
    write_epub(&epub, "Stories of Your Life &amp; Others", "Ted Chiang");
    let m = read_metadata(&epub, "ebooks");
    assert_eq!(m.title.as_deref(), Some("Stories of Your Life & Others"));
    assert_eq!(m.author.as_deref(), Some("Ted Chiang"));
    assert_eq!(m.year, Some(2002));
    assert_eq!(m.source, MetaSource::Tags);

    let pdf = dir.path().join("scan0001.pdf");
    write_pdf(&pdf, "Pattern Recognition", "William Gibson");
    let m = read_metadata(&pdf, "ebooks");
    assert_eq!(m.title.as_deref(), Some("Pattern Recognition"));
    assert_eq!(m.author.as_deref(), Some("William Gibson"));

    let cbz = dir.path().join("saga1.cbz");
    write_zip(
        &cbz,
        &[
            ("page001.jpg", "x"),
            ("ComicInfo.xml", "<ComicInfo><Series>Saga</Series><Number>1</Number><Year>2012</Year><Writer>Brian K. Vaughan</Writer></ComicInfo>"),
        ],
    );
    let m = read_metadata(&cbz, "comics");
    assert_eq!(m.series.as_deref(), Some("Saga"));
    assert_eq!(m.number.as_deref(), Some("1"));
    assert_eq!(m.year, Some(2012));

    // Not a real archive: falls back to the file name without failing.
    let broken = dir.path().join("Ted Chiang - Exhalation.epub");
    std::fs::write(&broken, b"not a zip").unwrap();
    let m = read_metadata(&broken, "ebooks");
    assert_eq!(m.author.as_deref(), Some("Ted Chiang"));
    assert_eq!(m.title.as_deref(), Some("Exhalation"));
    assert_eq!(m.source, MetaSource::Name);
}

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("Downloads");
    let dst = tmp.path().join("Library");
    std::fs::create_dir_all(src.join("batch1")).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    write_epub(
        &src.join("batch1").join("stories.epub"),
        "Stories of Your Life",
        "Ted Chiang",
    );
    write_pdf(
        &src.join("scan0001.pdf"),
        "Pattern Recognition",
        "William Gibson",
    );
    std::fs::write(src.join("Arrival.2016.1080p.BluRay.mkv"), b"movie-bytes").unwrap();
    std::fs::write(src.join("Saga 001 (2012).cbr"), b"comic-bytes").unwrap();
    std::fs::write(src.join("notes.txt"), b"keep me").unwrap();
    // Something already sits where the movie would go.
    let taken = dst.join("Movies").join("Arrival (2016)");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("Arrival (2016).mkv"), b"other movie").unwrap();
    (tmp, src, dst)
}

fn opts(src: &Path, dst: &Path) -> OrganizeOptions {
    OrganizeOptions {
        roots: vec![src.to_path_buf()],
        target_root: dst.to_path_buf(),
        templates: templates(),
        ..Default::default()
    }
}

#[test]
fn plans_moves_and_undoes() {
    let (_tmp, src, dst) = setup();
    let plan = plan_organize(&opts(&src, &dst), &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(plan.files_found, 5);
    let to = |name: &str| {
        plan.moves
            .iter()
            .find(|m| m.from.ends_with(name))
            .unwrap_or_else(|| panic!("{name} not planned"))
    };
    assert_eq!(
        PathBuf::from(&to("stories.epub").to),
        dst.join("Ebooks")
            .join("Ted Chiang")
            .join("Stories of Your Life.epub")
    );
    assert_eq!(
        PathBuf::from(&to("scan0001.pdf").to),
        dst.join("Ebooks")
            .join("William Gibson")
            .join("Pattern Recognition.pdf")
    );
    let movie = to("Arrival.2016.1080p.BluRay.mkv");
    assert!(movie.renamed);
    assert_eq!(
        PathBuf::from(&movie.to),
        dst.join("Movies")
            .join("Arrival (2016)")
            .join("Arrival (2016) (2).mkv")
    );
    assert_eq!(
        PathBuf::from(&to("Saga 001 (2012).cbr").to),
        dst.join("Comics").join("Saga").join("Saga 001.cbr")
    );
    assert_eq!(to("notes.txt").status, PlanStatus::NoRule);

    // Nothing has been touched yet.
    assert!(src.join("batch1").join("stories.epub").exists());

    let reqs: Vec<MoveRequest> = plan
        .moves
        .iter()
        .filter(|m| m.status == PlanStatus::Move)
        .map(|m| MoveRequest {
            from: m.from.clone(),
            to: m.to.clone(),
            size: m.size,
            modified: m.modified,
            with: None,
        })
        .collect();
    assert_eq!(reqs.len(), 4);
    let mut cache = Cache::open_in_memory().unwrap();
    let out = apply_moves(&reqs, std::slice::from_ref(&src), &mut cache, |_, _, _| {});
    assert!(out.iter().all(|o| o.ok), "{out:?}");
    for r in &reqs {
        assert!(!Path::new(&r.from).exists());
        assert!(Path::new(&r.to).exists());
    }
    // The emptied subfolder is removed, the scanned folder itself is kept.
    assert!(!src.join("batch1").exists());
    assert!(src.exists() && src.join("notes.txt").exists());
    // The existing file was not touched.
    assert_eq!(
        std::fs::read(
            dst.join("Movies")
                .join("Arrival (2016)")
                .join("Arrival (2016).mkv")
        )
        .unwrap(),
        b"other movie"
    );

    // Organizing the library again: everything is already in place.
    let again = plan_organize(&opts(&dst, &dst), &AtomicBool::new(false), |_| {}).unwrap();
    let moving: Vec<_> = again
        .moves
        .iter()
        .filter(|m| m.status == PlanStatus::Move)
        .map(|m| m.from.clone())
        .collect();
    assert!(moving.is_empty(), "{moving:?}");

    // Undo puts every file back.
    let h = cache.history(10).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].items.len(), 4);
    let undone = undo_batch(&mut cache, h[0].batch_id).unwrap();
    assert!(undone.iter().all(|o| o.ok), "{undone:?}");
    for r in &reqs {
        assert!(Path::new(&r.from).exists());
        assert!(!Path::new(&r.to).exists());
    }
}

#[test]
fn refuses_changed_files_and_never_overwrites() {
    let (_tmp, src, dst) = setup();
    let plan = plan_organize(&opts(&src, &dst), &AtomicBool::new(false), |_| {}).unwrap();
    let pdf = plan
        .moves
        .iter()
        .find(|m| m.from.ends_with("scan0001.pdf"))
        .unwrap();
    let epub = plan
        .moves
        .iter()
        .find(|m| m.from.ends_with("stories.epub"))
        .unwrap();
    // The PDF changes after the preview; something appears at the EPUB's new path.
    std::fs::write(&pdf.from, b"edited").unwrap();
    std::fs::create_dir_all(Path::new(&epub.to).parent().unwrap()).unwrap();
    std::fs::write(&epub.to, b"newcomer").unwrap();
    let reqs: Vec<MoveRequest> = [pdf, epub]
        .iter()
        .map(|m| MoveRequest {
            from: m.from.clone(),
            to: m.to.clone(),
            size: m.size,
            modified: m.modified,
            with: None,
        })
        .collect();
    let mut cache = Cache::open_in_memory().unwrap();
    let out = apply_moves(&reqs, &[], &mut cache, |_, _, _| {});
    assert!(out.iter().all(|o| !o.ok), "{out:?}");
    assert_eq!(std::fs::read(&epub.to).unwrap(), b"newcomer");
    assert!(Path::new(&pdf.from).exists() && Path::new(&epub.from).exists());
    assert!(cache.history(10).unwrap().is_empty());
}

#[test]
fn rejects_bad_rules() {
    let (_tmp, src, dst) = setup();
    let mut o = opts(&src, &dst);
    o.templates
        .insert("ebooks".into(), "{autor}/{title}".into());
    let err = plan_organize(&o, &AtomicBool::new(false), |_| {}).unwrap_err();
    assert!(err.to_string().contains("autor"), "{err}");
}

/// Moves between two drives copy, verify, then remove the original. Runs only when
/// `TIDYVAULT_OTHER_DRIVE_DIR` names a folder on a different drive than the temp folder.
#[test]
fn moves_across_drives_when_available() {
    let Ok(other) = std::env::var("TIDYVAULT_OTHER_DRIVE_DIR") else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let far = tempfile::tempdir_in(other).unwrap();
    let from = tmp.path().join("a.bin");
    std::fs::write(&from, vec![7u8; 3 << 20]).unwrap();
    let meta = std::fs::metadata(&from).unwrap();
    let to = far.path().join("sub").join("a.bin");
    let req = MoveRequest {
        from: from.to_string_lossy().into(),
        to: to.to_string_lossy().into(),
        size: meta.len(),
        modified: None,
        with: None,
    };
    let mut cache = Cache::open_in_memory().unwrap();
    let out = apply_moves(&[req], &[], &mut cache, |_, _, _| {});
    assert!(out[0].ok, "{out:?}");
    assert!(!from.exists());
    assert_eq!(std::fs::read(&to).unwrap().len(), 3 << 20);
    let b = cache.history(1).unwrap()[0].batch_id;
    assert!(undo_batch(&mut cache, b).unwrap()[0].ok);
    assert!(from.exists() && !to.exists());
}

#[test]
fn leaves_files_alone_when_an_identical_copy_is_already_there() {
    let (_tmp, src, dst) = setup();
    // The comic is already in the library, byte for byte.
    let there = dst.join("Comics").join("Saga");
    std::fs::create_dir_all(&there).unwrap();
    std::fs::write(there.join("Saga 001.cbr"), b"comic-bytes").unwrap();
    let plan = plan_organize(&opts(&src, &dst), &AtomicBool::new(false), |_| {}).unwrap();
    let comic = plan
        .moves
        .iter()
        .find(|m| m.from.ends_with("Saga 001 (2012).cbr"))
        .unwrap();
    assert_eq!(comic.status, PlanStatus::AlreadyThere, "{comic:?}");
    assert!(comic.to.ends_with("Saga 001.cbr"));
    // A different file at the target still gets a numbered name.
    let movie = plan
        .moves
        .iter()
        .find(|m| m.from.ends_with(".mkv"))
        .unwrap();
    assert_eq!(movie.status, PlanStatus::Move);
    assert!(movie.renamed);
}

#[test]
fn rules_fall_back_when_a_value_is_missing() {
    let (_tmp, src, dst) = setup();
    let mut o = opts(&src, &dst);
    o.templates.insert(
        "ebooks".into(),
        "Ebooks/{series|{parent}|Loose}/{title}".into(),
    );
    let plan = plan_organize(&o, &AtomicBool::new(false), |_| {}).unwrap();
    let to = |name: &str| {
        plan.moves
            .iter()
            .find(|m| m.from.ends_with(name))
            .unwrap()
            .to
            .replace('\\', "/")
    };
    // No series: the EPUB uses its folder name, the PDF in the top folder uses its own.
    assert!(to("stories.epub").ends_with("Ebooks/batch1/Stories of Your Life.epub"));
    assert!(to("scan0001.pdf").ends_with("Ebooks/Downloads/Pattern Recognition.pdf"));
}

#[test]
fn subtitles_and_covers_move_with_their_file() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("Downloads");
    let dst = tmp.path().join("Library");
    let movie_dir = src.join("Arrival.2016.1080p.BluRay");
    std::fs::create_dir_all(&movie_dir).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(movie_dir.join("Arrival.2016.1080p.BluRay.mkv"), b"movie").unwrap();
    std::fs::write(movie_dir.join("Arrival.2016.1080p.BluRay.en.srt"), b"subs").unwrap();
    std::fs::write(movie_dir.join("Arrival.2016.1080p.BluRay.nfo"), b"nfo").unwrap();
    std::fs::write(movie_dir.join("poster.jpg"), b"jpg").unwrap();
    std::fs::write(movie_dir.join("readme.txt"), b"not a sidecar").unwrap();
    // Two books in one folder: each takes only its own cover; folder.jpg stays.
    let books = src.join("books");
    std::fs::create_dir_all(&books).unwrap();
    std::fs::write(books.join("Ted Chiang - Exhalation.pdf"), b"a").unwrap();
    std::fs::write(books.join("Ted Chiang - Exhalation.jpg"), b"cover a").unwrap();
    std::fs::write(books.join("Ted Chiang - Exhalation Notes.pdf"), b"b").unwrap();
    std::fs::write(books.join("Ted Chiang - Exhalation Notes.jpg"), b"cover b").unwrap();
    std::fs::write(books.join("folder.jpg"), b"folder").unwrap();

    let o = OrganizeOptions {
        roots: vec![src.clone()],
        target_root: dst.clone(),
        templates: templates(),
        ..Default::default()
    };
    let plan = plan_organize(&o, &AtomicBool::new(false), |_| {}).unwrap();
    let rel = |m: &tidyvault_core::organize::PlannedMove| {
        Path::new(&m.to)
            .strip_prefix(&dst)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    };
    let to = |name: &str| {
        let m = plan
            .moves
            .iter()
            .find(|m| m.from.ends_with(name))
            .unwrap_or_else(|| panic!("{name} not planned: {:?}", plan.moves));
        (
            m.status,
            m.sidecar_of.is_some(),
            if m.status == PlanStatus::Move {
                rel(m)
            } else {
                String::new()
            },
        )
    };
    assert_eq!(
        to("BluRay.en.srt"),
        (
            PlanStatus::Move,
            true,
            "Movies/Arrival (2016)/Arrival (2016).en.srt".into()
        )
    );
    assert_eq!(
        to("BluRay.nfo"),
        (
            PlanStatus::Move,
            true,
            "Movies/Arrival (2016)/Arrival (2016).nfo".into()
        )
    );
    assert_eq!(
        to("poster.jpg"),
        (
            PlanStatus::Move,
            true,
            "Movies/Arrival (2016)/poster.jpg".into()
        )
    );
    assert_eq!(to("readme.txt").0, PlanStatus::NoRule);
    assert_eq!(to("Exhalation.jpg").2, "Ebooks/Ted Chiang/Exhalation.jpg");
    assert_eq!(
        to("Exhalation Notes.jpg").2,
        "Ebooks/Ted Chiang/Exhalation Notes.jpg"
    );
    assert!(plan
        .moves
        .iter()
        .all(|m| !m.from.ends_with("folder.jpg") || m.sidecar_of.is_none()));
    // Each sidecar is listed right after its file.
    let i = plan
        .moves
        .iter()
        .position(|m| m.from.ends_with(".mkv"))
        .unwrap();
    assert!(plan.moves[i + 1].sidecar_of.as_deref() == Some(plan.moves[i].from.as_str()));

    // Turned off: only the movie moves.
    let off = plan_organize(
        &OrganizeOptions {
            move_sidecars: false,
            ..o.clone()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert!(off.moves.iter().all(|m| m.sidecar_of.is_none()));

    // Applying moves them, and undo puts everything back and removes the folders it made.
    let reqs: Vec<MoveRequest> = plan
        .moves
        .iter()
        .filter(|m| m.status == PlanStatus::Move)
        .map(|m| MoveRequest {
            from: m.from.clone(),
            to: m.to.clone(),
            size: m.size,
            modified: m.modified,
            with: m.sidecar_of.clone(),
        })
        .collect();
    let mut cache = Cache::open_in_memory().unwrap();
    // The destination must be older than the batch to count as existing before it.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let out = apply_moves(&reqs, &[], &mut cache, |_, _, _| {});
    assert!(out.iter().all(|o| o.ok), "{out:?}");
    let movie_new = dst.join("Movies/Arrival (2016)");
    assert!(movie_new.join("Arrival (2016).en.srt").exists());
    assert!(movie_new.join("poster.jpg").exists());
    assert!(movie_dir.join("readme.txt").exists());
    let batch = cache.history(1).unwrap()[0].batch_id;
    let undone = undo_batch(&mut cache, batch).unwrap();
    assert!(undone.iter().all(|o| o.ok), "{undone:?}");
    assert!(movie_dir.join("Arrival.2016.1080p.BluRay.en.srt").exists());
    assert!(books.join("Ted Chiang - Exhalation.jpg").exists());
    assert!(dst.exists(), "the destination existed before and stays");
    if std::fs::metadata(&dst).and_then(|m| m.created()).is_ok() {
        assert!(
            !dst.join("Movies").exists(),
            "folders made by Organize are removed on undo"
        );
    }
}

#[test]
fn file_information_is_cached_between_previews() {
    use tidyvault_core::organize::plan_organize_cached;
    let (_tmp, src, dst) = setup();
    let mut cache = Cache::open_in_memory().unwrap();
    let first = plan_organize_cached(
        &opts(&src, &dst),
        Some(&mut cache),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    let epub = src.join("batch1").join("stories.epub");
    let m = std::fs::metadata(&epub).unwrap();
    let mtime = m
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let key = epub.to_str().unwrap();
    let hit = cache
        .cached_metadata(&[(key, m.len(), mtime, "ebooks")])
        .unwrap();
    assert_eq!(hit[key].title.as_deref(), Some("Stories of Your Life"));
    // A changed file, or another category, is not served from the cache.
    assert!(cache
        .cached_metadata(&[(key, m.len() + 1, mtime, "ebooks")])
        .unwrap()
        .is_empty());
    assert!(cache
        .cached_metadata(&[(key, m.len(), mtime, "comics")])
        .unwrap()
        .is_empty());
    // The second preview gives the same plan.
    let second = plan_organize_cached(
        &opts(&src, &dst),
        Some(&mut cache),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    let paths = |p: &tidyvault_core::organize::OrganizePlan| {
        p.moves
            .iter()
            .map(|m| (m.from.clone(), m.to.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&first), paths(&second));
    // After moving, the cached information follows the file to its new path.
    let book = second.moves.iter().find(|m| m.from == key).unwrap();
    let req = MoveRequest {
        from: book.from.clone(),
        to: book.to.clone(),
        size: book.size,
        modified: book.modified,
        with: None,
    };
    assert!(apply_moves(&[req], &[], &mut cache, |_, _, _| {})[0].ok);
    let moved = cache
        .cached_metadata(&[(book.to.as_str(), m.len(), mtime, "ebooks")])
        .unwrap();
    assert_eq!(moved.len(), 1);
}

#[test]
fn sidecars_stay_with_their_file() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("Downloads");
    let dst = tmp.path().join("Library");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(src.join("Arrival.2016.mkv"), b"movie").unwrap();
    std::fs::write(src.join("Arrival.2016.srt"), b"subs").unwrap();
    // Another item in the folder, even one no rule looks at: poster.jpg is not the movie's.
    std::fs::write(src.join("Some Book.epub"), b"book").unwrap();
    std::fs::write(src.join("poster.jpg"), b"jpg").unwrap();
    let o = OrganizeOptions {
        roots: vec![src.clone()],
        target_root: dst.clone(),
        templates: [(
            "video".to_string(),
            "Movies/{title} ({year})/{title} ({year})".to_string(),
        )]
        .into_iter()
        .collect(),
        extensions: vec!["mkv".into()],
        ..Default::default()
    };
    let plan = plan_organize(&o, &AtomicBool::new(false), |_| {}).unwrap();
    assert!(
        plan.moves.iter().any(|m| m.from.ends_with(".srt")),
        "{:?}",
        plan.moves
    );
    assert!(
        !plan.moves.iter().any(|m| m.from.ends_with("poster.jpg")),
        "{:?}",
        plan.moves
    );

    // The movie changes after the preview, so it is skipped, and its subtitle stays too.
    let reqs: Vec<MoveRequest> = plan
        .moves
        .iter()
        .filter(|m| m.status == PlanStatus::Move)
        .map(|m| MoveRequest {
            from: m.from.clone(),
            to: m.to.clone(),
            size: m.size,
            modified: m.modified,
            with: m.sidecar_of.clone(),
        })
        .collect();
    std::fs::write(src.join("Arrival.2016.mkv"), b"re-encoded movie").unwrap();
    let mut cache = Cache::open_in_memory().unwrap();
    // Sidecar listed first on purpose: files are still handled before their sidecars.
    let mut reversed = reqs.clone();
    reversed.reverse();
    let out = apply_moves(&reversed, &[], &mut cache, |_, _, _| {});
    assert_eq!(out.len(), 2);
    assert!(out.iter().all(|o| !o.ok), "{out:?}");
    assert!(
        out[0].path.ends_with(".srt"),
        "outcomes keep the request order"
    );
    assert!(src.join("Arrival.2016.srt").exists());
}
