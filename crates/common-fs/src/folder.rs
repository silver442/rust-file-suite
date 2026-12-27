//! Trabajo sobre una sola carpeta: validarla, listarla sin entrar en sus
//! subcarpetas y renombrar dentro de ella sin sobrescribir nunca.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::quarantine::{is_protected, is_quarantine, volume_root};
use crate::walk::{FileEntry, PathError, is_cloud_only, is_hidden_system, real_path};

/// Ruta real de `path` si es una carpeta cuyos archivos se pueden renombrar.
/// Rechaza las del sistema y las de cuarentena, cuyo marcador guarda los
/// nombres actuales. El error es un mensaje para el usuario.
pub fn check_work_folder(path: &Path) -> Result<PathBuf, String> {
    let folder = real_path(path)
        .map_err(|e| format!("no se puede acceder a {}: {e}", path.display()))?;
    if !folder.is_dir() {
        return Err(format!("{} no es una carpeta", folder.display()));
    }
    let volume = volume_root(&folder)
        .ok_or_else(|| format!("{} no está en una unidad reconocible", folder.display()))?;
    let relative = folder.strip_prefix(&volume).unwrap_or(&folder);
    if is_protected(&volume, relative) {
        return Err(format!("{} es una carpeta protegida del sistema", folder.display()));
    }
    if is_quarantine(&folder) {
        return Err(format!("{} es una carpeta de cuarentena", folder.display()));
    }
    Ok(folder)
}

/// Un archivo normal de la carpeta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderFile {
    pub entry: FileEntry,
    /// Solo está en la nube: se puede renombrar, pero leerlo lo descargaría.
    pub cloud_only: bool,
}

#[derive(Debug, Default)]
pub struct FolderListing {
    pub files: Vec<FolderFile>,
    /// Nombres ocupados por lo que no se ofrece: subcarpetas, enlaces y
    /// archivos ocultos del sistema (`desktop.ini`...).
    pub others: Vec<OsString>,
    pub errors: Vec<PathError>,
}

/// Lista `dir` sin entrar en subcarpetas ni seguir enlaces simbólicos ni
/// junctions. Falla si no se puede listar entera: con nombres sin conocer no
/// se podrían detectar los choques.
pub fn list_folder(dir: &Path) -> io::Result<FolderListing> {
    let mut listing = FolderListing::default();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) => {
                listing.errors.push(PathError::new(entry.path(), e));
                listing.others.push(entry.file_name());
                continue;
            }
        };
        // `is_file` ya es `false` para enlaces simbólicos y junctions.
        if meta.is_file() && !is_hidden_system(&meta) {
            listing.files.push(FolderFile {
                entry: FileEntry {
                    path: entry.path(),
                    size: meta.len(),
                    modified: meta.modified().ok(),
                    created: meta.created().ok(),
                },
                cloud_only: is_cloud_only(&meta),
            });
        } else {
            listing.others.push(entry.file_name());
        }
    }
    Ok(listing)
}

/// Renombra `from` a `to` dentro del mismo volumen y falla con `AlreadyExists`
/// si `to` ya existe. `fs::rename`, en cambio, lo reemplazaría sin avisar, y
/// comprobarlo antes no basta: otro programa podría crearlo entre medias.
///
/// No usa hard links, que FAT32 y exFAT no tienen: es un renombrado normal del
/// sistema de archivos. Si una unidad no lo admite, falla sin tocar nada.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    imp::rename_no_replace(from, to)
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Path};
    use std::{fs, io};
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    #[allow(unsafe_code)]
    pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (verbatim(from)?, verbatim(to)?);
        // SAFETY: ambos búferes son UTF-16 terminados en nulo y viven durante
        // la llamada. Sin MOVEFILE_REPLACE_EXISTING no sobrescribe, y sin
        // MOVEFILE_COPY_ALLOWED no copia y borra entre volúmenes.
        let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Forma `\\?\C:\...`: admite rutas largas y toma el nombre tal cual, sin
    /// quitar puntos ni espacios finales. Una ruta que ya la tiene se usa sin
    /// resolverla de nuevo, que en un lote grande ahorra un 15 % del tiempo.
    fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
        if let Some(Component::Prefix(p)) = path.components().next()
            && p.kind().is_verbatim()
        {
            return Ok(path.as_os_str().encode_wide().chain(Some(0)).collect());
        }
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "ruta sin carpeta o nombre");
        let name = path.file_name().ok_or_else(invalid)?;
        let mut full: OsString = fs::canonicalize(path.parent().ok_or_else(invalid)?)?.into();
        if !full.to_string_lossy().ends_with('\\') {
            full.push("\\");
        }
        full.push(name);
        // `encode_wide` conserva también los nombres que no son Unicode válido.
        Ok(full.encode_wide().chain(Some(0)).collect())
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    use std::path::Path;

    pub fn rename_no_replace(_from: &Path, _to: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Lo que se exige en cualquier sistema de archivos.
    fn check_rename(dir: &Path) {
        let path = |name: &str| dir.join(name);
        fs::write(path("a.txt"), "a").unwrap();
        fs::write(path("b.txt"), "b").unwrap();
        // También si el nombre ocupado solo difiere en mayúsculas.
        for busy in ["b.txt", "B.TXT"] {
            let error = rename_no_replace(&path("a.txt"), &path(busy)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{busy}");
        }
        assert_eq!(fs::read_to_string(path("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(path("b.txt")).unwrap(), "b");
        rename_no_replace(&path("a.txt"), &path("ñ largo.txt")).unwrap();
        assert_eq!(fs::read_to_string(path("ñ largo.txt")).unwrap(), "a");
        assert!(!path("a.txt").exists());
    }

    #[test]
    fn renombrar_nunca_sobrescribe() {
        check_rename(tempfile::tempdir().unwrap().path());
    }

    /// En una memoria USB, con `F:\` como ejemplo (PowerShell):
    /// `$env:PRUEBA_USB='F:\'; cargo test -p common-fs usb -- --ignored`
    #[test]
    #[ignore = "necesita una unidad FAT32 o exFAT en PRUEBA_USB"]
    fn renombrar_nunca_sobrescribe_en_una_usb() {
        let root = std::env::var("PRUEBA_USB").expect("define PRUEBA_USB, p. ej. F:\\");
        let letter = root.get(..2).expect("una letra de unidad, p. ej. F:\\");
        let volumes = crate::list_volumes().unwrap();
        let volume = volumes.iter().find(|v| v.letter.eq_ignore_ascii_case(letter)).unwrap();
        assert!(volume.file_system.contains("FAT"), "{letter} es {}", volume.file_system);
        check_rename(tempfile::tempdir_in(root).unwrap().path());
    }

    #[test]
    fn renombra_en_rutas_de_mas_de_260_caracteres() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("d".repeat(120)).join("e".repeat(120));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("a.txt"), "a").unwrap();
        rename_no_replace(&deep.join("a.txt"), &deep.join("b.txt")).unwrap();
        assert!(deep.join("b.txt").exists());
    }

    #[test]
    fn lista_solo_los_archivos_del_primer_nivel() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "a").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub").join("b.txt"), "b").unwrap();
        // Una junction no requiere privilegios, al contrario que un enlace.
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.path().join("union"))
            .arg(dir.path().join("sub"))
            .output()
            .unwrap();
        assert!(made.status.success());
        let listing = list_folder(dir.path()).unwrap();
        assert_eq!(listing.files.len(), 1);
        assert_eq!(listing.files[0].entry.path, dir.path().join("a.txt"));
        assert!(!listing.files[0].cloud_only);
        let mut others = listing.others;
        others.sort();
        assert_eq!(others, ["sub", "union"]);
    }

    #[test]
    fn rechaza_carpetas_del_sistema_y_de_cuarentena() {
        assert!(check_work_folder(Path::new(r"C:\Windows\System32")).is_err());
        assert!(check_work_folder(Path::new(r"C:\Program Files")).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(check_work_folder(dir.path()).is_ok());
        assert!(check_work_folder(&dir.path().join("no-existe")).is_err());
        fs::write(dir.path().join(crate::QUARANTINE_MARKER), "{}").unwrap();
        assert!(check_work_folder(dir.path()).is_err());
    }
}
