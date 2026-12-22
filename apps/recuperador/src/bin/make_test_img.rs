//! Binario auxiliar: genera `test_data/test.img` con regiones de ceros y
//! ruido, e incrusta los archivos de `test_data/samples/` en offsets
//! alineados a 512 bytes. El tamaño se calcula según el peso de las muestras
//! más un margen de ruido. Uso: `cargo run --bin make_test_img`

use std::fs;
use std::io;
use std::path::PathBuf;

const MIB: usize = 1024 * 1024;
const MIN_SIZE: usize = 10 * MIB;
const NOISE_MARGIN: usize = 8 * MIB; // espacio extra solo para ceros/ruido
const SECTOR: usize = 512;
const REGION: usize = 256 * 1024; // alterna ceros / ruido cada 256 KiB
const START: usize = 64 * 1024; // primer archivo a partir de 64 KiB
const GAP: usize = 128 * 1024; // separación mínima entre archivos
const SEED: u64 = 0x5EED_CAFE_F00D_BEEF; // semilla fija => imagen determinista

/// PRNG xorshift64: suficiente para "ruido" y sin dependencias externas.
struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

/// Redondea `n` hacia arriba al siguiente múltiplo de `align`.
fn align_up(n: usize, align: usize) -> usize {
    n.div_ceil(align) * align
}

// `io::Result<()>` en main: si algo devuelve `Err`, el operador `?` lo
// propaga hasta aquí y el programa termina mostrando el error.
fn main() -> io::Result<()> {
    // Este binario vive en apps/recuperador/; test_data/ está en la raíz del workspace.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_data");
    let samples_dir = root.join("samples");
    let out_path = root.join("test.img");

    // 1) Lista de muestras ordenada por nombre (resultado reproducible).
    let mut samples: Vec<PathBuf> = fs::read_dir(&samples_dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<_>>()?;
    samples.retain(|p| p.is_file());
    samples.sort();

    // 2) Tamaño: lo que ocupan las muestras con su alineación y separación,
    //    más el margen de ruido, redondeado a MiB (=> múltiplo de 4096).
    let mut needed = START;
    for path in &samples {
        let len = fs::metadata(path)?.len() as usize;
        needed = align_up(needed, SECTOR) + len + GAP;
    }
    let img_size = align_up(needed + NOISE_MARGIN, MIB).max(MIN_SIZE);

    // 3) Relleno: regiones pares con ceros, impares con ruido.
    let mut img = vec![0u8; img_size];
    let mut rng = XorShift64(SEED);
    for (i, region) in img.chunks_mut(REGION).enumerate() {
        if i % 2 == 1 {
            // `chunks_mut` entrega slices mutables (&mut [u8]) que apuntan
            // dentro de `img`: escribimos en sitio, sin copias.
            for block in region.chunks_mut(8) {
                let bytes = rng.next().to_le_bytes();
                block.copy_from_slice(&bytes[..block.len()]);
            }
        }
    }

    // 4) Incrustar cada archivo en un offset alineado a 512.
    println!(
        "{:<45} {:>10} {:>10} {:>9} {:>10} {:>8}",
        "archivo", "offset", "offset_hex", "tamaño", "fin", "LBA"
    );
    let mut cursor = START;
    for path in &samples {
        let data = fs::read(path)?;
        let offset = align_up(cursor, SECTOR);
        let end = offset + data.len();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if end > img_size {
            return Err(io::Error::other(format!(
                "{name} ({} bytes) no cabe en la imagen a partir del offset {offset}",
                data.len()
            )));
        }
        img[offset..end].copy_from_slice(&data);
        println!(
            "{:<45} {:>10} {:>#10x} {:>9} {:>10} {:>8}",
            name,
            offset,
            offset,
            data.len(),
            end,
            offset / SECTOR
        );
        cursor = end + GAP;
    }

    // 5) Escribir la imagen (nunca se modifica `samples/`).
    fs::create_dir_all(&root)?;
    fs::write(&out_path, &img)?;
    println!(
        "\nImagen escrita: {} ({} bytes)",
        out_path.display(),
        img.len()
    );
    Ok(())
}
