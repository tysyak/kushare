//! Lenguaje visual de la GUI. Dos ejes independientes:
//!
//! - **Apariencia** (claro, oscuro, OLED), como siempre.
//! - **Estilo de diseño**: Material 3 Expressive (el de la app Android, por
//!   defecto: roles tonales, esquinas grandes y asimétricas, botones que
//!   cambian de forma), Linear/Raycast (sobrio, bordes finos, radios
//!   pequeños), Libadwaita (GNOME HIG) y Fluent 2 (Microsoft).
//!
//! El estilo activo es un global (`set_design`): las formas y los botones se
//! piden desde cualquier vista sin pasar contexto, y cada ventana es un
//! proceso aparte.

use crate::accent;
use iced::border::Radius;
use iced::widget::container;
use iced::widget::{button as w_button, toggler as w_toggler};
use iced::{Background, Border, Color, Shadow, Theme, Vector};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
    Oled,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 4] = [
        ThemeMode::System,
        ThemeMode::Light,
        ThemeMode::Dark,
        ThemeMode::Oled,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => kushare_i18n::t("gui.theme.system"),
            ThemeMode::Light => kushare_i18n::t("gui.theme.light"),
            ThemeMode::Dark => kushare_i18n::t("gui.theme.dark"),
            ThemeMode::Oled => kushare_i18n::t("gui.theme.oled"),
        }
    }
}

/// Estilo de diseño de la GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Design {
    Expressive,
    Linear,
    Adwaita,
    Fluent,
}

/// El estilo nativo del sistema operativo: Fluent en Windows, Linear en macOS
/// y Adwaita en Linux (Expressive es el de Android).
impl Default for Design {
    fn default() -> Self {
        if cfg!(target_os = "windows") {
            Design::Fluent
        } else if cfg!(target_os = "macos") {
            Design::Linear
        } else {
            Design::Adwaita
        }
    }
}

impl Design {
    pub const ALL: [Design; 4] = [
        Design::Expressive,
        Design::Linear,
        Design::Adwaita,
        Design::Fluent,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Design::Expressive => kushare_i18n::t("gui.design.expressive"),
            Design::Linear => kushare_i18n::t("gui.design.linear"),
            Design::Adwaita => kushare_i18n::t("gui.design.adwaita"),
            Design::Fluent => kushare_i18n::t("gui.design.fluent"),
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Design::Expressive => kushare_i18n::t("gui.design.expressive_detail"),
            Design::Linear => kushare_i18n::t("gui.design.linear_detail"),
            Design::Adwaita => kushare_i18n::t("gui.design.adwaita_detail"),
            Design::Fluent => kushare_i18n::t("gui.design.fluent_detail"),
        }
    }

    /// Color de acento propio del sistema de diseño.
    pub fn native_accent(self) -> Color {
        match self {
            Design::Expressive => KUSHARE_ACCENT,
            Design::Linear => rgb(0x5E6AD2),
            Design::Adwaita => rgb(0x3584E4),
            Design::Fluent => rgb(0x0F6CBD),
        }
    }

    /// Familias de letra preferidas (la primera instalada); vacío = la de
    /// siempre.
    fn fonts(self) -> &'static [&'static str] {
        match self {
            Design::Expressive => &[],
            Design::Linear => &["Inter", "Inter Variable"],
            Design::Adwaita => &["Adwaita Sans", "Cantarell"],
            Design::Fluent => &["Segoe UI Variable Text", "Segoe UI", "Selawik", "Noto Sans"],
        }
    }

    /// Radio de los botones.
    fn button_radius(self) -> f32 {
        match self {
            Design::Expressive => 999.0,
            Design::Linear => 6.0,
            Design::Adwaita => 9.0,
            Design::Fluent => 4.0,
        }
    }

    /// Radio máximo de tarjetas y elementos grandes.
    fn card_radius(self) -> f32 {
        match self {
            Design::Expressive => f32::MAX,
            Design::Linear | Design::Fluent => 8.0,
            Design::Adwaita => 12.0,
        }
    }
}

/// De dónde sale el color de acento.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Accent {
    /// El propio del estilo.
    #[default]
    Native,
    /// Siempre el violeta de kushare.
    Kushare,
    /// El del escritorio (portal `org.freedesktop.appearance`).
    System,
}

impl Accent {
    pub const ALL: [Accent; 3] = [Accent::Native, Accent::Kushare, Accent::System];

    pub fn label(self) -> &'static str {
        match self {
            Accent::Native => kushare_i18n::t("gui.accent.native"),
            Accent::Kushare => kushare_i18n::t("gui.accent.kushare"),
            Accent::System => kushare_i18n::t("gui.accent.system"),
        }
    }
}

/// Violeta de kushare (primario del esquema Expressive).
pub const KUSHARE_ACCENT: Color = rgb(0x9D06D8);

static DESIGN: AtomicU8 = AtomicU8::new(0);

/// Fija el estilo activo (formas, botones y letra).
pub fn set_design(design: Design) {
    let previous = DESIGN.swap(design as u8, Ordering::Relaxed);
    if previous != design as u8 || !FONT_SET.load(Ordering::Relaxed) {
        apply_font(design);
    }
}

pub fn design() -> Design {
    match DESIGN.load(Ordering::Relaxed) {
        1 => Design::Linear,
        2 => Design::Adwaita,
        3 => Design::Fluent,
        _ => Design::Expressive,
    }
}

static FONT_SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Cambia en caliente la familia «sans-serif» del sistema de letras de
/// iced: todo el texto de la GUI la usa (`Font::DEFAULT` y las negritas).
/// Subir la versión del sistema de letras hace que los párrafos ya
/// maquetados se rehagan.
fn apply_font(design: Design) {
    use iced::advanced::graphics::text::font_system;
    use std::sync::OnceLock;
    // La familia que traía iced, para volver a ella con Expressive.
    static ORIGINAL: OnceLock<String> = OnceLock::new();
    let Ok(mut fs) = font_system().write() else {
        return;
    };
    let original = ORIGINAL
        .get_or_init(|| {
            let db = fs.raw().db();
            db.family_name(&iced::advanced::graphics::text::cosmic_text::fontdb::Family::SansSerif)
                .to_string()
        })
        .clone();
    let wanted = {
        let db = fs.raw().db();
        design
            .fonts()
            .iter()
            .find(|name| {
                db.faces()
                    .any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
            })
            .map(|n| n.to_string())
            .unwrap_or(original)
    };
    // `db_mut` vacía la caché de coincidencias de cosmic-text.
    fs.raw().db_mut().set_sans_serif_family(wanted);
    // Fuente vacía: no añade nada, pero sube la versión.
    fs.load_font(std::borrow::Cow::Owned(Vec::new()));
    FONT_SET.store(true, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
    Oled,
}

/// Roles de color (como los de Material 3).
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub surface: Color,
    pub container_low: Color,
    pub container: Color,
    pub container_high: Color,
    pub container_highest: Color,
    pub on_surface: Color,
    pub on_surface_variant: Color,
    pub outline: Color,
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
    pub error: Color,
}

const fn rgb(hex: u32) -> Color {
    Color::from_rgb8(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
    )
}

// Esquema de colores de kushare (ver README del orquestador, "Esquema de
// colores"): primario violeta #9d06d8 y acento rosa en el terciario. Los
// roles que la tabla no fija (escalera de contenedores, "on" de secundario
// y terciario, contorno) son los tonos M3 de la misma paleta. Debe
// coincidir con `ui/Theme.kt` de kushare-android.
const LIGHT: Colors = Colors {
    surface: rgb(0xFFF7FE),
    container_low: rgb(0xFBF0FB),
    container: rgb(0xF5EAF5),
    container_high: rgb(0xF0E3F0),
    container_highest: rgb(0xEBDCEB),
    on_surface: rgb(0x1E1A1F),
    on_surface_variant: rgb(0x4C444F),
    outline: rgb(0x7E7480),
    primary: rgb(0x9D06D8),
    on_primary: rgb(0xFFFFFF),
    primary_container: rgb(0xF5D9FF),
    on_primary_container: rgb(0x320046),
    secondary: rgb(0x714D7A),
    on_secondary: rgb(0xFFFFFF),
    secondary_container: rgb(0xF9D8FF),
    on_secondary_container: rgb(0x2A0A33),
    tertiary: rgb(0x854A63),
    on_tertiary: rgb(0xFFFFFF),
    tertiary_container: rgb(0xFFD9E5),
    on_tertiary_container: rgb(0x360620),
    error: rgb(0xBA1A1A),
};

const DARK: Colors = Colors {
    surface: rgb(0x151217),
    container_low: rgb(0x1E1A1F),
    container: rgb(0x231F24),
    container_high: rgb(0x2D292F),
    container_highest: rgb(0x38333A),
    on_surface: rgb(0xE8E0E8),
    on_surface_variant: rgb(0xCDC3CE),
    outline: rgb(0x968E98),
    primary: rgb(0xE4B5FF),
    on_primary: rgb(0x540078),
    primary_container: rgb(0x7800AA),
    on_primary_container: rgb(0xF5D9FF),
    secondary: rgb(0xDFBCE6),
    on_secondary: rgb(0x402849),
    secondary_container: rgb(0x583E61),
    on_secondary_container: rgb(0xF9D8FF),
    tertiary: rgb(0xF9B1CD),
    on_tertiary: rgb(0x501D35),
    tertiary_container: rgb(0x6A334B),
    on_tertiary_container: rgb(0xFFD9E5),
    error: rgb(0xFFB4AB),
};

/// OLED: superficie negro puro y contenedores en una escalera de casi-negros
/// alrededor del "surface variant" #121013 del esquema (igual que Android).
const OLED: Colors = Colors {
    surface: Color::BLACK,
    container_low: rgb(0x0A090B),
    container: rgb(0x0F0D10),
    container_high: rgb(0x151316),
    container_highest: rgb(0x1C191D),
    ..DARK
};

/// Superficies y textos neutros de un estilo (sin acento).
struct Neutrals {
    surface: Color,
    container_low: Color,
    container: Color,
    container_high: Color,
    container_highest: Color,
    on_surface: Color,
    on_surface_variant: Color,
    outline: Color,
    error: Color,
}

impl Neutrals {
    const fn new(
        surfaces: [u32; 5],
        on_surface: u32,
        on_surface_variant: u32,
        outline: u32,
        error: u32,
    ) -> Self {
        Self {
            surface: rgb(surfaces[0]),
            container_low: rgb(surfaces[1]),
            container: rgb(surfaces[2]),
            container_high: rgb(surfaces[3]),
            container_highest: rgb(surfaces[4]),
            on_surface: rgb(on_surface),
            on_surface_variant: rgb(on_surface_variant),
            outline: rgb(outline),
            error: rgb(error),
        }
    }
}

// Superficie, contenedor bajo (menú), contenedor (tarjetas), alto, más alto.
// Linear/Raycast: casi blanco o casi negro, grises muy juntos.
const LINEAR_LIGHT: Neutrals = Neutrals::new(
    [0xFDFDFD, 0xF5F5F6, 0xFFFFFF, 0xF0F0F2, 0xE6E7EA],
    0x1B1C1F,
    0x5F636B,
    0x8A8F98,
    0xC8323A,
);
const LINEAR_DARK: Neutrals = Neutrals::new(
    [0x08090A, 0x0E0F10, 0x131416, 0x1B1C1F, 0x26272B],
    0xF7F8F8,
    0x9A9FA8,
    0x62666D,
    0xFF7A80,
);
// Libadwaita 1.6+: ventana #FAFAFB, barra lateral, tarjetas blancas.
const ADWAITA_LIGHT: Neutrals = Neutrals::new(
    [0xFAFAFB, 0xEBEBED, 0xFFFFFF, 0xF2F2F4, 0xE1E1E4],
    0x2E2E33,
    0x5E5E64,
    0x8E8E93,
    0xC01C28,
);
const ADWAITA_DARK: Neutrals = Neutrals::new(
    [0x222226, 0x2E2E32, 0x343438, 0x3D3D41, 0x48484C],
    0xFFFFFF,
    0xC4C4C8,
    0x8E8E93,
    0xFF938C,
);
// Fluent 2: fondo tipo Mica, tarjetas blancas / #2B2B2B, trazos grises.
const FLUENT_LIGHT: Neutrals = Neutrals::new(
    [0xF3F3F3, 0xEBEBEB, 0xFFFFFF, 0xF7F7F7, 0xE6E6E6],
    0x242424,
    0x5C5C5C,
    0x757575,
    0xC50F1F,
);
const FLUENT_DARK: Neutrals = Neutrals::new(
    [0x1F1F1F, 0x272727, 0x2B2B2B, 0x333333, 0x3D3D3D],
    0xFFFFFF,
    0xC8C8C8,
    0x8A8A8A,
    0xDC626D,
);

/// OLED de los estilos neutros: negro puro y una escalera de casi-negros.
fn oled(n: Neutrals) -> Neutrals {
    Neutrals {
        surface: Color::BLACK,
        container_low: rgb(0x0A0A0A),
        container: rgb(0x111111),
        container_high: rgb(0x181818),
        container_highest: rgb(0x222222),
        ..n
    }
}

/// Colores de un estilo y una apariencia. `accent`: `None` = el nativo
/// del estilo.
pub fn colors(design: Design, appearance: Appearance, accent: Option<Color>) -> Colors {
    let accent = accent.unwrap_or(design.native_accent());
    let dark = appearance != Appearance::Light;
    let neutrals = match (design, dark) {
        (Design::Expressive, _) => {
            let base = match appearance {
                Appearance::Light => LIGHT,
                Appearance::Dark => DARK,
                Appearance::Oled => OLED,
            };
            // Con el violeta, las tablas de siempre (iguales a Android).
            if accent == KUSHARE_ACCENT {
                return base;
            }
            return with_roles(base, accent, dark, false);
        }
        (Design::Linear, false) => LINEAR_LIGHT,
        (Design::Linear, true) => LINEAR_DARK,
        (Design::Adwaita, false) => ADWAITA_LIGHT,
        (Design::Adwaita, true) => ADWAITA_DARK,
        (Design::Fluent, false) => FLUENT_LIGHT,
        (Design::Fluent, true) => FLUENT_DARK,
    };
    let n = if appearance == Appearance::Oled {
        oled(neutrals)
    } else {
        neutrals
    };
    let tint = if dark { 0.14 } else { 0.08 };
    let base = Colors {
        surface: n.surface,
        container_low: n.container_low,
        container: n.container,
        container_high: n.container_high,
        container_highest: n.container_highest,
        on_surface: n.on_surface,
        on_surface_variant: n.on_surface_variant,
        outline: n.outline,
        error: n.error,
        ..DARK
    };
    let mut c = with_roles(base, accent, dark, true);
    // Las tarjetas de color tonal son de Material: aquí son neutras con un
    // tinte leve del acento, y el texto normal.
    c.primary_container = mix(c.container, c.primary, tint);
    c.on_primary_container = c.on_surface;
    c.tertiary_container = mix(c.container, c.tertiary, tint * 0.75);
    c.on_tertiary_container = c.on_surface;
    c
}

/// Tamaño de un titular: Material Expressive los quiere enormes; los demás
/// estilos, en su escala (unos dos tercios).
pub fn display(px: f32) -> f32 {
    if design() == Design::Expressive {
        px
    } else {
        (px * 0.66).round().max(16.0)
    }
}

/// Letra de los titulares: ExtraBold en Expressive, Bold en los demás.
pub fn heavy() -> iced::Font {
    iced::Font {
        weight: if design() == Design::Expressive {
            iced::font::Weight::ExtraBold
        } else {
            iced::font::Weight::Bold
        },
        ..iced::Font::DEFAULT
    }
}

/// Rellena los roles de acento; `neutral_secondary`: el secundario es gris
/// (botones normales y elemento elegido del menú), como en GNOME o Fluent.
fn with_roles(base: Colors, accent: Color, dark: bool, neutral_secondary: bool) -> Colors {
    let r = accent::roles(
        accent,
        dark,
        &[
            base.surface,
            base.container_low,
            base.container,
            base.container_high,
        ],
    );
    let mut c = Colors {
        primary: r.primary,
        on_primary: r.on_primary,
        primary_container: r.primary_container,
        on_primary_container: r.on_primary_container,
        secondary: r.secondary,
        on_secondary: r.on_secondary,
        secondary_container: r.secondary_container,
        on_secondary_container: r.on_secondary_container,
        tertiary: r.tertiary,
        on_tertiary: r.on_tertiary,
        tertiary_container: r.tertiary_container,
        on_tertiary_container: r.on_tertiary_container,
        ..base
    };
    if neutral_secondary {
        c.secondary = base.on_surface_variant;
        c.on_secondary = base.surface;
        c.secondary_container = base.container_highest;
        c.on_secondary_container = base.on_surface;
    }
    c
}

pub fn iced_theme(c: Colors) -> Theme {
    Theme::custom(
        "kushare",
        iced::theme::Palette {
            background: c.surface,
            text: c.on_surface,
            primary: c.primary,
            success: c.tertiary,
            warning: c.tertiary,
            danger: c.error,
        },
    )
}

// --- Formas ---------------------------------------------------------------

fn radius(tl: f32, tr: f32, br: f32, bl: f32) -> Radius {
    Radius {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    }
}

/// Formas por rol, como en la app Android.
#[derive(Debug, Clone, Copy)]
pub enum Shape {
    /// Héroe de estado: casi píldora con una esquina recogida.
    Hero,
    /// Acción principal: esquinas grandes en una diagonal.
    ActionLeading,
    /// Acción secundaria: la diagonal opuesta.
    ActionTrailing,
    /// Fila ancha con una esquina más recta.
    Wide,
    /// Tarjeta de lista.
    List,
    /// Diálogo.
    Dialog,
}

impl Shape {
    pub fn radius(self) -> Radius {
        let d = design();
        if d != Design::Expressive {
            let big = match d {
                Design::Adwaita => 15.0,
                Design::Linear => 12.0,
                _ => 8.0,
            };
            let r = match self {
                Shape::Hero | Shape::Dialog => big,
                _ => d.card_radius(),
            };
            return radius(r, r, r, r);
        }
        match self {
            Shape::Hero => radius(48.0, 48.0, 48.0, 18.0),
            Shape::ActionLeading => radius(40.0, 14.0, 40.0, 14.0),
            Shape::ActionTrailing => radius(14.0, 40.0, 14.0, 40.0),
            Shape::Wide => radius(18.0, 40.0, 40.0, 40.0),
            Shape::List => radius(26.0, 26.0, 26.0, 26.0),
            Shape::Dialog => radius(40.0, 40.0, 40.0, 14.0),
        }
    }
}

/// Radios (tarjeta, botón) para dibujar la muestra de un estilo en los
/// selectores, sea cual sea el estilo activo.
pub fn sample_radii(design: Design) -> (f32, f32) {
    match design {
        Design::Expressive => (10.0, 999.0),
        d => (
            d.card_radius().min(8.0) / 2.0 + 2.0,
            d.button_radius().min(999.0),
        ),
    }
}

/// Radio fijo de una vista (miniaturas, burbujas…) llevado a la escala del
/// estilo: Expressive lo deja igual; los demás no pasan de su radio de
/// tarjeta.
pub fn corner(px: f32) -> f32 {
    px.min(design().card_radius())
}

/// Borde de 1 px de las tarjetas en los estilos que lo llevan (todos menos
/// Expressive): el fondo de la tarjeta un poco hacia su texto, así sirve
/// también para tarjetas de color.
fn card_border(bg: Color, fg: Color, r: Radius) -> Border {
    if design() == Design::Expressive {
        Border {
            radius: r,
            ..Border::default()
        }
    } else {
        Border {
            color: mix(bg, fg, 0.09),
            width: 1.0,
            radius: r,
        }
    }
}

/// Sombra suave de las tarjetas de Adwaita y Fluent.
fn card_shadow() -> Shadow {
    match design() {
        Design::Adwaita | Design::Fluent => Shadow {
            color: Color {
                a: 0.08,
                ..Color::BLACK
            },
            offset: Vector::new(0.0, 1.0),
            blur_radius: 3.0,
        },
        _ => Shadow::default(),
    }
}

pub fn card(bg: Color, fg: Color, shape: Shape) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        text_color: Some(fg),
        background: Some(Background::Color(bg)),
        border: card_border(bg, fg, shape.radius()),
        shadow: card_shadow(),
        ..container::Style::default()
    }
}

pub fn surface(c: Colors) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        text_color: Some(c.on_surface),
        background: Some(Background::Color(c.surface)),
        ..container::Style::default()
    }
}

/// Velo oscuro detrás de un diálogo.
pub fn scrim(_: &Theme) -> container::Style {
    scrim_with(0.55)
}

/// Velo con la opacidad dada (más claro para dejar ver una vista previa).
pub fn scrim_with(alpha: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color {
            a: alpha,
            ..Color::BLACK
        })),
        ..container::Style::default()
    }
}

// --- Botones ---------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub enum ButtonKind {
    Filled,
    Tonal,
    Outlined,
    Text,
    /// Elemento del riel de navegación (seleccionado o no).
    Nav(bool),
    /// Segmento de un grupo de botones conectados.
    Segment {
        selected: bool,
        first: bool,
        last: bool,
    },
    /// Superficie pulsable (tarjetas de acción): solo cambia el realce.
    Card {
        bg: Color,
        fg: Color,
        shape: Shape,
    },
}

/// Color con opacidad (capas translúcidas de Adwaita/Fluent: valen sobre
/// cualquier fondo).
fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn button(c: Colors, kind: ButtonKind) -> impl Fn(&Theme, w_button::Status) -> w_button::Style {
    move |_, status| match design() {
        Design::Expressive => expressive_button(c, kind, status),
        d => flat_button(d, c, kind, status),
    }
}

/// Botones "expresivos": la forma se estrecha al pulsar (de píldora a
/// esquinas de 12 px) y el color se realza al pasar el ratón.
fn expressive_button(c: Colors, kind: ButtonKind, status: w_button::Status) -> w_button::Style {
    {
        let hovered = matches!(status, w_button::Status::Hovered);
        let pressed = matches!(status, w_button::Status::Pressed);
        let disabled = matches!(status, w_button::Status::Disabled);
        let pill = if pressed {
            radius(12.0, 12.0, 12.0, 12.0)
        } else {
            radius(999.0, 999.0, 999.0, 999.0)
        };
        let (bg, fg, border_color, border_width, r) = match kind {
            ButtonKind::Filled => (Some(c.primary), c.on_primary, Color::TRANSPARENT, 0.0, pill),
            ButtonKind::Tonal => (
                Some(c.secondary_container),
                c.on_secondary_container,
                Color::TRANSPARENT,
                0.0,
                pill,
            ),
            ButtonKind::Outlined => (None, c.primary, c.outline, 1.0, pill),
            ButtonKind::Text => (None, c.primary, Color::TRANSPARENT, 0.0, pill),
            ButtonKind::Nav(selected) => (
                selected.then_some(c.secondary_container),
                if selected {
                    c.on_secondary_container
                } else {
                    c.on_surface_variant
                },
                Color::TRANSPARENT,
                0.0,
                if pressed {
                    radius(14.0, 14.0, 14.0, 14.0)
                } else {
                    radius(999.0, 999.0, 999.0, 999.0)
                },
            ),
            ButtonKind::Segment {
                selected,
                first,
                last,
            } => {
                // Conectados: extremos redondeados por fuera; el elegido es una píldora.
                let outer = 999.0;
                let inner = if pressed { 6.0 } else { 10.0 };
                let r = if selected {
                    radius(outer, outer, outer, outer)
                } else {
                    radius(
                        if first { outer } else { inner },
                        if last { outer } else { inner },
                        if last { outer } else { inner },
                        if first { outer } else { inner },
                    )
                };
                (
                    Some(if selected {
                        c.primary
                    } else {
                        c.container_highest
                    }),
                    if selected { c.on_primary } else { c.on_surface },
                    Color::TRANSPARENT,
                    0.0,
                    r,
                )
            }
            ButtonKind::Card { bg, fg, shape } => {
                (Some(bg), fg, Color::TRANSPARENT, 0.0, shape.radius())
            }
        };
        let bg = bg.map(|bg| {
            if disabled {
                Color { a: 0.38, ..bg }
            } else if pressed {
                mix(bg, fg, 0.16)
            } else if hovered {
                mix(bg, fg, 0.08)
            } else {
                bg
            }
        });
        let shadow = match (kind, hovered && !disabled) {
            (ButtonKind::Card { .. } | ButtonKind::Filled, true) => Shadow {
                color: Color {
                    a: 0.25,
                    ..Color::BLACK
                },
                offset: Vector::new(0.0, 4.0),
                blur_radius: 14.0,
            },
            _ => Shadow::default(),
        };
        w_button::Style {
            background: bg.map(Background::Color),
            text_color: if disabled {
                Color { a: 0.38, ..fg }
            } else {
                fg
            },
            border: Border {
                color: border_color,
                width: border_width,
                radius: r,
            },
            shadow,
            snap: true,
        }
    }
}

/// Botones de Linear, Adwaita y Fluent: radio fijo y pequeño, sin cambio de
/// forma al pulsar, sin sombras; capas translúcidas para los normales.
fn flat_button(
    d: Design,
    c: Colors,
    kind: ButtonKind,
    status: w_button::Status,
) -> w_button::Style {
    let hovered = matches!(status, w_button::Status::Hovered);
    let pressed = matches!(status, w_button::Status::Pressed);
    let disabled = matches!(status, w_button::Status::Disabled);
    let br = d.button_radius();
    let round = radius(br, br, br, br);
    let line = |bg: Color| mix(bg, c.on_surface, 0.16);
    // (fondo, texto, borde, radio)
    let (bg, fg, border, r): (Option<Color>, Color, Option<Color>, Radius) = match kind {
        ButtonKind::Filled => (
            Some(c.primary),
            c.on_primary,
            None,
            // Adwaita: las acciones principales grandes son «pill».
            if d == Design::Adwaita {
                radius(999.0, 999.0, 999.0, 999.0)
            } else {
                round
            },
        ),
        ButtonKind::Tonal => match d {
            Design::Adwaita => (Some(alpha(c.on_surface, 0.10)), c.on_surface, None, round),
            Design::Linear => (
                Some(c.container_high),
                c.on_surface,
                Some(line(c.container_high)),
                round,
            ),
            _ => (
                Some(c.container),
                c.on_surface,
                Some(line(c.container)),
                round,
            ),
        },
        ButtonKind::Outlined => match d {
            Design::Adwaita => (Some(alpha(c.on_surface, 0.10)), c.on_surface, None, round),
            _ => (None, c.on_surface, Some(line(c.surface)), round),
        },
        ButtonKind::Text => (None, c.primary, None, round),
        ButtonKind::Nav(selected) => {
            let nr = if d == Design::Fluent { 4.0 } else { 6.0 };
            (
                selected.then_some(if d == Design::Adwaita {
                    alpha(c.on_surface, 0.10)
                } else {
                    c.secondary_container
                }),
                if selected {
                    c.on_surface
                } else {
                    c.on_surface_variant
                },
                None,
                radius(nr, nr, nr, nr),
            )
        }
        ButtonKind::Segment {
            selected,
            first,
            last,
        } => {
            // Botones unidos («linked»): redondeados solo por fuera.
            let inner = if d == Design::Adwaita { 2.0 } else { br / 2.0 };
            let r = radius(
                if first { br } else { inner },
                if last { br } else { inner },
                if last { br } else { inner },
                if first { br } else { inner },
            );
            if selected {
                (Some(c.primary), c.on_primary, None, r)
            } else {
                (Some(c.container_highest), c.on_surface, None, r)
            }
        }
        ButtonKind::Card { bg, fg, shape } => {
            let r = shape.radius();
            return w_button::Style {
                background: Some(Background::Color(if disabled {
                    alpha(bg, 0.38)
                } else if pressed {
                    mix(bg, fg, 0.08)
                } else if hovered {
                    mix(bg, fg, 0.04)
                } else {
                    bg
                })),
                text_color: if disabled { alpha(fg, 0.38) } else { fg },
                border: card_border(bg, fg, r),
                shadow: card_shadow(),
                snap: true,
            };
        }
    };
    // Realce: las capas translúcidas suben de opacidad; los opacos se
    // mezclan con su texto; sin fondo aparece una capa del texto.
    let bg = match bg {
        _ if disabled => bg.map(|b| alpha(b, b.a * 0.38)),
        Some(b) if b.a < 1.0 => Some(alpha(
            b,
            b.a + if pressed {
                0.10
            } else if hovered {
                0.05
            } else {
                0.0
            },
        )),
        Some(b) if pressed => Some(mix(b, fg, 0.14)),
        Some(b) if hovered => Some(mix(b, fg, 0.07)),
        Some(b) => Some(b),
        None if pressed => Some(alpha(fg, 0.12)),
        None if hovered => Some(alpha(fg, 0.07)),
        None => None,
    };
    w_button::Style {
        background: bg.map(Background::Color),
        text_color: if disabled { alpha(fg, 0.38) } else { fg },
        border: Border {
            color: border.unwrap_or(Color::TRANSPARENT),
            width: if border.is_some() { 1.0 } else { 0.0 },
            radius: r,
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// Mezcla `b` sobre `a` con opacidad `t` (capa de estado de Material).
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a,
    }
}

pub fn toggler(c: Colors) -> impl Fn(&Theme, w_toggler::Status) -> w_toggler::Style {
    move |_, status| {
        let on = matches!(
            status,
            w_toggler::Status::Active { is_toggled: true }
                | w_toggler::Status::Hovered { is_toggled: true }
        );
        let d = design();
        // Expressive y Fluent: interruptor con contorno apagado. Adwaita y
        // Linear: carril gris lleno y bola blanca.
        let outlined = matches!(d, Design::Expressive | Design::Fluent);
        let knob = match d {
            Design::Adwaita | Design::Linear => Color::WHITE,
            _ if on => c.on_primary,
            _ => c.outline,
        };
        w_toggler::Style {
            background: Background::Color(if on {
                c.primary
            } else if outlined {
                c.container_highest
            } else {
                mix(c.container_highest, c.on_surface, 0.12)
            }),
            background_border_width: if on || !outlined {
                0.0
            } else if d == Design::Fluent {
                1.0
            } else {
                2.0
            },
            background_border_color: c.outline,
            foreground: Background::Color(knob),
            foreground_border_width: 0.0,
            foreground_border_color: Color::TRANSPARENT,
            text_color: Some(c.on_surface),
            border_radius: None,
            padding_ratio: if outlined { 0.15 } else { 0.1 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accent::contrast;

    /// Acentos de muestra: los nativos, el violeta y los de GNOME (azul,
    /// verde azulado, verde, amarillo, naranja, rojo, rosa, morado, gris).
    const SAMPLES: [u32; 9] = [
        0x3584E4, 0x2190A4, 0x3A944A, 0xC88800, 0xED5B00, 0xE62D42, 0xD56199, 0x9141AC, 0x6F8396,
    ];

    #[test]
    fn every_style_is_readable() {
        let mut accents: Vec<Option<Color>> = vec![None, Some(KUSHARE_ACCENT)];
        accents.extend(SAMPLES.iter().map(|h| Some(rgb(*h))));
        for design in Design::ALL {
            for appearance in [Appearance::Light, Appearance::Dark, Appearance::Oled] {
                for accent in &accents {
                    let c = colors(design, appearance, *accent);
                    let what = format!("{design:?} {appearance:?} {accent:?}");
                    for bg in [c.surface, c.container_low, c.container, c.container_high] {
                        assert!(contrast(c.on_surface, bg) >= 4.5, "texto: {what}");
                        assert!(
                            contrast(c.on_surface_variant, bg) >= 3.0,
                            "texto tenue: {what}"
                        );
                    }
                    assert!(
                        contrast(c.on_surface, c.container_highest) >= 4.5,
                        "segmento: {what}"
                    );
                    assert!(contrast(c.on_primary, c.primary) >= 4.5, "botón: {what}");
                    assert!(
                        contrast(c.on_primary_container, c.primary_container) >= 4.5,
                        "contenedor primario: {what}"
                    );
                    assert!(
                        contrast(c.on_secondary_container, c.secondary_container) >= 4.5,
                        "menú: {what}"
                    );
                    assert!(
                        contrast(c.on_tertiary_container, c.tertiary_container) >= 4.5,
                        "aviso: {what}"
                    );
                    // El acento sirve como texto (botones de texto, logo) si es propio.
                    if design != Design::Expressive || accent.is_some_and(|a| a != KUSHARE_ACCENT) {
                        assert!(
                            contrast(c.primary, c.surface) >= 4.5,
                            "acento como texto: {what}"
                        );
                    }
                }
            }
        }
    }
}
