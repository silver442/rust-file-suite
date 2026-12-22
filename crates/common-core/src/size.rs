//! Tamaños legibles en unidades binarias (1 KiB = 1024 B).

const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];

/// `512` -> `"512 B"`, `1536` -> `"1.50 KiB"`, `20 << 20` -> `"20.00 MiB"`.
pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // Se sube de unidad mientras el valor no quepa en la actual.
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.2} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_sin_decimales() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
    }

    #[test]
    fn unidades_binarias() {
        assert_eq!(format_size(1024), "1.00 KiB");
        assert_eq!(format_size(1536), "1.50 KiB");
        assert_eq!(format_size(20 << 20), "20.00 MiB");
        assert_eq!(format_size(3 << 30), "3.00 GiB");
        assert_eq!(format_size(5 << 40), "5.00 TiB");
    }

    #[test]
    fn mas_alla_de_tib_se_queda_en_tib() {
        assert_eq!(format_size(2048 << 40), "2048.00 TiB");
    }
}
