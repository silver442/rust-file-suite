//! Privilegios de Administrador: detectar la elevación y relanzar con UAC.

use std::io;

/// `true` si el proceso corre elevado (token con `TokenIsElevated`).
/// Ante cualquier fallo de la consulta devuelve `false`: es lo prudente,
/// porque solo sirve para ofrecer elevar, nunca para saltarse una comprobación.
pub fn is_elevated() -> bool {
    imp::is_elevated().unwrap_or(false)
}

/// Relanza este mismo ejecutable con elevación (verbo `runas`, que muestra
/// el diálogo de UAC) y los mismos argumentos. Devuelve `Ok` en cuanto el
/// nuevo proceso arranca: quien llama decide cerrar el actual. Si el usuario
/// rechaza el UAC devuelve `Err` y el proceso actual sigue intacto.
pub fn relaunch_elevated() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    imp::shell_execute_runas(&exe.to_string_lossy(), &join_args(&args))
}

/// Une argumentos en una línea de comandos de Windows, con las reglas de
/// `CommandLineToArgvW`: comillas si hay espacios, tabuladores o comillas;
/// `\"` para las comillas internas y las barras que las preceden duplicadas.
pub fn join_args(args: &[String]) -> String {
    args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ")
}

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                // Las barras antes de una comilla se duplican, y la comilla se escapa.
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            out.extend(std::iter::repeat_n('\\', backslashes));
            backslashes = 0;
            out.push(c);
        }
    }
    // Las barras finales también se duplican: van justo antes de la comilla de cierre.
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

#[cfg(windows)]
use win as imp;

#[cfg(windows)]
mod win {
    use std::io;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use crate::wide::to_wide;

    /// Handle que se cierra solo al salir de ámbito (`Drop`), también si
    /// hay un `return` temprano.
    struct Token(HANDLE);

    impl Drop for Token {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: el handle lo abrió `OpenProcessToken` y solo se cierra aquí.
            unsafe { CloseHandle(self.0) };
        }
    }

    #[allow(unsafe_code)]
    pub fn is_elevated() -> io::Result<bool> {
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: el pseudo-handle del proceso actual siempre es válido;
        // `handle` es un puntero escribible a un HANDLE.
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Token(handle);
        let mut info = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        // SAFETY: `token.0` es un token abierto con TOKEN_QUERY; `info` es un
        // buffer escribible de exactamente `size_of::<TOKEN_ELEVATION>()` bytes.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                (&raw mut info).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut returned,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.TokenIsElevated != 0)
    }

    #[allow(unsafe_code)]
    pub fn shell_execute_runas(exe: &str, params: &str) -> io::Result<()> {
        let verb = to_wide("runas");
        let file = to_wide(exe);
        let params = to_wide(params);
        // SAFETY: las tres cadenas terminan en NUL y viven durante la llamada;
        // sin ventana padre ni directorio (se hereda el actual).
        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                params.as_ptr(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW devuelve un valor > 32 si tuvo éxito (contrato histórico).
        if result as usize > 32 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(windows))]
use stub as imp;

#[cfg(not(windows))]
mod stub {
    use std::io::{self, ErrorKind};

    pub fn is_elevated() -> io::Result<bool> {
        Ok(false)
    }

    pub fn shell_execute_runas(_: &str, _: &str) -> io::Result<()> {
        Err(io::Error::new(ErrorKind::Unsupported, "solo disponible en Windows"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(args: &[&str]) -> String {
        join_args(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn argumentos_simples_sin_comillas() {
        assert_eq!(join(&["--mode", "ntfs", "F:"]), "--mode ntfs F:");
        assert_eq!(join(&[]), "");
    }

    #[test]
    fn espacios_y_vacios_entre_comillas() {
        assert_eq!(join(&["C:\\Mis fotos", ""]), "\"C:\\Mis fotos\" \"\"");
    }

    #[test]
    fn comillas_y_barras_finales() {
        assert_eq!(join(&["di \"hola\""]), r#""di \"hola\"""#);
        // La barra final se duplica para no escapar la comilla de cierre.
        assert_eq!(join(&["C:\\a b\\"]), r#""C:\a b\\""#);
        // Barras antes de una comilla interna: se duplican y se escapa la comilla.
        assert_eq!(join(&["a\\\"b c"]), r#""a\\\"b c""#);
    }

    #[test]
    fn is_elevated_no_falla() {
        // Solo comprueba que la consulta funciona; el valor depende de cómo
        // se lancen los tests.
        let _ = is_elevated();
    }
}
