//! Argumentos de línea de comandos (clap con derive).

use std::path::PathBuf;

use clap::{Parser, ValueEnum};

use recuperador_core::carver::Config;
use recuperador_core::ntfs::Options;
use recuperador_core::signatures::{SIGNATURES, Signature, find_signature};

/// Cómo se buscan los archivos. `ValueEnum` hace que clap acepte solo
/// `carve` o `ntfs` y los liste en `--help`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Busca firmas (magic numbers) en todo el origen; sirve con cualquier
    /// sistema de archivos, pero sin nombres ni rutas.
    Carve,
    /// Lee la $MFT de un volumen NTFS: solo archivos borrados, con su nombre
    /// y ruta originales.
    Ntfs,
}

// `#[derive(Parser)]` genera en tiempo de compilación el parser, la ayuda
// (`--help`) y los mensajes de error a partir de los campos y sus `///`
// (por eso esta explicación va con `//`: no debe salir en la ayuda).

/// Recupera archivos borrados de una imagen o unidad, por file carving
/// (JPEG, PNG, PDF, MP4) o leyendo la $MFT de NTFS. El origen siempre se abre
/// en solo lectura.
#[derive(Parser, Debug)]
#[command(version, about)]
pub struct Cli {
    /// Imagen (test.img), unidad (F: o \\.\F:) o disco (\\.\PhysicalDrive2).
    /// Los discos (y a veces las unidades) requieren ejecutar como Administrador.
    pub source: String,

    /// Carpeta para los archivos recuperados; debe estar en otra unidad.
    /// Opcional con --list.
    #[arg(required_unless_present = "list")]
    pub out_dir: Option<PathBuf>,

    /// Modo de recuperación.
    #[arg(long, value_enum, default_value_t = Mode::Carve)]
    pub mode: Mode,

    /// Formatos a recuperar, separados por comas (jpg,png,pdf,mp4). Por defecto,
    /// todos; en modo ntfs, sin --types se recupera cualquier extensión.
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

    /// (carve) Solo el espacio libre de un volumen NTFS según su $Bitmap: salta
    /// los clústeres de archivos vivos y nunca une tramos separados.
    #[arg(long)]
    pub free_space_only: bool,

    /// (ntfs) Lista los archivos borrados (ruta, tamaño, integridad) sin escribir nada.
    #[arg(long)]
    pub list: bool,

    /// (ntfs) Solo rutas que contengan este texto, sin distinguir mayúsculas.
    #[arg(long, value_name = "FILTRO")]
    pub path: Option<String>,

    /// (ntfs) Solo archivos cuyos clústeres sigan todos libres según $Bitmap.
    #[arg(long)]
    pub only_intact: bool,
}

impl Cli {
    /// Traduce los argumentos a la configuración del carver.
    pub fn config(&self) -> Result<Config, String> {
        self.check_sizes()?;
        let ntfs_only = [
            (self.list, "--list"),
            (self.path.is_some(), "--path"),
            (self.only_intact, "--only-intact"),
        ];
        if let Some((_, flag)) = ntfs_only.iter().find(|(used, _)| *used) {
            return Err(format!("{flag} solo está disponible con --mode ntfs"));
        }
        let mut types = self.unique_types();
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

    /// Traduce los argumentos a las opciones del modo NTFS.
    pub fn ntfs_options(&self) -> Result<Options, String> {
        self.check_sizes()?;
        if self.free_space_only {
            return Err("--free-space-only solo está disponible con --mode carve".into());
        }
        let types = self.unique_types();
        Ok(Options {
            types: (!types.is_empty()).then_some(types),
            min_size: self.min_size,
            max_size: self.max_size,
            path_filter: self.path.clone(),
            only_intact: self.only_intact,
            selected_records: None,
            list: self.list,
            dry_run: self.dry_run,
            dedup: !self.no_dedup,
        })
    }

    fn check_sizes(&self) -> Result<(), String> {
        match self.max_size {
            Some(max) if max < self.min_size => Err(format!(
                "--max-size ({max}) es menor que --min-size ({})",
                self.min_size
            )),
            _ => Ok(()),
        }
    }

    /// `--types` sin repetidos: `jpg,jpeg` apuntan a la misma firma.
    fn unique_types(&self) -> Vec<&'static Signature> {
        let mut types: Vec<&'static Signature> = Vec::new();
        for &sig in &self.types {
            if !types.iter().any(|t| std::ptr::eq(*t, sig)) {
                types.push(sig);
            }
        }
        types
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
        assert!(cli.ntfs_options().is_err());
        assert!(parse(&["a", "b", "--mode", "fat"]).is_err());
    }

    #[test]
    fn modo_ntfs_y_sus_opciones() {
        let cli = parse(&["F:", "--mode", "ntfs", "--list", "--path", "Fotos", "--only-intact"])
            .unwrap();
        assert_eq!(cli.mode, Mode::Ntfs);
        assert_eq!(cli.out_dir, None);
        let opts = cli.ntfs_options().unwrap();
        assert!(opts.list && opts.only_intact && opts.dedup);
        assert_eq!(opts.path_filter.as_deref(), Some("Fotos"));
        assert!(opts.types.is_none(), "sin --types: cualquier extensión");

        let cli = parse(&["F:", "D:\rec", "--mode", "ntfs", "--types", "jpg,jpeg"]).unwrap();
        assert_eq!(cli.ntfs_options().unwrap().types.unwrap().len(), 1);
    }

    #[test]
    fn free_space_only_solo_en_modo_carve() {
        let cli = parse(&["F:", "D:\rec", "--free-space-only"]).unwrap();
        assert!(cli.free_space_only && cli.config().is_ok());
        assert!(!parse(&["F:", "D:\rec"]).unwrap().free_space_only);
        let cli = parse(&["F:", "D:\rec", "--mode", "ntfs", "--free-space-only"]).unwrap();
        assert!(cli.ntfs_options().unwrap_err().contains("--mode carve"));
    }

    #[test]
    fn opciones_ntfs_rechazadas_en_modo_carve() {
        assert_eq!(parse(&["a", "b"]).unwrap().mode, Mode::Carve);
        for extra in [&["--list"][..], &["--path", "x"], &["--only-intact"]] {
            let cli = parse(&[&["a", "b"][..], extra].concat()).unwrap();
            assert!(cli.config().unwrap_err().contains("--mode ntfs"), "{extra:?}");
        }
    }
}
