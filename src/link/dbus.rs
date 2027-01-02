//! API D-Bus del daemon (`org.kushare.Daemon` en el bus de sesión), al
//! estilo de `kdeconnectd`: la CLI (`kushare devices`, `kushare pair`…) y
//! cualquier otra UI la usan para controlar el enlace del daemon en marcha.
//! Poseer el nombre también impide arrancar dos daemons a la vez.

use kushare_link::{Direction, LinkEvent};
use std::sync::{Arc, Mutex};
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface};

use super::LinkHandle;

pub use kushare_dbus::{AppsReply, DaemonProxy, OBJECT_PATH, PeerRow};
use kushare_dbus::{
    CallLogRow, ClipRow, ContactRow, OutputRow, PeerStateReply, PhoneNotificationRow, PhotoRow,
    SmsRow, SmsThreadRow, UpdateRow,
};
use kushare_link::pb;

pub fn parse_direction(direction: &str) -> fdo::Result<Direction> {
    match direction {
        "out" | "saliente" | "enviar" => Ok(Direction::Outgoing),
        "in" | "entrante" | "recibir" => Ok(Direction::Incoming),
        other => Err(fdo::Error::InvalidArgs(format!(
            "dirección {other:?} inválida: usa \"in\" (recibir) u \"out\" (enviar)"
        ))),
    }
}

pub fn parse_media_action(action: &str) -> fdo::Result<pb::MediaAction> {
    Ok(match action {
        "play-pause" | "toggle" => pb::MediaAction::MediaPlayPause,
        "play" => pb::MediaAction::MediaPlay,
        "pause" => pb::MediaAction::MediaPause,
        "next" => pb::MediaAction::MediaNext,
        "previous" | "prev" => pb::MediaAction::MediaPrevious,
        "stop" => pb::MediaAction::MediaStop,
        other => {
            return Err(fdo::Error::InvalidArgs(format!(
                "acción {other:?} inválida: play-pause, play, pause, next, previous o stop"
            )));
        }
    })
}

fn peer_state_reply(state: &super::features::PeerState) -> PeerStateReply {
    let battery = state
        .battery
        .as_ref()
        .filter(|b| b.present)
        .map_or((false, 0, false), |b| (true, b.percent, b.charging));
    let ringer = match state.ringer {
        None => "",
        Some(pb::Ringer::Normal) => "normal",
        Some(pb::Ringer::Vibrate) => "vibrate",
        Some(pb::Ringer::Silent) => "silent",
    };
    let call = state.call.as_ref().map_or_else(
        || ("idle".to_string(), String::new(), String::new(), false),
        |c| {
            let phase = match c.phase() {
                pb::CallPhase::CallIdle => "idle",
                pb::CallPhase::CallRinging => "ringing",
                pb::CallPhase::CallActive => "active",
                pb::CallPhase::CallDialing => "dialing",
            };
            (phase.to_string(), c.number.clone(), c.name.clone(), c.muted)
        },
    );
    let players = state
        .players
        .iter()
        .map(|p| {
            let st = match p.state() {
                pb::PlaybackState::PlaybackPlaying => "playing",
                pb::PlaybackState::PlaybackPaused => "paused",
                pb::PlaybackState::PlaybackStopped => "stopped",
            };
            (
                p.id.clone(),
                p.name.clone(),
                p.title.clone(),
                p.artist.clone(),
                p.album.clone(),
                st.to_string(),
                p.can_play,
                p.can_pause,
                p.can_next,
                p.can_previous,
                (
                    state
                        .art
                        .get(&p.id)
                        .map(|a| a.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    p.position_ms,
                    p.duration_ms,
                    state.players_at_ms,
                ),
            )
        })
        .collect();
    let (selectable, outputs) = state.outputs.as_ref().map_or((false, Vec::new()), |o| {
        (
            o.selectable,
            o.outputs
                .iter()
                .map(|o| (o.id.clone(), o.name.clone(), o.active))
                .collect(),
        )
    });
    (
        battery,
        ringer.to_string(),
        call,
        players,
        selectable,
        outputs,
        state.finding,
    )
}

/// Cámaras con una etiqueta legible: «Trasera · 50 MP», «Trasera · 12 MP ·
/// teleobjetivo», «Frontal · 12 MP», «Trasera · 16 MP · infrarroja»…
fn camera_rows(cameras: &[pb::CameraInfo]) -> Vec<kushare_dbus::CameraRow> {
    use kushare_i18n::t;
    // Focal de referencia: la mediana de las traseras simples.
    let mut focals: Vec<f32> = cameras
        .iter()
        .filter(|c| c.facing == "back" && !c.logical && c.focal_mm > 0.0)
        .map(|c| c.focal_mm)
        .collect();
    focals.sort_by(f32::total_cmp);
    let reference = focals.get(focals.len() / 2).copied().unwrap_or(0.0);
    cameras
        .iter()
        .map(|c| {
            let mut parts = vec![
                match c.facing.as_str() {
                    "front" => t("daemon.camera_front"),
                    "external" => t("daemon.camera_external"),
                    _ => t("daemon.camera_back"),
                }
                .to_string(),
            ];
            if c.megapixels > 0.0 {
                parts.push(format!("{:.0} MP", c.megapixels));
            }
            if c.infrared {
                parts.push(t("daemon.camera_infrared").into());
            } else if c.monochrome {
                parts.push(t("daemon.camera_mono").into());
            }
            if c.logical {
                parts.push(t("daemon.camera_logical").into());
            } else if c.facing == "back" && reference > 0.0 && focals.len() > 1 {
                if c.focal_mm > reference * 1.5 {
                    parts.push(t("daemon.camera_tele").into());
                } else if c.focal_mm < reference * 0.75 {
                    parts.push(t("daemon.camera_wide").into());
                }
            }
            (c.id.clone(), parts.join(" · "), c.facing.clone())
        })
        .collect()
}

impl DaemonApi {
    fn qr_entry(&self, index: u32) -> fdo::Result<super::qr::QrEntry> {
        self.link
            .features
            .qr
            .get(index as usize)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("no hay código QR {index}")))
    }
}

fn failed(err: anyhow::Error) -> fdo::Error {
    fdo::Error::Failed(format!("{err:#}"))
}

struct DaemonApi {
    link: LinkHandle,
}

impl DaemonApi {
    /// Resuelve `peer` y comprueba que esté conectado.
    fn connected(&self, peer: &str) -> fdo::Result<String> {
        let id = self.link.resolve(peer).map_err(failed)?;
        if !self.link.manager.is_connected(&id) {
            return Err(fdo::Error::Failed(
                "el dispositivo no está conectado".into(),
            ));
        }
        Ok(id)
    }

    /// Nombre de kushare del dispositivo emparejado que anunció `ip`.
    fn kushare_name(&self, ip: &str) -> Option<String> {
        let id = self.link.features.peer_at_ip(ip.parse().ok()?)?;
        self.link
            .manager
            .peers()
            .into_iter()
            .find(|p| p.device_id == id)
            .map(|p| p.device_name)
    }

    /// Nombre para guardar una MAC en una lista: el que se dé; si no, el de
    /// kushare si es un dispositivo emparejado conectado a la red (si no,
    /// el hotspot pone el del DHCP o el fabricante).
    fn client_label(&self, mac: &str, label: &str) -> String {
        if !label.trim().is_empty() {
            return label.to_string();
        }
        let mac = super::hotspot_shared::normalize_mac(mac).unwrap_or_default();
        self.link
            .hotspot
            .clients()
            .into_iter()
            .find(|c| c.mac == mac)
            .and_then(|c| self.kushare_name(&c.ip))
            .unwrap_or_default()
    }
}

#[interface(name = "org.kushare.Daemon")]
impl DaemonApi {
    #[zbus(property)]
    fn device_id(&self) -> String {
        self.link.manager.device_id().to_string()
    }

    #[zbus(property)]
    fn device_name(&self) -> String {
        self.link.manager.device_name().to_string()
    }

    /// Puerto TCP en el que escucha el enlace.
    #[zbus(property)]
    fn link_port(&self) -> u16 {
        *self.link.link_port.lock().expect("mutex envenenado")
    }

    fn peers(&self) -> Vec<PeerRow> {
        self.link
            .manager
            .peers()
            .into_iter()
            .map(|p| {
                // Modo híbrido: "bluetooth (…) + datos wifi (…)" con el
                // enlace de datos abierto, o "… + datos wifi disponible".
                let mut transport = p.transport.unwrap_or_default();
                if let Some(bulk) = &p.bulk_transport {
                    transport = format!("{transport} + datos {bulk}");
                } else if p.connected
                    && self.link.features.settings.get().hybrid
                    && self.link.features.lan_ready(&p.device_id)
                {
                    transport = format!("{transport} + datos wifi listo");
                }
                (
                    p.device_id,
                    p.device_name,
                    p.device_kind,
                    p.connected,
                    transport,
                    p.outgoing_enabled,
                    p.incoming_enabled,
                    p.bt_address.unwrap_or_default(),
                )
            })
            .collect()
    }

    /// Envía `path` por Bluetooth RFCOMM a `address` (dispositivo ya
    /// vinculado) con el perfil de transferencias del daemon. Vuelve en
    /// cuanto empieza; el resultado se avisa con una notificación.
    fn send_file_bt(&self, path: &str, address: &str) -> fdo::Result<()> {
        let address: kushare_transfer::bt::Address = address.parse().map_err(|_| {
            fdo::Error::InvalidArgs(format!("{address:?} no es una dirección Bluetooth"))
        })?;
        self.link
            .send_file_bt(std::path::PathBuf::from(path), address)
            .map_err(failed)
    }

    /// Manda archivos a otro PC emparejado por el enlace (sin confirmar
    /// allí). Vuelve en cuanto empieza; el resultado se avisa con una
    /// notificación en los dos PCs.
    fn send_files(&self, peer: &str, paths: Vec<String>) -> fdo::Result<()> {
        let id = self.link.resolve_pc(peer).map_err(failed)?;
        self.link
            .files
            .send(
                &id,
                paths.into_iter().map(std::path::PathBuf::from).collect(),
            )
            .map_err(failed)
    }

    /// Monta las carpetas compartidas de otro PC (sshfs por el enlace) en
    /// `dir` (vacío = `~/kushare/<PC>`). Devuelve la carpeta.
    async fn mount(&self, peer: &str, dir: &str) -> fdo::Result<String> {
        let id = self.link.resolve_pc(peer).map_err(failed)?;
        let dir = if dir.is_empty() {
            let name = self
                .link
                .manager
                .peers()
                .into_iter()
                .find(|p| p.device_id == id)
                .map(|p| p.device_name)
                .unwrap_or_else(|| id.clone());
            super::mounts::default_dir(&name)
        } else {
            std::path::PathBuf::from(dir)
        };
        let dir = self.link.mounts.mount(&id, dir).await.map_err(failed)?;
        Ok(dir.to_string_lossy().into_owned())
    }

    /// Desmonta otro PC. `false` si no estaba montado.
    fn unmount(&self, peer: &str) -> fdo::Result<bool> {
        let id = self.link.resolve_pc(peer).map_err(failed)?;
        Ok(self.link.mounts.unmount(&id))
    }

    /// Montajes activos: (id del PC, carpeta).
    fn mounts(&self) -> Vec<(String, String)> {
        self.link
            .mounts
            .list()
            .into_iter()
            .map(|(p, d)| (p, d.to_string_lossy().into_owned()))
            .collect()
    }

    /// Pantallas de otro PC: (nombre, descripción, ancho, alto, x, y).
    async fn screen_outputs(&self, peer: &str) -> fdo::Result<Vec<kushare_dbus::ScreenRow>> {
        let id = self.link.resolve_pc(peer).map_err(failed)?;
        let json = self
            .link
            .streams
            .request(&id, "screen-outputs", Vec::new())
            .await
            .map_err(failed)?;
        let list: Vec<super::screen::Output> =
            serde_json::from_slice(&json).map_err(|e| fdo::Error::Failed(e.to_string()))?;
        Ok(list
            .into_iter()
            .map(|o| (o.name, o.description, o.width, o.height, o.x, o.y))
            .collect())
    }

    /// Id de un PC emparejado a partir de su id, nombre o parte del nombre.
    fn resolve_pc(&self, reference: &str) -> fdo::Result<String> {
        self.link.resolve_pc(reference).map_err(failed)
    }

    /// Cambia en caliente la pantalla de las sesiones abiertas con `peer`
    /// (`next` = la siguiente).
    async fn screen_switch(&self, peer: &str, output: &str) -> fdo::Result<()> {
        let id = self.link.resolve_pc(peer).map_err(failed)?;
        self.link
            .streams
            .request(&id, "screen-switch", vec![output.to_string()])
            .await
            .map(|_| ())
            .map_err(failed)
    }

    /// Carpetas que este PC comparte con otros PCs: (nombre, ruta, escritura).
    fn shares(&self) -> Vec<(String, String, bool)> {
        super::shares::list()
            .into_iter()
            .map(|s| (s.name, s.path.to_string_lossy().into_owned(), s.writable))
            .collect()
    }

    /// Comparte una carpeta (`name` vacío = el de la carpeta). Devuelve el nombre.
    fn share_add(&self, path: &str, name: &str, writable: bool) -> fdo::Result<String> {
        let name = (!name.is_empty()).then_some(name);
        super::shares::add(std::path::Path::new(path), name, writable).map_err(failed)
    }

    fn share_remove(&self, name: &str) -> fdo::Result<()> {
        super::shares::remove(name).map_err(failed)
    }

    /// Carpetas que comparte otro PC (las de primer nivel).
    async fn remote_shares(&self, peer: &str) -> fdo::Result<Vec<String>> {
        let id = self.link.resolve_pc(peer).map_err(failed)?;
        super::syncs::remote_shares(&id).await.map_err(failed)
    }

    /// Carpetas sincronizadas: (id del PC, nombre, local, remota, desde el
    /// otro PC, borra en destino).
    fn syncs(&self) -> Vec<kushare_dbus::SyncRow> {
        super::syncs::list()
            .into_iter()
            .map(|j| {
                (
                    j.peer,
                    j.peer_name,
                    j.local.to_string_lossy().into_owned(),
                    j.remote,
                    j.pull,
                    j.delete,
                )
            })
            .collect()
    }

    /// Nuevo par de carpetas sincronizadas; devuelve su número (desde 1).
    fn sync_add(
        &self,
        peer: &str,
        local: &str,
        remote: &str,
        pull: bool,
        delete: bool,
    ) -> fdo::Result<u32> {
        let id = self.link.resolve_pc(peer).map_err(failed)?;
        let name = self
            .link
            .manager
            .peers()
            .into_iter()
            .find(|p| p.device_id == id)
            .map(|p| p.device_name)
            .unwrap_or_default();
        let local = std::path::PathBuf::from(local);
        if !local.is_dir() {
            return Err(fdo::Error::InvalidArgs(format!(
                "{} no es una carpeta",
                local.display()
            )));
        }
        super::syncs::add(super::syncs::SyncJob {
            peer: id,
            peer_name: name,
            local,
            remote: remote.to_string(),
            pull,
            delete,
        })
        .map(|n| n as u32)
        .map_err(failed)
    }

    fn sync_remove(&self, number: u32) -> fdo::Result<()> {
        super::syncs::remove(number as usize)
            .map(|_| ())
            .map_err(failed)
    }

    /// Sincroniza un par (número desde 1) en segundo plano; el resultado se
    /// avisa con una notificación.
    fn sync_run(&self, number: u32) -> fdo::Result<()> {
        let job = super::syncs::list()
            .into_iter()
            .nth((number as usize).wrapping_sub(1))
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("no hay sincronización {number}")))?;
        tokio::spawn(super::syncs::run_and_notify(job));
        Ok(())
    }

    /// Cierra el daemon (como "Salir" en el tray).
    fn quit(&self) {
        tracing::info!("cierre pedido por D-Bus");
        let hotspot = self.link.hotspot.clone();
        let usbnet = self.link.usbnet.clone();
        let plugins = self.link.plugins.clone();
        let mounts = self.link.mounts.clone();
        let second_screen = self.link.second_screen.clone();
        tokio::spawn(async move {
            // Dejar que la respuesta D-Bus salga antes de terminar.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            mounts.unmount_all();
            second_screen.shutdown().await;
            usbnet.stop().await;
            plugins.stop_all().await;
            // La red compartida: que el ayudante la desmonte y quitar el
            // puente de NetworkManager.
            hotspot.stop().await;
            std::process::exit(0);
        });
    }

    /// Busca dispositivos en la red durante `seconds` (no hay escaneo
    /// continuo). Los resultados se leen con `Discovered`.
    fn scan(&self, seconds: u32) -> fdo::Result<()> {
        let seconds = seconds.clamp(1, 300);
        self.link
            .scan(std::time::Duration::from_secs(u64::from(seconds)))
            .map_err(failed)
    }

    #[zbus(property)]
    fn scanning(&self) -> bool {
        self.link.is_scanning()
    }

    /// Dispositivos visibles por mDNS aún no emparejados: (id, nombre, dirección).
    fn discovered(&self) -> Vec<(String, String, String)> {
        self.link
            .discovered_unpaired()
            .into_iter()
            .map(|s| (s.device_id, s.device_name, s.addr.to_string()))
            .collect()
    }

    /// Direcciones de enlace conocidas (emparejados y vistos por mDNS):
    /// (id, nombre, tipo, `ip:puerto`, emparejado, conectado).
    fn link_addresses(&self) -> Vec<kushare_dbus::LinkAddressRow> {
        self.link.link_addresses()
    }

    /// Devuelve el device_id, o la dirección (Bluetooth o IP:puerto) si se
    /// empareja sin haberlo visto (el device_id se conoce al llegar el PIN).
    fn pair(&self, peer: &str) -> fdo::Result<String> {
        if peer.trim().parse::<kushare_transfer::bt::Address>().is_ok()
            || peer.trim().parse::<std::net::SocketAddr>().is_ok()
        {
            self.link.pair(peer).map_err(failed)?;
            return Ok(peer.trim().to_string());
        }
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link.pair(&id).map_err(failed)?;
        Ok(id)
    }

    fn respond_pairing(&self, peer: &str, accept: bool) -> fdo::Result<bool> {
        // Quien pide emparejarse puede no estar en ningún escaneo (otro PC
        // que nos encontró él): se acepta también su id tal cual llegó en
        // `pairing_requested`.
        let id = self.link.resolve(peer).unwrap_or_else(|_| peer.to_string());
        Ok(self.link.manager.respond_pairing(&id, accept))
    }

    fn unpair(&self, peer: &str) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link.manager.unpair(&id).map_err(failed)?;
        // Sus permisos permanentes se van con él.
        let _ = self.link.remote_permission.forget(&id);
        let _ = super::screen::set_always(&id, false);
        Ok(())
    }

    /// Retira el permiso de un teléfono para controlar este PC (también
    /// «Permitir siempre»): la próxima vez se vuelve a preguntar.
    fn forget_remote_control(&self, peer: &str) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link.remote_permission.forget(&id).map_err(failed)
    }

    fn set_direction(&self, peer: &str, direction: &str, enabled: bool) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link
            .manager
            .set_direction(&id, parse_direction(direction)?, enabled)
            .map_err(failed)
    }

    fn set_app_blocked(
        &self,
        peer: &str,
        direction: &str,
        app_id: &str,
        blocked: bool,
    ) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link
            .manager
            .set_app_blocked(&id, parse_direction(direction)?, app_id, blocked)
            .map_err(failed)
    }

    fn apps(&self, peer: &str) -> fdo::Result<AppsReply> {
        let id = self.link.resolve(peer).map_err(failed)?;
        let info = self
            .link
            .manager
            .peers()
            .into_iter()
            .find(|p| p.device_id == id)
            .ok_or_else(|| fdo::Error::Failed(format!("{id} no está emparejado")))?;
        Ok((
            self.link.manager.local_apps(),
            info.peer_apps,
            info.outgoing_blocked,
            info.incoming_blocked,
        ))
    }

    fn peer_state(&self, peer: &str) -> fdo::Result<PeerStateReply> {
        let id = self.link.resolve(peer).map_err(failed)?;
        Ok(peer_state_reply(&self.link.features.peer_state(&id)))
    }

    fn media_command(&self, peer: &str, player: &str, action: &str) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        let action = parse_media_action(action)?;
        self.link
            .features
            .media_command(&id, player, action)
            .map_err(failed)
    }

    fn set_audio_output(&self, peer: &str, output: &str) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link
            .features
            .set_audio_output(&id, output)
            .map_err(failed)
    }

    async fn cameras(&self, peer: &str) -> fdo::Result<Vec<kushare_dbus::CameraRow>> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let cameras = self.link.features.cameras(&id).await.map_err(failed)?;
        Ok(camera_rows(&cameras))
    }

    async fn webcam_start(&self, peer: &str, camera: &str, backend: &str) -> fdo::Result<String> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let backend = super::webcam::Backend::parse(backend)
            .ok_or_else(|| fdo::Error::InvalidArgs("motor: auto, v4l2 o pipewire".into()))?;
        self.link
            .features
            .webcam_start(&id, camera, backend)
            .await
            .map_err(failed)
    }

    async fn mic_start(&self, peer: &str, make_default: bool) -> fdo::Result<String> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link
            .features
            .mic_start(&id, make_default)
            .await
            .map_err(failed)
    }

    fn mic_stop(&self) {
        self.link.features.mic_stop();
    }

    fn mic_status(&self) -> kushare_dbus::MicRow {
        self.link.features.mic_status()
    }

    async fn dtmf(&self, peer: &str, digits: &str) -> fdo::Result<String> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link
            .features
            .dtmf(&id, digits)
            .await
            .map(str::to_string)
            .map_err(failed)
    }

    fn webcam_stop(&self) {
        self.link.features.webcam_stop();
    }

    fn webcam_status(&self) -> kushare_dbus::WebcamRow {
        self.link.features.webcam_status()
    }

    // --- Compartir internet (punto de acceso Wi-Fi) ----------------------

    fn hotspot_status(&self) -> kushare_dbus::HotspotRow {
        let st = self.link.hotspot.status();
        (
            st.active,
            st.starting,
            st.ssid,
            st.password,
            st.band,
            st.clients,
            st.error,
            st.alternative,
            st.switched,
        )
    }

    /// Enciende el punto de acceso en segundo plano: polkit puede tardar lo
    /// que tarde el usuario en escribir la contraseña, más que el tiempo de
    /// espera de D-Bus. El resultado se ve en `hotspot_status`.
    fn hotspot_start(&self) {
        let hotspot = self.link.hotspot.clone();
        hotspot.set_auto_antenna(self.link.features.settings.get().hotspot_auto_antenna);
        hotspot.mark_starting();
        tokio::spawn(async move {
            if let Err(err) = hotspot.start().await {
                tracing::info!(%err, "no se pudo encender el punto de acceso");
            }
        });
    }

    /// Fija la antena alternativa de la red del PC y enciende la red.
    fn hotspot_switch_antenna(&self) {
        let hotspot = self.link.hotspot.clone();
        hotspot.mark_starting();
        tokio::spawn(async move {
            if let Err(err) = hotspot.switch_antenna_and_start().await {
                tracing::info!(%err, "no se pudo cambiar de antena");
            }
        });
    }

    async fn hotspot_stop(&self) {
        self.link.hotspot.stop().await;
    }

    /// Nombre de la red (vacío = el de por defecto) y clave WPA2.
    fn hotspot_set_config(&self, ssid: &str, password: &str) -> fdo::Result<()> {
        self.link
            .hotspot
            .set_config(ssid, password)
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))
    }

    fn hotspot_clients(&self) -> Vec<kushare_dbus::HotspotClientRow> {
        self.link
            .hotspot
            .clients()
            .into_iter()
            .map(|c| {
                // ¿Es un dispositivo emparejado? (anunció esa IP por el enlace).
                let kushare = self.kushare_name(&c.ip);
                let is_kushare = kushare.is_some();
                (
                    c.mac,
                    c.ip,
                    kushare.unwrap_or(c.hostname),
                    c.vendor,
                    c.random,
                    c.signal,
                    c.connected_secs,
                    c.list.to_string(),
                    is_kushare,
                )
            })
            .collect()
    }

    fn hotspot_acl(&self) -> kushare_dbus::HotspotAclRow {
        let acl = self.link.hotspot.acl();
        let pairs = |l: Vec<super::hotspot::AclEntry>| {
            l.into_iter().map(|e| (e.mac, e.label)).collect::<Vec<_>>()
        };
        (
            acl.mode.as_str().to_string(),
            pairs(acl.deny),
            pairs(acl.allow),
        )
    }

    async fn hotspot_set_filter(&self, mode: &str) -> fdo::Result<()> {
        let mode = super::hotspot_shared::AclMode::parse(mode).ok_or_else(|| {
            fdo::Error::InvalidArgs(format!("modo no válido: {mode} (off, deny, allow)"))
        })?;
        self.link.hotspot.set_acl_mode(mode).await.map_err(failed)
    }

    async fn hotspot_block(&self, mac: &str, label: &str) -> fdo::Result<()> {
        let label = self.client_label(mac, label);
        self.link
            .hotspot
            .block(mac, &label)
            .await
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))
    }

    async fn hotspot_allow(&self, mac: &str, label: &str) -> fdo::Result<()> {
        let label = self.client_label(mac, label);
        self.link
            .hotspot
            .allow(mac, &label)
            .await
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))
    }

    async fn hotspot_unlist(&self, mac: &str) -> fdo::Result<()> {
        self.link
            .hotspot
            .unlist(mac)
            .await
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))
    }

    fn hotspot_random_password(&self) -> String {
        super::hotspot_shared::random_password(12)
    }

    async fn wifi_adapters(&self) -> kushare_dbus::AdaptersReply {
        let planned = self.link.hotspot.planned_iface().await;
        let rows = super::hotspot::wifi_adapters()
            .await
            .into_iter()
            .map(|a| {
                let detail = if !a.ap {
                    "no admite punto de acceso"
                } else if a.connected {
                    "Wi-Fi del PC: la red va en su mismo canal"
                } else {
                    "libre: la red va entera en él"
                };
                let in_use = a.iface.is_some() && a.iface == planned;
                (
                    a.mac,
                    a.iface.unwrap_or_default(),
                    a.label,
                    in_use,
                    a.ap,
                    detail.to_string(),
                )
            })
            .collect();
        (self.link.hotspot.adapter(), rows)
    }

    async fn set_wifi_adapter(&self, spec: &str) -> fdo::Result<String> {
        let chosen = self
            .link
            .hotspot
            .set_adapter(spec)
            .await
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        Ok(chosen.map_or_else(|| "automático".into(), |a| a.label))
    }

    async fn bt_adapters(&self) -> kushare_dbus::AdaptersReply {
        let rows = super::bt_adapter::list()
            .await
            .into_iter()
            .map(|a| {
                let detail = if a.powered { "" } else { "apagado" };
                (
                    a.address,
                    a.name,
                    a.label,
                    a.in_use,
                    a.powered,
                    detail.to_string(),
                )
            })
            .collect();
        (self.link.features.settings.get().bt_adapter, rows)
    }

    async fn set_bt_adapter(&self, spec: &str) -> fdo::Result<String> {
        let chosen = self
            .link
            .set_bt_adapter(spec)
            .await
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        Ok(chosen.map_or_else(|| "automático".into(), |a| a.label))
    }

    /// Texto del QR (`WIFI:T:WPA;S:…;P:…;;`).
    fn hotspot_qr(&self) -> String {
        self.link.hotspot.qr()
    }

    /// Manda la red al teléfono para que ofrezca conectarse.
    fn hotspot_send(&self, peer: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let st = self.link.hotspot.status();
        self.link
            .features
            .send_wifi_network(&id, &st.ssid, &st.password)
            .map_err(failed)
    }

    // --- Compartir internet por cable USB --------------------------------

    fn usbnet_start(&self, peer: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let usbnet = self.link.usbnet.clone();
        let features = self.link.features.clone();
        usbnet.mark_starting();
        tokio::spawn(async move {
            if let Err(err) = usbnet.start(features, id).await {
                tracing::info!(%err, "no se pudo compartir internet por USB");
            }
        });
        Ok(())
    }

    async fn usbnet_stop(&self) {
        self.link.usbnet.stop().await;
    }

    /// Plugins instalados con su estado y tarjetas, en JSON
    /// (`Vec<kushare_plugin::PluginInfo>`). Vuelve a mirar las carpetas.
    fn plugins(&self) -> fdo::Result<String> {
        self.link.plugins.rescan();
        serde_json::to_string(&self.link.plugins.list()).map_err(|e| failed(e.into()))
    }

    fn plugin_set_enabled(&self, id: &str, enabled: bool) -> fdo::Result<()> {
        self.link.plugins.set_enabled(id, enabled).map_err(failed)
    }

    fn plugin_action(&self, id: &str, card: &str, action: &str) -> fdo::Result<()> {
        // Plugin del teléfono: el botón viaja por el enlace.
        if let Some((device_id, plugin)) = kushare_plugin::PluginInfo::split_remote(id) {
            if !self.link.manager.is_connected(device_id) {
                return Err(fdo::Error::Failed("el teléfono no está conectado".into()));
            }
            self.link.manager.send_feature(
                device_id,
                kushare_link::pb::Feature {
                    kind: Some(kushare_link::pb::feature::Kind::PluginAction(
                        kushare_link::pb::PluginAction {
                            plugin: plugin.to_string(),
                            card: card.to_string(),
                            action: action.to_string(),
                        },
                    )),
                },
            );
            return Ok(());
        }
        self.link.plugins.action(id, card, action).map_err(failed)
    }

    fn usbnet_status(&self) -> kushare_dbus::UsbNetRow {
        let (st, rx, tx) = self.link.usbnet.status();
        (st.active, st.starting, rx, tx, st.error)
    }

    fn qr_scan(&self, peer: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link.features.qr_scan(&id).map_err(failed)
    }

    fn qr_history(&self) -> Vec<kushare_dbus::QrRow> {
        self.link
            .features
            .qr
            .list()
            .into_iter()
            .map(|e| {
                let kind = super::qr::QrKind::of(&e.text).name().to_string();
                (e.text, e.format, e.date_ms, kind, e.device)
            })
            .collect()
    }

    fn qr_open(&self, index: u32) -> fdo::Result<()> {
        let entry = self.qr_entry(index)?;
        super::qr::open_url(&entry.text).map_err(failed)
    }

    fn qr_copy(&self, index: u32) -> fdo::Result<()> {
        let entry = self.qr_entry(index)?;
        self.link
            .features
            .clipboard
            .copy_text(&entry.text)
            .map_err(failed)
    }

    fn qr_save(&self, index: u32) -> fdo::Result<String> {
        let entry = self.qr_entry(index)?;
        super::qr::save_to_downloads(&entry)
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    fn qr_forget(&self, index: i32) {
        self.link.features.qr.forget(index);
    }

    /// Pide al teléfono que se abra como segunda pantalla de este PC
    /// (`output` no vacío = reflejar esa pantalla).
    fn second_screen(&self, peer: &str, output: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link.second_screen.offer(&id, output).map_err(failed)
    }

    /// Cierra la segunda pantalla.
    fn second_screen_stop(&self, peer: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link.second_screen.close(&id);
        Ok(())
    }

    /// Bloquea la pantalla de un dispositivo vinculado (teléfono o PC).
    fn lock_device(&self, peer: &str) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link
            .features
            .send_key(&id, "lock-screen", "", Vec::new())
            .map_err(failed)
    }

    /// Escribe texto y/o pulsa una tecla en otro dispositivo.
    fn send_key(
        &self,
        peer: &str,
        key: &str,
        text: &str,
        modifiers: Vec<String>,
    ) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link
            .features
            .send_key(&id, key, text, modifiers)
            .map_err(failed)
    }

    /// Mueve el ratón de otro dispositivo (relativo) y pulsa botones.
    fn send_pointer(
        &self,
        peer: &str,
        dx: f64,
        dy: f64,
        press: u32,
        release: u32,
        scroll_y: f64,
    ) -> fdo::Result<()> {
        let id = self.link.resolve(peer).map_err(failed)?;
        self.link
            .features
            .send_pointer(
                &id,
                pb::PointerInput {
                    dx: dx as f32,
                    dy: dy as f32,
                    press,
                    release,
                    scroll_y: scroll_y as f32,
                    ..Default::default()
                },
            )
            .map_err(failed)
    }

    fn find_phone(&self, peer: &str, ring: bool) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link.features.find_phone(&id, ring).map_err(failed)
    }

    fn set_ringer(&self, peer: &str, mode: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let mode = match mode {
            "normal" | "sonido" => pb::Ringer::Normal,
            "vibrate" | "vibrar" | "vibración" => pb::Ringer::Vibrate,
            "silent" | "silencio" => pb::Ringer::Silent,
            other => {
                return Err(fdo::Error::InvalidArgs(format!(
                    "modo {other:?} inválido: normal, vibrate o silent"
                )));
            }
        };
        self.link.features.set_ringer(&id, mode).map_err(failed)
    }

    fn call_command(&self, peer: &str, action: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let action = match action {
            "answer" | "contestar" => pb::CallAction::CallAnswer,
            "reject" | "rechazar" => pb::CallAction::CallReject,
            "hangup" | "colgar" => pb::CallAction::CallHangup,
            "mute" | "silenciar" => pb::CallAction::CallMute,
            "unmute" => pb::CallAction::CallUnmute,
            other => {
                return Err(fdo::Error::InvalidArgs(format!(
                    "acción {other:?} inválida: answer, reject, hangup, mute o unmute"
                )));
            }
        };
        self.link.features.call_command(&id, action).map_err(failed)
    }

    async fn photos(
        &self,
        peer: &str,
        offset: u32,
        limit: u32,
    ) -> fdo::Result<(u32, Vec<PhotoRow>)> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let (total, photos) = self
            .link
            .features
            .photos(&id, offset, limit)
            .await
            .map_err(failed)?;
        Ok((total, photos.into_iter().map(photo_row).collect()))
    }

    fn cached_photos(&self, peer: &str) -> fdo::Result<(u32, Vec<PhotoRow>)> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let (total, photos) = self.link.features.cached_photos(&id);
        Ok((total, photos.into_iter().map(photo_row).collect()))
    }

    async fn fetch_photo(&self, peer: &str, id: &str) -> fdo::Result<String> {
        let peer_id = self.link.resolve_phone(peer).map_err(failed)?;
        let path = self
            .link
            .features
            .fetch_photo(&peer_id, id)
            .await
            .map_err(failed)?;
        Ok(path.to_string_lossy().to_string())
    }

    async fn save_photo(&self, peer: &str, id: &str, dest: &str) -> fdo::Result<String> {
        let peer_id = self.link.resolve_phone(peer).map_err(failed)?;
        let features = &self.link.features;
        let path = if dest.is_empty() {
            features.save_photo_to_downloads(&peer_id, id).await
        } else {
            let cached = features.fetch_photo(&peer_id, id).await.map_err(failed)?;
            let mut target = std::path::PathBuf::from(dest);
            if target.is_dir() {
                target.push(super::features::original_name(&cached));
            }
            std::fs::copy(&cached, &target)
                .map(|_| target)
                .map_err(Into::into)
        }
        .map_err(failed)?;
        Ok(path.to_string_lossy().to_string())
    }

    async fn delete_photo(&self, peer: &str, id: &str) -> fdo::Result<String> {
        let peer_id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link
            .features
            .delete_photo(&peer_id, id)
            .await
            .map_err(failed)
    }

    async fn sms_threads(
        &self,
        peer: &str,
        offset: u32,
        limit: u32,
    ) -> fdo::Result<(u32, Vec<SmsThreadRow>)> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let t = self
            .link
            .features
            .sms_threads(&id, offset, limit)
            .await
            .map_err(failed)?;
        Ok((
            t.total,
            t.threads
                .into_iter()
                .map(|t| {
                    (
                        t.thread_id,
                        t.address,
                        t.name,
                        t.snippet,
                        t.date_ms,
                        t.unread,
                        t.count,
                        t.outgoing,
                    )
                })
                .collect(),
        ))
    }

    async fn sms_messages(
        &self,
        peer: &str,
        thread_id: &str,
        limit: u32,
        before_ms: i64,
    ) -> fdo::Result<Vec<SmsRow>> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let msgs = self
            .link
            .features
            .sms_messages(&id, thread_id, limit, before_ms)
            .await
            .map_err(failed)?;
        Ok(msgs
            .into_iter()
            .map(|m| {
                (
                    m.id, m.address, m.body, m.date_ms, m.outgoing, m.read, m.failed,
                )
            })
            .collect())
    }

    async fn phone_files(&self, peer: &str, path: &str) -> fdo::Result<Vec<kushare_dbus::FsRow>> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let entries = self
            .link
            .features
            .phone_fs_list(&id, path)
            .await
            .map_err(failed)?;
        Ok(entries
            .into_iter()
            .map(|e| (e.name, e.dir, e.size, e.modified_ms))
            .collect())
    }

    fn phone_files_get(&self, peer: &str, paths: Vec<String>) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        if paths.is_empty() {
            return Err(fdo::Error::Failed("no hay archivos que descargar".into()));
        }
        let link = self.link.clone();
        tokio::spawn(async move {
            let name = match paths.as_slice() {
                [one] => one.rsplit('/').next().unwrap_or(one).to_string(),
                many => format!("{} archivos", many.len()),
            };
            if let Err(err) = link.features.phone_fs_get(&id, paths).await {
                tracing::warn!(?err, "falló la descarga del explorador");
                link.files.report_failure(&id, &name, &format!("{err:#}"));
            }
        });
        Ok(())
    }

    fn phone_files_put(&self, peer: &str, paths: Vec<String>, dest_dir: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let dest = kushare_link::fs::normalize(dest_dir).map_err(failed)?;
        // "" significaría «Descargas»: la raíz se pide como ".".
        let dest = match dest.to_string_lossy().into_owned() {
            d if d.is_empty() => ".".to_string(),
            d => d,
        };
        self.link
            .files
            .send_to(
                &id,
                paths.into_iter().map(std::path::PathBuf::from).collect(),
                dest,
            )
            .map_err(failed)
    }

    async fn phone_files_mkdir(&self, peer: &str, path: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link
            .features
            .phone_fs_mkdir(&id, path)
            .await
            .map_err(failed)
    }

    async fn send_sms(&self, peer: &str, address: &str, body: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link
            .features
            .send_sms(&id, address, body)
            .await
            .map_err(failed)
    }

    async fn call_log(&self, peer: &str, limit: u32) -> fdo::Result<Vec<CallLogRow>> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let entries = self
            .link
            .features
            .call_log(&id, limit)
            .await
            .map_err(failed)?;
        let photos = self
            .link
            .features
            .contact_photos(&id, entries.iter().map(|e| e.photo_key.clone()))
            .await;
        Ok(entries
            .into_iter()
            .map(|e| {
                let kind = match e.r#type() {
                    pb::CallType::Incoming => "incoming",
                    pb::CallType::Outgoing => "outgoing",
                    pb::CallType::Missed => "missed",
                    pb::CallType::Rejected => "rejected",
                    pb::CallType::Blocked => "blocked",
                    pb::CallType::Voicemail => "voicemail",
                };
                let photo = photos
                    .get(&e.photo_key)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (
                    e.number,
                    e.name,
                    e.date_ms,
                    e.duration_s,
                    kind.to_string(),
                    photo,
                )
            })
            .collect())
    }

    async fn contacts(&self, peer: &str, refresh: bool) -> fdo::Result<Vec<ContactRow>> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let features = &self.link.features;
        let list = features.contacts(&id, refresh).await.map_err(failed)?;
        Ok(list
            .into_iter()
            .map(|c| {
                let photo = features
                    .cached_contact_photo(&id, &c.photo_key)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (c.name, c.numbers, c.starred, photo)
            })
            .collect())
    }

    async fn dial(&self, peer: &str, number: &str) -> fdo::Result<()> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        self.link.features.dial(&id, number).await.map_err(failed)
    }

    async fn phone_notifications(&self, peer: &str) -> fdo::Result<Vec<PhoneNotificationRow>> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let list = self
            .link
            .features
            .phone_notifications(&id)
            .await
            .map_err(failed)?;
        Ok(list
            .into_iter()
            .map(|(n, icon)| {
                (
                    n.key,
                    n.app_id,
                    n.app_name,
                    n.title,
                    n.text,
                    n.timestamp_ms,
                    icon.map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    n.actions
                        .into_iter()
                        .map(|a| (a.id, a.label, a.is_reply))
                        .collect(),
                )
            })
            .collect())
    }

    fn dismiss_phone_notification(&self, peer: &str, key: &str) -> fdo::Result<()> {
        let id = self.connected(peer)?;
        self.link.manager.dismiss_remote_notification(&id, key);
        Ok(())
    }

    fn phone_notification_action(&self, peer: &str, key: &str, action_id: &str) -> fdo::Result<()> {
        let id = self.connected(peer)?;
        self.link.manager.invoke_remote_action(&id, key, action_id);
        Ok(())
    }

    fn phone_notification_reply(
        &self,
        peer: &str,
        key: &str,
        action_id: &str,
        text: &str,
    ) -> fdo::Result<()> {
        let id = self.connected(peer)?;
        self.link.manager.reply_remote(&id, key, action_id, text);
        Ok(())
    }

    async fn wallpaper(&self, peer: &str, refresh: bool) -> fdo::Result<(String, Vec<u32>)> {
        let id = self.link.resolve_phone(peer).map_err(failed)?;
        let w = self
            .link
            .features
            .wallpaper(&id, refresh)
            .await
            .map_err(failed)?;
        Ok((
            w.path
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            w.colors,
        ))
    }

    async fn local_audio(&self) -> (Vec<OutputRow>, Vec<OutputRow>) {
        let (outputs, inputs) = super::features::local_audio().await;
        let rows = |v: Vec<pb::AudioOutput>| -> Vec<OutputRow> {
            v.into_iter().map(|o| (o.id, o.name, o.active)).collect()
        };
        (rows(outputs), rows(inputs))
    }

    async fn set_local_audio(&self, kind: &str, id: &str) -> fdo::Result<()> {
        match kind {
            "output" => super::features::set_local_output(id).await,
            "input" => super::features::set_local_input(id).await,
            other => {
                return Err(fdo::Error::InvalidArgs(format!(
                    "tipo {other:?} inválido: output o input"
                )));
            }
        }
        .map_err(failed)
    }

    fn clipboard_history(&self) -> Vec<ClipRow> {
        self.link
            .features
            .clipboard
            .history()
            .into_iter()
            .map(|e| (e.text, e.timestamp_ms, e.source))
            .collect()
    }

    fn clipboard_copy(&self, text: &str) -> fdo::Result<()> {
        self.link.features.clipboard.copy_text(text).map_err(failed)
    }

    fn clipboard_copy_file(&self, path: &str) -> fdo::Result<()> {
        self.link
            .features
            .clipboard
            .copy_file(std::path::Path::new(path))
            .map_err(failed)
    }

    fn clipboard_forget(&self, index: i32) {
        self.link
            .features
            .clipboard
            .forget(usize::try_from(index).ok());
    }

    fn settings(&self) -> Vec<(String, bool)> {
        let s = self.link.features.settings.get();
        super::settings::NAMES
            .iter()
            .map(|n| (n.to_string(), s.get(n).unwrap_or_default()))
            .collect()
    }

    fn set_setting(&self, name: &str, enabled: bool) -> fdo::Result<()> {
        self.link
            .features
            .settings
            .set(name, enabled)
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        if name == "clipboard-history" && !enabled {
            self.link.features.clipboard.history_disabled();
        }
        if name == "phone-mpris" {
            self.link.phone_mpris.refresh();
        }
        Ok(())
    }

    async fn check_update(&self, force: bool) -> fdo::Result<UpdateRow> {
        let release = self.link.updates.check(force).await.map_err(failed)?;
        let kind = tokio::task::spawn_blocking(crate::update::package_kind)
            .await
            .ok()
            .flatten();
        let (asset_name, asset_url) = kind
            .and_then(|k| crate::update::pick_asset(&release, k))
            .cloned()
            .unwrap_or_default();
        Ok((
            crate::update::CURRENT.to_string(),
            release.version,
            release.page,
            asset_name,
            asset_url,
        ))
    }

    async fn download_update(&self) -> fdo::Result<String> {
        let release = self.link.updates.check(false).await.map_err(failed)?;
        if !crate::update::is_newer(&release.version, crate::update::CURRENT) {
            return Err(fdo::Error::Failed("ya tienes la última versión".into()));
        }
        let path = tokio::task::spawn_blocking(move || {
            let kind = crate::update::package_kind()
                .ok_or_else(|| anyhow::anyhow!("kushare no está instalado desde un paquete"))?;
            let asset = crate::update::pick_asset(&release, kind)
                .ok_or_else(|| anyhow::anyhow!("el release no trae paquete para este sistema"))?
                .clone();
            let dir = directories::UserDirs::new()
                .and_then(|d| d.download_dir().map(std::path::Path::to_path_buf))
                .unwrap_or_else(std::env::temp_dir);
            crate::update::download(&release, &asset, &dir)
        })
        .await
        .map_err(|e| fdo::Error::Failed(e.to_string()))?
        .map_err(failed)?;
        Ok(path.to_string_lossy().to_string())
    }

    /// Conecta/desconecta el audio Bluetooth del teléfono (A2DP + HFP) con
    /// el PC: su música y sus llamadas se oyen aquí. Devuelve los perfiles
    /// que quedaron conectados/desconectados ("multimedia", "llamadas").
    async fn phone_audio(&self, peer: &str, enable: bool) -> fdo::Result<Vec<String>> {
        let id = self.link.resolve(peer).map_err(failed)?;
        let address = self
            .link
            .manager
            .peers()
            .into_iter()
            .find(|p| p.device_id == id)
            .and_then(|p| p.bt_address)
            .ok_or_else(|| {
                fdo::Error::Failed(
                    "no se conoce la dirección Bluetooth del teléfono (emparéjalo por Bluetooth)"
                        .into(),
                )
            })?;
        super::features::phone_audio(&address, enable)
            .await
            .map(|v| v.into_iter().map(str::to_string).collect())
            .map_err(failed)
    }

    #[zbus(signal)]
    async fn sms_changed(
        emitter: &SignalEmitter<'_>,
        peer_id: &str,
        thread_id: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn clipboard_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn qr_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Cambió el estado o la configuración del punto de acceso.
    #[zbus(signal)]
    async fn hotspot_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn usbnet_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Cambió el estado o las tarjetas de algún plugin.
    #[zbus(signal)]
    async fn plugins_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn phone_notifications_changed(
        emitter: &SignalEmitter<'_>,
        peer_id: &str,
    ) -> zbus::Result<()>;

    /// La galería del peer tiene fotos nuevas.
    #[zbus(signal)]
    async fn photos_changed(emitter: &SignalEmitter<'_>, peer_id: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn peer_state_changed(emitter: &SignalEmitter<'_>, peer_id: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn pairing_requested(
        emitter: &SignalEmitter<'_>,
        peer_id: &str,
        name: &str,
        pin: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn pairing_finished(
        emitter: &SignalEmitter<'_>,
        peer_id: &str,
        name: &str,
        accepted: bool,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn peers_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Interfaces publicadas: una en el bus de sesión (Linux) o una por cliente
/// conectado al socket local (Windows, macOS). Las señales van a todas.
#[derive(Clone, Default)]
struct Published {
    list: Arc<Mutex<Vec<Entry>>>,
    next_id: Arc<std::sync::atomic::AtomicU64>,
}

#[derive(Clone)]
struct Entry {
    id: u64,
    iface: zbus::object_server::InterfaceRef<DaemonApi>,
    /// Cliente p2p: si una señal falla es que se fue, y se quita.
    p2p: bool,
}

impl Published {
    fn add(&self, iface: zbus::object_server::InterfaceRef<DaemonApi>, p2p: bool) {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.list
            .lock()
            .expect("mutex envenenado")
            .push(Entry { id, iface, p2p });
    }

    fn snapshot(&self) -> Vec<Entry> {
        self.list.lock().expect("mutex envenenado").clone()
    }

    fn remove(&self, id: u64) {
        self.list
            .lock()
            .expect("mutex envenenado")
            .retain(|e| e.id != id);
    }
}

/// Emite una señal a todos los clientes: `broadcast!(published, |e| DaemonApi::x(e))`.
macro_rules! broadcast {
    ($published:expr, |$e:ident| $call:expr) => {{
        for entry in $published.snapshot() {
            let $e = entry.iface.signal_emitter();
            if let Err(err) = $call.await {
                if entry.p2p {
                    $published.remove(entry.id);
                } else {
                    tracing::debug!(?err, "no se pudo emitir la señal D-Bus");
                }
            }
        }
    }};
}

/// Lo que mantiene viva la API (soltarlo la cierra).
pub struct Served {
    _published: Published,
    _connection: Option<zbus::Connection>,
}

/// Publica la API: en el bus de sesión (Linux) o en el socket local
/// ([`kushare_dbus::ipc`]). Falla si ya hay otro daemon.
pub async fn serve(link: LinkHandle) -> anyhow::Result<Served> {
    let mut events = link.events.subscribe();
    let clipboard_changes = link.features.clipboard.subscribe();
    let qr_changes = link.features.qr.subscribe();
    let hotspot_changes = link.hotspot.subscribe();
    let usbnet_changes = link.usbnet.subscribe();
    let plugins_changes = link.plugins.subscribe();
    let published = Published::default();

    #[cfg(target_os = "linux")]
    let connection = {
        let connection = zbus::connection::Builder::session()?
            .serve_at(OBJECT_PATH, DaemonApi { link })?
            .build()
            .await?;
        connection
            .request_name_with_flags(
                kushare_dbus::BUS_NAME,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .await
            .map_err(|e| anyhow::anyhow!("¿ya hay otro daemon de kushare corriendo? ({e})"))?;
        let iface = connection
            .object_server()
            .interface::<_, DaemonApi>(OBJECT_PATH)
            .await?;
        published.add(iface, false);
        Some(connection)
    };

    #[cfg(not(target_os = "linux"))]
    let connection = {
        let path = kushare_dbus::ipc::socket_path();
        let listener = kushare_dbus::local_socket::Listener::bind(&path)
            .map_err(|e| anyhow::anyhow!("¿ya hay otro daemon de kushare corriendo? ({e})"))?;
        let published = published.clone();
        tokio::spawn(async move {
            loop {
                let stream = match listener.accept().await {
                    Ok(stream) => stream,
                    Err(err) => {
                        tracing::warn!(%err, "API local: no se pudo aceptar un cliente");
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        continue;
                    }
                };
                let (link, published) = (link.clone(), published.clone());
                tokio::spawn(async move {
                    let result = async {
                        let connection = kushare_dbus::ipc::server_builder(stream)?
                            .serve_at(OBJECT_PATH, DaemonApi { link })?
                            .build()
                            .await?;
                        let iface = connection
                            .object_server()
                            .interface::<_, DaemonApi>(OBJECT_PATH)
                            .await?;
                        published.add(iface, true);
                        zbus::Result::Ok(())
                    }
                    .await;
                    if let Err(err) = result {
                        tracing::debug!(%err, "API local: cliente rechazado");
                    }
                });
            }
        });
        tracing::info!(path = %path.display(), "API del daemon en el socket local");
        None
    };

    for (mut changes, kind) in [
        (clipboard_changes, Change::Clipboard),
        (qr_changes, Change::Qr),
        (hotspot_changes, Change::Hotspot),
        (usbnet_changes, Change::UsbNet),
        (plugins_changes, Change::Plugins),
    ] {
        let published = published.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                match kind {
                    Change::Clipboard => broadcast!(published, |e| DaemonApi::clipboard_changed(e)),
                    Change::Qr => broadcast!(published, |e| DaemonApi::qr_changed(e)),
                    Change::Hotspot => broadcast!(published, |e| DaemonApi::hotspot_changed(e)),
                    Change::UsbNet => broadcast!(published, |e| DaemonApi::usbnet_changed(e)),
                    Change::Plugins => {
                        broadcast!(published, |e| DaemonApi::plugins_changed(e));
                        // Los plugins pueden mandar estado a menudo: como
                        // mucho una señal cada 300 ms.
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    }
                }
            }
        });
    }
    {
        let published = published.clone();
        tokio::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                broadcast!(published, |e| emit_event(e, &event));
            }
        });
    }
    Ok(Served {
        _published: published,
        _connection: connection,
    })
}

/// Qué avisa cada vigilante de cambios.
#[derive(Clone, Copy)]
enum Change {
    Clipboard,
    Qr,
    Hotspot,
    UsbNet,
    Plugins,
}

/// Señales de un evento del enlace.
async fn emit_event(emitter: &SignalEmitter<'_>, event: &LinkEvent) -> zbus::Result<()> {
    match event {
        LinkEvent::PairingRequested {
            device_id,
            device_name,
            pin,
            ..
        } => DaemonApi::pairing_requested(emitter, device_id, device_name, pin).await,
        LinkEvent::PairingFinished {
            device_id,
            device_name,
            accepted,
        } => DaemonApi::pairing_finished(emitter, device_id, device_name, *accepted).await,
        LinkEvent::PeerConnected { .. }
        | LinkEvent::PeerDisconnected { .. }
        | LinkEvent::PeerUnpaired { .. }
        | LinkEvent::ConfigChanged { .. } => {
            let peer = match event {
                LinkEvent::PeerConnected { device_id, .. }
                | LinkEvent::PeerDisconnected { device_id } => Some(device_id),
                _ => None,
            };
            let result = DaemonApi::peers_changed(emitter).await;
            if let Some(peer) = peer {
                let _ = DaemonApi::peer_state_changed(emitter, peer).await;
            }
            result
        }
        LinkEvent::NotificationPosted { device_id, .. }
        | LinkEvent::NotificationRemoved { device_id, .. } => {
            DaemonApi::phone_notifications_changed(emitter, device_id).await
        }
        LinkEvent::Feature { device_id, feature } => {
            use pb::feature::Kind as F;
            match &feature.kind {
                Some(
                    F::Battery(_)
                    | F::MediaPlayers(_)
                    | F::AudioOutputs(_)
                    | F::RingerMode(_)
                    | F::CallState(_)
                    | F::FindPhone(_)
                    | F::WebcamState(_)
                    | F::MicState(_),
                ) => DaemonApi::peer_state_changed(emitter, device_id).await,
                Some(F::PhotosChanged(_)) => DaemonApi::photos_changed(emitter, device_id).await,
                Some(F::SmsChanged(c)) => {
                    DaemonApi::sms_changed(emitter, device_id, &c.thread_id).await
                }
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

fn photo_row(p: super::features::PhotoEntry) -> PhotoRow {
    (
        p.info.id,
        p.info.name,
        p.info.date_ms,
        p.info.width,
        p.info.height,
        p.info.size,
        p.thumb.to_string_lossy().to_string(),
        p.original
            .map(|o| o.to_string_lossy().to_string())
            .unwrap_or_default(),
    )
}
