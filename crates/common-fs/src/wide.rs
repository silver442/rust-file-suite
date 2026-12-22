//! Conversión entre `&str` y las cadenas UTF-16 (`*W`) de la API de Windows.
//! Es lógica pura, así que se prueba en cualquier sistema.

/// `"C:\\"` -> UTF-16 terminado en NUL, listo para pasar como `PCWSTR`.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Buffer de salida de la API -> `String`, hasta el primer NUL. Los
/// caracteres UTF-16 inválidos se sustituyen por `U+FFFD`.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Lista *multi-sz* (`"C:\\\0D:\\\0\0"`, como la de `GetLogicalDriveStringsW`)
/// -> `["C:\\", "D:\\"]`. Termina en la primera cadena vacía.
pub fn split_multi_sz(buf: &[u16]) -> Vec<String> {
    // `split` devuelve sub-slices del mismo buffer, sin copiar: solo se
    // reserva memoria al convertir cada uno a `String`.
    buf.split(|&c| c == 0)
        .take_while(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta_con_acentos() {
        let w = to_wide("Fotos de Año Nuevo");
        assert_eq!(w.last(), Some(&0));
        assert_eq!(from_wide(&w), "Fotos de Año Nuevo");
    }

    #[test]
    fn from_wide_corta_en_el_primer_nul_y_sin_nul_usa_todo() {
        let mut buf = to_wide("NTFS");
        buf.extend([b'x' as u16; 4]);
        assert_eq!(from_wide(&buf), "NTFS");
        assert_eq!(from_wide(&[b'O' as u16, b'K' as u16]), "OK");
    }

    #[test]
    fn multi_sz_de_unidades() {
        let buf: Vec<u16> = "C:\\\0E:\\\0F:\\\0\0basura".encode_utf16().collect();
        assert_eq!(split_multi_sz(&buf), ["C:\\", "E:\\", "F:\\"]);
        assert!(split_multi_sz(&[0, 0]).is_empty());
        assert!(split_multi_sz(&[]).is_empty());
    }
}
