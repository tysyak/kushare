//! Hora local sin dependencias grandes: `localtime_r` en Unix y
//! `_localtime64_s` del CRT en Windows.

/// Fecha y hora local desglosadas (como `struct tm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalTime {
    /// Año completo (2026).
    pub year: i32,
    /// Mes 0–11.
    pub month: i32,
    /// Día del mes 1–31.
    pub day: i32,
    /// Día del año 0–365.
    pub yday: i32,
    pub hour: i32,
    pub minute: i32,
}

/// `struct tm` de C: igual en glibc, musl, Bionic, macOS y el CRT de Windows
/// para los nueve primeros campos.
#[repr(C)]
#[derive(Default)]
struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
    // glibc/macOS añaden tm_gmtoff y tm_zone: espacio de sobra.
    _extra: [u64; 4],
}

#[cfg(unix)]
unsafe extern "C" {
    fn localtime_r(t: *const i64, tm: *mut Tm) -> *mut Tm;
}

#[cfg(windows)]
unsafe extern "C" {
    fn _localtime64_s(tm: *mut Tm, t: *const i64) -> i32;
}

/// Hora local de un instante en segundos Unix.
pub fn local(secs: i64) -> LocalTime {
    let mut tm = Tm::default();
    // SAFETY: las dos funciones solo escriben en `tm`, que vive en esta pila y
    // es más grande que el `struct tm` de cada plataforma. `time_t` es de 64
    // bits en todas las plataformas para las que compilamos.
    #[cfg(unix)]
    unsafe {
        localtime_r(&secs, &mut tm);
    }
    #[cfg(windows)]
    unsafe {
        _localtime64_s(&mut tm, &secs);
    }
    LocalTime {
        year: tm.year + 1900,
        month: tm.mon,
        day: tm.mday,
        yday: tm.yday,
        hour: tm.hour,
        minute: tm.min,
    }
}

/// Segundos Unix de ahora.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_is_sane() {
        let t = super::local(1_767_225_600); // 2026-01-01 00:00 UTC
        assert!(t.year == 2025 || t.year == 2026);
        assert!((0..12).contains(&t.month));
        assert!((1..=31).contains(&t.day));
        assert!((0..24).contains(&t.hour));
    }
}
