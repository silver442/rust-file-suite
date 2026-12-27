//! Hora local. La biblioteca estándar solo conoce instantes absolutos, sin
//! zona horaria: un archivo de las 20:00 en México ya es del día siguiente en
//! UTC.

use std::time::SystemTime;

/// `[año, mes, día, hora, minuto, segundo]` en la zona horaria del sistema,
/// con el horario de verano que regía en esa fecha. `None` si la fecha no se
/// puede representar.
pub fn local_time(time: SystemTime) -> Option<[u16; 6]> {
    imp::local_time(filetime(time)?)
}

/// Intervalos de 100 ns desde 1601, la unidad de `FILETIME`.
fn filetime(time: SystemTime) -> Option<u64> {
    const UNIX_EPOCH_TICKS: i128 = 116_444_736_000_000_000;
    let ticks = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128 / 100,
        Err(before) => -(before.duration().as_nanos() as i128 / 100),
    };
    u64::try_from(UNIX_EPOCH_TICKS + ticks).ok()
}

#[cfg(windows)]
mod imp {
    use std::ptr;
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx,
    };

    #[allow(unsafe_code)]
    pub fn local_time(ticks: u64) -> Option<[u16; 6]> {
        let time =
            FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        // SAFETY: son estructuras planas propias, y ambas API solo rellenan la
        // de salida. Un puntero nulo de zona significa «la del sistema».
        let ok = unsafe {
            FileTimeToSystemTime(&time, &mut utc) != 0
                && SystemTimeToTzSpecificLocalTimeEx(ptr::null(), &utc, &mut t) != 0
        };
        ok.then_some([t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond])
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn local_time(_ticks: u64) -> Option<[u16; 6]> {
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn convierte_a_filetime() {
        assert_eq!(filetime(SystemTime::UNIX_EPOCH), Some(116_444_736_000_000_000));
        let before = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(filetime(before), Some(116_444_735_990_000_000));
    }

    #[test]
    fn da_la_fecha_local() {
        // 2026-12-27 12:00 UTC: a mediodía, el día coincide en casi toda zona.
        let noon = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_372_800);
        assert_eq!(local_time(noon).unwrap()[..3], [2026, 12, 27]);
    }
}
