//! Icono de bandeja del sistema.
//!
//! Usa el backend `ksni` de `tray-icon` (StatusNotifierItem sobre D-Bus,
//! implementado en Rust puro sobre `zbus`) en vez del backend por defecto
//! basado en GTK/`libappindicator`. Esto evita una dependencia de
//! compilación en C adicional (coherente con la regla de CLAUDE.md de
//! "evitar en lo posible dependencias que requieran compilación en C") y,
//! como `ksni` corre su propio worker de D-Bus sobre `tokio` internamente,
//! no hace falta un hilo aparte con un loop de eventos GTK bloqueante: el
//! icono puede crearse y vivir directamente en el runtime tokio principal.
//! Los eventos de menú llegan por un callback (no async) que aquí se
//! reenvía a un `tokio::sync::mpsc::Sender<TrayCommand>` con `try_send`.

use kushare_core::TransferEvent;
use kushare_i18n::{t, tf};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tokio::sync::mpsc;
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const MENU_ID_SEND_FILE: &str = "send_file";
const MENU_ID_TOGGLE_VISIBLE: &str = "toggle_visible";
const MENU_ID_QUIT: &str = "quit";

const MENU_LINK_IN: &str = "link-in:";
const MENU_LINK_OUT: &str = "link-out:";
const MENU_LINK_UNPAIR: &str = "link-unpair:";
const MENU_LINK_PAIR: &str = "link-pair:";
const MENU_LINK_SCAN: &str = "link-scan";
const MENU_LINK_SEND: &str = "link-send:";
/// `link-media:<acción>|<peer>|<reproductor>` (reproductor vacío = todos).
const MENU_LINK_MEDIA: &str = "link-media:";
/// `link-ringer:<modo>|<peer>`.
const MENU_LINK_RINGER: &str = "link-ringer:";
/// `link-output:<peer>|<salida>`.
const MENU_LINK_OUTPUT: &str = "link-output:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    SendFile,
    ToggleVisible,
    Quit,
    /// Alternar "recibir notificaciones de" este dispositivo.
    ToggleIncoming(String),
    /// Alternar "enviar mis notificaciones a" este dispositivo.
    ToggleOutgoing(String),
    Unpair(String),
    Pair(String),
    /// Buscar dispositivos en la red (bajo demanda).
    Scan,
    /// Elegir un archivo y enviarlo a este dispositivo emparejado.
    SendTo(String),
    /// Orden multimedia: (peer, reproductor o "" = todos, acción
    /// "play-pause"|"next"|"previous"|"pause").
    Media {
        peer: String,
        player: String,
        action: String,
    },
    /// Modo de timbre: (peer, "normal"|"vibrate"|"silent").
    Ringer {
        peer: String,
        mode: String,
    },
    /// Salida de audio del peer.
    Output {
        peer: String,
        output: String,
    },
}

/// Un reproductor del peer, para el menú.
#[derive(Debug, Clone)]
pub struct PlayerEntry {
    pub id: String,
    /// "Spotify — Canción".
    pub label: String,
    pub playing: bool,
}

/// Un dispositivo emparejado, tal como se muestra en el menú.
#[derive(Debug, Clone)]
pub struct DeviceEntry {
    pub device_id: String,
    pub name: String,
    pub connected: bool,
    pub incoming: bool,
    pub outgoing: bool,
    /// Hay por dónde enviarle archivos (dirección Bluetooth conocida).
    pub can_send_file: bool,
    /// (porcentaje, cargando), si tiene batería.
    pub battery: Option<(u32, bool)>,
    /// "normal" | "vibrate" | "silent", si es un teléfono.
    pub ringer: Option<String>,
    pub players: Vec<PlayerEntry>,
    /// (id, nombre, activa); vacío si no se pueden elegir.
    pub outputs: Vec<(String, String, bool)>,
}

/// Icono de bandeja ya registrado; se mantiene vivo mientras este valor no
/// se destruya (al hacerlo, `tray-icon` retira el icono).
#[cfg(target_os = "linux")]
pub struct Tray {
    _icon: TrayIcon,
}

#[cfg(target_os = "linux")]
impl Tray {
    /// Crea el icono de bandeja con su menú contextual ("Enviar archivo" /
    /// "Hacer visible" / t("tray.quit"), tal como pide CLAUDE.md) y empieza a
    /// reenviar los clics del menú por `cmd_tx`.
    pub fn new(icon: Icon, cmd_tx: mpsc::Sender<TrayCommand>) -> anyhow::Result<Self> {
        let menu = build_menu(&[], &[], false)?;

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_tooltip("kushare")
            .build()?;
        forward_menu_events(cmd_tx);
        Ok(Self { _icon: tray_icon })
    }

    /// Refleja un [`TransferEvent`] en el tooltip del icono (progreso de
    /// transferencia, etc.). La notificación de escritorio propiamente
    /// dicha la maneja [`crate::notify::Notifier`].
    pub fn set_tooltip(&self, text: &str) -> anyhow::Result<()> {
        Ok(self._icon.set_tooltip(Some(text))?)
    }

    /// Reconstruye el menú con la lista actual de dispositivos emparejados
    /// y de los visibles sin emparejar, (id, nombre).
    pub fn set_devices(
        &self,
        paired: &[DeviceEntry],
        discovered: &[(String, String)],
        scanning: bool,
    ) -> anyhow::Result<()> {
        self._icon
            .set_menu(Some(Box::new(build_menu(paired, discovered, scanning)?)));
        Ok(())
    }
}

/// Reenvía los clics del menú como [`TrayCommand`].
fn forward_menu_events(cmd_tx: mpsc::Sender<TrayCommand>) {
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let Some(command) = command_for(event.id()) else {
            return;
        };
        // `try_send`: el canal de comandos del tray es pequeño y no
        // debería llenarse en uso normal; si lo hace, se descarta el
        // clic en vez de bloquear este callback síncrono.
        let _ = cmd_tx.try_send(command);
    }));
}

// --- Windows y macOS ------------------------------------------------------
//
// El icono tiene que vivir en el hilo principal, con su bucle de eventos
// (mensajes de Win32 / NSApplication). El daemon corre en otro hilo y le
// manda órdenes por un `EventLoopProxy` de winit: [`run_event_loop`] es lo
// que ejecuta el hilo principal.

/// Orden para el hilo del icono.
#[cfg(not(target_os = "linux"))]
pub enum TrayOp {
    Create {
        icon: Icon,
        cmd_tx: mpsc::Sender<TrayCommand>,
    },
    Tooltip(String),
    Devices(Vec<DeviceEntry>, Vec<(String, String)>, bool),
    Exit,
}

#[cfg(not(target_os = "linux"))]
static PROXY: std::sync::OnceLock<winit::event_loop::EventLoopProxy<TrayOp>> =
    std::sync::OnceLock::new();

#[cfg(not(target_os = "linux"))]
fn send_op(op: TrayOp) -> anyhow::Result<()> {
    PROXY
        .get()
        .ok_or_else(|| anyhow::anyhow!("sin bucle de eventos para la bandeja"))?
        .send_event(op)
        .map_err(|_| anyhow::anyhow!("el bucle de eventos de la bandeja terminó"))
}

/// El icono de bandeja visto desde el daemon (vive en el hilo principal).
#[cfg(not(target_os = "linux"))]
pub struct Tray {
    _private: (),
}

#[cfg(not(target_os = "linux"))]
impl Tray {
    pub fn new(icon: Icon, cmd_tx: mpsc::Sender<TrayCommand>) -> anyhow::Result<Self> {
        send_op(TrayOp::Create { icon, cmd_tx })?;
        Ok(Self { _private: () })
    }

    pub fn set_tooltip(&self, text: &str) -> anyhow::Result<()> {
        send_op(TrayOp::Tooltip(text.to_string()))
    }

    pub fn set_devices(
        &self,
        paired: &[DeviceEntry],
        discovered: &[(String, String)],
        scanning: bool,
    ) -> anyhow::Result<()> {
        send_op(TrayOp::Devices(
            paired.to_vec(),
            discovered.to_vec(),
            scanning,
        ))
    }
}

/// Avisa al bucle de eventos de que el daemon terminó.
#[cfg(not(target_os = "linux"))]
pub fn exit_event_loop() {
    let _ = send_op(TrayOp::Exit);
}

/// Bucle de eventos del icono: lo corre el hilo principal mientras el daemon
/// trabaja en otro. `started` se llama cuando ya se pueden crear iconos (ahí
/// se lanza el daemon). Vuelve tras [`exit_event_loop`]; si no hay bucle
/// posible, devuelve el error sin llamar a `started`.
#[cfg(not(target_os = "linux"))]
pub fn run_event_loop(started: impl FnOnce()) -> anyhow::Result<()> {
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::window::WindowId;

    struct App {
        icon: Option<TrayIcon>,
    }

    impl ApplicationHandler<TrayOp> for App {
        fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn user_event(&mut self, event_loop: &ActiveEventLoop, op: TrayOp) {
            let result: anyhow::Result<()> = (|| {
                match op {
                    TrayOp::Create { icon, cmd_tx } => {
                        let menu = build_menu(&[], &[], false)?;
                        self.icon = Some(
                            TrayIconBuilder::new()
                                .with_menu(Box::new(menu))
                                .with_icon(icon)
                                .with_tooltip("kushare")
                                .build()?,
                        );
                        forward_menu_events(cmd_tx);
                    }
                    TrayOp::Tooltip(text) => {
                        if let Some(icon) = &self.icon {
                            icon.set_tooltip(Some(text))?;
                        }
                    }
                    TrayOp::Devices(paired, discovered, scanning) => {
                        if let Some(icon) = &self.icon {
                            icon.set_menu(Some(Box::new(build_menu(
                                &paired,
                                &discovered,
                                scanning,
                            )?)));
                        }
                    }
                    TrayOp::Exit => {
                        self.icon = None;
                        event_loop.exit();
                    }
                }
                Ok(())
            })();
            if let Err(err) = result {
                tracing::warn!(%err, "bandeja");
            }
        }
    }

    let mut builder = EventLoop::<TrayOp>::with_user_event();
    // macOS: sin icono en el Dock, solo en la barra de menús.
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory);
    }
    let event_loop = builder.build()?;
    let _ = PROXY.set(event_loop.create_proxy());
    started();
    event_loop.run_app(&mut App { icon: None })?;
    Ok(())
}

fn build_menu(
    paired: &[DeviceEntry],
    discovered: &[(String, String)],
    scanning: bool,
) -> anyhow::Result<Menu> {
    let menu = Menu::new();
    menu.append(&MenuItem::with_id(
        MENU_ID_SEND_FILE,
        t("tray.send_file"),
        true,
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        MENU_ID_TOGGLE_VISIBLE,
        t("tray.make_visible"),
        true,
        None,
    ))?;
    menu.append(&PredefinedMenuItem::separator())?;

    let devices = Submenu::new(t("tray.devices"), true);
    let scan_label = if scanning {
        t("tray.searching")
    } else {
        t("tray.search")
    };
    devices.append(&MenuItem::with_id(
        MENU_LINK_SCAN,
        scan_label,
        !scanning,
        None,
    ))?;
    devices.append(&PredefinedMenuItem::separator())?;
    if paired.is_empty() && discovered.is_empty() {
        devices.append(&MenuItem::new(t("tray.none"), false, None))?;
    }
    for d in paired {
        let state = if d.connected {
            t("tray.connected")
        } else {
            t("tray.disconnected")
        };
        let battery = d
            .battery
            .map(|(p, charging)| format!(" · {p} %{}", if charging { " ⚡" } else { "" }))
            .unwrap_or_default();
        let sub = Submenu::new(format!("{} ({state}{battery})", d.name), true);
        sub.append(&CheckMenuItem::with_id(
            format!("{MENU_LINK_IN}{}", d.device_id),
            t("tray.receive_notifications"),
            true,
            d.incoming,
            None,
        ))?;
        sub.append(&CheckMenuItem::with_id(
            format!("{MENU_LINK_OUT}{}", d.device_id),
            t("tray.send_notifications"),
            true,
            d.outgoing,
            None,
        ))?;
        sub.append(&MenuItem::with_id(
            format!("{MENU_LINK_SEND}{}", d.device_id),
            t("tray.send_file_to"),
            d.can_send_file,
            None,
        ))?;
        append_controls(&sub, d)?;
        sub.append(&PredefinedMenuItem::separator())?;
        sub.append(&MenuItem::with_id(
            format!("{MENU_LINK_UNPAIR}{}", d.device_id),
            t("tray.unpair"),
            true,
            None,
        ))?;
        devices.append(&sub)?;
    }
    if !discovered.is_empty() {
        if !paired.is_empty() {
            devices.append(&PredefinedMenuItem::separator())?;
        }
        for (id, name) in discovered {
            devices.append(&MenuItem::with_id(
                format!("{MENU_LINK_PAIR}{id}"),
                tf("tray.pair_with", &[("name", name)]),
                true,
                None,
            ))?;
        }
    }
    menu.append(&devices)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id(MENU_ID_QUIT, t("tray.quit"), true, None))?;
    Ok(menu)
}

/// Multimedia, timbre y salida de audio del dispositivo (si los tiene).
fn append_controls(sub: &Submenu, d: &DeviceEntry) -> anyhow::Result<()> {
    if !d.connected {
        return Ok(());
    }
    let peer = &d.device_id;
    if !d.players.is_empty() {
        sub.append(&PredefinedMenuItem::separator())?;
        let media = Submenu::new(t("tray.media"), true);
        for p in &d.players {
            let player = Submenu::new(
                format!("{} {}", if p.playing { "▶" } else { "⏸" }, p.label),
                true,
            );
            for (action, label) in [
                (
                    "play-pause",
                    if p.playing {
                        t("tray.pause")
                    } else {
                        t("tray.play")
                    },
                ),
                ("previous", t("tray.previous")),
                ("next", t("tray.next")),
            ] {
                player.append(&MenuItem::with_id(
                    format!("{MENU_LINK_MEDIA}{action}|{peer}|{}", p.id),
                    label,
                    true,
                    None,
                ))?;
            }
            media.append(&player)?;
        }
        media.append(&PredefinedMenuItem::separator())?;
        media.append(&MenuItem::with_id(
            format!("{MENU_LINK_MEDIA}pause|{peer}|"),
            t("tray.pause_all"),
            d.players.iter().any(|p| p.playing),
            None,
        ))?;
        sub.append(&media)?;
    }
    if !d.outputs.is_empty() {
        let outputs = Submenu::new(t("tray.output"), true);
        for (id, name, active) in &d.outputs {
            outputs.append(&CheckMenuItem::with_id(
                format!("{MENU_LINK_OUTPUT}{peer}|{id}"),
                name,
                true,
                *active,
                None,
            ))?;
        }
        sub.append(&outputs)?;
    }
    if let Some(current) = &d.ringer {
        let ringer = Submenu::new(t("tray.ringer"), true);
        for (mode, label) in [
            ("normal", t("tray.ringer_normal")),
            ("vibrate", t("tray.ringer_vibrate")),
            ("silent", t("tray.ringer_silent")),
        ] {
            ringer.append(&CheckMenuItem::with_id(
                format!("{MENU_LINK_RINGER}{mode}|{peer}"),
                label,
                true,
                current == mode,
                None,
            ))?;
        }
        sub.append(&ringer)?;
    }
    Ok(())
}

fn command_for(id: &MenuId) -> Option<TrayCommand> {
    let id = id.0.as_str();
    let arg = |prefix: &str| id.strip_prefix(prefix).map(str::to_string);
    if let Some(rest) = id.strip_prefix(MENU_LINK_MEDIA) {
        let mut parts = rest.splitn(3, '|');
        return Some(TrayCommand::Media {
            action: parts.next()?.to_string(),
            peer: parts.next()?.to_string(),
            player: parts.next()?.to_string(),
        });
    }
    if let Some(rest) = id.strip_prefix(MENU_LINK_RINGER) {
        let (mode, peer) = rest.split_once('|')?;
        return Some(TrayCommand::Ringer {
            peer: peer.to_string(),
            mode: mode.to_string(),
        });
    }
    if let Some(rest) = id.strip_prefix(MENU_LINK_OUTPUT) {
        let (peer, output) = rest.split_once('|')?;
        return Some(TrayCommand::Output {
            peer: peer.to_string(),
            output: output.to_string(),
        });
    }
    match id {
        MENU_ID_SEND_FILE => Some(TrayCommand::SendFile),
        MENU_ID_TOGGLE_VISIBLE => Some(TrayCommand::ToggleVisible),
        MENU_ID_QUIT => Some(TrayCommand::Quit),
        MENU_LINK_SCAN => Some(TrayCommand::Scan),
        _ => arg(MENU_LINK_IN)
            .map(TrayCommand::ToggleIncoming)
            .or_else(|| arg(MENU_LINK_OUT).map(TrayCommand::ToggleOutgoing))
            .or_else(|| arg(MENU_LINK_UNPAIR).map(TrayCommand::Unpair))
            .or_else(|| arg(MENU_LINK_PAIR).map(TrayCommand::Pair))
            .or_else(|| arg(MENU_LINK_SEND).map(TrayCommand::SendTo)),
    }
}

/// Texto de tooltip sugerido para un [`TransferEvent`], usado por el
/// binario principal para mantener el icono informativo sin necesitar su
/// propia lógica de formato.
pub fn tooltip_for_event(event: &TransferEvent) -> String {
    match event {
        TransferEvent::IncomingRequest {
            device_name,
            file_name,
            ..
        } => format!("kushare — recibiendo \"{file_name}\" de {device_name}"),
        TransferEvent::Progress {
            file_name,
            bytes_transferred,
            total_bytes,
        } => {
            let pct = if *total_bytes > 0 {
                (*bytes_transferred as f64 / *total_bytes as f64) * 100.0
            } else {
                0.0
            };
            format!("kushare — {file_name}: {pct:.0}%")
        }
        TransferEvent::Completed { file_name, .. } => {
            format!("kushare — \"{file_name}\" recibido")
        }
        TransferEvent::Failed { file_name, reason } => {
            format!("kushare — error con \"{file_name}\": {reason}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_roundtrip_to_commands() {
        let id = |s: &str| MenuId(s.to_string());
        assert_eq!(command_for(&id("quit")), Some(TrayCommand::Quit));
        assert_eq!(
            command_for(&id("link-in:abc")),
            Some(TrayCommand::ToggleIncoming("abc".into()))
        );
        assert_eq!(
            command_for(&id("link-pair:abc")),
            Some(TrayCommand::Pair("abc".into()))
        );
        assert_eq!(
            command_for(&id("link-media:pause|abc|")),
            Some(TrayCommand::Media {
                peer: "abc".into(),
                player: String::new(),
                action: "pause".into()
            })
        );
        assert_eq!(
            command_for(&id("link-output:abc|bluez_output.AA:BB")),
            Some(TrayCommand::Output {
                peer: "abc".into(),
                output: "bluez_output.AA:BB".into()
            })
        );
        assert_eq!(command_for(&id("otra-cosa")), None);
    }
}
