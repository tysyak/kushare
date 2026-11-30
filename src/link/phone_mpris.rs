//! Reproductores del teléfono como reproductores MPRIS del escritorio.
//!
//! Mientras el audio Bluetooth (A2DP) del teléfono está conectado a este PC
//! —su música suena aquí—, cada reproductor que el teléfono manda por el
//! enlace (`MediaPlayers`, con título, carátula y posición) se publica en el
//! bus de sesión como `org.mpris.MediaPlayer2.kushare.<nombre>_<id>`: lo ven
//! `playerctl`, las teclas multimedia, la barra del escritorio, etc., y sus
//! órdenes vuelven al teléfono como `MediaCommand`.
//!
//! El nombre empieza por [`BUS_PREFIX`] para que kushare no los vuelva a
//! mandar al teléfono como «reproductores del PC» (bucle).
//!
//! Ajuste `phone-mpris` (activado por defecto).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kushare_link::pb::{self, feature::Kind as F};
use kushare_link::{LinkEvent, LinkManager};
use tokio::sync::{broadcast, mpsc};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use super::features::Features;

/// Prefijo de los nombres que publica kushare (se excluyen al leer los
/// reproductores locales).
pub const BUS_PREFIX: &str = "org.mpris.MediaPlayer2.kushare.";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";

/// UUID de los perfiles A2DP (fuente y receptor): el transporte de BlueZ
/// lleva uno de los dos según el lado.
const A2DP_UUIDS: [&str; 2] = [
    "0000110a-0000-1000-8000-00805f9b34fb",
    "0000110b-0000-1000-8000-00805f9b34fb",
];

pub struct PhoneMpris {
    refresh: mpsc::UnboundedSender<()>,
}

impl PhoneMpris {
    pub fn start(
        manager: LinkManager,
        features: Arc<Features>,
        events: &broadcast::Sender<LinkEvent>,
    ) -> Arc<Self> {
        let (refresh, refresh_rx) = mpsc::unbounded_channel();
        tokio::spawn(task(manager, features, events.subscribe(), refresh_rx));
        Arc::new(Self { refresh })
    }

    /// Volver a comprobar qué publicar (p. ej. tras cambiar el ajuste).
    pub fn refresh(&self) {
        let _ = self.refresh.send(());
    }
}

/// Un reproductor del teléfono, tal como se publica.
#[derive(Debug, Clone, PartialEq)]
struct Info {
    player: pb::MediaPlayer,
    /// Cuándo llegó (ms Unix): la posición se extrapola desde aquí.
    at_ms: i64,
    art: Option<PathBuf>,
    /// «TIDAL (Armor 28 Ultra)».
    identity: String,
}

impl Info {
    fn status(&self) -> &'static str {
        match self.player.state() {
            pb::PlaybackState::PlaybackPlaying => "Playing",
            pb::PlaybackState::PlaybackPaused => "Paused",
            _ => "Stopped",
        }
    }

    fn same_track(&self, other: &Self) -> bool {
        let (a, b) = (&self.player, &other.player);
        a.title == b.title
            && a.artist == b.artist
            && a.album == b.album
            && a.duration_ms == b.duration_ms
            && self.art == other.art
    }

    fn position_us(&self) -> i64 {
        let p = &self.player;
        let mut ms = p.position_ms;
        if p.state() == pb::PlaybackState::PlaybackPlaying {
            ms += (now_ms() - self.at_ms).max(0);
        }
        if p.duration_ms > 0 {
            ms = ms.min(p.duration_ms);
        }
        ms.max(0) * 1000
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

fn hash_of(parts: &[&str]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// Último elemento del nombre D-Bus: `<Nombre>_<hash>` (solo `[A-Za-z0-9_]`,
/// sin empezar por cifra).
fn bus_name(peer: &str, player: &pb::MediaPlayer) -> String {
    let mut label: String = player
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    if label.is_empty() || label.starts_with(|c: char| c.is_ascii_digit()) {
        label.insert(0, 'p');
    }
    let id = hash_of(&[peer, &player.id]) & 0xff_ffff;
    format!("{BUS_PREFIX}{label}_{id:06x}")
}

fn owned<'a>(v: impl Into<Value<'a>>) -> OwnedValue {
    v.into()
        .try_to_owned()
        .expect("los valores de MPRIS no llevan descriptores")
}

/// `org.mpris.MediaPlayer2`.
struct Root {
    identity: String,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> String {
        self.identity.clone()
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        "kushare".into()
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

/// `org.mpris.MediaPlayer2.Player`: las órdenes van al teléfono.
struct Player {
    features: Arc<Features>,
    peer: String,
    info: Info,
}

impl Player {
    fn send(&self, action: pb::MediaAction) {
        if let Err(err) = self
            .features
            .media_command(&self.peer, &self.info.player.id, action)
        {
            tracing::info!(?err, "orden MPRIS para el teléfono fallida");
        }
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        self.send(pb::MediaAction::MediaNext);
    }
    fn previous(&self) {
        self.send(pb::MediaAction::MediaPrevious);
    }
    fn pause(&self) {
        self.send(pb::MediaAction::MediaPause);
    }
    fn play_pause(&self) {
        self.send(pb::MediaAction::MediaPlayPause);
    }
    fn stop(&self) {
        self.send(pb::MediaAction::MediaStop);
    }
    fn play(&self) {
        self.send(pb::MediaAction::MediaPlay);
    }
    /// El protocolo no permite buscar: se ignora (`CanSeek` = false).
    fn seek(&self, _offset: i64) {}
    fn set_position(&self, _track: ObjectPath<'_>, _position: i64) {}
    fn open_uri(&self, _uri: &str) {}

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.info.status().into()
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let p = &self.info.player;
        let track = format!(
            "/org/kushare/track/t{:x}",
            hash_of(&[&self.peer, &p.id, &p.title, &p.artist, &p.album])
        );
        let mut md = HashMap::new();
        if let Ok(path) = ObjectPath::try_from(track) {
            md.insert("mpris:trackid".into(), owned(path));
        }
        if !p.title.is_empty() {
            md.insert("xesam:title".into(), owned(p.title.clone()));
        }
        if !p.artist.is_empty() {
            md.insert("xesam:artist".into(), owned(vec![p.artist.clone()]));
        }
        if !p.album.is_empty() {
            md.insert("xesam:album".into(), owned(p.album.clone()));
        }
        if p.duration_ms > 0 {
            md.insert("mpris:length".into(), owned(p.duration_ms * 1000));
        }
        if let Some(art) = &self.info.art {
            md.insert(
                "mpris:artUrl".into(),
                owned(format!("file://{}", art.display())),
            );
        }
        md
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.info.position_us()
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.info.player.can_next
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.info.player.can_previous
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.info.player.can_play
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.info.player.can_pause
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

impl Player {
    /// Cambia los datos y avisa de lo que cambió.
    async fn update(&mut self, info: Info, emitter: &SignalEmitter<'_>) -> zbus::Result<()> {
        let old = std::mem::replace(&mut self.info, info);
        let new = &self.info;
        if old.status() != new.status() {
            self.playback_status_changed(emitter).await?;
        }
        if !old.same_track(new) {
            self.metadata_changed(emitter).await?;
        }
        if old.player.can_next != new.player.can_next {
            self.can_go_next_changed(emitter).await?;
        }
        if old.player.can_previous != new.player.can_previous {
            self.can_go_previous_changed(emitter).await?;
        }
        if old.player.can_play != new.player.can_play {
            self.can_play_changed(emitter).await?;
        }
        if old.player.can_pause != new.player.can_pause {
            self.can_pause_changed(emitter).await?;
        }
        Ok(())
    }
}

/// Publica un reproductor con su propio nombre en el bus de sesión (MPRIS
/// exige un objeto por nombre: una conexión para cada uno).
async fn export(
    name: &str,
    features: Arc<Features>,
    peer: &str,
    info: Info,
) -> zbus::Result<zbus::Connection> {
    let root = Root {
        identity: info.identity.clone(),
    };
    let player = Player {
        features,
        peer: peer.to_string(),
        info,
    };
    zbus::connection::Builder::session()?
        .name(name.to_string())?
        .serve_at(MPRIS_PATH, root)?
        .serve_at(MPRIS_PATH, player)?
        .build()
        .await
}

async fn update(conn: &zbus::Connection, info: Info) -> zbus::Result<()> {
    let iface = conn
        .object_server()
        .interface::<_, Player>(MPRIS_PATH)
        .await?;
    let emitter = iface.signal_emitter().clone();
    iface.get_mut().await.update(info, &emitter).await
}

/// Direcciones Bluetooth (en mayúsculas, con «:») con audio A2DP conectado
/// a este PC.
async fn a2dp_devices(system: &zbus::Connection) -> HashSet<String> {
    let manager = match zbus::fdo::ObjectManagerProxy::builder(system)
        .destination("org.bluez")
        .and_then(|b| b.path("/"))
    {
        Ok(b) => b.build().await,
        Err(err) => Err(err),
    };
    let objects = match manager {
        Ok(m) => m.get_managed_objects().await.unwrap_or_default(),
        Err(_) => return HashSet::new(),
    };
    objects
        .into_iter()
        .filter_map(|(path, ifaces)| {
            let props = ifaces
                .iter()
                .find(|(name, _)| name.as_str() == "org.bluez.MediaTransport1")?
                .1;
            let uuid = props
                .get("UUID")
                .and_then(|v| v.downcast_ref::<String>().ok())?;
            A2DP_UUIDS
                .contains(&uuid.to_lowercase().as_str())
                .then(|| device_address(path.as_str()))
                .flatten()
        })
        .collect()
}

/// `/org/bluez/hci0/dev_AE_5E_46_C3_C3_5E/sep2/fd0` → `AE:5E:46:C3:C3:5E`.
fn device_address(path: &str) -> Option<String> {
    let dev = path.split('/').find_map(|p| p.strip_prefix("dev_"))?;
    Some(dev.replace('_', ":").to_uppercase())
}

/// Señales de BlueZ que pueden cambiar qué transportes A2DP hay.
async fn bluez_changes(system: Option<zbus::Connection>, tx: mpsc::UnboundedSender<()>) {
    use futures_util::StreamExt;
    let Some(system) = system else { return };
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.bluez")
        .and_then(|b| b.interface("org.freedesktop.DBus.ObjectManager"))
        .map(|b| b.build());
    let stream = match rule {
        Ok(rule) => zbus::MessageStream::for_match_rule(rule, &system, Some(16)).await,
        Err(err) => Err(err),
    };
    let mut stream = match stream {
        Ok(s) => s,
        Err(err) => {
            tracing::info!(?err, "no se puede vigilar el audio Bluetooth");
            return;
        }
    };
    while stream.next().await.is_some() {
        if tx.send(()).is_err() {
            break;
        }
    }
}

/// (peer, id del reproductor) → (nombre D-Bus, nombre visible, conexión).
type Exported = HashMap<(String, String), (String, String, zbus::Connection)>;

async fn task(
    manager: LinkManager,
    features: Arc<Features>,
    mut events: broadcast::Receiver<LinkEvent>,
    mut refresh: mpsc::UnboundedReceiver<()>,
) {
    let system = zbus::Connection::system().await.ok();
    let (bluez_tx, mut bluez_rx) = mpsc::unbounded_channel();
    tokio::spawn(bluez_changes(system.clone(), bluez_tx));
    let mut exported = Exported::new();
    let mut dirty = true;
    loop {
        if dirty {
            // Juntar ráfagas (conectar el audio emite varias señales).
            tokio::time::sleep(Duration::from_millis(250)).await;
            while refresh.try_recv().is_ok() || bluez_rx.try_recv().is_ok() {}
            reconcile(&manager, &features, system.as_ref(), &mut exported).await;
        }
        dirty = tokio::select! {
            Some(()) = refresh.recv() => true,
            Some(()) = bluez_rx.recv() => true,
            ev = events.recv() => match ev {
                Ok(LinkEvent::Feature { feature, .. }) => {
                    matches!(feature.kind, Some(F::MediaPlayers(_)))
                }
                Ok(
                    LinkEvent::PeerConnected { .. }
                    | LinkEvent::PeerDisconnected { .. }
                    | LinkEvent::PeerUnpaired { .. },
                ) => true,
                Ok(_) => false,
                Err(broadcast::error::RecvError::Lagged(_)) => true,
                Err(broadcast::error::RecvError::Closed) => break,
            },
        };
    }
}

async fn reconcile(
    manager: &LinkManager,
    features: &Arc<Features>,
    system: Option<&zbus::Connection>,
    exported: &mut Exported,
) {
    let mut wanted: HashMap<(String, String), Info> = HashMap::new();
    if features.settings.get().phone_mpris
        && let Some(system) = system
    {
        let a2dp = a2dp_devices(system).await;
        for peer in manager.peers() {
            let Some(addr) = peer.bt_address.as_deref() else {
                continue;
            };
            if !peer.connected || !a2dp.contains(&addr.to_uppercase()) {
                continue;
            }
            let state = features.peer_state(&peer.device_id);
            for player in state.players {
                let identity = format!("{} ({})", player.name, peer.device_name);
                let info = Info {
                    art: state.art.get(&player.id).cloned(),
                    at_ms: state.players_at_ms,
                    identity,
                    player,
                };
                wanted.insert((peer.device_id.clone(), info.player.id.clone()), info);
            }
        }
    }
    exported.retain(|key, (name, _, _)| {
        let keep = wanted.contains_key(key);
        if !keep {
            tracing::info!(%name, "reproductor del teléfono retirado de MPRIS");
        }
        keep
    });
    for (key, info) in wanted {
        if let Some((name, identity, conn)) = exported.get(&key) {
            // El nombre visible cambió (otra app en la misma sesión): se
            // vuelve a publicar.
            if *identity == info.identity {
                if let Err(err) = update(conn, info).await {
                    tracing::debug!(?err, %name, "no se pudo actualizar el reproductor MPRIS");
                }
                continue;
            }
            exported.remove(&key);
        }
        let name = bus_name(&key.0, &info.player);
        let identity = info.identity.clone();
        match export(&name, features.clone(), &key.0, info).await {
            Ok(conn) => {
                tracing::info!(%name, "reproductor del teléfono publicado en MPRIS");
                exported.insert(key, (name, identity, conn));
            }
            Err(err) => tracing::info!(?err, %name, "no se pudo publicar el reproductor en MPRIS"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_names_are_valid() {
        let player = pb::MediaPlayer {
            id: "com.aspiro.tidal/1".into(),
            name: "TIDAL música".into(),
            ..Default::default()
        };
        let name = bus_name("be8fc602af074cb4", &player);
        assert!(name.starts_with("org.mpris.MediaPlayer2.kushare.TIDALmsica_"));
        assert!(zbus::names::WellKnownName::try_from(name.as_str()).is_ok());
        let digits = pb::MediaPlayer {
            name: "9 de 9".into(),
            ..Default::default()
        };
        let name = bus_name("x", &digits);
        assert!(zbus::names::WellKnownName::try_from(name.as_str()).is_ok());
        let empty = pb::MediaPlayer::default();
        assert!(zbus::names::WellKnownName::try_from(bus_name("x", &empty).as_str()).is_ok());
    }

    #[test]
    fn transport_paths() {
        assert_eq!(
            device_address("/org/bluez/hci0/dev_ae_5e_46_C3_C3_5E/sep2/fd0").as_deref(),
            Some("AE:5E:46:C3:C3:5E")
        );
        assert_eq!(device_address("/org/bluez/hci0"), None);
    }

    #[test]
    fn position_is_extrapolated_and_clamped() {
        let mut info = Info {
            player: pb::MediaPlayer {
                state: pb::PlaybackState::PlaybackPlaying.into(),
                position_ms: 1_000,
                duration_ms: 3_000,
                ..Default::default()
            },
            at_ms: now_ms() - 1_000,
            art: None,
            identity: String::new(),
        };
        let us = info.position_us();
        assert!((2_000_000..2_500_000).contains(&us), "{us}");
        info.at_ms -= 10_000;
        assert_eq!(info.position_us(), 3_000_000);
        info.player.state = pb::PlaybackState::PlaybackPaused.into();
        assert_eq!(info.position_us(), 1_000_000);
    }
}
