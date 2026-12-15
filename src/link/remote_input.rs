//! El teléfono como touchpad y teclado del PC (`PointerInput`/`KeyInput`).
//!
//! Según el escritorio:
//! - **GNOME**: la API `org.gnome.Mutter.RemoteDesktop` (la de
//!   gnome-remote-desktop), sin permisos especiales ni diálogo.
//! - **Resto** (Hyprland, sway, niri, KDE…): ratón y teclas especiales con un
//!   dispositivo `/dev/uinput` (vale en cualquier compositor) y el texto con
//!   el teclado virtual de Wayland (`zwp_virtual_keyboard_v1`) con un keymap
//!   propio, como `wtype`: así salen «ñ», acentos y emojis sea cual sea la
//!   distribución de teclado. Sin teclado virtual, se pega con el
//!   portapapeles (Ctrl+V).
//!
//! Todo corre en un hilo propio: los dispositivos se crean al primer uso.
//! Solo lo usan dispositivos vinculados, y se puede apagar con el ajuste
//! `remote-input`.

use evdev::{AttributeSet, EventType, InputEvent, KeyCode, RelativeAxisCode};
use kushare_link::pb;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Lo que llega del teléfono.
pub enum Command {
    Pointer(pb::PointerInput),
    Key(pb::KeyInput),
}

pub struct RemoteInput {
    tx: mpsc::UnboundedSender<Command>,
}

impl RemoteInput {
    pub fn start(clipboard: Arc<super::clipboard::Clipboard>) -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("kushare-input".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        tracing::warn!(%err, "sin hilo de control remoto");
                        return;
                    }
                };
                rt.block_on(worker(rx, clipboard));
            })
            .ok();
        Arc::new(Self { tx })
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }
}

async fn worker(
    mut rx: mpsc::UnboundedReceiver<Command>,
    clipboard: Arc<super::clipboard::Clipboard>,
) {
    let mut backend: Option<Backend> = None;
    let mut failed_at: Option<std::time::Instant> = None;
    while let Some(cmd) = rx.recv().await {
        if backend.is_none() {
            // Si falló hace poco, no se reintenta en cada movimiento.
            if failed_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(10)) {
                continue;
            }
            match Backend::open(clipboard.clone()).await {
                Ok(b) => {
                    tracing::info!(backend = b.name(), "control remoto listo");
                    backend = Some(b);
                }
                Err(err) => {
                    tracing::warn!(%err, "no se puede simular ratón/teclado");
                    failed_at = Some(std::time::Instant::now());
                    continue;
                }
            }
        }
        let Some(b) = backend.as_mut() else { continue };
        let result = match cmd {
            Command::Pointer(p) => b.pointer(&p).await,
            Command::Key(k) => b.key(&k).await,
        };
        if let Err(err) = result {
            tracing::info!(%err, "control remoto: se vuelve a abrir");
            backend = None;
        }
    }
}

/// Botones del protocolo → códigos evdev.
const BUTTONS: [(u32, KeyCode); 3] = [
    (1, KeyCode::BTN_LEFT),
    (2, KeyCode::BTN_RIGHT),
    (4, KeyCode::BTN_MIDDLE),
];

/// Movimiento con decimales: se acumula el resto para no perder precisión.
#[derive(Default)]
struct Accum {
    x: f32,
    y: f32,
    wheel_x: f32,
    wheel_y: f32,
}

impl Accum {
    fn take(value: &mut f32, add: f32) -> i32 {
        *value += add;
        let whole = value.trunc();
        *value -= whole;
        whole as i32
    }
}

enum Backend {
    Uinput {
        dev: evdev::uinput::VirtualDevice,
        keyboard: Option<VirtualKeyboard>,
        clipboard: Arc<super::clipboard::Clipboard>,
        acc: Accum,
    },
    Mutter {
        session: zbus::Proxy<'static>,
        acc: Accum,
    },
}

impl Backend {
    async fn open(clipboard: Arc<super::clipboard::Clipboard>) -> anyhow::Result<Self> {
        if is_gnome() {
            match mutter_session().await {
                Ok(session) => {
                    return Ok(Backend::Mutter {
                        session,
                        acc: Accum::default(),
                    });
                }
                Err(err) => tracing::info!(%err, "sin RemoteDesktop de Mutter; se usa uinput"),
            }
        }
        let dev = uinput_device()?;
        let keyboard = match VirtualKeyboard::connect() {
            Ok(k) => Some(k),
            Err(err) => {
                tracing::info!(%err, "sin teclado virtual de Wayland; el texto irá por el portapapeles");
                None
            }
        };
        Ok(Backend::Uinput {
            dev,
            keyboard,
            clipboard,
            acc: Accum::default(),
        })
    }

    fn name(&self) -> &'static str {
        match self {
            Backend::Uinput {
                keyboard: Some(_), ..
            } => "uinput + teclado virtual",
            Backend::Uinput { .. } => "uinput + portapapeles",
            Backend::Mutter { .. } => "Mutter RemoteDesktop",
        }
    }

    async fn pointer(&mut self, p: &pb::PointerInput) -> anyhow::Result<()> {
        match self {
            Backend::Uinput { dev, acc, .. } => {
                let mut events = Vec::new();
                let (dx, dy) = (Accum::take(&mut acc.x, p.dx), Accum::take(&mut acc.y, p.dy));
                if dx != 0 {
                    events.push(rel(RelativeAxisCode::REL_X, dx));
                }
                if dy != 0 {
                    events.push(rel(RelativeAxisCode::REL_Y, dy));
                }
                if p.scroll_y != 0.0 {
                    // Positivo = bajar (rueda hacia el usuario = negativo).
                    events.push(rel(
                        RelativeAxisCode::REL_WHEEL_HI_RES,
                        (-p.scroll_y * 120.0).round() as i32,
                    ));
                    let clicks = Accum::take(&mut acc.wheel_y, -p.scroll_y);
                    if clicks != 0 {
                        events.push(rel(RelativeAxisCode::REL_WHEEL, clicks));
                    }
                }
                if p.scroll_x != 0.0 {
                    events.push(rel(
                        RelativeAxisCode::REL_HWHEEL_HI_RES,
                        (p.scroll_x * 120.0).round() as i32,
                    ));
                    let clicks = Accum::take(&mut acc.wheel_x, p.scroll_x);
                    if clicks != 0 {
                        events.push(rel(RelativeAxisCode::REL_HWHEEL, clicks));
                    }
                }
                for (bit, code) in BUTTONS {
                    if p.press & bit != 0 {
                        events.push(key_event(code, 1));
                    }
                }
                if !events.is_empty() {
                    dev.emit(&events)?;
                }
                // Soltar en otro lote: un clic (pulsar y soltar a la vez) no
                // lo ven algunas aplicaciones si va en el mismo informe.
                let releases: Vec<InputEvent> = BUTTONS
                    .iter()
                    .filter(|(bit, _)| p.release & bit != 0)
                    .map(|(_, code)| key_event(*code, 0))
                    .collect();
                if !releases.is_empty() {
                    dev.emit(&releases)?;
                }
            }
            Backend::Mutter { session, acc } => {
                if p.dx != 0.0 || p.dy != 0.0 {
                    session
                        .call_method("NotifyPointerMotionRelative", &(p.dx as f64, p.dy as f64))
                        .await?;
                }
                if p.scroll_x != 0.0 || p.scroll_y != 0.0 {
                    // Suave (10 px por «clic»), con fin de gesto (flag 4 = finish).
                    session
                        .call_method(
                            "NotifyPointerAxis",
                            &(p.scroll_x as f64 * 10.0, p.scroll_y as f64 * 10.0, 4u32),
                        )
                        .await?;
                    let _ = acc;
                }
                for (bit, code) in BUTTONS {
                    if p.press & bit != 0 {
                        session
                            .call_method("NotifyPointerButton", &(code.0 as i32, true))
                            .await?;
                    }
                }
                for (bit, code) in BUTTONS {
                    if p.release & bit != 0 {
                        session
                            .call_method("NotifyPointerButton", &(code.0 as i32, false))
                            .await?;
                    }
                }
            }
        }
        Ok(())
    }

    async fn key(&mut self, k: &pb::KeyInput) -> anyhow::Result<()> {
        let mods: Vec<KeyCode> = k.modifiers.iter().filter_map(|m| modifier(m)).collect();
        if !k.key.is_empty() {
            let Some(code) = key_code(&k.key) else {
                tracing::debug!(key = %k.key, "tecla desconocida");
                return Ok(());
            };
            let mut seq: Vec<(KeyCode, i32)> = mods.iter().map(|m| (*m, 1)).collect();
            seq.push((code, 1));
            seq.push((code, 0));
            seq.extend(mods.iter().rev().map(|m| (*m, 0)));
            self.keycodes(&seq).await?;
        }
        if !k.text.is_empty() {
            self.text(&k.text).await?;
        }
        Ok(())
    }

    async fn keycodes(&mut self, seq: &[(KeyCode, i32)]) -> anyhow::Result<()> {
        match self {
            Backend::Uinput { dev, .. } => {
                for (code, value) in seq {
                    dev.emit(&[key_event(*code, *value)])?;
                }
            }
            Backend::Mutter { session, .. } => {
                for (code, value) in seq {
                    session
                        .call_method("NotifyKeyboardKeycode", &(code.0 as u32, *value != 0))
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn text(&mut self, text: &str) -> anyhow::Result<()> {
        match self {
            Backend::Mutter { session, .. } => {
                for c in text.chars() {
                    let sym = keysym(c);
                    session
                        .call_method("NotifyKeyboardKeysym", &(sym, true))
                        .await?;
                    session
                        .call_method("NotifyKeyboardKeysym", &(sym, false))
                        .await?;
                }
            }
            Backend::Uinput {
                keyboard: Some(kb), ..
            } => kb.type_text(text)?,
            Backend::Uinput { clipboard, .. } => {
                clipboard.copy_text(text)?;
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                self.keycodes(&[
                    (KeyCode::KEY_LEFTCTRL, 1),
                    (KeyCode::KEY_V, 1),
                    (KeyCode::KEY_V, 0),
                    (KeyCode::KEY_LEFTCTRL, 0),
                ])
                .await?;
            }
        }
        Ok(())
    }
}

fn rel(code: RelativeAxisCode, value: i32) -> InputEvent {
    InputEvent::new(EventType::RELATIVE.0, code.0, value)
}

fn key_event(code: KeyCode, value: i32) -> InputEvent {
    InputEvent::new(EventType::KEY.0, code.0, value)
}

fn is_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|d| d.eq_ignore_ascii_case("GNOME"))
}

/// Sesión de RemoteDesktop de Mutter (sin captura de pantalla: basta para
/// ratón relativo y teclado).
async fn mutter_session() -> anyhow::Result<zbus::Proxy<'static>> {
    let conn = zbus::Connection::session().await?;
    let rd = zbus::Proxy::new(
        &conn,
        "org.gnome.Mutter.RemoteDesktop",
        "/org/gnome/Mutter/RemoteDesktop",
        "org.gnome.Mutter.RemoteDesktop",
    )
    .await?;
    let path: zbus::zvariant::OwnedObjectPath = rd.call("CreateSession", &()).await?;
    let session = zbus::Proxy::new(
        &conn,
        "org.gnome.Mutter.RemoteDesktop",
        path,
        "org.gnome.Mutter.RemoteDesktop.Session",
    )
    .await?;
    session.call_method("Start", &()).await?;
    Ok(session)
}

/// Ratón + teclado virtuales en `/dev/uinput`.
fn uinput_device() -> anyhow::Result<evdev::uinput::VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for (_, code) in BUTTONS {
        keys.insert(code);
    }
    for code in ALL_KEYS.iter() {
        keys.insert(*code);
    }
    let mut axes = AttributeSet::<RelativeAxisCode>::new();
    for a in [
        RelativeAxisCode::REL_X,
        RelativeAxisCode::REL_Y,
        RelativeAxisCode::REL_WHEEL,
        RelativeAxisCode::REL_HWHEEL,
        RelativeAxisCode::REL_WHEEL_HI_RES,
        RelativeAxisCode::REL_HWHEEL_HI_RES,
    ] {
        axes.insert(a);
    }
    let dev = evdev::uinput::VirtualDevice::builder()
        .map_err(|e| anyhow::anyhow!("no se puede abrir /dev/uinput ({e}); ver «kushare doctor»"))?
        .name("kushare (teléfono)")
        .with_keys(&keys)?
        .with_relative_axes(&axes)?
        .build()?;
    Ok(dev)
}

/// Comprobación para `kushare doctor`: ¿se puede escribir en /dev/uinput?
pub fn uinput_usable() -> Result<(), String> {
    std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn modifier(name: &str) -> Option<KeyCode> {
    Some(match name {
        "ctrl" => KeyCode::KEY_LEFTCTRL,
        "alt" => KeyCode::KEY_LEFTALT,
        "shift" => KeyCode::KEY_LEFTSHIFT,
        "super" => KeyCode::KEY_LEFTMETA,
        "altgr" => KeyCode::KEY_RIGHTALT,
        _ => return None,
    })
}

const LETTERS: [KeyCode; 26] = [
    KeyCode::KEY_A,
    KeyCode::KEY_B,
    KeyCode::KEY_C,
    KeyCode::KEY_D,
    KeyCode::KEY_E,
    KeyCode::KEY_F,
    KeyCode::KEY_G,
    KeyCode::KEY_H,
    KeyCode::KEY_I,
    KeyCode::KEY_J,
    KeyCode::KEY_K,
    KeyCode::KEY_L,
    KeyCode::KEY_M,
    KeyCode::KEY_N,
    KeyCode::KEY_O,
    KeyCode::KEY_P,
    KeyCode::KEY_Q,
    KeyCode::KEY_R,
    KeyCode::KEY_S,
    KeyCode::KEY_T,
    KeyCode::KEY_U,
    KeyCode::KEY_V,
    KeyCode::KEY_W,
    KeyCode::KEY_X,
    KeyCode::KEY_Y,
    KeyCode::KEY_Z,
];

const DIGITS: [KeyCode; 10] = [
    KeyCode::KEY_0,
    KeyCode::KEY_1,
    KeyCode::KEY_2,
    KeyCode::KEY_3,
    KeyCode::KEY_4,
    KeyCode::KEY_5,
    KeyCode::KEY_6,
    KeyCode::KEY_7,
    KeyCode::KEY_8,
    KeyCode::KEY_9,
];

const FKEYS: [KeyCode; 12] = [
    KeyCode::KEY_F1,
    KeyCode::KEY_F2,
    KeyCode::KEY_F3,
    KeyCode::KEY_F4,
    KeyCode::KEY_F5,
    KeyCode::KEY_F6,
    KeyCode::KEY_F7,
    KeyCode::KEY_F8,
    KeyCode::KEY_F9,
    KeyCode::KEY_F10,
    KeyCode::KEY_F11,
    KeyCode::KEY_F12,
];

const NAMED: &[(&str, KeyCode)] = &[
    ("enter", KeyCode::KEY_ENTER),
    ("backspace", KeyCode::KEY_BACKSPACE),
    ("tab", KeyCode::KEY_TAB),
    ("escape", KeyCode::KEY_ESC),
    ("space", KeyCode::KEY_SPACE),
    ("left", KeyCode::KEY_LEFT),
    ("right", KeyCode::KEY_RIGHT),
    ("up", KeyCode::KEY_UP),
    ("down", KeyCode::KEY_DOWN),
    ("home", KeyCode::KEY_HOME),
    ("end", KeyCode::KEY_END),
    ("delete", KeyCode::KEY_DELETE),
    ("pageup", KeyCode::KEY_PAGEUP),
    ("pagedown", KeyCode::KEY_PAGEDOWN),
    ("volumeup", KeyCode::KEY_VOLUMEUP),
    ("volumedown", KeyCode::KEY_VOLUMEDOWN),
    ("mute", KeyCode::KEY_MUTE),
    ("playpause", KeyCode::KEY_PLAYPAUSE),
    ("super", KeyCode::KEY_LEFTMETA),
];

const MODIFIERS: [KeyCode; 5] = [
    KeyCode::KEY_LEFTCTRL,
    KeyCode::KEY_LEFTALT,
    KeyCode::KEY_LEFTSHIFT,
    KeyCode::KEY_LEFTMETA,
    KeyCode::KEY_RIGHTALT,
];

/// Todas las teclas que declara el dispositivo uinput.
static ALL_KEYS: std::sync::LazyLock<Vec<KeyCode>> = std::sync::LazyLock::new(|| {
    LETTERS
        .iter()
        .chain(DIGITS.iter())
        .chain(FKEYS.iter())
        .chain(MODIFIERS.iter())
        .copied()
        .chain(NAMED.iter().map(|(_, c)| *c))
        .collect()
});

/// Nombre del protocolo → tecla (letras y dígitos para los atajos).
pub fn key_code(name: &str) -> Option<KeyCode> {
    let lower = name.to_ascii_lowercase();
    if let Some((_, code)) = NAMED.iter().find(|(n, _)| *n == lower) {
        return Some(*code);
    }
    let mut chars = lower.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next()) {
        if c.is_ascii_lowercase() {
            return Some(LETTERS[(c as u8 - b'a') as usize]);
        }
        if c.is_ascii_digit() {
            return Some(DIGITS[(c as u8 - b'0') as usize]);
        }
    }
    let n: usize = lower.strip_prefix('f')?.parse().ok()?;
    FKEYS.get(n.checked_sub(1)?).copied()
}

/// Keysym X11 de un carácter: Latin-1 tal cual, el resto como Unicode.
pub fn keysym(c: char) -> u32 {
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        '\u{8}' => 0xff08,
        c if (' '..='~').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c) => c as u32,
        c => 0x0100_0000 + c as u32,
    }
}

/// Keymap XKB con una tecla por carácter (keycode XKB = índice + 9, es
/// decir, código evdev = índice + 1).
pub fn keymap_for(chars: &[char]) -> String {
    let mut out = String::from("xkb_keymap {\nxkb_keycodes \"kushare\" {\nminimum = 8;\n");
    out += &format!("maximum = {};\n", chars.len() + 9);
    for i in 0..chars.len() {
        out += &format!("<K{i}> = {};\n", i + 9);
    }
    out += "};\nxkb_types \"kushare\" { include \"complete\" };\n";
    out += "xkb_compatibility \"kushare\" { include \"complete\" };\n";
    out += "xkb_symbols \"kushare\" {\n";
    for (i, c) in chars.iter().enumerate() {
        out += &format!("key <K{i}> {{[ 0x{:08x} ]}};\n", keysym(*c));
    }
    out += "};\n};\n";
    out
}

// ---------------------------------------------------------------------------
// Teclado virtual de Wayland
// ---------------------------------------------------------------------------

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

struct VkState;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for VkState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(VkState: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(VkState: ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(VkState: ZwpVirtualKeyboardV1);

struct VirtualKeyboard {
    _conn: Connection,
    queue: EventQueue<VkState>,
    kb: ZwpVirtualKeyboardV1,
    start: std::time::Instant,
}

/// Caracteres distintos por keymap (luego se sube otro).
const KEYMAP_CHUNK: usize = 200;

impl VirtualKeyboard {
    fn connect() -> anyhow::Result<Self> {
        let conn = Connection::connect_to_env()?;
        let (globals, queue) = registry_queue_init::<VkState>(&conn)?;
        let qh = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ())?;
        let mgr: ZwpVirtualKeyboardManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| anyhow::anyhow!("el compositor no ofrece teclado virtual"))?;
        let kb = mgr.create_virtual_keyboard(&seat, &qh, ());
        Ok(Self {
            _conn: conn,
            queue,
            kb,
            start: std::time::Instant::now(),
        })
    }

    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
        let chars: Vec<char> = text.chars().collect();
        for chunk in chunks_by_unique(&chars, KEYMAP_CHUNK) {
            let mut unique: Vec<char> = Vec::new();
            for c in chunk {
                if !unique.contains(c) {
                    unique.push(*c);
                }
            }
            let keymap = keymap_for(&unique);
            let fd = memfd_with(keymap.as_bytes())?;
            // 1 = WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1; el tamaño incluye el NUL.
            self.kb.keymap(1, fd.as_fd(), keymap.len() as u32 + 1);
            // El compositor tiene que aplicar el keymap (y mandarlo a la
            // ventana con el foco) antes de las teclas: si no, se pierden.
            self.queue.roundtrip(&mut VkState)?;
            std::thread::sleep(std::time::Duration::from_millis(30));
            for c in chunk {
                let code = unique.iter().position(|u| u == c).unwrap_or(0) as u32 + 1;
                let t = self.time();
                self.kb.key(t, code, 1);
                self.kb.key(t, code, 0);
            }
            self.queue.roundtrip(&mut VkState)?;
        }
        Ok(())
    }
}

/// Parte el texto en trozos con como mucho `max` caracteres distintos.
fn chunks_by_unique(chars: &[char], max: usize) -> Vec<&[char]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut seen: Vec<char> = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        if !seen.contains(c) {
            if seen.len() == max {
                out.push(&chars[start..i]);
                start = i;
                seen.clear();
            }
            seen.push(*c);
        }
    }
    if start < chars.len() {
        out.push(&chars[start..]);
    }
    out
}

/// Archivo en memoria con `data` + NUL (para pasar el keymap).
fn memfd_with(data: &[u8]) -> anyhow::Result<OwnedFd> {
    use std::io::Write;
    // SAFETY: llamada al sistema con un nombre C válido.
    let raw = unsafe { libc::memfd_create(c"kushare-keymap".as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        anyhow::bail!("memfd_create: {}", std::io::Error::last_os_error());
    }
    // SAFETY: descriptor recién creado y solo nuestro.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut file = std::fs::File::from(fd);
    file.write_all(data)?;
    file.write_all(&[0])?;
    Ok(file.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysyms_latin1_and_unicode() {
        assert_eq!(keysym('a'), 0x61);
        assert_eq!(keysym('ñ'), 0xf1);
        assert_eq!(keysym('é'), 0xe9);
        assert_eq!(keysym('€'), 0x0100_20ac);
        assert_eq!(keysym('\n'), 0xff0d);
    }

    #[test]
    fn keymap_lists_each_char() {
        let km = keymap_for(&['ñ', 'A']);
        assert!(km.contains("<K0> = 9;"));
        assert!(km.contains("key <K0> {[ 0x000000f1 ]};"));
        assert!(km.contains("key <K1> {[ 0x00000041 ]};"));
        assert!(km.contains("maximum = 11;"));
    }

    #[test]
    fn chunks_respect_unique_limit() {
        let text: Vec<char> = "abcabcd".chars().collect();
        let parts = chunks_by_unique(&text, 3);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].iter().collect::<String>(), "abcabc");
        assert_eq!(parts[1].iter().collect::<String>(), "d");
    }

    #[test]
    fn key_names() {
        assert_eq!(key_code("Enter"), Some(KeyCode::KEY_ENTER));
        assert_eq!(key_code("c"), Some(KeyCode::KEY_C));
        assert_eq!(key_code("7"), Some(KeyCode::KEY_7));
        assert_eq!(key_code("f12"), Some(KeyCode::KEY_F12));
        assert_eq!(key_code("f13"), None);
        assert_eq!(key_code("nada"), None);
    }

    #[test]
    fn accum_keeps_fractions() {
        let mut v = 0.0;
        assert_eq!(Accum::take(&mut v, 0.6), 0);
        assert_eq!(Accum::take(&mut v, 0.6), 1);
        assert_eq!(Accum::take(&mut v, -2.3), -2);
    }
}

#[cfg(test)]
mod manual {
    /// A mano, con un compositor de prueba:
    /// `WAYLAND_DISPLAY=… cargo test teclea_en_wayland -- --ignored`.
    #[test]
    #[ignore]
    fn teclea_en_wayland() {
        let mut kb = super::VirtualKeyboard::connect().expect("teclado virtual");
        kb.type_text("ñandú áé € Hola").expect("teclear");
    }
}
