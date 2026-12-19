//! Argumentos de línea de comandos (clap con derive).

use std::path::PathBuf;

use clap::Parser;

use crate::carver::Config;
use crate::signatures::{SIGNATURES, Signature, find_signature};

// `#[derive(Parser)]` genera en tiempo de compilación el parser, la ayuda
// (`--help`) y los mensajes de error a partir de los campos y sus `///`
// (por eso esta explicación va con `//`: no debe salir en la ayuda).

/// Recupera archivos borrados (JPEG, PNG, PDF, MP4) de una imagen o unidad
/// mediante file carving. El origen siempre se abre en solo lectura.
#[derive(Parser, Debug)]
#[command(version, about)]
pub struct Cli {
    /// Imagen (test.img), unidad (F: o \\.\F:) o disco (\\.\PhysicalDrive2).
    /// Los discos (y a veces las unidades) requieren ejecutar como Administrador.
    pub source: String,

    /// Carpeta para los archivos recuperados; debe estar en otra unidad.
    pub out_dir: PathBuf,

    /// Formatos a recuperar, separados por comas (jpg,png,pdf,mp4). Por defecto, todos.
    #[arg(long, value_delimiter = ',', value_parser = parse_type)]
    pub types: Vec<&'static Signature>,

    /// Tamaño mínimo por archivo: 51200, 50KB, 1MB... (unidades binarias: 1KB = 1024 B).
    #[arg(long, value_parser = parse_size, default_value = "0")]
    pub min_size: u64,

    /// Sustituye el tamaño máximo por archivo (por defecto 20 MiB; MP4, 512 MiB).
    #[arg(long, value_parser = parse_size)]
    pub max_size: Option<u64>,

    /// Escanea y reporta qué se recuperaría, sin crear ni escribir nada en disco.
    #[arg(long)]
    pub dry_run: bool,

    /// Conserva los duplicados exactos (por defecto se descartan por SHA-256).
    #[arg(long)]
    pub no_dedup: bool,
}

impl Cli {
    /// Traduce los argumentos a la configuración del carver.
    pub fn config(&self) -> Result<Config, String> {
        if let Some(max) = self.max_size
            && max < self.min_size
        {
            return Err(format!("--max-size ({max}) es menor que --min-size ({})", self.min_size));
        }
        let mut types: Vec<&'static Signature> = Vec::new();
        for &sig in &self.types {
            // `jpg,jpeg` apuntan a la misma firma: no buscarla dos veces.
            if !types.iter().any(|t| std::ptr::eq(*t, sig)) {
                types.push(sig);
            }
        }
        if types.is_empty() {
            types = SIGNATURES.iter().collect();
        }
        Ok(Config {
            types,
            min_size: self.min_size,
            max_size: self.max_size,
            dry_run: self.dry_run,
            dedup: !self.no_dedup,
        })
    }
}

/// `jpg`, `JPEG`, `mp4`... -> su firma. Lo usa clap para validar `--types`.
fn parse_type(s: &str) -> Result<&'static Signature, String> {
    find_signature(s.trim()).ok_or_else(|| {
        let known: Vec<&str> = SIGNATURES.iter().map(|s| s.ext).collect();
        format!("formato desconocido '{s}' (disponibles: {})", known.join(", "))
    })
}

/// `51200`, `50KB`, `2MiB`, `1 GB` -> bytes. Solo enteros; unidades binarias.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    // `split_at` divide el `&str` en dos slices sin copiar: dígitos y unidad.
    let digits = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num, unit) = s.split_at(digits);
    let n: u64 = num.parse().map_err(|_| format!("tamaño inválido: '{s}'"))?;
    let mult: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        _ => return Err(format!("unidad desconocida en '{s}' (usa B, KB, MB o GB)")),
    };
    n.checked_mul(mult)
        .ok_or_else(|| format!("tamaño demasiado grande: '{s}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["usb_recovery"], args].concat())
    }

    #[test]
    fn tamanos_con_y_sin_unidad() {
        assert_eq!(parse_size("51200"), Ok(51200));
        assert_eq!(parse_size("50KB"), Ok(51200));
        assert_eq!(parse_size("50kib"), Ok(51200));
        assert_eq!(parse_size("2 MB"), Ok(2 * 1024 * 1024));
        assert_eq!(parse_size("1G"), Ok(1 << 30));
        for bad in ["", "KB", "1.5MB", "10TB", "-1", "99999999999999999999"] {
            assert!(parse_size(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn valores_por_defecto() {
        let cli = parse(&["test.img", "out"]).unwrap();
        let config = cli.config().unwrap();
        assert_eq!(config.types.len(), SIGNATURES.len());
        assert_eq!(config.min_size, 0);
        assert_eq!(config.max_size, None);
        assert!(!config.dry_run);
        assert!(config.dedup);
    }

    #[test]
    fn todas_las_opciones() {
        let cli = parse(&[
            "F:", "D:\\rec", "--types", "jpg,JPEG,mp4", "--min-size", "50KB",
            "--max-size", "1GB", "--dry-run", "--no-dedup",
        ])
        .unwrap();
        assert_eq!(cli.source, "F:");
        let config = cli.config().unwrap();
        let exts: Vec<&str> = config.types.iter().map(|s| s.ext).collect();
        assert_eq!(exts, ["jpg", "mp4"]);
        assert_eq!(config.min_size, 51200);
        assert_eq!(config.max_size, Some(1 << 30));
        assert!(config.dry_run);
        assert!(!config.dedup);
    }

    #[test]
    fn errores_de_argumentos() {
        assert!(parse(&["test.img"]).is_err());
        assert!(parse(&["a", "b", "--types", "gif"]).is_err());
        assert!(parse(&["a", "b", "--min-size", "mucho"]).is_err());
        let cli = parse(&["a", "b", "--min-size", "2MB", "--max-size", "1MB"]).unwrap();
        assert!(cli.config().is_err());
    }
}
