//! Comunicación con el daemon (`org.kushare.Daemon`): la GUI no tiene
//! lógica de red propia, todo lo hace el daemon.

use futures_util::{SinkExt, StreamExt};
use iced::Subscription;
use kushare_dbus::DaemonProxy;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub connected: bool,
    pub transport: String,
    pub outgoing: bool,
    pub incoming: bool,
    pub bt_address: String,
}

impl Peer {
    /// El enlace va por Bluetooth (sola o en modo híbrido).
    pub fn over_bt(&self) -> bool {
        self.transport.starts_with("bluetooth")
    }

    /// Hay Wi-Fi: enlace por Wi-Fi, o híbrido con el enlace de datos abierto.
    pub fn over_wifi(&self) -> bool {
        self.transport.starts_with("wifi")
            || (self.over_bt() && self.transport.contains("+ datos wifi"))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub device_id: String,
    pub link_port: u16,
    pub device_name: String,
    pub peers: Vec<Peer>,
    /// (id, nombre, dirección)
    pub discovered: Vec<(String, String, String)>,
    pub scanning: bool,
    /// Estado de las funciones extra de cada peer conectado.
    pub states: std::collections::HashMap<String, kushare_dbus::PeerStateReply>,
}

pub async fn snapshot(daemon: DaemonProxy<'static>) -> Result<Snapshot, String> {
    let e = |err: zbus::Error| err.to_string();
    let peers: Vec<Peer> = daemon
        .peers()
        .await
        .map_err(e)?
        .into_iter()
        .map(
            |(id, name, kind, connected, transport, outgoing, incoming, bt_address)| Peer {
                id,
                name,
                kind,
                connected,
                transport,
                outgoing,
                incoming,
                bt_address,
            },
        )
        .collect();
    let mut states = std::collections::HashMap::new();
    for p in peers.iter().filter(|p| p.connected) {
        if let Ok(state) = daemon.peer_state(&p.id).await {
            states.insert(p.id.clone(), state);
        }
    }
    Ok(Snapshot {
        states,
        device_id: daemon.device_id().await.map_err(e)?,
        device_name: daemon.device_name().await.map_err(e)?,
        link_port: daemon.link_port().await.unwrap_or_default(),
        peers,
        discovered: daemon.discovered().await.map_err(e)?,
        scanning: daemon.scanning().await.map_err(e)?,
    })
}

/// Dispositivos Bluetooth ya vinculados en este equipo (dirección, nombre),
/// candidatos a emparejar el enlace por RFCOMM.
pub async fn bonded_bluetooth() -> Vec<(String, String)> {
    async fn list() -> kushare_transfer::bt::Result<Vec<(String, String)>> {
        // El adaptador elegido con `kushare bt-adapter` (en daemon.toml).
        let preferred = directories::ProjectDirs::from("", "", "kushare")
            .and_then(|d| std::fs::read_to_string(d.config_dir().join("daemon.toml")).ok())
            .and_then(|s| toml::from_str::<toml::Table>(&s).ok())
            .and_then(|t| {
                t.get("bt_adapter")?
                    .as_str()?
                    .parse::<kushare_transfer::bt::Address>()
                    .ok()
            });
        kushare_transfer::bt::set_preferred_adapter(preferred);
        let session = kushare_transfer::bt::Session::new().await?;
        let adapter = kushare_transfer::bt::adapter(&session).await?;
        let mut out = Vec::new();
        for address in adapter.device_addresses().await? {
            let device = adapter.device(address)?;
            if device.is_paired().await.unwrap_or(false) {
                let name = device.alias().await.unwrap_or_else(|_| address.to_string());
                out.push((address.to_string(), name));
            }
        }
        out.sort_by_key(|(_, name)| name.to_lowercase());
        Ok(out)
    }
    list().await.unwrap_or_default()
}

#[derive(Debug, Clone)]
pub enum Event {
    Connected(DaemonProxy<'static>),
    Disconnected,
    PeersChanged,
    /// La galería de este peer tiene fotos nuevas.
    PhotosChanged(String),
    /// Llegó o se mandó un SMS: (peer, conversación — puede ir vacía).
    SmsChanged(String, String),
    /// Cambiaron las notificaciones del teléfono (llegó o se quitó una).
    NotificationsChanged(String),
    /// Cambió el historial del portapapeles.
    ClipboardChanged,
    /// Cambió el historial de códigos QR (se leyó uno en el teléfono).
    QrChanged,
    /// Cambió el estado o la configuración de «Compartir internet».
    HotspotChanged,
    /// Cambió el estado o las tarjetas de algún plugin.
    PluginsChanged,
    PairingRequested {
        id: String,
        name: String,
        pin: String,
    },
    PairingFinished {
        id: String,
        name: String,
        accepted: bool,
    },
}

/// Conecta con el daemon (reintentando si no está) y emite sus señales.
pub fn events() -> Subscription<Event> {
    Subscription::run(|| {
        iced::stream::channel(32, async move |mut output| {
            loop {
                let Ok(daemon) = kushare_dbus::connect().await else {
                    let _ = output.send(Event::Disconnected).await;
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                };
                let (
                    Ok(mut requested),
                    Ok(mut finished),
                    Ok(mut changed),
                    Ok(mut state_changed),
                    Ok(mut photos_changed),
                    Ok(mut sms_changed),
                    Ok(mut notifs_changed),
                    Ok(mut clipboard_changed),
                    Ok(mut qr_changed),
                    Ok(mut hotspot_changed),
                    Ok(mut usbnet_changed),
                    Ok(mut plugins_changed),
                    Ok(mut owner),
                ) = (
                    daemon.receive_pairing_requested().await,
                    daemon.receive_pairing_finished().await,
                    daemon.receive_peers_changed().await,
                    daemon.receive_peer_state_changed().await,
                    daemon.receive_photos_changed().await,
                    daemon.receive_sms_changed().await,
                    daemon.receive_phone_notifications_changed().await,
                    daemon.receive_clipboard_changed().await,
                    daemon.receive_qr_changed().await,
                    daemon.receive_hotspot_changed().await,
                    daemon.receive_usbnet_changed().await,
                    daemon.receive_plugins_changed().await,
                    daemon.inner().receive_owner_changed().await,
                )
                else {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                };
                let _ = output.send(Event::Connected(daemon.clone())).await;
                loop {
                    let event = tokio::select! {
                        Some(sig) = requested.next() => match sig.args() {
                            Ok(a) => Event::PairingRequested { id: a.peer_id, name: a.name, pin: a.pin },
                            Err(_) => continue,
                        },
                        Some(sig) = finished.next() => match sig.args() {
                            Ok(a) => Event::PairingFinished { id: a.peer_id, name: a.name, accepted: a.accepted },
                            Err(_) => continue,
                        },
                        Some(_) = changed.next() => Event::PeersChanged,
                        Some(_) = state_changed.next() => Event::PeersChanged,
                        Some(sig) = photos_changed.next() => match sig.args() {
                            Ok(a) => Event::PhotosChanged(a.peer_id),
                            Err(_) => continue,
                        },
                        Some(sig) = sms_changed.next() => match sig.args() {
                            Ok(a) => Event::SmsChanged(a.peer_id, a.thread_id),
                            Err(_) => continue,
                        },
                        Some(sig) = notifs_changed.next() => match sig.args() {
                            Ok(a) => Event::NotificationsChanged(a.peer_id),
                            Err(_) => continue,
                        },
                        Some(_) = clipboard_changed.next() => Event::ClipboardChanged,
                        Some(_) = qr_changed.next() => Event::QrChanged,
                        Some(_) = hotspot_changed.next() => Event::HotspotChanged,
                        Some(_) = usbnet_changed.next() => Event::HotspotChanged,
                        Some(_) = plugins_changed.next() => Event::PluginsChanged,
                        Some(new_owner) = owner.next() => {
                            if new_owner.is_none() {
                                break; // el daemon se cerró
                            }
                            continue;
                        }
                        else => break,
                    };
                    if output.send(event).await.is_err() {
                        return;
                    }
                }
                let _ = output.send(Event::Disconnected).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        })
    })
}

/// Ejecuta `kushare doctor` (solo la parte de otros PCs con `pcs`) y
/// devuelve su informe.
pub async fn doctor(pcs: bool) -> String {
    let mut cmd = tokio::process::Command::new(kushare_binary());
    cmd.arg("doctor");
    if pcs {
        cmd.arg("--pcs");
    }
    let out = cmd.output().await;
    match out {
        Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
        Err(err) => format!("no se pudo ejecutar `kushare doctor`: {err}"),
    }
}

/// El binario `kushare` junto a este o, si no, el del PATH.
fn kushare_binary() -> std::path::PathBuf {
    let name = format!("kushare{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(&name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| name.into())
}

/// Arranca el daemon (`kushare`) en segundo plano: el binario junto a este
/// o, si no, el del PATH.
pub fn start_daemon() -> Result<(), String> {
    let mut cmd = std::process::Command::new(kushare_binary());
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Con una consola oculta: ni ventana suya ni de lo que lance.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("no se pudo arrancar el daemon: {e}"))
}
