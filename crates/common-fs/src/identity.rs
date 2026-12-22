//! Identidad física de un archivo: dos rutas con el mismo [`FileId`] son hard
//! links al mismo contenido, no dos copias.

use std::fs::File;

/// Volumen e identificador del archivo dentro de él.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    volume: u64,
    file: u128,
}

/// `None` si el sistema de archivos no ofrece un identificador (FAT32,
/// algunas unidades de red), donde tampoco hay hard links.
pub fn file_id(file: &File) -> Option<FileId> {
    imp::file_id(file)
}

#[cfg(windows)]
mod imp {
    use super::FileId;
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    #[allow(unsafe_code)]
    pub fn file_id(file: &File) -> Option<FileId> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: el handle es válido mientras viva `file`, y el búfer es un
        // `FILE_ID_INFO` propio cuyo tamaño exacto se pasa a la API.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        (ok != 0).then(|| FileId {
            volume: info.VolumeSerialNumber,
            file: u128::from_le_bytes(info.FileId.Identifier),
        })
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn file_id(_file: &std::fs::File) -> Option<super::FileId> {
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn hard_links_comparten_identidad_y_las_copias_no() {
        let dir = tempfile::tempdir().unwrap();
        let (a, link, copy) = (dir.path().join("a"), dir.path().join("l"), dir.path().join("c"));
        fs::write(&a, b"datos").unwrap();
        fs::hard_link(&a, &link).unwrap();
        fs::copy(&a, &copy).unwrap();
        let id = |p| file_id(&File::open(p).unwrap()).expect("NTFS tiene identificadores");
        assert_eq!(id(&a), id(&link));
        assert_ne!(id(&a), id(&copy));
    }
}
