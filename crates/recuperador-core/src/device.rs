//! Origen de lectura: imagen de archivo o unidad cruda de Windows
//! (`\\.\F:`, `\\.\PhysicalDriveN`). Normaliza la ruta, consulta tamaño y
//! disco físico, y aplica la regla 2 (no escribir en la unidad de origen).

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf, Prefix};

/// Qué se va a leer. Un `enum` en Rust puede llevar datos en cada variante;
/// `match` obliga a tratar todas, así que no se puede olvidar un caso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    File(PathBuf),
    /// Volumen por letra, siempre en mayúscula: `\\.\F:`.
    Volume(char),
    /// Disco físico completo: `\\.\PhysicalDriveN`.
    PhysicalDrive(u32),
}

impl Source {
    /// Ruta que se pasa a `File::open`.
    pub fn path(&self) -> PathBuf {
        match self {
            Source::File(p) => p.clone(),
            Source::Volume(l) => PathBuf::from(format!(r"\\.\{l}:")),
            Source::PhysicalDrive(n) => PathBuf::from(format!(r"\\.\PhysicalDrive{n}")),
        }
    }

    pub fn is_device(&self) -> bool {
        !matches!(self, Source::File(_))
    }
}

/// Interpreta el argumento de origen. Acepta `F:`, `F:\`, `\\.\F:` (volumen),
/// `\\.\PhysicalDrive2` (disco) y cualquier otra cosa como ruta de archivo.
pub fn parse_source(arg: &str) -> Source {
    let raw = arg.strip_prefix(r"\\.\");
    let rest = raw.unwrap_or(arg);
    if let Some(letter) = drive_letter(rest) {
        return Source::Volume(letter);
    }
    if raw.is_some()
        && let Some(n) = physical_drive_number(rest)
    {
        return Source::PhysicalDrive(n);
    }
    Source::File(PathBuf::from(arg))
}

/// `F:`, `f:\` o `F:/` -> `Some('F')`. Un slice de bytes permite usar
/// patrones de `match` sobre su forma exacta.
fn drive_letter(s: &str) -> Option<char> {
    match s.as_bytes() {
        [l, b':'] | [l, b':', b'\\' | b'/'] if l.is_ascii_alphabetic() => {
            Some(l.to_ascii_uppercase() as char)
        }
        _ => None,
    }
}

/// `PhysicalDrive2` (sin distinguir mayúsculas) -> `Some(2)`.
fn physical_drive_number(s: &str) -> Option<u32> {
    const NAME: &str = "PhysicalDrive";
    let digits = s.get(NAME.len()..)?;
    let name_ok = s[..NAME.len()].eq_ignore_ascii_case(NAME);
    let digits_ok = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    if name_ok && digits_ok {
        digits.parse().ok()
    } else {
        None
    }
}

/// Dónde vive un origen o un destino. `Option` expresa "puede no saberse"
/// (p. ej. un PhysicalDrive no tiene letra), sin valores mágicos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub letter: Option<char>,
    pub disk: Option<u32>,
}

/// Regla 2: falla si origen y destino comparten letra o disco físico.
pub fn check_collision(src: &Location, dst: &Location) -> Result<(), String> {
    if let (Some(a), Some(b)) = (src.letter, dst.letter)
        && a == b
    {
        return Err(format!(
            "la carpeta de salida está en la misma unidad ({a}:) que el origen; \
             elige una carpeta en otra unidad"
        ));
    }
    if let (Some(a), Some(b)) = (src.disk, dst.disk)
        && a == b
    {
        return Err(format!(
            "la carpeta de salida está en el mismo disco físico (PhysicalDrive{a}) \
             que el origen; elige una carpeta en otro disco"
        ));
    }
    Ok(())
}

/// Traduce `PermissionDenied` al abrir/leer un dispositivo a un mensaje que
/// diga qué hacer. Toma el error por valor (ownership) y devuelve otro.
pub fn explain(err: io::Error, src: &Source) -> io::Error {
    if src.is_device() && err.kind() == ErrorKind::PermissionDenied {
        io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "acceso denegado a {}: la lectura cruda de unidades requiere \
                 ejecutar la terminal como Administrador",
                src.path().display()
            ),
        )
    } else {
        err
    }
}

/// Valida, ANTES de abrir el origen, que `out_dir` no esté en su unidad ni
/// en su disco físico. Con una imagen de archivo no hay nada que proteger.
/// No crea nada en disco: escribir la carpeta ya violaría la regla 2.
pub fn validate_output(src: &Source, out_dir: &Path) -> io::Result<()> {
    let src_loc = match src {
        Source::File(_) => return Ok(()),
        Source::Volume(l) => Location {
            letter: Some(*l),
            disk: Some(volume_disk_number(*l).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("no se pudo consultar el volumen {l}: ({e})"),
                )
            })?),
        },
        Source::PhysicalDrive(n) => Location {
            letter: None,
            disk: Some(*n),
        },
    };

    let letter = dest_letter(out_dir)?.ok_or_else(|| {
        io::Error::other(format!(
            "no se pudo determinar la unidad de {}; usa una carpeta con letra de \
             unidad local (p. ej. C:\\recuperados)",
            out_dir.display()
        ))
    })?;
    // Conservador: si no se sabe el disco del destino (red, volumen dinámico)
    // no se puede garantizar la regla 2, así que se aborta.
    let disk = volume_disk_number(letter).map_err(|e| {
        io::Error::other(format!(
            "no se pudo determinar el disco físico de {letter}: ({e}); por seguridad \
             se aborta, elige una carpeta en otro disco local"
        ))
    })?;
    let dst_loc = Location {
        letter: Some(letter),
        disk: Some(disk),
    };
    check_collision(&src_loc, &dst_loc).map_err(io::Error::other)
}

/// Letra de unidad donde acabaría `out_dir`. La carpeta puede no existir aún,
/// así que se canonicaliza el ancestro existente más cercano (eso resuelve
/// junctions y enlaces simbólicos) sin crear nada.
fn dest_letter(out_dir: &Path) -> io::Result<Option<char>> {
    let abs = std::path::absolute(out_dir)?;
    let existing = abs.ancestors().find(|p| p.exists()).unwrap_or(&abs);
    let canon = existing.canonicalize()?;
    Ok(match canon.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(l) | Prefix::VerbatimDisk(l) => Some(l.to_ascii_uppercase() as char),
            _ => None,
        },
        _ => None,
    })
}

/// Abre el origen en solo lectura (`File::open` nunca pide escritura) y
/// devuelve su tamaño. En un dispositivo `metadata().len()` vale 0, por eso
/// se pregunta al driver con una IOCTL.
pub fn open_source(src: &Source) -> io::Result<(File, u64)> {
    let open = || -> io::Result<(File, u64)> {
        let file = File::open(src.path())?;
        let len = if src.is_device() {
            device_length(&file)?
        } else {
            file.metadata()?.len()
        };
        Ok((file, len))
    };
    open().map_err(|e| explain(e, src))
}

// `#[cfg(windows)]` compila el bloque solo en Windows; en otros sistemas se
// usan los stubs de abajo y el resto del módulo (y sus tests) sigue igual.
#[cfg(windows)]
use win::{device_length, volume_disk_number};

#[cfg(windows)]
mod win {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr;

    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        GET_LENGTH_INFORMATION, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_GET_DEVICE_NUMBER,
        STORAGE_DEVICE_NUMBER,
    };

    /// Lanza una IOCTL sin entrada cuya salida es una estructura `T`.
    ///
    /// Es el único `unsafe` del proyecto: el compilador no puede verificar
    /// lo que hace una función de C, así que lo encerramos aquí y el resto
    /// del código solo ve una función segura que devuelve `io::Result<T>`.
    /// Solo se usa con estructuras planas de windows-sys (sin punteros).
    /// El lint `unsafe_code = "deny"` del workspace se levanta solo aquí.
    #[allow(unsafe_code)]
    fn ioctl<T: Default>(file: &File, code: u32) -> io::Result<T> {
        let mut out = T::default();
        let mut returned = 0u32;
        // SAFETY: el handle es válido mientras `file` esté prestado; `out` es
        // un buffer escribible de exactamente `size_of::<T>()` bytes; sin
        // OVERLAPPED la llamada es síncrona y no retiene ningún puntero.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                code,
                ptr::null(),
                0,
                (&raw mut out).cast(),
                size_of::<T>() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(out)
        }
    }

    /// Tamaño real en bytes del volumen o disco (`IOCTL_DISK_GET_LENGTH_INFO`).
    pub fn device_length(file: &File) -> io::Result<u64> {
        let info: GET_LENGTH_INFORMATION = ioctl(file, IOCTL_DISK_GET_LENGTH_INFO)?;
        u64::try_from(info.Length).map_err(|_| io::Error::other("tamaño de dispositivo negativo"))
    }

    /// Número de disco físico (N de `PhysicalDriveN`) del volumen `letter:`.
    /// Se abre con acceso 0 (solo consulta), que no requiere Administrador.
    pub fn volume_disk_number(letter: char) -> io::Result<u32> {
        let file = OpenOptions::new()
            .access_mode(0)
            .open(format!(r"\\.\{letter}:"))?;
        let info: STORAGE_DEVICE_NUMBER = ioctl(&file, IOCTL_STORAGE_GET_DEVICE_NUMBER)?;
        Ok(info.DeviceNumber)
    }
}

#[cfg(not(windows))]
fn device_length(_: &File) -> io::Result<u64> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "lectura de unidades solo disponible en Windows",
    ))
}

#[cfg(not(windows))]
fn volume_disk_number(_: char) -> io::Result<u32> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "lectura de unidades solo disponible en Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normaliza_letras_de_unidad() {
        for arg in ["F:", "f:", r"F:\", "F:/", r"\\.\F:", r"\\.\f:\"] {
            assert_eq!(parse_source(arg), Source::Volume('F'), "{arg}");
        }
        assert_eq!(Source::Volume('F').path(), PathBuf::from(r"\\.\F:"));
    }

    #[test]
    fn normaliza_discos_fisicos() {
        assert_eq!(
            parse_source(r"\\.\PhysicalDrive2"),
            Source::PhysicalDrive(2)
        );
        assert_eq!(
            parse_source(r"\\.\physicaldrive10"),
            Source::PhysicalDrive(10)
        );
        assert_eq!(
            Source::PhysicalDrive(2).path(),
            PathBuf::from(r"\\.\PhysicalDrive2")
        );
    }

    #[test]
    fn el_resto_son_archivos() {
        for arg in [
            "test.img",
            r"F:\x.img",
            "C:rel.img",
            r"\\.\PhysicalDriveX",
            r"\\.\PhysicalDrive",
            "PhysicalDrive2",
        ] {
            assert_eq!(parse_source(arg), Source::File(PathBuf::from(arg)), "{arg}");
        }
    }

    #[test]
    fn colision_por_letra_o_por_disco() {
        let usb = Location {
            letter: Some('F'),
            disk: Some(2),
        };
        let misma_letra = Location {
            letter: Some('F'),
            disk: None,
        };
        let otra_particion = Location {
            letter: Some('G'),
            disk: Some(2),
        };
        let sistema = Location {
            letter: Some('C'),
            disk: Some(0),
        };
        let disco_crudo = Location {
            letter: None,
            disk: Some(2),
        };

        assert!(
            check_collision(&usb, &misma_letra)
                .unwrap_err()
                .contains("F:")
        );
        assert!(
            check_collision(&usb, &otra_particion)
                .unwrap_err()
                .contains("PhysicalDrive2")
        );
        assert!(check_collision(&disco_crudo, &otra_particion).is_err());
        assert!(check_collision(&usb, &sistema).is_ok());
        assert!(check_collision(&disco_crudo, &sistema).is_ok());
    }

    #[test]
    fn explain_solo_traduce_en_dispositivos() {
        let denied = || io::Error::from(ErrorKind::PermissionDenied);
        let msg = explain(denied(), &Source::Volume('F')).to_string();
        assert!(
            msg.contains("Administrador") && msg.contains(r"\\.\F:"),
            "{msg}"
        );

        let file = Source::File(PathBuf::from("a.img"));
        assert!(
            !explain(denied(), &file)
                .to_string()
                .contains("Administrador")
        );
        let other = explain(io::Error::from(ErrorKind::NotFound), &Source::Volume('F'));
        assert_eq!(other.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn imagen_no_requiere_validacion() {
        let src = Source::File(PathBuf::from("test.img"));
        assert!(validate_output(&src, Path::new("cualquier_sitio")).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn letra_de_destino_aunque_no_exista() {
        let tmp = std::env::temp_dir();
        let expected = dest_letter(&tmp).unwrap();
        assert!(expected.is_some());
        assert_eq!(dest_letter(&tmp.join("no_existe/aun")).unwrap(), expected);
    }
}
