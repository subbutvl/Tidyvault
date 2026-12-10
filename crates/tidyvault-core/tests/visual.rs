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
