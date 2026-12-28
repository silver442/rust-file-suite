//! El motor de principio a fin con archivos reales en carpetas temporales.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use common_core::{CancelToken, NoProgress, ProgressSink};
use exif::{Field, In, Tag, Value};
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use lopdf::content::Operation;
use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use optimizador_core::*;

// --------------------------------------------------------------- muestras

/// Degradados con textura: comprime como una foto, no como un color liso.
fn photo(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let noise = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)).wrapping_mul(2246822519) >> 28;
        let wave = |a: f32, b: f32| (x as f32 / a).sin() * 50.0 + (y as f32 / b).cos() * 50.0 + 110.0;
        Rgb([wave(40., 23.), wave(31., 57.), wave(90., 11.)].map(|v| v as u8 + noise as u8))
    })
}

fn jpeg(image: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality).encode_image(image).unwrap();
    out
}

fn png(image: &RgbImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

/// Añade segmentos JPEG justo después de SOI.
fn with_segments(jpeg: &[u8], segments: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = jpeg[..2].to_vec();
    for (marker, body) in segments {
        out.extend([0xFF, *marker]);
        out.extend((body.len() as u16 + 2).to_be_bytes());
        out.extend(body);
    }
    out.extend(&jpeg[2..]);
    out
}

/// Añade un bloque PNG justo después de IHDR.
fn with_chunk(png: &[u8], kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(body);
    let size = (body.len() as u32).to_be_bytes();
    [&png[..33], &size, kind, body, &crc.sum().to_be_bytes(), &png[33..]].concat()
}

/// Fecha, GPS, cámara, autor, orientación y miniatura.
fn exif_block(orientation: u16) -> Vec<u8> {
    let text = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
    let degrees = |d: u32| Value::Rational(vec![(d, 1).into(), (30, 1).into(), (0, 1).into()]);
    let fields = [
        (Tag::Make, text("Marca")),
        (Tag::Model, text("Modelo X")),
        (Tag::Artist, text("Ana")),
        (Tag::Software, text("Editor 1.0")),
        (Tag::Orientation, Value::Short(vec![orientation])),
        (Tag::DateTimeOriginal, text("2024:05:06 07:08:09")),
        (Tag::BodySerialNumber, text("SN-123")),
        (Tag::GPSLatitudeRef, text("N")),
        (Tag::GPSLatitude, degrees(19)),
        (Tag::GPSLongitudeRef, text("W")),
        (Tag::GPSLongitude, degrees(99)),
    ]
    .map(|(tag, value)| Field { tag, ifd_num: In::PRIMARY, value });
    let compression = Field { tag: Tag::Compression, ifd_num: In::THUMBNAIL, value: Value::Short(vec![6]) };
    let thumbnail = jpeg(&photo(160, 120), 80);
    let mut writer = exif::experimental::Writer::new();
    fields.iter().for_each(|f| writer.push_field(f));
    writer.push_field(&compression);
    writer.set_jpeg(&thumbnail, In::THUMBNAIL);
    let mut out = Cursor::new(Vec::new());
    writer.write(&mut out, true).unwrap();
    out.into_inner()
}

fn camera_jpeg(width: u32, height: u32, orientation: u16) -> Vec<u8> {
    let exif = [b"Exif\0\0", exif_block(orientation).as_slice()].concat();
    let xmp = [b"http://ns.adobe.com/xap/1.0/\0".as_slice(), &[b' '; 20_000]].concat();
    with_segments(&jpeg(&photo(width, height), 92), &[(0xE1, exif), (0xE1, xmp), (0xFE, b"hola".to_vec())])
}

fn text_png() -> Vec<u8> {
    let text = [b"Comment\0".as_slice(), &[b'x'; 30_000]].concat();
    with_chunk(&png(&photo(120, 80)), b"tEXt", &text)
}

fn webp(image: &RgbImage, quality: f32) -> Vec<u8> {
    webp::Encoder::from_rgb(image, image.width(), image.height()).encode(quality).to_vec()
}

fn display_p3() -> Vec<u8> {
    moxcms::ColorProfile::new_display_p3().encode().unwrap()
}

/// Una página carta con una imagen de 850 x 1100 (100 ppp), metadatos y un
/// objeto huérfano.
fn pdf(extra: impl FnOnce(&mut Document)) -> Vec<u8> {
    let mut doc = Document::with_version("1.4");
    let picture = photo(850, 1100);
    let image = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 850, "Height" => 1100,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
        },
        picture.into_raw(),
    ));
    let operation = |name: &str, operands| Operation::new(name, operands);
    let content = lopdf::content::Content {
        operations: vec![
            operation("q", vec![]),
            operation("cm", [612, 0, 0, 792, 0, 0].map(Object::from).to_vec()),
            operation("Do", vec!["Im0".into()]),
            operation("Q", vec![]),
        ],
    };
    let content = doc.add_object(Stream::new(Dictionary::new(), content.encode().unwrap()));
    let pages = doc.new_object_id();
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "MediaBox" => [0, 0, 612, 792].map(Object::from).to_vec(),
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
    });
    doc.objects.insert(
        pages,
        dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }.into(),
    );
    let xmp = doc.add_object(Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        [b"<x:xmpmeta>".as_slice(), &[b' '; 20_000]].concat(),
    ));
    let catalog =
        doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages, "Metadata" => xmp });
    doc.trailer.set("Root", catalog);
    let info = doc.add_object(dictionary! {
        "Title" => Object::string_literal("Informe"),
        "Author" => Object::string_literal("Ana"),
        "Producer" => Object::string_literal("Generador 3"),
        "CreationDate" => Object::string_literal("D:20240506070809Z"),
    });
    doc.trailer.set("Info", info);
    doc.add_object(Object::string_literal("objeto huerfano ".repeat(50)));
    extra(&mut doc);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn sign(doc: &mut Document) {
    doc.add_object(dictionary! {
        "Type" => "Sig", "Filter" => "Adobe.PPKLite",
        "ByteRange" => [0, 100, 200, 300].map(Object::from).to_vec(),
        "Contents" => Object::string_literal("firma"),
    });
}

// ---------------------------------------------------------------- ayudas

struct Session {
    dir: tempfile::TempDir,
    intake: Intake,
}

impl Session {
    fn new(files: &[(&str, Vec<u8>)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (name, data) in files {
            fs::write(dir.path().join(name), data).unwrap();
        }
        let mut session = Self { dir, intake: Intake::new() };
        // Uno a uno, para que los ids sigan el orden de `files`.
        for (name, _) in files {
            let path = session.path(name);
            let report = session.intake.add(&[path], false, &CancelToken::new());
            assert_eq!(report.added.len(), 1, "{report:?}");
        }
        session
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn ids(&self) -> Vec<ItemId> {
        self.intake.items().iter().map(|i| i.id).collect()
    }

    fn preview(&self, options: &Options) -> Preview {
        preview_item(&self.intake, self.ids()[0], options).unwrap()
    }

    fn run(&self, options: &Options, destination: &Destination) -> BatchSummary {
        self.try_run(options, destination).unwrap()
    }

    fn try_run(&self, options: &Options, to: &Destination) -> Result<BatchSummary, BatchError> {
        execute_batch(&self.intake, &self.ids(), options, to, &mut NoProgress, &CancelToken::new())
    }

    /// Nombres en la carpeta, ordenados.
    fn files(&self) -> Vec<String> {
        names(self.dir.path())
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> =
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

fn options(mode: Mode, profile: Profile) -> Options {
    Options { mode, profile, ..Default::default() }
}

fn open(data: &[u8]) -> DynamicImage {
    image::load_from_memory(data).unwrap()
}

/// Informe de unos bytes cualesquiera, guardados con la extensión indicada.
fn report(data: &[u8], extension: &str) -> Report {
    let session = Session::new(&[(&format!("x.{extension}"), data.to_vec())]);
    inspect_item(&session.intake.items()[0])
}

fn image_report(data: &[u8], extension: &str) -> ImageReport {
    match report(data, extension).content.unwrap() {
        Content::Image(image) => image,
        Content::Pdf(_) => panic!("no es una imagen"),
    }
}

fn pdf_report(data: &[u8]) -> PdfReport {
    match report(data, "pdf").content.unwrap() {
        Content::Pdf(pdf) => pdf,
        Content::Image(_) => panic!("no es un PDF"),
    }
}

/// Diferencia media por canal entre dos imágenes del mismo tamaño.
fn difference(a: &DynamicImage, b: &DynamicImage) -> f64 {
    let (a, b) = (a.to_rgb8(), b.to_rgb8());
    assert_eq!(a.dimensions(), b.dimensions());
    let total: u64 = a.iter().zip(b.iter()).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
    total as f64 / a.len() as f64
}

// ----------------------------------------------------------------- carga

#[test]
fn carga_archivos_y_carpetas_mezclados_sin_repetir() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    fs::create_dir_all(path("fotos/sub")).unwrap();
    for name in ["suelto.PDF", "fotos/a.jpg", "fotos/b.txt", "fotos/sub/c.webp"] {
        fs::write(path(name), b"x").unwrap();
    }
    let cancel = CancelToken::new();
    let input = [path("suelto.PDF"), path("fotos"), path("fotos/../fotos/a.jpg"), path("no-existe")];

    let mut first_level = Intake::new();
    let report = first_level.add(&input, false, &cancel);
    assert_eq!((report.added.len(), report.duplicates, report.unsupported), (2, 1, 1));
    assert_eq!(report.errors.len(), 1);

    let mut all = Intake::new();
    assert_eq!(all.add(&input, true, &cancel).added.len(), 3);
    // Un id quitado deja de existir y el archivo se puede volver a añadir.
    let id = all.items()[0].id;
    all.remove(&[id]);
    assert!(all.get(id).is_none());
    let again = all.add(&input, true, &cancel);
    assert_eq!((again.added.len(), again.duplicates), (1, 3));
    assert_ne!(again.added[0], id);
}

#[cfg(windows)]
#[test]
fn no_sigue_junctions_ni_admite_carpetas_del_sistema() {
    let dir = tempfile::tempdir().unwrap();
    let (real, link) = (dir.path().join("real"), dir.path().join("union"));
    fs::create_dir(&real).unwrap();
    fs::write(real.join("a.jpg"), b"x").unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([&link, &real])
        .output()
        .unwrap();
    assert!(made.status.success());
    let mut intake = Intake::new();
    let cancel = CancelToken::new();
    // La junction misma, y una carpeta que la contiene.
    assert_eq!(intake.add(std::slice::from_ref(&link), true, &cancel).links_skipped, 1);
    let report = intake.add(&[dir.path().to_path_buf()], true, &cancel);
    assert_eq!((report.added.len(), report.links_skipped), (1, 1));
    let report = intake.add(&[PathBuf::from(r"C:\Windows\Web")], true, &cancel);
    assert_eq!((report.added.len(), report.errors.len()), (0, 1));
}

// ------------------------------------------------------------- inspección

#[test]
fn inspecciona_una_foto_sin_modificarla() {
    let data = camera_jpeg(208, 112, 6);
    let session = Session::new(&[("a.jpg", data.clone())]);
    let reports = inspect(&session.intake, &session.ids(), &mut NoProgress, &CancelToken::new()).unwrap();
    use Badge::*;
    assert_eq!(reports[0].badges, [Gps, Author, Camera, HeavyXmp, ExifThumbnail, Rotated]);
    let Ok(Content::Image(image)) = &reports[0].content else { panic!("{:?}", reports[0]) };
    // 208 x 112 girada 90°.
    assert_eq!((image.width, image.height, image.orientation), (112, 208, 6));
    assert_eq!(image.taken.as_deref(), Some("2024-05-06 07:08:09"));
    let gps = image.gps.unwrap();
    assert!((gps.latitude - 19.5).abs() < 1e-9 && (gps.longitude + 99.5).abs() < 1e-9);
    assert_eq!(image.camera.model.as_deref(), Some("Modelo X"));
    assert_eq!(image.camera.serial.as_deref(), Some("SN-123"));
    assert_eq!((image.author.as_deref(), image.software.as_deref()), (Some("Ana"), Some("Editor 1.0")));
    assert!(image.thumbnail_bytes > 1000 && image.metadata_bytes > image.thumbnail_bytes + 20_000);
    assert_eq!(fs::read(session.path("a.jpg")).unwrap(), data);
}

#[test]
fn inspecciona_un_pdf() {
    let report = report(&pdf(|_| ()), "pdf");
    assert_eq!(report.badges, [Badge::Author, Badge::HeavyXmp]);
    let Ok(Content::Pdf(pdf)) = report.content else { panic!() };
    assert_eq!((pdf.pages, pdf.images, pdf.signed, pdf.encrypted), (1, 1, false, false));
    assert_eq!((pdf.title.as_deref(), pdf.author.as_deref()), (Some("Informe"), Some("Ana")));
    assert_eq!(pdf.producer.as_deref(), Some("Generador 3"));
    assert_eq!(pdf.created.as_deref(), Some("2024-05-06 07:08:09"));
    assert_eq!(pdf.image_bytes, 850 * 1100 * 3);
}

#[test]
fn un_archivo_danado_es_un_error_de_ese_archivo() {
    let session = Session::new(&[
        ("a.jpg", b"no soy un jpg".to_vec()),
        ("b.pdf", b"%PDF-1.7 roto".to_vec()),
        ("c.png", png(&photo(40, 40))),
    ]);
    let reports = inspect(&session.intake, &session.ids(), &mut NoProgress, &CancelToken::new()).unwrap();
    assert_eq!(reports.iter().map(|r| r.content.is_ok()).collect::<Vec<_>>(), [false, false, true]);
    let summary = session.run(&Options::default(), &Destination::default());
    assert_eq!(summary.count(Status::Error), 2);
    assert_eq!(summary.results[2].status, Status::Optimizado);
}

// --------------------------------------------------------------- imágenes

#[test]
fn sin_perdida_gira_el_jpg_sin_recodificar() {
    let data = camera_jpeg(208, 112, 6);
    let session = Session::new(&[("a.jpg", data.clone())]);
    let mut expected = open(&data);
    expected.apply_orientation(Orientation::Rotate90);
    for profile in [Profile::ConservarUtiles, Profile::Privacidad, Profile::LimpiarTodo] {
        let preview = session.preview(&options(Mode::SinPerdida, profile));
        assert_eq!((preview.status, preview.pixels), (Status::Optimizado, PixelChange::Lossless));
        assert_eq!(preview.notices, [Notice::OrientationBaked]);
        assert!(difference(&expected, &open(&preview.data)) < 1.0);
        let after = image_report(&preview.data, "jpg");
        assert_eq!((after.width, after.height, after.orientation), (112, 208, 1));
        assert_eq!((after.thumbnail_bytes, after.xmp_bytes, after.text_bytes), (0, 0, 0));
        let useful = profile == Profile::ConservarUtiles;
        assert_eq!(after.gps.is_some(), useful);
        assert_eq!(after.camera.make.is_some(), useful);
        assert_eq!(after.author.is_some(), useful);
        assert_eq!(after.taken.is_some(), profile != Profile::LimpiarTodo);
    }
}

#[test]
fn sin_perdida_no_cambia_ningun_pixel() {
    let photo = photo(203, 117);
    for (name, data) in [
        ("a.jpg", jpeg(&photo, 90)),
        ("a.png", text_png()),
        ("a.webp", webp::Encoder::from_rgb(&photo, 203, 117).encode_lossless().to_vec()),
        ("b.webp", webp(&photo, 80.0)),
    ] {
        let session = Session::new(&[(name, data.clone())]);
        let preview = session.preview(&options(Mode::SinPerdida, Profile::Privacidad));
        assert_eq!(open(&data).to_rgb8(), open(&preview.data).to_rgb8(), "{name}");
        assert_eq!(preview.pixels, PixelChange::Untouched);
        assert!(preview.size <= preview.original_size, "{name}");
    }
}

#[test]
fn una_foto_con_bordes_incompletos_nunca_queda_acostada() {
    // 203 x 117 no es múltiplo del bloque: no se puede girar sin pérdida.
    let session = Session::new(&[("a.jpg", camera_jpeg(203, 117, 6))]);
    let kept = session.preview(&options(Mode::SinPerdida, Profile::LimpiarTodo));
    assert_eq!((kept.pixels, kept.notices), (PixelChange::Untouched, vec![Notice::OrientationKept]));
    let report = image_report(&kept.data, "jpg");
    assert_eq!((report.width, report.orientation, report.taken), (117, 6, None));

    let baked = session.preview(&options(Mode::SoloMetadatos, Profile::LimpiarTodo));
    assert_eq!(baked.pixels, PixelChange::Reencoded);
    assert_eq!(baked.notices, [Notice::OrientationReencoded]);
    let report = image_report(&baked.data, "jpg");
    assert_eq!((report.width, report.orientation, report.metadata_bytes), (117, 1, 0));
}

#[test]
fn los_tres_modos_se_diferencian() {
    let session = Session::new(&[("a.jpg", camera_jpeg(640, 480, 1))]);
    let preview = |mode| session.preview(&options(mode, Profile::Privacidad));
    let (metadata, lossless, light) =
        (preview(Mode::SoloMetadatos), preview(Mode::SinPerdida), preview(Mode::WebLigero));
    assert!(light.size < lossless.size && lossless.size < metadata.size);
    assert!(metadata.size < metadata.original_size);
    assert_eq!(metadata.pixels, PixelChange::Untouched);
    assert_eq!(light.pixels, PixelChange::Reencoded);
    // Los datos comprimidos son los mismos, byte a byte.
    let scan = |data: &[u8]| data[data.windows(2).rposition(|w| w == [0xFF, 0xDA]).unwrap()..].to_vec();
    let original = fs::read(session.path("a.jpg")).unwrap();
    assert_eq!(scan(&metadata.data), scan(&original));
}

#[test]
fn la_calidad_y_el_lado_maximo_deciden_el_peso() {
    let session = Session::new(&[("a.jpg", jpeg(&photo(640, 480), 95))]);
    let with = |quality, max_side| {
        let image = ImageOptions { quality, max_side, to_webp: false };
        session.preview(&Options { image, ..options(Mode::WebLigero, Profile::LimpiarTodo) })
    };
    assert!(with(40, None).size < with(85, None).size);
    let small = open(&with(82, Some(320)).data);
    assert_eq!((small.width(), small.height()), (320, 240));
    let same = open(&with(82, Some(5000)).data);
    assert_eq!((same.width(), same.height()), (640, 480), "no se agranda");
}

#[test]
fn png_pierde_los_textos_pero_no_la_fecha() {
    let data = with_chunk(&text_png(), b"tEXt", b"Creation Time\x002024-05-06");
    let session = Session::new(&[("a.png", data)]);
    let preview = session.preview(&options(Mode::SoloMetadatos, Profile::ConservarUtiles));
    assert_eq!(preview.removed, [MetaKind::Text]);
    assert!(preview.saved() > 30_000);
    let has = |text: &[u8]| preview.data.windows(text.len()).any(|w| w == text);
    assert!(has(b"Creation Time") && !has(b"Comment"));
}

#[test]
fn webp_conserva_fecha_y_pierde_gps() {
    // Un WebP con EXIF, hecho por el propio motor a partir de un JPG.
    let session = Session::new(&[("a.jpg", camera_jpeg(208, 112, 1))]);
    let image = ImageOptions { to_webp: true, ..Default::default() };
    let made = session.preview(&Options { image, ..options(Mode::WebLigero, Profile::ConservarUtiles) });
    assert_eq!(made.kind, FileKind::Webp);
    assert!(image_report(&made.data, "webp").gps.is_some());

    let session = Session::new(&[("b.webp", made.data.clone())]);
    let clean = session.preview(&options(Mode::SoloMetadatos, Profile::Privacidad));
    let after = image_report(&clean.data, "webp");
    assert!(after.gps.is_none() && after.taken.is_some());
    assert_eq!(open(&clean.data), open(&made.data));
}

#[test]
fn display_p3_se_convierte_o_se_conserva_con_aviso() {
    let icc = [b"ICC_PROFILE\0\x01\x01".as_slice(), &display_p3()].concat();
    let data = with_segments(&jpeg(&photo(320, 240), 95), &[(0xE2, icc)]);
    let session = Session::new(&[("a.jpg", data)]);

    let kept = session.preview(&options(Mode::SinPerdida, Profile::LimpiarTodo));
    assert!(kept.notices.contains(&Notice::IccKept));
    assert!(!image_report(&kept.data, "jpg").icc.unwrap().is_srgb);

    let light = session.preview(&options(Mode::WebLigero, Profile::LimpiarTodo));
    assert!(light.notices.contains(&Notice::ConvertedToSrgb), "{:?}", light.notices);
    assert!(image_report(&light.data, "jpg").icc.is_none());

    let private = session.preview(&options(Mode::WebLigero, Profile::Privacidad));
    assert!(image_report(&private.data, "jpg").icc.is_some());
}

// -------------------------------------------------------------------- PDF

#[test]
fn pdf_sin_perdida_conserva_la_imagen() {
    let data = pdf(|_| ());
    let session = Session::new(&[("a.pdf", data)]);
    let preview = session.preview(&options(Mode::SinPerdida, Profile::Privacidad));
    assert_eq!(preview.status, Status::Optimizado);
    assert!(preview.size < preview.original_size);
    assert_eq!(preview.removed, [MetaKind::Author, MetaKind::Software, MetaKind::Xmp]);
    let after = pdf_report(&preview.data);
    assert_eq!((after.title.as_deref(), after.author, after.producer), (Some("Informe"), None, None));
    assert!(after.created.is_some());
    assert_eq!((after.pages, after.xmp_bytes), (1, 0));

    let doc = Document::load_mem(&preview.data).unwrap();
    let images: Vec<_> = doc
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter(|s| s.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Image"))
        .collect();
    assert_eq!(images[0].get_plain_content().unwrap(), photo(850, 1100).into_raw());
    let orphan = |o: &Object| o.as_str().is_ok_and(|s| s.starts_with(b"objeto huerfano"));
    assert!(!doc.objects.values().any(orphan));
}

#[test]
fn pdf_ligero_recomprime_y_reduce_las_imagenes() {
    let session = Session::new(&[("a.pdf", pdf(|_| ()))]);
    let light = |max_dpi| {
        let pdf = PdfOptions { max_dpi, ..Default::default() };
        session.preview(&Options { pdf, ..options(Mode::WebLigero, Profile::LimpiarTodo) })
    };
    let width = |data: &[u8]| {
        let doc = Document::load_mem(data).unwrap();
        let streams = doc.objects.values().filter_map(|o| o.as_stream().ok());
        streams.filter_map(|s| s.dict.get(b"Width").ok()?.as_i64().ok()).next().unwrap()
    };
    let full = light(None);
    assert_eq!(full.notices, [Notice::PdfImagesRecompressed(1)]);
    assert_eq!(full.pixels, PixelChange::Reencoded);
    assert!(full.size * 5 < full.original_size);
    assert_eq!(width(&full.data), 850);
    // A 100 ppp en la página: con un tope de 50 queda en la mitad.
    let half = light(Some(50));
    assert_eq!(width(&half.data), 425);
    assert!(half.size < full.size);
    assert_eq!(width(&light(Some(300)).data), 850, "no se agranda");
}

#[test]
fn un_pdf_firmado_o_cifrado_se_omite() {
    let encrypted = pdf(|doc| {
        doc.trailer.set("ID", vec![Object::string_literal("0123456789abcdef"), Object::string_literal("0123456789abcdef")]);
        let version = lopdf::EncryptionVersion::V2 {
            document: doc,
            owner_password: "dueño",
            user_password: "",
            key_length: 128,
            permissions: lopdf::Permissions::all(),
        };
        let state = lopdf::EncryptionState::try_from(version).unwrap();
        doc.encrypt(&state).unwrap();
    });
    let session = Session::new(&[("firmado.pdf", pdf(sign)), ("cifrado.pdf", encrypted)]);
    let reports = inspect(&session.intake, &session.ids(), &mut NoProgress, &CancelToken::new()).unwrap();
    assert!(reports[0].badges.contains(&Badge::Signed));
    assert_eq!(reports[1].badges, [Badge::Encrypted]);

    for mode in [Mode::SinPerdida, Mode::WebLigero, Mode::SoloMetadatos] {
        let summary = session.run(&options(mode, Profile::LimpiarTodo), &Destination::default());
        let statuses: Vec<_> = summary.results.iter().map(|r| r.status).collect();
        assert_eq!(statuses, [Status::OmitidoFirmado, Status::OmitidoCifrado]);
        assert_eq!(summary.saved(), 0);
    }
    assert_eq!(session.files(), ["cifrado.pdf", "firmado.pdf"], "no se escribió nada");

    // Solo si se pide expresamente, y con aviso.
    let pdf = PdfOptions { allow_signed: true, ..Default::default() };
    let preview = session.preview(&Options { pdf, ..Default::default() });
    assert_eq!(preview.status, Status::Optimizado);
    assert!(preview.notices.contains(&Notice::SignatureInvalidated));
}

// ---------------------------------------------------------------- salidas

#[test]
fn convertir_a_webp_conserva_los_originales() {
    let files = [("a.jpg", camera_jpeg(640, 480, 1)), ("b.png", png(&photo(320, 240)))];
    let session = Session::new(&files);
    let image = ImageOptions { to_webp: true, ..Default::default() };
    let options = Options { image, ..options(Mode::WebLigero, Profile::LimpiarTodo) };
    let summary = session.run(&options, &Destination::default());
    assert_eq!(summary.count(Status::Optimizado), 2, "{summary:?}");
    assert!(summary.saved() > 0);
    assert_eq!(names(&session.path("optimizados")), ["a.webp", "b.webp"]);
    for (name, data) in &files {
        assert_eq!(&fs::read(session.path(name)).unwrap(), data);
    }
    // Lo escrito es lo que enseñó la vista previa.
    let written = fs::read(session.path("optimizados").join("a.webp")).unwrap();
    assert_eq!(written, session.preview(&options).data);
    assert_eq!(summary.results[0].final_size, written.len() as u64);

    let beside = Destination::JuntoAlOriginal { suffix: "_opt".into() };
    session.run(&options, &beside);
    session.run(&options, &beside);
    let expected = ["a (2).webp", "a.jpg", "a.webp", "b (2).webp", "b.png", "b.webp", "optimizados"];
    assert_eq!(session.files(), expected, "nunca sobrescribe ni deja temporales");
}

#[test]
fn junto_al_original_anade_el_sufijo_y_conserva_la_fecha() {
    let session = Session::new(&[("a.jpg", camera_jpeg(208, 112, 1))]);
    session.run(&Options::default(), &Destination::JuntoAlOriginal { suffix: "_opt".into() });
    assert_eq!(session.files(), ["a.jpg", "a_opt.jpg"]);
    let modified = |name| fs::metadata(session.path(name)).unwrap().modified().unwrap();
    assert_eq!(modified("a.jpg"), modified("a_opt.jpg"));
}

#[test]
fn rechaza_destinos_y_opciones_no_validos() {
    let session = Session::new(&[("a.jpg", jpeg(&photo(64, 64), 90))]);
    let folder = |path: &str, subfolder: &str| Destination::CarpetaSalida {
        folder: (!path.is_empty()).then(|| path.into()),
        subfolder: subfolder.into(),
    };
    for bad in [
        folder(r"C:\Windows", ""),
        folder("", r"..\fuera"),
        Destination::JuntoAlOriginal { suffix: "".into() },
        Destination::JuntoAlOriginal { suffix: r"\x".into() },
    ] {
        let error = session.try_run(&Options::default(), &bad).unwrap_err();
        assert!(matches!(error, BatchError::Invalid(_)), "{bad:?}: {error:?}");
    }
    let mut zero = Options::default();
    zero.image.quality = 0;
    assert!(session.try_run(&zero, &Destination::default()).is_err());
    assert_eq!(session.files(), ["a.jpg"]);
}

#[test]
fn si_no_ahorra_no_guarda_nada() {
    // La segunda pasada sobre un archivo ya optimizado no gana un solo byte.
    let first = Session::new(&[("a.jpg", jpeg(&photo(320, 240), 85))]);
    let once = first.preview(&Options::default());
    assert_eq!(once.status, Status::Optimizado);
    let session = Session::new(&[("a.jpg", once.data.clone())]);
    let summary = session.run(&Options::default(), &Destination::default());
    let result = &summary.results[0];
    assert_eq!((result.status, result.saved(), &result.output), (Status::YaOptimizado, 0, &None));
    assert_eq!(session.files(), ["a.jpg"]);
    assert_eq!(session.preview(&Options::default()).data, once.data);

    // Tampoco recodifica en modo ligero una foto que ya no tiene margen.
    let small = Session::new(&[("a.jpg", jpeg(&photo(320, 240), 20))]);
    let preview = small.preview(&options(Mode::WebLigero, Profile::ConservarUtiles));
    assert_eq!(preview.pixels, PixelChange::Untouched);
}

#[test]
fn un_cambio_de_formato_pedido_vale_aunque_pese_mas() {
    let session = Session::new(&[("a.jpg", jpeg(&photo(320, 240), 15))]);
    let image = ImageOptions { to_webp: true, quality: 100, max_side: None };
    let options = Options { image, ..options(Mode::WebLigero, Profile::LimpiarTodo) };
    let summary = session.run(&options, &Destination::default());
    assert_eq!(summary.results[0].status, Status::Optimizado);
    assert!(summary.saved() < 0, "informa del aumento real: {}", summary.saved());
}

#[test]
fn la_vista_previa_no_escribe_en_el_disco() {
    let session = Session::new(&[("a.jpg", camera_jpeg(208, 112, 6))]);
    let before = fs::read(session.path("a.jpg")).unwrap();
    let preview = session.preview(&options(Mode::WebLigero, Profile::LimpiarTodo));
    assert_eq!(preview.size, preview.data.len() as u64);
    assert!(preview.saved_percent() > 0.0 && preview.saved_percent() < 100.0);
    assert_eq!(session.files(), ["a.jpg"]);
    assert_eq!(fs::read(session.path("a.jpg")).unwrap(), before);

    // Un archivo que cambió después de cargarlo no se procesa.
    fs::write(session.path("a.jpg"), b"otra cosa").unwrap();
    assert!(preview_item(&session.intake, session.ids()[0], &Options::default()).is_err());
}

/// Usa la Papelera real y retira solo su archivo.
#[cfg(windows)]
#[test]
fn reemplazar_envia_el_original_a_la_papelera() {
    let name = format!("optimizador-test-{}.jpg", std::process::id());
    let original = camera_jpeg(208, 112, 6);
    let session = Session::new(&[(&name, original.clone())]);
    let destination = Destination::ReemplazarSeguro { allow_extension_change: false };
    let summary = session.run(&options(Mode::SinPerdida, Profile::Privacidad), &destination);
    assert_eq!(summary.results[0].status, Status::Optimizado, "{summary:?}");
    assert_eq!(session.files(), [name.as_str()]);
    let new = fs::read(session.path(&name)).unwrap();
    assert!(new.len() < original.len());

    let ours: Vec<_> = trash::os_limited::list()
        .unwrap()
        .into_iter()
        .filter(|i| i.name.to_string_lossy() == name)
        .collect();
    assert_eq!(ours.len(), 1);
    trash::os_limited::purge_all(ours).unwrap();
}

/// Cancela en cuanto termina el primer archivo.
struct CancelAfterFirst(CancelToken);

impl ProgressSink for CancelAfterFirst {
    fn update(&mut self, _done: u64, items: usize) {
        if items > 0 {
            self.0.cancel();
        }
    }
}

#[test]
fn cancelar_a_mitad_del_lote_conserva_lo_terminado() {
    let data = camera_jpeg(1024, 768, 1);
    let list: Vec<_> = (0..60).map(|i| (format!("{i:02}.jpg"), data.clone())).collect();
    let files: Vec<_> = list.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
    let session = Session::new(&files);
    let cancel = CancelToken::new();
    let summary = execute_batch(
        &session.intake,
        &session.ids(),
        &options(Mode::WebLigero, Profile::LimpiarTodo),
        &Destination::default(),
        &mut CancelAfterFirst(cancel.clone()),
        &cancel,
    )
    .unwrap();
    let (done, cancelled) = (summary.count(Status::Optimizado), summary.count(Status::Cancelado));
    assert!(summary.cancelled && done > 0 && cancelled > 0, "{done} y {cancelled}");
    assert_eq!(done + cancelled, 60);
    // Solo está lo terminado, completo y sin temporales.
    assert_eq!(names(&session.path("optimizados")).len(), done);
    for result in summary.results.iter().filter(|r| r.status == Status::Optimizado) {
        assert_eq!(fs::metadata(result.output.as_ref().unwrap()).unwrap().len(), result.final_size);
    }
}

#[cfg(windows)]
#[test]
fn un_archivo_solo_en_la_nube_se_lista_pero_no_se_lee() {
    let session = Session::new(&[("a.jpg", camera_jpeg(64, 48, 1)), ("sub_b.jpg", camera_jpeg(64, 48, 1))]);
    // Lo mismo que marca OneDrive, sin necesitar la nube.
    let done = std::process::Command::new("attrib").arg("+O").arg(session.path("a.jpg")).status();
    assert!(done.unwrap().success());
    for subfolders in [false, true] {
        let mut intake = Intake::new();
        let root = session.path("a.jpg").parent().unwrap().to_path_buf();
        let report = intake.add(&[root, session.path("a.jpg")], subfolders, &CancelToken::new());
        assert_eq!((report.added.len(), report.cloud_only, report.duplicates), (2, 1, 1), "{report:?}");
        let item = intake.items().iter().find(|i| i.name() == "a.jpg").unwrap();
        let report = inspect_item(item);
        assert_eq!(report.badges, [Badge::CloudOnly]);
        assert!(report.content.is_err());
        assert!(preview_item(&intake, item.id, &Options::default()).is_err());
        let summary = execute_batch(&intake, &[item.id], &Options::default(), &Destination::default(),
            &mut NoProgress, &CancelToken::new()).unwrap();
        assert_eq!(summary.results[0].status, Status::OmitidoNube);
    }
}

// ------------------------------------------------- lista de metadatos

fn metadata_of(data: &[u8], extension: &str) -> Vec<Entry> {
    let session = Session::new(&[(&format!("x.{extension}"), data.to_vec())]);
    list_metadata(&session.intake.items()[0]).unwrap()
}

/// Un PNG sin GPS ni cámara, con los bloques auxiliares más comunes.
fn technical_png() -> Vec<u8> {
    let zlib = |data: &[u8]| {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        std::io::Write::write_all(&mut encoder, data).unwrap();
        encoder.finish().unwrap()
    };
    let packed = |head: &[u8], data: &[u8]| [head, &zlib(data)].concat();
    let xmp = b"<rdf:Description exif:GPSLatitude=\"19,30N\" dc:format=\"image/png\"/>";
    let chunks: [(&[u8; 4], Vec<u8>); 11] = [
        (b"tIME", vec![0x07, 0xE8, 5, 6, 7, 8, 9]),
        (b"pHYs", [&2835u32.to_be_bytes()[..], &2835u32.to_be_bytes(), &[1]].concat()),
        (b"iTXt", packed(b"XML:com.adobe.xmp\0\x01\0\0\0", xmp)),
        (b"iTXt", "Description\0\0\0es\0\0Captura de pantalla — ñ".into()),
        (b"zTXt", packed(b"Comment\0\0", b"texto comprimido")),
        (b"tEXt", b"Creation Time\x002024-05-06".to_vec()),
        (b"tEXt", b"Author\0Ana".to_vec()),
        (b"iCCP", packed(b"P3\0\0", &display_p3())),
        (b"gAMA", 45455u32.to_be_bytes().to_vec()),
        (b"eXIf", exif_block(1)),
        (b"prVt", vec![1; 40]),
    ];
    chunks.iter().fold(png(&photo(120, 80)), |png, (kind, body)| with_chunk(&png, kind, body))
}

fn full_jpeg() -> Vec<u8> {
    let xmp = "http://ns.adobe.com/xap/1.0/\0<a dc:creator=\"Ana\" xmp:CreatorTool=\"Editor\"/>";
    let iptc = b"Photoshop 3.0\x008BIM\x04\x04\0\0\0\0\0\x08\x1C\x02\x5A\0\x03Le\xF3";
    let segments = [
        (0xE1, [b"Exif\0\0", exif_block(1).as_slice()].concat()),
        (0xE1, xmp.into()),
        (0xE2, [b"ICC_PROFILE\0\x01\x01".as_slice(), &display_p3()].concat()),
        (0xED, iptc.to_vec()),
        (0xEB, b"Programa\0datos".to_vec()),
        (0xFE, b"hola".to_vec()),
    ];
    [with_segments(&jpeg(&photo(208, 112), 92), &segments), vec![0; 100]].concat()
}

#[test]
fn lista_todos_los_bloques_de_un_png() {
    let entries = metadata_of(&technical_png(), "png");
    let find = |section, id: &str| {
        let found = entries.iter().find(|e| e.section == section && e.id == id);
        found.unwrap_or_else(|| panic!("falta {id}: {entries:#?}"))
    };
    let value = |section, id| find(section, id).value.as_deref().unwrap();
    use Section::*;
    assert_eq!(value(Blocks, "tIME"), "2024-05-06 07:08:09 UTC");
    assert_eq!(value(Blocks, "pHYs"), "72 × 72 ppp");
    assert_eq!(value(Blocks, "gAMA"), "0.45455");
    assert_eq!(value(Blocks, "zTXt:Comment"), "texto comprimido");
    assert_eq!(value(Useful, "iTXt:Description"), "Captura de pantalla — ñ");
    assert_eq!(value(Privacy, "tEXt:Author"), "Ana");
    assert_eq!(value(Privacy, "gps"), "19.500000, -99.500000");
    assert_eq!(value(Privacy, "xmp:exif:GPSLatitude"), "19,30N", "el XMP iba comprimido");
    assert_eq!(value(Useful, "exif:Exif:9003"), "2024-05-06 07:08:09");
    // Contenido, longitud, tipo y CRC.
    assert_eq!(find(Blocks, "tIME").bytes, 7 + 12);
    assert_eq!(find(Blocks, "eXIf".to_lowercase().as_str()).bytes, exif_block(1).len() + 12);
    assert!(find(Blocks, "prVt").unread && !find(Blocks, "gAMA").unread);

    // Sin nada personal también hay algo que contar.
    let plain = with_chunk(&png(&photo(20, 20)), b"sRGB", &[0]);
    let plain = metadata_of(&plain, "png");
    assert_eq!(plain.len(), 1);
    assert_eq!((plain[0].id.as_str(), plain[0].removed_by.len()), ("sRGB", 0));
}

/// Lo que se marca para quitar es justo lo que el motor quita.
#[test]
fn lo_anunciado_coincide_con_lo_que_se_quita() {
    use std::collections::BTreeSet;
    // Con texto real en el XMP y metadatos dentro de una foto incrustada.
    let document = pdf(|doc| {
        let photo = camera_jpeg(208, 112, 1);
        doc.add_object(Stream::new(dictionary! { "Type" => "Metadata" }, b"<a dc:format=\"x\"/>".to_vec()));
        let id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 208, "Height" => 112,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            photo,
        ));
        let page = doc.page_iter().next().unwrap();
        doc.get_dictionary_mut(page).unwrap().set("Extra", id);
    });
    let with_exif = {
        let image = webp(&photo(120, 80), 80.0);
        let exif = exif_block(1);
        let mut header = vec![0x08, 0, 0, 0];
        header.extend(&119u32.to_le_bytes()[..3]);
        header.extend(&79u32.to_le_bytes()[..3]);
        let chunk = |kind: &[u8], body: &[u8]| {
            let pad = &[0][..body.len() % 2];
            [kind, &(body.len() as u32).to_le_bytes(), body, pad].concat()
        };
        let body =
            [b"WEBP".as_slice(), &chunk(b"VP8X", &header), &image[12..], &chunk(b"EXIF", &exif), &chunk(b"XMP ", b"<a dc:creator='Ana'/>")]
                .concat();
        [b"RIFF".as_slice(), &(body.len() as u32).to_le_bytes(), &body].concat()
    };
    let ids = |entries: &[Entry]| -> BTreeSet<String> { entries.iter().map(|e| e.id.clone()).collect() };
    let samples =
        [(full_jpeg(), "jpg"), (technical_png(), "png"), (with_exif, "webp"), (document, "pdf")];
    for (data, extension) in samples {
        let session = Session::new(&[(&format!("x.{extension}"), data.clone())]);
        let entries = metadata_of(&data, extension);
        for profile in Profile::ALL {
            let shrunk = ImageOptions { max_side: Some(60), ..Default::default() };
            let to_webp = ImageOptions { to_webp: true, ..Default::default() };
            let cases = [
                (options(Mode::SoloMetadatos, profile), vec![]),
                (options(Mode::SinPerdida, profile), vec![Loss::Repack]),
                (Options { image: shrunk, ..options(Mode::WebLigero, profile) }, vec![Loss::Repack, Loss::Recode]),
                (
                    Options { image: to_webp, ..options(Mode::WebLigero, profile) },
                    vec![Loss::Repack, Loss::Recode, Loss::Webp],
                ),
            ];
            for (options, losses) in cases {
                // La interfaz solo aplica `Webp` si el archivo cambia de formato.
                let losses: Vec<_> =
                    losses.into_iter().filter(|l| extension != "webp" || *l != Loss::Webp).collect();
                let preview = session.preview(&options);
                let after = metadata_of(&preview.data, if options.image.to_webp && extension != "pdf" { "webp" } else { extension });
                let kept = |e: &&Entry| {
                    !e.removed_by.contains(&profile) && !e.lost.iter().any(|l| losses.contains(l))
                };
                let mut expected: BTreeSet<String> =
                    entries.iter().filter(kept).map(|e| e.id.clone()).collect();
                let mut real = ids(&after);
                // El codificador escribe su propio JFIF, y con «limpiar todo» el
                // color se convierte a sRGB: eso la interfaz lo dice aparte.
                for id in ["jfif", "icc", "icc:name", "gAMA"] {
                    if options.mode == Mode::WebLigero {
                        expected.remove(id);
                        real.remove(id);
                    }
                }
                assert_eq!(real, expected, "{extension} {options:?}");
            }
            if extension == "pdf" {
                continue; // el peso del diccionario es aproximado
            }
            // Un bloque que se conserva a medias anuncia su tamaño real.
            let preview = session.preview(&options(Mode::SoloMetadatos, profile));
            let after = metadata_of(&preview.data, extension);
            for entry in entries.iter().filter(|e| e.id == "exif") {
                let size = after.iter().find(|e| e.id == "exif").map(|e| e.bytes);
                let told = entry.shrinks.iter().find(|s| s.0 == profile).map(|s| s.1);
                assert_eq!(told, size, "{extension} {profile:?}");
            }
        }
    }
}
