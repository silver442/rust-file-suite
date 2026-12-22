//! Enumeración de unidades montadas (`C:`, `E:`, `F:`...).

use std::io;

#[cfg(feature = "serde")]
use serde::Serialize;

/// Tipo de unidad según `GetDriveTypeW`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize), serde(rename_all = "camelCase"))]
pub enum DriveKind {
    Fixed,
    /// USB, tarjetas SD...
    Removable,
    Network,
    CdRom,
    RamDisk,
    Unknown,
}

impl DriveKind {
    /// Valor de `GetDriveTypeW` (`DRIVE_*` de WinBase.h) -> tipo.
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            2 => Self::Removable, // DRIVE_REMOVABLE
            3 => Self::Fixed,     // DRIVE_FIXED
            4 => Self::Network,   // DRIVE_REMOTE
            5 => Self::CdRom,     // DRIVE_CDROM
            6 => Self::RamDisk,   // DRIVE_RAMDISK
            _ => Self::Unknown,   // DRIVE_UNKNOWN (0), DRIVE_NO_ROOT_DIR (1)
        }
    }

    /// Nombre para mostrar.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed => "Fijo",
            Self::Removable => "Extraíble",
            Self::Network => "Red",
            Self::CdRom => "CD/DVD",
            Self::RamDisk => "RAM",
            Self::Unknown => "Desconocido",
        }
    }
}

/// Una unidad montada con letra.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize), serde(rename_all = "camelCase"))]
pub struct VolumeInfo {
    /// `"F:"`: el mismo formato que acepta `device::parse_source`.
    pub letter: String,
    /// Etiqueta del volumen; vacía si no tiene.
    pub label: String,
    /// `NTFS`, `FAT32`, `exFAT`...
    pub file_system: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub kind: DriveKind,
}

impl VolumeInfo {
    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }

    /// Fracción usada en `0.0..=1.0` (0 si el tamaño es desconocido).
    pub fn used_fraction(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            self.used_bytes() as f64 / self.total_bytes as f64
        }
    }

    /// `"USB (F:)"`, `"Disco local (C:)"`...: etiqueta o, si no hay, el tipo.
    pub fn display_name(&self) -> String {
        let name = if self.label.trim().is_empty() {
            match self.kind {
                DriveKind::Fixed => "Disco local",
                DriveKind::Removable => "Unidad extraíble",
                other => other.label(),
            }
        } else {
            self.label.trim()
        };
        format!("{name} ({})", self.letter)
    }
}

/// `"F:\\"` -> `"F:"`; `None` si no es la raíz de una letra de unidad.
pub fn letter_of_root(root: &str) -> Option<String> {
    let mut chars = root.chars();
    match (chars.next(), chars.next(), chars.as_str()) {
        (Some(l), Some(':'), "\\" | "") if l.is_ascii_alphabetic() => {
            Some(format!("{}:", l.to_ascii_uppercase()))
        }
        _ => None,
    }
}

/// Ordena por letra y quita duplicados.
fn normalize(mut volumes: Vec<VolumeInfo>) -> Vec<VolumeInfo> {
    volumes.sort_by(|a, b| a.letter.cmp(&b.letter));
    volumes.dedup_by(|a, b| a.letter == b.letter);
    volumes
}

/// Unidades montadas con letra, ordenadas. Se omiten las que no responden
/// (lector de tarjetas o CD vacío, unidad de red desconectada) en vez de
/// fallar: una unidad caída no debe impedir listar las demás.
pub fn list_volumes() -> io::Result<Vec<VolumeInfo>> {
    let volumes = imp::drive_roots()?
        .iter()
        .filter_map(|root| {
            let letter = letter_of_root(root)?;
            let kind = DriveKind::from_raw(imp::drive_type(root));
            let (label, file_system) = imp::volume_information(root).ok()?;
            // Sin espacio conocido (p. ej. sin permiso) la unidad se muestra igual.
            let (total_bytes, free_bytes) = imp::disk_space(root).unwrap_or((0, 0));
            Some(VolumeInfo {
                letter,
                label,
                file_system,
                total_bytes,
                free_bytes,
                kind,
            })
        })
        .collect();
    Ok(normalize(volumes))
}

#[cfg(windows)]
use win as imp;

#[cfg(windows)]
mod win {
    use std::io;
    use std::ptr;

    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
    };

    use crate::wide::{from_wide, split_multi_sz, to_wide};

    /// `MAX_PATH + 1`: tamaño documentado para los buffers de nombre.
    const NAME_LEN: usize = 261;

    // Cada función envuelve una sola llamada a la API. El `unsafe` existe
    // porque el compilador no puede verificar funciones de C; las de esta
    // sección solo reciben cadenas terminadas en NUL que viven durante toda
    // la llamada y buffers del tamaño exacto que se declara.

    /// Raíces de todas las unidades: `["C:\\", "F:\\"]`.
    #[allow(unsafe_code)]
    pub fn drive_roots() -> io::Result<Vec<String>> {
        // 26 letras × "X:\\\0" + NUL final = 105; se deja margen.
        let mut buf = [0u16; 256];
        // SAFETY: `buf` es escribible y su longitud real se pasa en elementos.
        let n = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
        if n == 0 || n > buf.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(split_multi_sz(&buf[..n]))
    }

    #[allow(unsafe_code)]
    pub fn drive_type(root: &str) -> u32 {
        let root = to_wide(root);
        // SAFETY: `root` es UTF-16 terminado en NUL y vive durante la llamada.
        unsafe { GetDriveTypeW(root.as_ptr()) }
    }

    /// `(etiqueta, sistema de archivos)`. Falla si la unidad no tiene medio.
    #[allow(unsafe_code)]
    pub fn volume_information(root: &str) -> io::Result<(String, String)> {
        let root = to_wide(root);
        let mut label = [0u16; NAME_LEN];
        let mut fs = [0u16; NAME_LEN];
        // SAFETY: `root` termina en NUL; los dos buffers son escribibles y se
        // pasa su longitud en elementos; los punteros opcionales van nulos.
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((from_wide(&label), from_wide(&fs)))
    }

    /// `(total, libre)` en bytes, tal como los ve el usuario actual.
    #[allow(unsafe_code)]
    pub fn disk_space(root: &str) -> io::Result<(u64, u64)> {
        let root = to_wide(root);
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: `root` termina en NUL; `free` y `total` son `u64` válidos y
        // escribibles; el tercer dato (libre total) no se pide.
        let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, ptr::null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((total, free))
    }
}

#[cfg(not(windows))]
use stub as imp;

#[cfg(not(windows))]
mod stub {
    use std::io::{self, ErrorKind};

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::new(ErrorKind::Unsupported, "solo disponible en Windows"))
    }

    pub fn drive_roots() -> io::Result<Vec<String>> {
        unsupported()
    }

    pub fn drive_type(_: &str) -> u32 {
        0
    }

    pub fn volume_information(_: &str) -> io::Result<(String, String)> {
        unsupported()
    }

    pub fn disk_space(_: &str) -> io::Result<(u64, u64)> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(letter: &str, label: &str, kind: DriveKind, total: u64, free: u64) -> VolumeInfo {
        VolumeInfo {
            letter: letter.into(),
            label: label.into(),
            file_system: "NTFS".into(),
            total_bytes: total,
            free_bytes: free,
            kind,
        }
    }

    #[test]
    fn tipos_de_unidad() {
        assert_eq!(DriveKind::from_raw(2), DriveKind::Removable);
        assert_eq!(DriveKind::from_raw(3), DriveKind::Fixed);
        assert_eq!(DriveKind::from_raw(4), DriveKind::Network);
        assert_eq!(DriveKind::from_raw(1), DriveKind::Unknown);
        assert_eq!(DriveKind::from_raw(99), DriveKind::Unknown);
        assert_eq!(DriveKind::Removable.label(), "Extraíble");
    }

    #[test]
    fn letra_de_la_raiz() {
        assert_eq!(letter_of_root("f:\\").as_deref(), Some("F:"));
        assert_eq!(letter_of_root("C:").as_deref(), Some("C:"));
        assert_eq!(letter_of_root("C:\\Users"), None);
        assert_eq!(letter_of_root("\\\\servidor\\share\\"), None);
        assert_eq!(letter_of_root("1:\\"), None);
    }

    #[test]
    fn espacio_usado() {
        let v = vol("F:", "USB", DriveKind::Removable, 1000, 250);
        assert_eq!(v.used_bytes(), 750);
        assert!((v.used_fraction() - 0.75).abs() < 1e-9);
        // Libre > total (cuotas raras) no desborda; tamaño 0 no divide por 0.
        assert_eq!(vol("G:", "", DriveKind::Fixed, 10, 20).used_bytes(), 0);
        assert_eq!(vol("H:", "", DriveKind::Fixed, 0, 0).used_fraction(), 0.0);
    }

    #[test]
    fn nombre_para_mostrar() {
        assert_eq!(vol("F:", " FOTOS ", DriveKind::Removable, 0, 0).display_name(), "FOTOS (F:)");
        assert_eq!(vol("E:", "", DriveKind::Removable, 0, 0).display_name(), "Unidad extraíble (E:)");
        assert_eq!(vol("C:", "", DriveKind::Fixed, 0, 0).display_name(), "Disco local (C:)");
        assert_eq!(vol("Z:", "", DriveKind::Network, 0, 0).display_name(), "Red (Z:)");
    }

    #[test]
    fn normaliza_ordena_y_quita_duplicados() {
        let out = normalize(vec![
            vol("F:", "b", DriveKind::Removable, 0, 0),
            vol("C:", "a", DriveKind::Fixed, 0, 0),
            vol("F:", "b2", DriveKind::Removable, 0, 0),
        ]);
        let letters: Vec<&str> = out.iter().map(|v| v.letter.as_str()).collect();
        assert_eq!(letters, ["C:", "F:"]);
    }

    /// Humo contra la API real: en Windows siempre existe al menos la unidad
    /// del sistema, con sistema de archivos y tamaño.
    #[cfg(windows)]
    #[test]
    fn lista_las_unidades_reales() {
        let volumes = list_volumes().unwrap();
        assert!(!volumes.is_empty());
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let sys = volumes
            .iter()
            .find(|v| v.letter.eq_ignore_ascii_case(&system))
            .expect("falta la unidad del sistema");
        assert!(!sys.file_system.is_empty());
        assert!(sys.total_bytes > 0);
    }
}
