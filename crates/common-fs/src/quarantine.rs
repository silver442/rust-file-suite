//! Alternativa a la Papelera para las unidades que no la tienen (memorias
//! USB, red): apartar los archivos en una carpeta visible de la misma unidad,
//! con el nombre y la ubicación que elija el usuario.
//!
//! Aquí no se borra ningún archivo del usuario: solo se renombra dentro del
//! volumen. Lo único que se elimina es lo recién creado aquí: el marcador de
//! una operación que no movió nada y carpetas vacías (`fs::remove_dir` falla
//! si contienen algo).

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf, Prefix};

use crate::volumes::{DriveKind, drive_kind};
use crate::walk::{PathError, real_path};

/// Archivo que identifica una carpeta de cuarentena, se llame como se llame.
/// `walk_files` omite las carpetas que lo contienen: si no, lo apartado
/// volvería a salir como duplicado en el siguiente análisis.
///
/// Va en la carpeta de cada operación y no en la que nombra el usuario: esa
/// puede existir ya y tener archivos suyos, que sí deben analizarse.
pub const QUARANTINE_MARKER: &str = ".cuarentena-duplicados.json";

/// Carpetas del primer nivel de una unidad en las que no se crea nada. Las que
/// empiezan por `$` (`$RECYCLE.BIN`...) se rechazan aparte.
const PROTECTED_DIRS: [&str; 9] = [
    "System Volume Information",
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "Recovery",
    "Boot",
    "EFI",
    "Config.Msi",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedFile {
    pub from: PathBuf,
    pub to: PathBuf,
}

#[derive(Debug, Default)]
pub struct QuarantineResult {
    /// Carpeta de esta operación; `None` si no se movió nada.
    pub folder: Option<PathBuf>,
    pub moved: Vec<QuarantinedFile>,
    /// Archivos que siguen en su sitio y el motivo.
    pub errors: Vec<PathError>,
}

/// Raíz de la unidad de una ruta absoluta: `F:\a\b` -> `F:\`,
/// `\\srv\share\a` -> `\\srv\share\`.
pub fn volume_root(path: &Path) -> Option<PathBuf> {
    let mut components = path.components();
    let prefix = components.next().filter(|c| matches!(c, Component::Prefix(_)))?;
    let root = components.next().filter(|c| matches!(c, Component::RootDir))?;
    Some([prefix, root].iter().collect())
}

/// `true` solo en discos fijos. Windows no ofrece Papelera en unidades
/// extraíbles ni de red; ante la duda (tipo desconocido), `false`.
///
/// Un disco fijo puede tenerla desactivada: eso solo se sabe al intentarlo.
pub fn supports_recycle_bin(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                drive_kind(&format!("{}:\\", letter as char)) == DriveKind::Fixed
            }
            _ => false,
        },
        _ => false,
    }
}

/// `true` si `dir` es la carpeta de una operación de cuarentena.
pub fn is_quarantine(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(QUARANTINE_MARKER)).is_ok_and(|m| m.is_file())
}

/// Comprueba que `name` sea un nombre de carpeta válido en Windows (uno solo,
/// no una ruta).
pub fn check_folder_name(name: &str) -> Result<(), String> {
    const FORBIDDEN: &str = r#"<>:"/\|?*"#;
    if name.trim().is_empty() {
        return Err("escribe un nombre para la carpeta de cuarentena".into());
    }
    if name.encode_utf16().count() > 100 {
        return Err("el nombre de la carpeta es demasiado largo (máximo 100 caracteres)".into());
    }
    if let Some(c) = name.chars().find(|c| FORBIDDEN.contains(*c)) {
        return Err(format!("el nombre de la carpeta no puede contener «{c}»"));
    }
    if name.chars().any(char::is_control) {
        return Err("el nombre de la carpeta contiene caracteres no válidos".into());
    }
    // Windows quita en silencio los puntos y espacios finales: la carpeta
    // tendría otro nombre. Esto también descarta `.` y `..`.
    if name.ends_with(['.', ' ']) || name.starts_with(' ') {
        return Err("el nombre no puede empezar con espacio ni terminar en punto o espacio".into());
    }
    if is_reserved(name) {
        return Err(format!("«{name}» es un nombre reservado por Windows"));
    }
    Ok(())
}

/// `CON`, `nul`, `COM1.txt`...: nombres de dispositivo, con o sin extensión.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    ["COM", "LPT"].iter().any(|device| {
        stem.strip_prefix(device).is_some_and(|n| {
            let mut chars = n.chars();
            matches!((chars.next(), chars.next()), (Some('1'..='9' | '¹' | '²' | '³'), None))
        })
    })
}

/// Comprueba, sin dejar nada en el disco, que se pueda crear la cuarentena
/// `parent\name` para los archivos de `volume`. El error es un mensaje para el
/// usuario.
pub fn check_quarantine(volume: &Path, parent: &Path, name: &str) -> Result<(), String> {
    let base = locate(volume, parent, name)?;
    let dir = if base.is_dir() { base.as_path() } else { base.parent().unwrap_or(volume) };
    // La única prueba fiable es escribir: los permisos efectivos dependen de
    // las ACL, del token del proceso y de la protección física de la unidad.
    let probe = create_unique(dir, &format!(".prueba-escritura-{}", std::process::id()))
        .map_err(|e| explain(volume, dir, &e))?;
    fs::remove_dir(&probe).map_err(|e| explain(volume, dir, &e))
}

/// Mueve `files` directamente a `<parent>\<name>\<fecha y hora>\`, sin recrear
/// sus carpetas: la ruta original de cada uno queda en el marcador. Un fallo
/// no detiene el resto.
///
/// - `parent` tiene que estar en `volume` y no ser una carpeta del sistema.
/// - Cada operación estrena carpeta, así que nunca pisa una cuarentena
///   anterior ni lo que ya hubiera en `<parent>\<name>`.
/// - Dos archivos con el mismo nombre no se pisan: `a.jpg` y `a (2).jpg`.
/// - Un archivo fuera de `volume` se rechaza. Además `fs::rename` falla entre
///   volúmenes: nunca copia y borra.
pub fn move_to_quarantine(
    volume: &Path,
    parent: &Path,
    name: &str,
    files: &[PathBuf],
) -> QuarantineResult {
    let mut result = QuarantineResult::default();
    if files.is_empty() {
        return result;
    }
    let names = plan_names(files);
    let planned: Vec<(&OsString, &PathBuf)> =
        names.iter().zip(files).filter_map(|(name, file)| Some((name.as_ref()?, file))).collect();
    let session = match Session::create(volume, parent, name, &planned) {
        Ok(session) => session,
        Err(message) => {
            result.errors.extend(files.iter().map(|f| PathError::new(f, &message)));
            return result;
        }
    };
    for (file, name) in files.iter().zip(&names) {
        let moved = match name {
            Some(name) => move_one(volume, &session.folder, file, name),
            None => Err(io::Error::other("no es un archivo normal")),
        };
        match moved {
            Ok(to) => result.moved.push(QuarantinedFile { from: file.clone(), to }),
            Err(e) => result.errors.push(PathError::new(file, e)),
        }
    }
    if result.moved.is_empty() {
        session.discard();
    } else {
        // Si falla, sigue el marcador inicial, que ya tiene las rutas previstas.
        let _ = session.finish(&result.moved);
        result.folder = Some(session.folder);
    }
    result
}

/// Nombre con el que se guardará cada archivo: el suyo o, si otro ya lo usa,
/// con sufijo. `None` si la ruta no acaba en un nombre.
fn plan_names(files: &[PathBuf]) -> Vec<Option<OsString>> {
    // En minúsculas: para Windows, `A.jpg` y `a.jpg` son el mismo nombre.
    let key = |name: &OsString| name.to_string_lossy().to_lowercase();
    let mut used = HashSet::from([QUARANTINE_MARKER.to_owned()]);
    files
        .iter()
        .map(|file| {
            let mut name = file.file_name()?.to_os_string();
            let mut n = 2;
            // `insert` devuelve `false` si el nombre ya estaba.
            while !used.insert(key(&name)) {
                name = numbered(file, n);
                n += 1;
            }
            Some(name)
        })
        .collect()
}

/// `a.jpg` con `n = 2` -> `a (2).jpg`.
fn numbered(path: &Path, n: u32) -> OsString {
    let mut name = path.file_stem().unwrap_or_default().to_os_string();
    name.push(format!(" ({n})"));
    if let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    name
}

/// Contenido del marcador, con un archivo por línea. `complete` es `false`
/// mientras se mueve: entonces `entries` es lo previsto, y no lo ya movido.
fn marker_json(stamp: &str, complete: bool, entries: &[(&OsString, &PathBuf)]) -> String {
    // `Value::from` escapa las barras y comillas de las rutas.
    let text = |s: &std::ffi::OsStr| serde_json::Value::from(s.to_string_lossy());
    let lines: Vec<String> = entries
        .iter()
        .map(|(name, from)| {
            format!(
                "    {{ \"guardado_como\": {}, \"ruta_original\": {} }}",
                text(name),
                text(from.as_os_str())
            )
        })
        .collect();
    format!(
        "{{\n  \"tipo\": \"cuarentena-duplicados\",\n  \"fecha\": \"{stamp}\",\n  \"completa\": {complete},\n  \"total\": {},\n  \"archivos\": [\n{}\n  ]\n}}\n",
        entries.len(),
        lines.join(",\n")
    )
}

/// Carpeta recién creada para una operación.
struct Session {
    base: PathBuf,
    /// `base` no existía: si no se mueve nada, también se retira.
    base_created: bool,
    folder: PathBuf,
    stamp: String,
}

impl Session {
    /// Crea la carpeta con su marcador ANTES de mover nada: así se sabe que se
    /// puede escribir, y una operación interrumpida también queda marcada y
    /// conserva las rutas originales (`planned`).
    fn create(
        volume: &Path,
        parent: &Path,
        name: &str,
        planned: &[(&OsString, &PathBuf)],
    ) -> Result<Self, String> {
        let base = locate(volume, parent, name)?;
        let base_created = match fs::create_dir(&base) {
            Ok(()) => true,
            Err(_) if base.is_dir() => false,
            Err(e) => return Err(explain(volume, base.parent().unwrap_or(volume), &e)),
        };
        let stamp = timestamp();
        let folder = match create_unique(&base, &stamp) {
            Ok(folder) => folder,
            Err(e) => {
                if base_created {
                    let _ = fs::remove_dir(&base);
                }
                return Err(explain(volume, &base, &e));
            }
        };
        let session = Self { base, base_created, folder, stamp };
        let marker = session.folder.join(QUARANTINE_MARKER);
        let written = fs::File::create_new(&marker)
            .and_then(|mut f| f.write_all(marker_json(&session.stamp, false, planned).as_bytes()));
        if let Err(e) = written {
            let message = explain(volume, &session.folder, &e);
            session.discard();
            return Err(message);
        }
        Ok(session)
    }

    /// Sustituye el marcador inicial por el definitivo, con lo que de verdad se
    /// movió. Se escribe aparte y se renombra: si el disco se llena a medias,
    /// el inicial sigue entero.
    fn finish(&self, moved: &[QuarantinedFile]) -> io::Result<()> {
        let names: Vec<OsString> =
            moved.iter().map(|m| m.to.file_name().unwrap_or_default().to_os_string()).collect();
        let entries: Vec<_> = names.iter().zip(moved.iter().map(|m| &m.from)).collect();
        let temp = self.folder.join(format!("{QUARANTINE_MARKER}.tmp"));
        // `create_new` falla si existe: no pisa un archivo movido con ese nombre.
        let mut file = fs::File::create_new(&temp)?;
        let written = file.write_all(marker_json(&self.stamp, true, &entries).as_bytes());
        drop(file); // Windows no renombra un archivo abierto
        let done = written.and_then(|()| fs::rename(&temp, self.folder.join(QUARANTINE_MARKER)));
        if done.is_err() {
            let _ = fs::remove_file(&temp); // recién creado aquí
        }
        done
    }

    /// Retira lo que creó una operación que no movió nada. El marcador es el
    /// único archivo que este módulo elimina, y lo escribió él mismo.
    fn discard(self) {
        let _ = fs::remove_file(self.folder.join(QUARANTINE_MARKER));
        let _ = fs::remove_dir(&self.folder);
        if self.base_created {
            let _ = fs::remove_dir(&self.base);
        }
    }
}

/// Valida el nombre y la ubicación, y devuelve la ruta real `parent\name`. No
/// escribe nada.
fn locate(volume: &Path, parent: &Path, name: &str) -> Result<PathBuf, String> {
    check_folder_name(name)?;
    let real = |path: &Path| {
        real_path(path).map_err(|e| format!("no se puede acceder a {}: {e}", path.display()))
    };
    // Se comparan rutas reales: un `..`, un enlace o una junction podrían
    // llevar a otra unidad aunque la letra coincida.
    let (volume, parent) = (real(volume)?, real(parent)?);
    let inside = |path: &Path| {
        path.strip_prefix(&volume).map(Path::to_path_buf).map_err(|_| {
            format!(
                "la cuarentena tiene que estar en la misma unidad que los archivos ({})",
                volume.display()
            )
        })
    };
    inside(&parent)?;
    if !parent.is_dir() {
        return Err(format!("{} no es una carpeta", parent.display()));
    }
    let wanted = parent.join(name);
    let base = match fs::symlink_metadata(&wanted) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => wanted,
        Err(e) => return Err(explain(&volume, &parent, &e)),
        Ok(meta) if !meta.is_dir() => {
            return Err(format!("ya existe algo que no es una carpeta en {}", wanted.display()));
        }
        // Por su ruta real, «PROGRA~1» también se reconoce como protegida.
        Ok(_) => real(&wanted)?,
    };
    if is_protected(&volume, &inside(&base)?) {
        return Err(format!("{} es una carpeta protegida del sistema; elige otra", base.display()));
    }
    Ok(base)
}

/// `relative` está en una carpeta del sistema de `volume`.
fn is_protected(volume: &Path, relative: &Path) -> bool {
    let first = relative.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned());
    let by_name = first.is_some_and(|name| {
        name.starts_with('$') || PROTECTED_DIRS.iter().any(|dir| name.eq_ignore_ascii_case(dir))
    });
    // `ancestors` acaba en la ruta vacía, que es la propia raíz: siempre es
    // oculta y de sistema, así que no cuenta.
    by_name
        || relative
            .ancestors()
            .filter(|a| !a.as_os_str().is_empty())
            .any(|a| is_hidden_system(&volume.join(a)))
}

#[cfg(windows)]
fn is_hidden_system(dir: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM. Hacen falta los dos: una
    // carpeta normal con icono propio puede llevar solo uno.
    const BOTH: u32 = 0x2 | 0x4;
    fs::symlink_metadata(dir).is_ok_and(|m| m.file_attributes() & BOTH == BOTH)
}

#[cfg(not(windows))]
fn is_hidden_system(_dir: &Path) -> bool {
    false
}

/// Mensaje para el usuario cuando no se puede escribir en `dir`.
fn explain(volume: &Path, dir: &Path, e: &io::Error) -> String {
    match e.kind() {
        // Frecuente en memorias USB en NTFS: la raíz solo permite leer y las
        // subcarpetas sí permiten escribir.
        io::ErrorKind::PermissionDenied => format!(
            "no hay permisos de escritura en {}; elige otra carpeta dentro de la misma unidad ({})",
            dir.display(),
            volume.display()
        ),
        io::ErrorKind::ReadOnlyFilesystem => {
            format!("la unidad {} está protegida contra escritura", volume.display())
        }
        _ => format!("no se pudo crear la carpeta de cuarentena en {}: {e}", dir.display()),
    }
}

/// Crea `parent\<name>`, o `parent\<name>-2`, `-3`... si ya existe.
fn create_unique(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let mut folder = parent.join(name);
    let mut n = 2;
    loop {
        // `create_dir` falla si ya existe: comprobar y crear es un solo paso.
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                folder = parent.join(format!("{name}-{n}"));
                n += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

fn move_one(root: &Path, folder: &Path, file: &Path, name: &OsString) -> io::Result<PathBuf> {
    file.strip_prefix(root)
        .ok()
        // Un `..` podría salir de la unidad.
        .filter(|r| r.file_name().is_some() && r.components().all(|c| matches!(c, Component::Normal(_))))
        .ok_or_else(|| io::Error::other("el archivo no está en la unidad de la cuarentena"))?;
    if !fs::symlink_metadata(file)?.is_file() {
        return Err(io::Error::other("no es un archivo normal"));
    }
    let target = free_name(&folder.join(name))?;
    fs::rename(file, &target)?;
    Ok(target)
}

/// `a.jpg`, o `a (2).jpg`, `a (3).jpg`... si está ocupado. Hace falta aunque el
/// nombre ya esté planificado, porque `fs::rename` reemplaza sin avisar.
fn free_name(wanted: &Path) -> io::Result<PathBuf> {
    let mut candidate = wanted.to_path_buf();
    let mut n = 2;
    loop {
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(e), // no se sabe si está libre: no se arriesga
            Ok(_) => {}
        }
        candidate = wanted.with_file_name(numbered(wanted, n));
        n += 1;
    }
}

/// Hora local como `2026-12-22_15-39-04` (`:` no es válido en un nombre).
fn timestamp() -> String {
    let [y, mo, d, h, mi, s] = imp::local_time();
    format!("{y:04}-{mo:02}-{d:02}_{h:02}-{mi:02}-{s:02}")
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    /// `[año, mes, día, hora, minuto, segundo]`; la biblioteca estándar no
    /// conoce la zona horaria.
    #[allow(unsafe_code)]
    pub fn local_time() -> [u16; 6] {
        let mut t = SYSTEMTIME::default();
        // SAFETY: `t` es una estructura plana escribible; la API solo la rellena.
        unsafe { GetLocalTime(&mut t) };
        [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond]
    }
}

#[cfg(not(windows))]
mod imp {
    /// Fuera de Windows no se usa: el nombre solo tiene que ser válido.
    pub fn local_time() -> [u16; 6] {
        [1970, 1, 1, 0, 0, 0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::walk_files;
    use common_core::CancelToken;

    const NAME: &str = "Mi cuarentena";

    /// La carpeta temporal hace de unidad y la cuarentena va en su raíz.
    fn quarantine(root: &Path, files: &[PathBuf]) -> QuarantineResult {
        move_to_quarantine(root, root, NAME, files)
    }

    fn write(root: &Path, relative: &str, content: &str) -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    /// Contenido de todos los archivos bajo `dir`, cuarentena incluida (sin marcadores).
    fn contents(dir: &Path) -> Vec<String> {
        let mut all = Vec::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if !path.ends_with(QUARANTINE_MARKER) {
                    all.push(fs::read_to_string(path).unwrap());
                }
            }
        }
        all.sort();
        all
    }

    fn marker(folder: &Path) -> serde_json::Value {
        let text = fs::read_to_string(folder.join(QUARANTINE_MARKER)).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn quedan_planos_y_con_su_ruta_original_registrada() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Mismo nombre en carpetas distintas, también si solo cambian las
        // mayúsculas o si el nombre con sufijo ya era de otro archivo.
        let files = [
            write(root, "fotos/2024/a.jpg", "uno"),
            write(root, "fotos/copias/a.jpg", "dos"),
            write(root, "otras/A.JPG", "tres"),
            write(root, "otras/a (2).jpg", "cuatro"),
            write(root, "raíz.pdf", "cinco"),
        ];
        write(root, "fotos/se-queda.jpg", "seis");
        let before = contents(root);

        let out = quarantine(root, &files);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let folder = out.folder.unwrap();
        assert_eq!(folder.parent().unwrap(), real_path(root).unwrap().join(NAME));
        let expected = ["a.jpg", "a (2).jpg", "A (3).JPG", "a (2) (2).jpg", "raíz.pdf"];
        let marker = marker(&folder);
        assert_eq!((&marker["total"], &marker["completa"]), (&5.into(), &true.into()));
        assert!(marker["fecha"].is_string());
        for (i, content) in ["uno", "dos", "tres", "cuatro", "cinco"].iter().enumerate() {
            assert!(!files[i].exists());
            assert_eq!(out.moved[i].to, folder.join(expected[i]));
            assert_eq!(&fs::read_to_string(&out.moved[i].to).unwrap(), content);
            let entry = &marker["archivos"][i];
            assert_eq!(entry["guardado_como"], expected[i]);
            assert_eq!(entry["ruta_original"], files[i].to_str().unwrap());
        }
        // Los 5 archivos y el marcador: ni subcarpetas ni temporales.
        let entries: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(entries.len(), 6);
        assert!(entries.iter().all(|p| p.is_file()));
        assert_eq!(contents(root), before, "ningún contenido se perdió");
    }

    #[test]
    fn el_registro_inicial_ya_tiene_las_rutas_previstas() {
        let dir = tempfile::tempdir().unwrap();
        let (name, from) = (OsString::from("a.jpg"), PathBuf::from(r"F:\fotos\a.jpg"));
        let session = Session::create(dir.path(), dir.path(), NAME, &[(&name, &from)]).unwrap();
        // Como si la operación se interrumpiera aquí.
        let marker = marker(&session.folder);
        assert_eq!(marker["completa"], false);
        assert_eq!(marker["archivos"][0]["ruta_original"], r"F:\fotos\a.jpg");
        assert!(is_quarantine(&session.folder));
    }

    #[test]
    fn un_archivo_con_el_nombre_del_marcador_no_lo_pisa() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), &format!("x/{QUARANTINE_MARKER}"), "ajeno");
        let out = quarantine(dir.path(), &[file]);
        assert_eq!(fs::read_to_string(&out.moved[0].to).unwrap(), "ajeno");
        assert_eq!(marker(&out.folder.unwrap())["total"], 1);
    }

    #[test]
    fn dos_operaciones_seguidas_no_se_mezclan_ni_se_pisan() {
        let dir = tempfile::tempdir().unwrap();
        let mut folders = Vec::new();
        for content in ["v1", "v2", "v3"] {
            let file = write(dir.path(), "a.txt", content);
            folders.push(quarantine(dir.path(), &[file]).folder.unwrap());
        }
        folders.dedup();
        assert_eq!(folders.len(), 3);
        assert_eq!(contents(dir.path()), ["v1", "v2", "v3"]);
    }

    #[test]
    fn una_carpeta_con_la_misma_marca_de_tiempo_recibe_sufijo() {
        let dir = tempfile::tempdir().unwrap();
        let name = |p: PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name(create_unique(dir.path(), "x").unwrap()), "x");
        assert_eq!(name(create_unique(dir.path(), "x").unwrap()), "x-2");
        assert_eq!(name(create_unique(dir.path(), "x").unwrap()), "x-3");
    }

    #[test]
    fn un_destino_ocupado_no_se_reemplaza() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("sesion");
        write(&folder, "a.txt", "ocupado");
        write(&folder, "a (2).txt", "también");
        let file = write(dir.path(), "a.txt", "nuevo");
        let to = move_one(dir.path(), &folder, &file, &"a.txt".into()).unwrap();
        assert_eq!(to.file_name().unwrap(), "a (3).txt");
        assert_eq!(contents(dir.path()), ["nuevo", "ocupado", "también"]);
    }

    #[test]
    fn un_error_no_detiene_el_resto() {
        let dir = tempfile::tempdir().unwrap();
        let ok = write(dir.path(), "a.txt", "a");
        let out = quarantine(dir.path(), &[dir.path().join("no-existe.txt"), ok]);
        assert_eq!((out.moved.len(), out.errors.len()), (1, 1));
        let marker = marker(&out.folder.unwrap());
        assert_eq!(marker["total"], 1, "solo lo que de verdad se movió");
        assert_eq!(marker["archivos"][0]["guardado_como"], "a.txt");
    }

    #[test]
    fn rechaza_lo_que_esta_fuera_de_la_unidad_sin_dejar_carpetas() {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let outside = write(other.path(), "x.txt", "x");
        let sneaky = dir.path().join("..").join("x.txt");
        let out = quarantine(dir.path(), &[outside.clone(), sneaky, dir.path().into()]);
        assert_eq!((out.folder, out.moved.len(), out.errors.len()), (None, 0, 3));
        assert!(outside.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn el_recorrido_omite_la_cuarentena_por_su_marcador() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "a.txt", "a");
        write(dir.path(), "b.txt", "b");
        // Una carpeta del usuario que ya existía: lo suyo se sigue analizando.
        write(dir.path(), "Mi cuarentena/propio.txt", "c");
        let folder = quarantine(dir.path(), &[file]).folder.unwrap();
        let walk = |root: &Path| {
            let mut found = Vec::new();
            let report = walk_files(&[root.to_path_buf()], &CancelToken::new(), |f| {
                found.push(f.path.file_name().unwrap().to_string_lossy().into_owned())
            });
            found.sort();
            (found, report.quarantines_skipped)
        };
        assert_eq!(walk(dir.path()), (vec!["b.txt".into(), "propio.txt".into()], 1));
        assert_eq!(walk(&folder), (vec![], 1), "también si se elige como raíz");
    }

    #[test]
    fn usa_la_carpeta_contenedora_elegida() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "Archivos/fotos/a.jpg", "a");
        let parent = dir.path().join("Archivos");
        check_quarantine(dir.path(), &parent, NAME).unwrap();
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 1, "comprobar no deja rastro");
        let folder = move_to_quarantine(dir.path(), &parent, NAME, &[file]).folder.unwrap();
        assert!(folder.starts_with(real_path(&parent).unwrap().join(NAME)));
        assert!(folder.join("a.jpg").is_file());
    }

    #[test]
    fn si_no_mueve_nada_conserva_la_carpeta_que_ya_existia() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(NAME)).unwrap();
        let out = quarantine(dir.path(), &[dir.path().join("no-existe.txt")]);
        assert_eq!((out.folder, out.errors.len()), (None, 1));
        assert_eq!(fs::read_dir(dir.path().join(NAME)).unwrap().count(), 0);
    }

    #[test]
    fn rechaza_ubicaciones_no_permitidas() {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dir.path();
        let error = |parent: &Path, name: &str| check_quarantine(root, parent, name).unwrap_err();
        assert!(error(other.path(), NAME).contains("misma unidad"));
        assert!(error(&root.join(".."), NAME).contains("misma unidad"));
        assert!(error(&root.join("no-existe"), NAME).contains("no se puede acceder"));

        write(root, "archivo", "x");
        assert!(error(root, "archivo").contains("no es una carpeta"));
        fs::create_dir_all(root.join("windows/Temp")).unwrap();
        assert!(error(&root.join("windows/Temp"), NAME).contains("protegida"));
        assert!(error(root, "$Recycle.Bin").contains("protegida"));
        assert!(error(root, "System Volume Information").contains("protegida"));

        // `move_to_quarantine` aplica las mismas reglas y no toca nada.
        let file = write(root, "a.txt", "a");
        let out = move_to_quarantine(root, other.path(), NAME, std::slice::from_ref(&file));
        assert_eq!((out.moved.len(), out.errors.len()), (0, 1));
        assert!(file.exists());
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }

    #[test]
    fn valida_el_nombre_de_la_carpeta() {
        for ok in ["Duplicados_Cuarentena", "Fotos de Año Nuevo", ".oculta", "COM10", "console"] {
            assert_eq!(check_folder_name(ok), Ok(()), "{ok}");
        }
        let long = "a".repeat(101);
        for bad in [
            "", "  ", ".", "..", "a/b", r"a\b", "a:b", "a*", "a?", "a\"", "<a>", "a|b", "a\n", "a.", "a ",
            " a", "CON", "nul.txt", "Lpt1", "COM²", &long,
        ] {
            assert!(check_folder_name(bad).is_err(), "{bad:?}");
        }
    }

    /// El fallo original: una USB en NTFS cuya raíz solo permite leer.
    #[cfg(windows)]
    #[test]
    fn sin_permiso_de_escritura_lo_explica_y_no_mueve_nada() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = write(root, "Archivos/a.txt", "a");
        let icacls = |args: &[&str]| {
            let out = std::process::Command::new("icacls").arg(root).args(args).output().unwrap();
            assert!(out.status.success(), "icacls falló: {out:?}");
        };
        // S-1-1-0 = Todos; niega crear archivos y carpetas, solo en la raíz.
        icacls(&["/deny", "*S-1-1-0:(WD,AD)"]);
        let check = check_quarantine(root, root, NAME);
        let out = quarantine(root, std::slice::from_ref(&file));
        let inside = check_quarantine(root, &root.join("Archivos"), NAME);
        icacls(&["/remove:d", "*S-1-1-0"]);

        let message = check.unwrap_err();
        assert!(message.contains("no hay permisos de escritura"), "{message}");
        assert!(message.contains("elige otra carpeta"), "{message}");
        assert_eq!(out.errors[0].message, message);
        assert!(file.exists());
        assert_eq!(inside, Ok(()), "la subcarpeta sí permite escribir");
    }

    #[cfg(windows)]
    #[test]
    fn una_junction_a_otro_sitio_no_sirve_como_cuarentena() {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.path().join("enlace"))
            .arg(other.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink falló: {made:?}");
        assert!(check_quarantine(dir.path(), &dir.path().join("enlace"), NAME).is_err());
        assert!(check_quarantine(dir.path(), dir.path(), "enlace").is_err());
    }

    #[test]
    fn marca_de_tiempo_valida_como_nombre() {
        let stamp = timestamp();
        assert_eq!(stamp.len(), "2026-12-22_15-39-04".len());
        assert!(stamp.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '_'), "{stamp}");
    }

    #[cfg(windows)]
    #[test]
    fn raiz_y_papelera_segun_la_unidad() {
        let root = |p: &str| volume_root(Path::new(p));
        assert_eq!(root(r"F:\a\b.jpg"), Some(r"F:\".into()));
        assert_eq!(root(r"\\srv\share\a.jpg"), Some(r"\\srv\share\".into()));
        assert_eq!(root(r"a\b.jpg"), None);
        assert_eq!(root(r"F:b.jpg"), None);

        assert!(!supports_recycle_bin(Path::new(r"\\srv\share\a.jpg")));
        assert!(!supports_recycle_bin(Path::new(r"relativa\a.jpg")));
        // Las unidades reales de este equipo, sin escribir en ellas.
        for v in crate::list_volumes().unwrap() {
            let file = PathBuf::from(format!(r"{}\x.jpg", v.letter));
            assert_eq!(supports_recycle_bin(&file), v.kind == DriveKind::Fixed, "{}", v.letter);
        }
    }
}
