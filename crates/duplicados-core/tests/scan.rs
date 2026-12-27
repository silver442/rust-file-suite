//! El motor completo sobre archivos temporales reales.

use std::fs;
use std::path::Path;

use common_core::{CancelToken, NoProgress, ProgressSink};
use duplicados_core::groups::{auto_select, keeper};
use duplicados_core::{
    FileKind, Group, GroupKind, KeepRule, Options, ScanOutcome, Similarity, scan,
};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, Rgb, RgbImage};

fn options(dir: &Path) -> Options {
    Options { roots: vec![dir.to_path_buf()], ..Options::default() }
}

fn run(options: &Options) -> ScanOutcome {
    scan(options, &mut NoProgress, &CancelToken::new()).unwrap()
}

fn names(group: &Group) -> Vec<String> {
    let mut names: Vec<String> = group
        .files
        .iter()
        .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Ruido determinista, distinto para cada semilla.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed * 2 + 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// Escena sintética con manchas suaves, distinta para cada semilla.
fn scene(seed: u64, width: u32, height: u32) -> DynamicImage {
    let blobs: Vec<[f32; 4]> =
        noise(seed, 48).chunks(4).map(|c| [c[0], c[1], c[2], c[3]].map(|v| f32::from(v) / 255.0)).collect();
    DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
        let (fx, fy) = (x as f32 / width as f32, y as f32 / height as f32);
        let value: f32 = blobs
            .iter()
            .map(|[bx, by, r, v]| {
                let d2 = (fx - bx).powi(2) + (fy - by).powi(2);
                (v - 0.5) * (-d2 / (0.005 + r * 0.03)).exp()
            })
            .sum();
        let level = (127.0 + value * 220.0).clamp(0.0, 255.0) as u8;
        Rgb([level, level / 2 + 40, 255 - level])
    }))
}

fn save_jpeg(image: &DynamicImage, path: &Path, quality: u8) {
    let file = fs::File::create(path).unwrap();
    JpegEncoder::new_with_quality(file, quality).encode_image(image).unwrap();
}

#[test]
fn duplicados_exactos_con_filtros() {
    let dir = tempfile::tempdir().unwrap();
    let at = |n: &str| dir.path().join(n);
    fs::create_dir(at("sub")).unwrap();
    fs::write(at("a.pdf"), noise(1, 1000)).unwrap();
    fs::write(at("sub/b.PDF"), noise(1, 1000)).unwrap();
    fs::write(at("otro.pdf"), noise(2, 1000)).unwrap();
    fs::write(at("a.mp3"), noise(3, 200_000)).unwrap();
    fs::write(at("b.mp3"), noise(3, 200_000)).unwrap();
    fs::write(at("a.txt"), noise(1, 1000)).unwrap(); // extensión no admitida
    fs::write(at("vacio1.pdf"), b"").unwrap();
    fs::write(at("vacio2.pdf"), b"").unwrap();

    let out = run(&options(dir.path()));
    assert_eq!(out.files, 7);
    assert_eq!(out.groups.len(), 2);
    assert_eq!(names(&out.groups[0]), ["a.mp3", "b.mp3"], "primero el que más ocupa");
    assert_eq!(names(&out.groups[1]), ["a.pdf", "b.PDF"]);
    assert_eq!(
        out.groups[1].hash.as_deref(),
        Some(blake3::hash(&noise(1, 1000)).to_hex().as_str())
    );

    let only_pdf = Options { kinds: vec![FileKind::Pdf], ..options(dir.path()) };
    assert_eq!(run(&only_pdf).groups.len(), 1);
    let big = Options { min_size: 1001, ..options(dir.path()) };
    assert_eq!(run(&big).groups.len(), 1);
}

#[test]
fn la_fase_3_separa_los_que_solo_difieren_en_el_centro() {
    let dir = tempfile::tempdir().unwrap();
    let base = noise(1, 400_000);
    let mut middle = base.clone();
    middle[200_000] ^= 1; // fuera de los extremos: empata en la fase 2
    let mut edge = base.clone();
    edge[399_999] ^= 1; // la fase 2 lo descarta sin leerlo entero
    fs::write(dir.path().join("a.mp4"), &base).unwrap();
    fs::write(dir.path().join("b.mp4"), &base).unwrap();
    fs::write(dir.path().join("centro.mp4"), &middle).unwrap();
    fs::write(dir.path().join("final.mp4"), &edge).unwrap();

    let out = run(&options(dir.path()));
    assert_eq!(out.fully_hashed, 3, "a, b y centro empatan en el hash parcial");
    assert_eq!(out.groups.len(), 1);
    assert_eq!(names(&out.groups[0]), ["a.mp4", "b.mp4"]);
}

#[cfg(windows)]
#[test]
fn los_hard_links_no_son_duplicados() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("a.png");
    scene(1, 200, 150).save(&image).unwrap();
    fs::hard_link(&image, dir.path().join("enlace.png")).unwrap();
    let out = run(&Options { similarity: Some(Similarity::Wide), ..options(dir.path()) });
    assert_eq!((out.files, out.hard_links, out.groups.len()), (2, 1, 0));
}

#[test]
fn imagenes_redimensionadas_y_recomprimidas() {
    let dir = tempfile::tempdir().unwrap();
    let at = |n: &str| dir.path().join(n);
    let original = scene(1, 400, 300);
    save_jpeg(&original, &at("original.jpg"), 95);
    fs::copy(at("original.jpg"), at("original-copia.jpg")).unwrap();
    save_jpeg(&original, &at("recomprimida.jpg"), 35);
    original.resize_exact(160, 120, FilterType::Lanczos3).save(at("reducida.png")).unwrap();
    for seed in 2..8 {
        save_jpeg(&scene(seed, 400, 300), &at(&format!("distinta{seed}.jpg")), 90);
    }
    fs::write(at("rota.jpg"), b"\xff\xd8\xff\xe0 esto no es una imagen").unwrap();

    let off = run(&options(dir.path()));
    assert_eq!(off.groups.len(), 1, "sin similares solo sale la copia exacta");
    assert_eq!(off.groups[0].files[0].dimensions, Some((400, 300)));

    for level in [Similarity::Strict, Similarity::Balanced] {
        let out = run(&Options { similarity: Some(level), ..options(dir.path()) });
        assert_eq!(out.errors.len(), 1, "la imagen rota se informa y no detiene el análisis");
        assert_eq!(out.groups.len(), 2, "{level:?}");
        assert_eq!(out.groups[0].kind, GroupKind::Exact);
        let similar = &out.groups[1];
        assert_eq!(similar.kind, GroupKind::Similar);
        // De las dos copias idénticas solo aparece una.
        assert_eq!(names(similar), ["original-copia.jpg", "recomprimida.jpg", "reducida.png"]);
        let small = similar.files.iter().find(|f| f.kind == FileKind::Png).unwrap();
        assert_eq!(small.dimensions, Some((160, 120)));

        let best = keeper(similar, KeepRule::HighestResolution).unwrap();
        assert_eq!(best.path.file_name().unwrap(), "original-copia.jpg");
        assert_eq!(auto_select(&out.groups, KeepRule::HighestResolution, None).len(), 3);
    }
}

#[test]
fn webp_exactos_y_similares_con_jpg_y_png() {
    let dir = tempfile::tempdir().unwrap();
    let at = |n: &str| dir.path().join(n);
    let original = scene(1, 400, 300);
    original.save(at("grande.webp")).unwrap();
    fs::copy(at("grande.webp"), at("grande-copia.webp")).unwrap();
    save_jpeg(&original.resize_exact(320, 240, FilterType::Lanczos3), &at("media.jpg"), 60);
    original.resize_exact(160, 120, FilterType::Lanczos3).save(at("chica.png")).unwrap();
    scene(2, 400, 300).save(at("distinta.webp")).unwrap();

    let kinds = vec![FileKind::Webp];
    let exact = run(&Options { kinds, ..options(dir.path()) });
    assert_eq!((exact.files, exact.groups.len()), (3, 1));
    assert_eq!(names(&exact.groups[0]), ["grande-copia.webp", "grande.webp"]);
    assert!(exact.groups[0].files.iter().all(|f| f.dimensions == Some((400, 300))));

    let out = run(&Options { similarity: Some(Similarity::Strict), ..options(dir.path()) });
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.groups.len(), 2);
    let similar = &out.groups[1];
    assert_eq!(similar.kind, GroupKind::Similar);
    assert_eq!(names(similar), ["chica.png", "grande-copia.webp", "media.jpg"]);
    let best = keeper(similar, KeepRule::HighestResolution).unwrap();
    assert_eq!((best.kind, best.dimensions), (FileKind::Webp, Some((400, 300))));
}

/// `image` solo codifica WebP sin pérdida, así que esta muestra (una escena
/// sintética, con su JPG) se generó con el `canvas` de un navegador.
#[test]
fn webp_con_perdida() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.webp"), include_bytes!("data/con_perdida.webp")).unwrap();
    fs::write(dir.path().join("a.jpg"), include_bytes!("data/con_perdida.jpg")).unwrap();
    let out = run(&Options { similarity: Some(Similarity::Strict), ..options(dir.path()) });
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.groups.len(), 1);
    assert_eq!(names(&out.groups[0]), ["a.jpg", "a.webp"]);
    assert!(out.groups[0].files.iter().all(|f| f.dimensions == Some((320, 240))));
}

/// Cancela al empezar la fase indicada.
struct CancelAt(&'static str, CancelToken);

impl ProgressSink for CancelAt {
    fn phase(&mut self, name: &'static str) {
        if name == self.0 {
            self.1.cancel();
        }
    }
    fn update(&mut self, _done: u64, _items: usize) {}
}

#[test]
fn cancelar_en_cada_fase() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.mp4"), noise(1, 300_000)).unwrap();
    fs::write(dir.path().join("b.mp4"), noise(1, 300_000)).unwrap();
    let image = scene(1, 200, 150);
    image.save(dir.path().join("a.png")).unwrap();
    save_jpeg(&image, &dir.path().join("b.jpg"), 90);
    let opts = Options { similarity: Some(Similarity::Balanced), ..options(dir.path()) };
    assert_eq!(run(&opts).groups.len(), 2);

    // Lo que ya se confirmó antes de cancelar se conserva.
    for (phase, groups) in [("walk", 0), ("partial", 0), ("full", 0), ("images", 1)] {
        let cancel = CancelToken::new();
        let out = scan(&opts, &mut CancelAt(phase, cancel.clone()), &cancel).unwrap();
        assert!(out.cancelled, "{phase}");
        assert_eq!(out.groups.len(), groups, "{phase}");
        assert!(out.errors.is_empty(), "cancelar no es un error: {:?}", out.errors);
    }
}

#[test]
fn sin_carpetas_es_un_error() {
    assert!(scan(&Options::default(), &mut NoProgress, &CancelToken::new()).is_err());
}
