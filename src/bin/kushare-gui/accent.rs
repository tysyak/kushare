//! Roles de color derivados de un color de acento cualquiera (el nativo de
//! cada estilo, el violeta de kushare o el del escritorio).
//!
//! Se trabaja en OKLCH (luminosidad perceptual, croma y tono): se fija la
//! luminosidad que da el contraste WCAG pedido contra el fondo y se recorta
//! el croma hasta que el color cabe en sRGB. Rust puro, sin dependencias.

use iced::{Color, Subscription};

/// Roles que salen del acento (los mismos nombres que en `style::Colors`).
#[derive(Debug, Clone, Copy)]
pub struct Roles {
    pub primary: Color,
    pub on_primary: Color,
    pub primary_container: Color,
    pub on_primary_container: Color,
    pub secondary: Color,
    pub on_secondary: Color,
    pub secondary_container: Color,
    pub on_secondary_container: Color,
    pub tertiary: Color,
    pub on_tertiary: Color,
    pub tertiary_container: Color,
    pub on_tertiary_container: Color,
}

/// Deriva los roles para un tema claro u oscuro. `backgrounds` son los
/// fondos sobre los que el primario se usa como texto (superficie y
/// contenedores): el primario tendrá contraste ≥ 4,5 con todos.
pub fn roles(accent: Color, dark: bool, backgrounds: &[Color]) -> Roles {
    let (_, c, h) = to_oklch(accent);
    // Acentos grises (p. ej. «gris» de GNOME): croma mínimo para que siga
    // pareciendo un acento sin inventar un tono.
    let c = c.max(0.0);
    let tone = |l: f32, chroma: f32, hue: f32| from_oklch(l, chroma, hue);

    let (primary, on_primary) = accent_pair(c, h, dark, backgrounds);
    let container_l = if dark { 0.36 } else { 0.92 };
    let on_container_l = if dark { 0.93 } else { 0.27 };
    let primary_container = tone(container_l, c * if dark { 0.75 } else { 0.35 }, h);
    let on_primary_container = tone(on_container_l, c * 0.6, h);

    // Secundario: el mismo tono, apagado.
    let (secondary, on_secondary) = accent_pair(c * 0.35, h, dark, backgrounds);
    let secondary_container = tone(container_l, c * 0.2, h);
    let on_secondary_container = tone(on_container_l, c * 0.25, h);

    // Terciario: tono girado 60°, como acento de apoyo.
    let th = (h + 60.0).rem_euclid(360.0);
    let (tertiary, on_tertiary) = accent_pair(c * 0.8, th, dark, backgrounds);
    let tertiary_container = tone(container_l, c * if dark { 0.6 } else { 0.3 }, th);
    let on_tertiary_container = tone(on_container_l, c * 0.5, th);

    Roles {
        primary,
        on_primary,
        primary_container,
        on_primary_container,
        secondary,
        on_secondary,
        secondary_container,
        on_secondary_container,
        tertiary,
        on_tertiary,
        tertiary_container,
        on_tertiary_container,
    }
}

/// Color de acento y su texto encima. En claro, el acento se oscurece hasta
/// leerse sobre los fondos (y lleva texto blanco); en oscuro se aclara (y
/// lleva texto oscuro del mismo tono), como hace Material.
fn accent_pair(c: f32, h: f32, dark: bool, backgrounds: &[Color]) -> (Color, Color) {
    let readable = |col: Color| backgrounds.iter().all(|b| contrast(col, *b) >= 4.5);
    if dark {
        let mut l = 0.72;
        let mut col = from_oklch(l, c, h);
        while !readable(col) && l < 0.97 {
            l += 0.01;
            col = from_oklch(l, c, h);
        }
        let on = from_oklch(0.22, c * 0.5, h);
        (
            col,
            if contrast(col, on) >= 4.5 {
                on
            } else {
                Color::BLACK
            },
        )
    } else {
        let mut l = 0.58;
        let mut col = from_oklch(l, c, h);
        while !(readable(col) && contrast(col, Color::WHITE) >= 4.5) && l > 0.05 {
            l -= 0.01;
            col = from_oklch(l, c, h);
        }
        (col, Color::WHITE)
    }
}

// --- Acento del escritorio ------------------------------------------------

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "accent-color";

/// `(ddd)` en sRGB 0–1; fuera de rango = el escritorio no fija acento.
fn parse_accent(v: &zbus::zvariant::Value<'_>) -> Option<Color> {
    use zbus::zvariant::Value;
    match v {
        Value::Value(inner) => parse_accent(inner),
        Value::Structure(s) => match s.fields() {
            [Value::F64(r), Value::F64(g), Value::F64(b)] => {
                let ok = |x: &f64| (0.0..=1.0).contains(x);
                (ok(r) && ok(g) && ok(b)).then(|| Color::from_rgb(*r as f32, *g as f32, *b as f32))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Acento del escritorio: el valor actual y cada cambio. `None` si no hay
/// portal o el escritorio no lo da (Hyprland, sway…).
pub fn system_accent() -> Subscription<Option<Color>> {
    Subscription::run(|| {
        iced::stream::channel(4, async move |mut output| {
            use iced::futures::{SinkExt, StreamExt};
            let proxy = async {
                let conn = zbus::Connection::session().await?;
                zbus::Proxy::new(&conn, PORTAL, PORTAL_PATH, SETTINGS).await
            }
            .await;
            let Ok(proxy) = proxy else {
                let _ = output.send(None).await;
                return;
            };
            let current = proxy
                .call::<_, _, zbus::zvariant::OwnedValue>("ReadOne", &(NAMESPACE, KEY))
                .await
                .ok()
                .and_then(|v| parse_accent(&v));
            let _ = output.send(current).await;
            let Ok(mut changes) = proxy.receive_signal("SettingChanged").await else {
                return;
            };
            while let Some(msg) = changes.next().await {
                let body = msg.body();
                let Ok((ns, key, value)) =
                    body.deserialize::<(String, String, zbus::zvariant::OwnedValue)>()
                else {
                    continue;
                };
                if ns == NAMESPACE && key == KEY {
                    let _ = output.send(parse_accent(&value)).await;
                }
            }
        })
    })
}

// --- Contraste WCAG ---------------------------------------------------------

fn linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn gamma(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

pub fn luminance(c: Color) -> f32 {
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

/// Relación de contraste WCAG 2 (1–21).
pub fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

// --- OKLab / OKLCH ----------------------------------------------------------

fn to_oklab(c: Color) -> (f32, f32, f32) {
    let (r, g, b) = (linear(c.r), linear(c.g), linear(c.b));
    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    (
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

/// sRGB lineal sin recortar (puede salir de 0–1).
fn oklab_to_linear(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    (
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    )
}

pub fn to_oklch(c: Color) -> (f32, f32, f32) {
    let (l, a, b) = to_oklab(c);
    let h = b.atan2(a).to_degrees().rem_euclid(360.0);
    (l, (a * a + b * b).sqrt(), h)
}

/// OKLCH → sRGB, bajando el croma hasta que cabe en el gamut.
pub fn from_oklch(l: f32, c: f32, h: f32) -> Color {
    let l = l.clamp(0.0, 1.0);
    let (sin, cos) = h.to_radians().sin_cos();
    let fits = |chroma: f32| {
        let (r, g, b) = oklab_to_linear(l, chroma * cos, chroma * sin);
        let ok = |v: f32| (-1e-4..=1.0 + 1e-4).contains(&v);
        ok(r) && ok(g) && ok(b)
    };
    let mut chroma = c.max(0.0);
    if !fits(chroma) {
        let (mut lo, mut hi) = (0.0, chroma);
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        chroma = lo;
    }
    let (r, g, b) = oklab_to_linear(l, chroma * cos, chroma * sin);
    Color::from_rgb(
        gamma(r.clamp(0.0, 1.0)),
        gamma(g.clamp(0.0, 1.0)),
        gamma(b.clamp(0.0, 1.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_round_trip() {
        for hex in [
            0x3584E4u32,
            0x9D06D8,
            0x0F6CBD,
            0x5E6AD2,
            0x808080,
            0xF6D32D,
        ] {
            let c = Color::from_rgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
            let (l, ch, h) = to_oklch(c);
            let back = from_oklch(l, ch, h);
            assert!((back.r - c.r).abs() < 0.01, "{hex:06x}");
            assert!((back.g - c.g).abs() < 0.01, "{hex:06x}");
            assert!((back.b - c.b).abs() < 0.01, "{hex:06x}");
        }
    }

    #[test]
    fn reads_portal_accent() {
        use zbus::zvariant::{StructureBuilder, Value};
        let blue = Value::from(
            StructureBuilder::new()
                .add_field(0.2078_f64)
                .add_field(0.5176_f64)
                .add_field(0.8941_f64)
                .build()
                .unwrap(),
        );
        let c = parse_accent(&blue).expect("azul");
        assert!((c.b - 0.8941).abs() < 1e-3);
        // Envuelto en otra variante, como llega a veces por D-Bus.
        assert!(parse_accent(&Value::Value(Box::new(blue.clone()))).is_some());
        // Fuera de rango: el escritorio no fija acento.
        let unset = Value::from(
            StructureBuilder::new()
                .add_field(-1.0_f64)
                .add_field(-1.0_f64)
                .add_field(-1.0_f64)
                .build()
                .unwrap(),
        );
        assert!(parse_accent(&unset).is_none());
    }

    #[test]
    fn contrast_extremes() {
        assert!((contrast(Color::BLACK, Color::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(Color::WHITE, Color::WHITE) - 1.0).abs() < 0.001);
    }
}
