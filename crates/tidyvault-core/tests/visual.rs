//! Similar files by look: images and comic covers.

use image::{ImageBuffer, ImageFormat, Rgb, RgbImage};
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use tidyvault_core::cache::Cache;
use tidyvault_core::similar::{find_similar, find_similar_cached, SimilarOptions};

/// A picture with soft shapes; `seed` changes what it shows.
fn picture(w: u32, h: u32, seed: u32) -> RgbImage {
    ImageBuffer::from_fn(w, h, |x, y| {
        let fx = x as f32 / w as f32;
        let fy = y as f32 / h as f32;
        let v = match seed {
            0 => (fx * 6.0).sin() * (fy * 4.0).cos(),
            1 => ((fx - 0.3) * (fy + 0.2) * 20.0).cos(),
            _ => (fy * 9.0 + fx * 2.0).sin(),
        };
        let l = (128.0 + v * 110.0) as u8;
        Rgb([l, l / 2 + 40, 255 - l])
    })
}

fn encode(img: &RgbImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn save(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn cbz(path: &Path, pages: &[(&str, Vec<u8>)]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let o =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, body) in pages {
        zip.start_file(*name, o).unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap();
}

/// A RAR 4 archive with stored (uncompressed) entries, written by hand: no RAR tool needed.
fn cbr(path: &Path, pages: &[(&str, Vec<u8>)]) {
    fn block(head_type: u8, flags: u16, rest: &[u8]) -> Vec<u8> {
        let mut body = vec![head_type];
        body.extend_from_slice(&flags.to_le_bytes());
        body.extend_from_slice(&((rest.len() + 7) as u16).to_le_bytes());
        body.extend_from_slice(rest);
        let crc = (crc32fast::hash(&body) & 0xFFFF) as u16;
        let mut out = crc.to_le_bytes().to_vec();
        out.extend_from_slice(&body);
        out
    }
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    out.extend(block(0x73, 0, &[0; 6]));
    for (name, data) in pages {
        let mut h = Vec::new();
        h.extend_from_slice(&(data.len() as u32).to_le_bytes()); // packed size
        h.extend_from_slice(&(data.len() as u32).to_le_bytes()); // unpacked size
        h.push(2); // Windows
        h.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
        h.extend_from_slice(&0x5A21_0000u32.to_le_bytes()); // a DOS date in 2025
        h.push(20); // version needed: 2.0
        h.push(0x30); // stored
        h.extend_from_slice(&(name.len() as u16).to_le_bytes());
        h.extend_from_slice(&0x20u32.to_le_bytes());
        h.extend_from_slice(name.as_bytes());
        out.extend(block(0x74, 0x8000, &h));
        out.extend_from_slice(data);
    }
    out.extend(block(0x7B, 0x4000, &[]));
    save(path, &out);
}

fn name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn finds_the_same_picture_at_other_sizes_and_formats() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let a = picture(400, 300, 0);
    save(&d.join("photos/sunset.png"), &encode(&a, ImageFormat::Png));
    let small = image::imageops::resize(&a, 200, 150, image::imageops::FilterType::Triangle);
    save(
        &d.join("old/IMG_0042.jpg"),
        &encode(&small, ImageFormat::Jpeg),
    );
    // Something else, a plain picture, and an unreadable file: none of them match.
    save(
        &d.join("photos/other.png"),
        &encode(&picture(400, 300, 1), ImageFormat::Png),
    );
    let plain: RgbImage = ImageBuffer::from_pixel(50, 50, Rgb([200, 200, 200]));
    save(
        &d.join("photos/plain.png"),
        &encode(&plain, ImageFormat::Png),
    );
    save(
        &d.join("photos/plain2.png"),
        &encode(&plain, ImageFormat::Png),
    );
    save(&d.join("photos/broken.jpg"), b"not a picture");
    // The same picture squeezed into another shape is not matched.
    let squeezed = image::imageops::resize(&a, 400, 120, image::imageops::FilterType::Triangle);
    save(
        &d.join("photos/banner.png"),
        &encode(&squeezed, ImageFormat::Png),
    );

    let opts = SimilarOptions {
        roots: vec![d.to_path_buf()],
        ..Default::default()
    };
    let mut cache = Cache::open_in_memory().unwrap();
    for round in 0..2 {
        // The second round reuses the fingerprints stored in the cache.
        let res =
            find_similar_cached(&opts, Some(&mut cache), &AtomicBool::new(false), |_| {}).unwrap();
        let summary: Vec<Vec<String>> = res
            .groups
            .iter()
            .map(|g| g.files.iter().map(|f| name(&f.path)).collect())
            .collect();
        assert_eq!(res.groups.len(), 1, "round {round}: {summary:?}");
        let g = &res.groups[0];
        assert_eq!(g.category, "images");
        assert!(g.visual);
        assert_eq!(g.files.len(), 2, "{summary:?}");
        let kept = &g.files[g.suggested_keep];
        assert!(kept.path.ends_with("sunset.png"), "biggest picture is kept");
        assert_eq!(kept.quality.as_deref(), Some("400 × 300"));
        assert_eq!(g.label, "sunset");
        assert!(g.reason.starts_with("same picture") || g.reason == "pictures look alike");
    }

    // Images can be left out.
    let res = find_similar(
        &SimilarOptions {
            categories: vec!["ebooks".into()],
            ..opts.clone()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert!(res.groups.is_empty());
}

#[test]
fn comics_with_the_same_cover_match_when_names_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let cover = picture(300, 450, 2);
    let small = image::imageops::resize(&cover, 150, 225, image::imageops::FilterType::Triangle);
    let page = encode(&picture(300, 450, 0), ImageFormat::Jpeg);
    // Pages are ordered by number, so "page2" comes before "page10".
    cbz(
        &d.join("Space Story 01.cbz"),
        &[
            ("page10.jpg", page.clone()),
            ("page2.jpg", page.clone()),
            ("page1.jpg", encode(&cover, ImageFormat::Jpeg)),
        ],
    );
    cbz(
        &d.join("scans/zz_unknown_upload.cbz"),
        &[
            ("__MACOSX/._001.jpg", b"junk".to_vec()),
            ("001.png", encode(&small, ImageFormat::Png)),
            ("002.jpg", page.clone()),
        ],
    );
    // A different issue: its cover is a different picture.
    cbz(
        &d.join("Space Story 02.cbz"),
        &[("01.jpg", encode(&picture(300, 450, 1), ImageFormat::Jpeg))],
    );
    let opts = SimilarOptions {
        roots: vec![d.to_path_buf()],
        ..Default::default()
    };
    let res = find_similar(&opts, &AtomicBool::new(false), |_| {}).unwrap();
    let summary: Vec<(String, Vec<String>)> = res
        .groups
        .iter()
        .map(|g| {
            (
                g.reason.clone(),
                g.files.iter().map(|f| name(&f.path)).collect(),
            )
        })
        .collect();
    assert_eq!(res.groups.len(), 1, "{summary:?}");
    let g = &res.groups[0];
    assert_eq!(g.category, "comics");
    assert!(g.visual);
    assert!(g.reason.contains("cover"), "{summary:?}");
    let mut names: Vec<String> = g.files.iter().map(|f| name(&f.path)).collect();
    names.sort();
    assert_eq!(names, vec!["Space Story 01.cbz", "zz_unknown_upload.cbz"]);

    // Turned off, only titles count.
    let res = find_similar(
        &SimilarOptions {
            compare_covers: false,
            ..opts
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert!(res.groups.is_empty());
}

/// A JPEG whose EXIF says "turn me a quarter clockwise to show me" (orientation 6).
fn jpeg_with_orientation(img: &RgbImage, orientation: u16) -> Vec<u8> {
    let jpeg = encode(img, ImageFormat::Jpeg);
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II*\0");
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes()); // one entry
    tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation
    tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&tiff);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&app1);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[test]
fn turned_and_mirrored_copies_match() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let a = picture(400, 300, 0);
    save(&d.join("a original.png"), &encode(&a, ImageFormat::Png));
    // Stored on its side, with EXIF saying how to show it: the same picture as shown.
    let sideways = image::imageops::rotate270(&a);
    save(
        &d.join("b camera.jpg"),
        &jpeg_with_orientation(&sideways, 6),
    );
    // Really turned, and mirrored.
    save(
        &d.join("c turned.png"),
        &encode(&image::imageops::rotate90(&a), ImageFormat::Png),
    );
    save(
        &d.join("d mirrored.jpg"),
        &encode(&image::imageops::flip_horizontal(&a), ImageFormat::Jpeg),
    );
    save(
        &d.join("e other.png"),
        &encode(&picture(400, 300, 1), ImageFormat::Png),
    );

    let opts = SimilarOptions {
        roots: vec![d.to_path_buf()],
        categories: vec!["images".into()],
        ..Default::default()
    };
    let res = find_similar(&opts, &AtomicBool::new(false), |_| {}).unwrap();
    let names = |g: &tidyvault_core::similar::SimilarGroup| {
        let mut v: Vec<String> = g.files.iter().map(|f| name(&f.path)).collect();
        v.sort();
        v
    };
    assert_eq!(
        res.groups.len(),
        1,
        "{:?}",
        res.groups.iter().map(names).collect::<Vec<_>>()
    );
    let g = &res.groups[0];
    assert_eq!(
        names(g),
        vec![
            "a original.png",
            "b camera.jpg",
            "c turned.png",
            "d mirrored.jpg"
        ]
    );
    assert_eq!(g.reason, "same picture, turned or mirrored");
    let camera = g
        .files
        .iter()
        .find(|f| f.path.ends_with("b camera.jpg"))
        .unwrap();
    assert_eq!(
        (camera.width, camera.height),
        (Some(400), Some(300)),
        "shown upright"
    );

    // Without turned matching, only the upright copies match.
    let res = find_similar(
        &SimilarOptions {
            match_turned: false,
            ..opts
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert_eq!(res.groups.len(), 1);
    assert_eq!(
        names(&res.groups[0]),
        vec!["a original.png", "b camera.jpg"]
    );
    assert_ne!(res.groups[0].reason, "same picture, turned or mirrored");
}

#[test]
fn sets_marked_not_a_match_stay_hidden() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let a = picture(300, 200, 2);
    save(&d.join("one.png"), &encode(&a, ImageFormat::Png));
    save(&d.join("two.jpg"), &encode(&a, ImageFormat::Jpeg));
    let opts = SimilarOptions {
        roots: vec![d.to_path_buf()],
        ..Default::default()
    };
    let mut cache = Cache::open_in_memory().unwrap();
    let run = |cache: &mut Cache| {
        find_similar_cached(&opts, Some(cache), &AtomicBool::new(false), |_| {}).unwrap()
    };
    let res = run(&mut cache);
    assert_eq!(res.groups.len(), 1);
    let paths: Vec<String> = res.groups[0].files.iter().map(|f| f.path.clone()).collect();
    cache.dismiss_set(&paths, 1).unwrap();
    let res = run(&mut cache);
    assert!(res.groups.is_empty());
    assert_eq!(res.hidden_sets, 1);
    // A third copy brings the set back, with all three.
    save(&d.join("three.png"), &encode(&a, ImageFormat::Png));
    let res = run(&mut cache);
    assert_eq!(res.groups.len(), 1);
    assert_eq!(res.groups[0].files.len(), 3);
    cache.clear_dismissed().unwrap();
}

#[test]
fn cbr_covers_and_comic_info_are_read() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let cover = picture(300, 450, 2);
    let page = encode(&picture(300, 450, 0), ImageFormat::Jpeg);
    cbr(
        &d.join("Space Story 01.cbr"),
        &[
            ("p10.jpg", page.clone()),
            ("p1.jpg", encode(&cover, ImageFormat::Jpeg)),
        ],
    );
    // A ZIP that was given a .cbr name, and a CBZ with an unrelated name.
    let small = image::imageops::resize(&cover, 150, 225, image::imageops::FilterType::Triangle);
    cbz(
        &d.join("misnamed.cbr"),
        &[("01.png", encode(&small, ImageFormat::Png))],
    );
    cbz(
        &d.join("upload_x.cbz"),
        &[("cover.jpg", encode(&cover, ImageFormat::Jpeg))],
    );
    // Issue 2 as a CBR whose ComicInfo.xml names it; its twin is named by file name only.
    let info = br#"<ComicInfo><Series>Moon Girls</Series><Number>2</Number></ComicInfo>"#;
    cbr(
        &d.join("mg2_scan.cbr"),
        &[
            ("ComicInfo.xml", info.to_vec()),
            ("01.jpg", encode(&picture(300, 450, 1), ImageFormat::Jpeg)),
        ],
    );
    save(
        &d.join("Moon Girls 002 (2016).cbz"),
        b"PK\x05\x06 not really a zip",
    );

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
            let mut v: Vec<String> = g.files.iter().map(|f| name(&f.path)).collect();
            v.sort();
            (g.reason.clone(), v)
        })
        .collect();
    assert!(
        summary.contains(&(
            "same series and issue".into(),
            vec!["Moon Girls 002 (2016).cbz".into(), "mg2_scan.cbr".into()]
        )),
        "{summary:?}"
    );
    let covers = summary
        .iter()
        .find(|(r, _)| r.contains("cover"))
        .unwrap_or_else(|| panic!("{summary:?}"));
    assert_eq!(
        covers.1,
        vec!["Space Story 01.cbr", "misnamed.cbr", "upload_x.cbz"]
    );
}

fn cb7(path: &Path, pages: &[(&str, Vec<u8>)]) {
    let mut w = sevenz_rust2::ArchiveWriter::create(path).unwrap();
    for (name, body) in pages {
        w.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file(name),
            Some(Cursor::new(body.clone())),
        )
        .unwrap();
    }
    w.finish().unwrap();
}

fn cbt(path: &Path, pages: &[(&str, Vec<u8>)]) {
    let mut b = tar::Builder::new(std::fs::File::create(path).unwrap());
    for (name, body) in pages {
        let mut h = tar::Header::new_ustar();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, name, body.as_slice()).unwrap();
    }
    b.finish().unwrap();
}

#[test]
fn cb7_and_cbt_covers_and_comic_info_are_read() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let cover = picture(300, 450, 2);
    let page = encode(&picture(300, 450, 0), ImageFormat::Jpeg);
    cb7(
        &d.join("Star Run 01.cb7"),
        &[
            ("pages/p10.jpg", page.clone()),
            ("pages/p1.jpg", encode(&cover, ImageFormat::Jpeg)),
        ],
    );
    cbt(
        &d.join("upload_77.cbt"),
        &[("000.png", encode(&cover, ImageFormat::Png))],
    );
    // ComicInfo.xml from a CB7 matches a CBZ named that way.
    let info = br#"<ComicInfo><Series>Night Owls</Series><Number>3</Number></ComicInfo>"#;
    cb7(
        &d.join("no3.cb7"),
        &[
            ("ComicInfo.xml", info.to_vec()),
            ("01.jpg", encode(&picture(300, 450, 1), ImageFormat::Jpeg)),
        ],
    );
    save(
        &d.join("Night Owls 003.cbz"),
        b"PK\x05\x06 not really a zip",
    );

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
            let mut v: Vec<String> = g.files.iter().map(|f| name(&f.path)).collect();
            v.sort();
            (g.reason.clone(), v)
        })
        .collect();
    assert!(
        summary.contains(&(
            "same series and issue".into(),
            vec!["Night Owls 003.cbz".into(), "no3.cb7".into()]
        )),
        "{summary:?}"
    );
    assert!(
        summary.contains(&(
            "same cover".into(),
            vec!["Star Run 01.cb7".into(), "upload_77.cbt".into()]
        )) || summary.contains(&(
            "covers look alike".into(),
            vec!["Star Run 01.cb7".into(), "upload_77.cbt".into()]
        )),
        "{summary:?}"
    );
}

/// A page of random blocks: every seed looks different.
fn page(seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
    let mut cells = [0u8; 64];
    for c in cells.iter_mut() {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *c = (x >> 24) as u8;
    }
    let img = ImageBuffer::from_fn(160, 240, |px, py| {
        let l = cells[((py / 30) * 8 + px / 20) as usize];
        Rgb([l, l, l])
    });
    encode(&img, ImageFormat::Png)
}

/// A comic: a cover, then the pages, named in order.
fn comic_pages(cover: u32, pages: &[u32]) -> Vec<(String, Vec<u8>)> {
    let mut out = vec![("000.png".to_string(), page(cover))];
    for (i, p) in pages.iter().enumerate() {
        out.push((format!("{:03}.png", i + 1), page(*p)));
    }
    out
}

fn refs(pages: &[(String, Vec<u8>)]) -> Vec<(&str, Vec<u8>)> {
    pages.iter().map(|(n, b)| (n.as_str(), b.clone())).collect()
}

#[test]
fn comics_with_other_covers_match_by_inner_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let inside: Vec<u32> = (100..120).collect();
    // The same pages under another cover, with a scanner's credits page added up front.
    let mut rescan = vec![999];
    rescan.extend(&inside);
    let other: Vec<u32> = (200..220).collect();
    cbz(&d.join("Alpha Strike.cbz"), &refs(&comic_pages(1, &inside)));
    cbr(
        &d.join("Variant Edition.cbr"),
        &refs(&comic_pages(2, &rescan)),
    );
    cb7(
        &d.join("Something Else.cb7"),
        &refs(&comic_pages(3, &other)),
    );
    // Too short to sample: compared by cover only.
    cbt(
        &d.join("Short One.cbt"),
        &refs(&comic_pages(4, &inside[..4])),
    );
    cbt(
        &d.join("Long One.cbt"),
        &refs(&comic_pages(5, &(300..320).collect::<Vec<_>>())),
    );
    // Every archive kind is read in one pass; samples skip the cover.
    use tidyvault_core::visual::fingerprint_comic_pages;
    for f in [
        "Alpha Strike.cbz",
        "Variant Edition.cbr",
        "Something Else.cb7",
        "Long One.cbt",
    ] {
        let p = fingerprint_comic_pages(&d.join(f)).unwrap_or_else(|| panic!("{f}"));
        assert!(p.centers.iter().all(|c| c.is_some()), "{f}");
        assert_eq!(p.around.iter().map(|a| a.len()).sum::<usize>(), 10, "{f}");
    }
    assert!(fingerprint_comic_pages(&d.join("Short One.cbt")).is_none());

    let opts = SimilarOptions {
        roots: vec![d.to_path_buf()],
        categories: vec!["comics".into()],
        ..Default::default()
    };
    let mut cache = Cache::open_in_memory().unwrap();
    for _ in 0..2 {
        // The second run reads the page fingerprints from the cache.
        let res =
            find_similar_cached(&opts, Some(&mut cache), &AtomicBool::new(false), |_| {}).unwrap();
        let names: Vec<Vec<String>> = res
            .groups
            .iter()
            .map(|g| g.files.iter().map(|f| name(&f.path)).collect())
            .collect();
        assert_eq!(res.groups.len(), 1, "{names:?}");
        let g = &res.groups[0];
        assert_eq!(g.reason, "same inside pages, other cover");
        let mut got = names[0].clone();
        got.sort();
        assert_eq!(got, ["Alpha Strike.cbz", "Variant Edition.cbr"]);
    }

    let res = find_similar(
        &SimilarOptions {
            compare_pages: false,
            ..opts.clone()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert!(res.groups.is_empty());
}
