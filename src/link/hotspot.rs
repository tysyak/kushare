//! «Compartir internet»: punto de acceso Wi-Fi del PC para el teléfono.
//!
//! - **Puente con DHCP y NAT**: conexión volátil de NetworkManager
//!   (`kushare-hotspot`, `ipv4.method shared`) sobre [`BRIDGE`]; la crea el
//!   propio usuario con `nmcli`.
//! - **El AP**: lo monta el ayudante root `kushare-hotspot` (ver
//!   src/bin/kushare-hotspot), lanzado con `pkexec` (polkit pide la
//!   contraseña una vez y la recuerda un rato). Recibe la red por stdin y
//!   avisa de su estado por stdout; al cerrarle stdin lo desmonta todo, así
//!   que si el daemon muere no quedan restos.
//! - **Configuración**: `~/.config/kushare/hotspot.toml` (0600: lleva la
//!   clave), con nombre `kushare-<equipo>` y clave aleatoria por defecto.
//! - **Antena**: el AP tiene que ir en el canal de la Wi-Fi del PC, y en
//!   algunos la tarjeta no puede emitir («no IR»). Si la red del PC tiene
//!   otra antena en un canal válido, se ofrece pasarse a ella: se fija su
//!   BSSID en el perfil de NetworkManager mientras la red esté encendida
//!   (lo que había queda en `hotspot-antena.toml` y se restaura al apagar, o
//!   al arrancar si el daemon se cerró de golpe).
//! - **Adaptador**: con un adaptador Wi-Fi libre (p. ej. un dongle USB) el
//!   AP va entero en él, en su propio canal, sin tocar la Wi-Fi del PC. Se
//!   elige en `hotspot.toml` (`adapter` = MAC de fábrica de la radio;
//!   vacío = automático: un adaptador libre si lo hay, si no la Wi-Fi del PC).
//! - **Dispositivos conectados y filtro por MAC**: el ayudante manda la lista
//!   (MAC, IP y nombre del DHCP, señal); aquí se añade el fabricante (base de
//!   datos OUI de systemd, salvo MACs privadas). Lista negra (entran todos
//!   menos…) o blanca (solo entran…), guardadas en `hotspot.toml` y
//!   aplicadas en caliente: bloquear echa al momento.

use super::hotspot_shared::{
    self as shared, Acl, AclMode, BRIDGE, HELPER_PATH, HelperCommand, HelperConfig, Station,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::watch;

/// Nombre de la conexión de NetworkManager del puente.
const NM_CONNECTION: &str = "kushare-hotspot";
/// Red del puente (el PC es la .1; el DHCP de NM reparte el resto).
const BRIDGE_ADDRESS: &str = "10.42.100.1/24";
/// Cuánto se espera a que el AP esté listo (incluye el diálogo de polkit).
const START_TIMEOUT: Duration = Duration::from_secs(120);
/// Señal mínima (0–100, la de `nmcli`) para proponer otra antena.
const MIN_SIGNAL: u32 = 25;

/// Antena de la red del PC fijada mientras la red compartida esté encendida.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pinned {
    /// UUID de la conexión de NetworkManager.
    connection: String,
    /// BSSID que tenía fijado el perfil antes (normalmente ninguno).
    previous_bssid: String,
}

/// Otra antena (punto de acceso) de la misma red.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Antenna {
    bssid: String,
    channel: u32,
    signal: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Config {
    ssid: String,
    password: String,
    /// MAC de fábrica de la radio elegida (`/sys/class/ieee80211/phyN/macaddress`);
    /// vacío = automático.
    #[serde(default)]
    adapter: String,
    /// Filtro por MAC (va al final: en TOML las tablas van después).
    #[serde(default)]
    acl: AclConfig,
}

/// Una entrada de la lista negra o blanca: la MAC y cómo se llamaba el
/// dispositivo cuando se añadió (para reconocerlo sin estar conectado).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AclEntry {
    pub mac: String,
    #[serde(default)]
    pub label: String,
}

/// Filtro por MAC guardado.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AclConfig {
    #[serde(default)]
    pub mode: AclMode,
    #[serde(default)]
    pub deny: Vec<AclEntry>,
    #[serde(default)]
    pub allow: Vec<AclEntry>,
}

impl AclConfig {
    fn to_helper(&self) -> Acl {
        let macs = |l: &[AclEntry]| l.iter().map(|e| e.mac.clone()).collect();
        Acl {
            mode: self.mode,
            deny: macs(&self.deny),
            allow: macs(&self.allow),
        }
    }

    /// Solo MACs válidas y sin repetir (el archivo se puede editar a mano).
    fn cleaned(mut self) -> Self {
        for list in [&mut self.deny, &mut self.allow] {
            let mut seen = Vec::new();
            list.retain_mut(|e| match shared::normalize_mac(&e.mac) {
                Some(mac) if !seen.contains(&mac) => {
                    seen.push(mac.clone());
                    e.mac = mac;
                    true
                }
                _ => false,
            });
            list.truncate(shared::MAX_ACL);
        }
        self
    }

    /// ¿En qué lista está `mac`? («deny», «allow» o vacío).
    pub fn list_of(&self, mac: &str) -> &'static str {
        if self.deny.iter().any(|e| e.mac == mac) {
            "deny"
        } else if self.allow.iter().any(|e| e.mac == mac) {
            "allow"
        } else {
            ""
        }
    }
}

/// Un dispositivo conectado a la red compartida, con lo que se sabe de él.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub mac: String,
    pub ip: String,
    /// Nombre que dio al DHCP (vacío si ninguno).
    pub hostname: String,
    /// Fabricante según la MAC (vacío si es privada o no se conoce).
    pub vendor: String,
    /// MAC privada (aleatoria por red): el fabricante no se puede saber.
    pub random: bool,
    /// dBm (0 = desconocida).
    pub signal: i32,
    pub connected_secs: u64,
    /// «deny», «allow» o vacío.
    pub list: &'static str,
}

/// Un adaptador Wi-Fi del PC (una radio `phyN`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiAdapter {
    pub phy: String,
    /// MAC de fábrica: identifica al adaptador aunque cambie de puerto USB.
    pub mac: String,
    /// Interfaz de red (`wlp0s20f0u5`), si tiene.
    pub iface: Option<String>,
    /// «RTL8822BU (USB)», «iwlwifi (integrada)»…
    pub label: String,
    pub usb: bool,
    /// Conectado a una red (es la Wi-Fi del PC).
    pub connected: bool,
    /// Admite modo punto de acceso.
    pub ap: bool,
}

/// Cómo se monta el AP.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Plan {
    /// Interfaz virtual sobre la Wi-Fi del PC, en su mismo canal.
    Shared(shared::WifiIface),
    /// Un adaptador libre entero para el AP.
    Dedicated { iface: String, label: String },
}

/// Estado para la GUI, la CLI y la TUI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub active: bool,
    /// Arrancando (esperando a polkit o a hostapd).
    pub starting: bool,
    pub ssid: String,
    pub password: String,
    /// «5 GHz · canal 149» cuando está activo.
    pub band: String,
    pub clients: u32,
    /// Último error (vacío si no hay).
    pub error: String,
    /// Si el canal de la Wi-Fi del PC no sirve y hay otra antena de la misma
    /// red que sí: «canal 157 · señal 45» (vacío si no).
    pub alternative: String,
    /// La Wi-Fi del PC está fijada en otra antena mientras la red esté
    /// encendida: «canal 1 · señal 57» (vacío si no).
    pub switched: String,
    /// Dispositivos conectados (los manda el ayudante).
    pub stations: Vec<Station>,
}

/// El canal no sirve pero hay otra antena: [`Hotspot::start`] se pasa a ella
/// sola si `auto_antenna` está activo.
#[derive(Debug)]
struct NeedsAntenna;

impl std::fmt::Display for NeedsAntenna {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("hace falta cambiar de antena")
    }
}

impl std::error::Error for NeedsAntenna {}

struct Session {
    child: Child,
    /// Mientras siga abierto, el ayudante mantiene el AP.
    stdin: Option<ChildStdin>,
}

pub struct Hotspot {
    path: PathBuf,
    pin_path: PathBuf,
    default_ssid: String,
    status: Mutex<Status>,
    session: tokio::sync::Mutex<Option<Session>>,
    changed: watch::Sender<u64>,
    /// Puerto real del enlace (se abre en el cortafuegos del puente).
    link_port: std::sync::atomic::AtomicU16,
    /// Ajuste `hotspot-auto-antenna` (lo fija quien la enciende).
    auto_antenna: std::sync::atomic::AtomicBool,
    /// Adaptador elegido (MAC de fábrica; vacío = automático).
    adapter: Mutex<String>,
    /// Con qué adaptador está encendida la red (para el estado).
    active_label: Mutex<String>,
    /// Filtro por MAC.
    acl: Mutex<AclConfig>,
    /// Fabricante por prefijo OUI (consultas a `systemd-hwdb`).
    vendors: Mutex<HashMap<String, String>>,
}

impl Hotspot {
    /// Carga (o crea) la configuración y quita los restos de un daemon
    /// anterior que no se cerró bien.
    pub fn open(config_dir: &Path, device_name: &str) -> Arc<Self> {
        let path = config_dir.join("hotspot.toml");
        let pin_path = config_dir.join("hotspot-antena.toml");
        let default_ssid = default_ssid(device_name);
        let config = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str::<Config>(&s).ok())
            .filter(|c| shared::validate_ssid(&c.ssid).is_ok())
            .filter(|c| shared::validate_password(&c.password).is_ok());
        let mut config = config.unwrap_or_else(|| Config {
            ssid: default_ssid.clone(),
            password: shared::random_password(12),
            adapter: String::new(),
            acl: AclConfig::default(),
        });
        config.acl = std::mem::take(&mut config.acl).cleaned();
        let this = Arc::new(Self {
            path,
            pin_path,
            default_ssid,
            status: Mutex::new(Status {
                ssid: config.ssid.clone(),
                password: config.password.clone(),
                ..Status::default()
            }),
            session: tokio::sync::Mutex::new(None),
            changed: watch::channel(0).0,
            link_port: std::sync::atomic::AtomicU16::new(0),
            auto_antenna: std::sync::atomic::AtomicBool::new(true),
            adapter: Mutex::new(config.adapter.clone()),
            active_label: Mutex::default(),
            acl: Mutex::new(config.acl.clone()),
            vendors: Mutex::default(),
        });
        if let Err(err) = this.save(&config) {
            tracing::warn!(?err, "no se pudo guardar hotspot.toml");
        }
        let restore = Arc::clone(&this);
        tokio::spawn(async move {
            let _ = nmcli(&["connection", "delete", NM_CONNECTION]).await;
            restore.unpin().await;
        });
        this
    }

    /// El puerto TCP en el que escucha el enlace (se conoce después de abrir
    /// el `Hotspot`).
    pub fn set_link_port(&self, port: u16) {
        self.link_port
            .store(port, std::sync::atomic::Ordering::Relaxed);
    }

    /// Si al encender se puede cambiar sola de antena (ajuste
    /// `hotspot-auto-antenna`).
    pub fn set_auto_antenna(&self, on: bool) {
        self.auto_antenna
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn status(&self) -> Status {
        self.status.lock().expect("mutex envenenado").clone()
    }

    fn update(&self, f: impl FnOnce(&mut Status)) {
        let changed = {
            let mut st = self.status.lock().expect("mutex envenenado");
            let before = st.clone();
            f(&mut st);
            *st != before
        };
        if changed {
            self.changed.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    /// La configuración tal como está ahora (para guardarla).
    fn snapshot(&self) -> Config {
        let st = self.status();
        Config {
            ssid: st.ssid,
            password: st.password,
            adapter: self.adapter(),
            acl: self.acl(),
        }
    }

    /// Filtro por MAC guardado.
    pub fn acl(&self) -> AclConfig {
        self.acl.lock().expect("mutex envenenado").clone()
    }

    /// Dispositivos conectados ahora, con fabricante y lista.
    pub fn clients(&self) -> Vec<Client> {
        let stations = self.status().stations;
        let acl = self.acl();
        let vendors = self.vendors.lock().expect("mutex envenenado");
        stations
            .into_iter()
            .map(|s| Client {
                random: shared::is_random_mac(&s.mac),
                vendor: vendors.get(&oui(&s.mac)).cloned().unwrap_or_default(),
                list: acl.list_of(&s.mac),
                mac: s.mac,
                ip: s.ip,
                hostname: s.hostname,
                signal: s.signal,
                connected_secs: s.connected_secs,
            })
            .collect()
    }

    /// Nombre con el que guardar a un dispositivo conectado en una lista.
    fn label_for(&self, mac: &str) -> String {
        self.clients()
            .into_iter()
            .find(|c| c.mac == mac)
            .map(|c| {
                if !c.hostname.is_empty() {
                    c.hostname
                } else {
                    c.vendor
                }
            })
            .unwrap_or_default()
    }

    /// Cambia el modo del filtro. Al pasar a lista blanca vacía se añaden los
    /// que estén conectados (si no, la red echaría a todos).
    pub async fn set_acl_mode(&self, mode: AclMode) -> anyhow::Result<()> {
        let prefill: Vec<AclEntry> = self
            .clients()
            .into_iter()
            .map(|c| AclEntry {
                label: if c.hostname.is_empty() {
                    c.vendor
                } else {
                    c.hostname
                },
                mac: c.mac,
            })
            .collect();
        self.change_acl(|acl| {
            if mode == AclMode::Allow && acl.allow.is_empty() {
                acl.allow = prefill;
            }
            acl.mode = mode;
        })
        .await
    }

    /// Bloquea `mac` (lista negra; si no había filtro, se activa la lista
    /// negra). Si estaba conectado, sale al momento.
    pub async fn block(&self, mac: &str, label: &str) -> anyhow::Result<()> {
        let mac =
            shared::normalize_mac(mac).ok_or_else(|| anyhow::anyhow!("MAC no válida: {mac}"))?;
        let label = self.best_label(&mac, label);
        self.change_acl(|acl| {
            acl.allow.retain(|e| e.mac != mac);
            if !acl.deny.iter().any(|e| e.mac == mac) {
                acl.deny.push(AclEntry { mac, label });
            }
            if acl.mode == AclMode::Off {
                acl.mode = AclMode::Deny;
            }
        })
        .await
    }

    /// Añade `mac` a la lista blanca (y la quita de la negra).
    pub async fn allow(&self, mac: &str, label: &str) -> anyhow::Result<()> {
        let mac =
            shared::normalize_mac(mac).ok_or_else(|| anyhow::anyhow!("MAC no válida: {mac}"))?;
        let label = self.best_label(&mac, label);
        self.change_acl(|acl| {
            acl.deny.retain(|e| e.mac != mac);
            if !acl.allow.iter().any(|e| e.mac == mac) {
                acl.allow.push(AclEntry { mac, label });
            }
        })
        .await
    }

    /// Quita `mac` de las dos listas.
    pub async fn unlist(&self, mac: &str) -> anyhow::Result<()> {
        let mac =
            shared::normalize_mac(mac).ok_or_else(|| anyhow::anyhow!("MAC no válida: {mac}"))?;
        self.change_acl(|acl| {
            acl.deny.retain(|e| e.mac != mac);
            acl.allow.retain(|e| e.mac != mac);
        })
        .await
    }

    fn best_label(&self, mac: &str, label: &str) -> String {
        let label: String = label
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        if label.is_empty() {
            self.label_for(mac)
        } else {
            label
        }
    }

    /// Aplica un cambio al filtro: lo guarda, se lo pasa al ayudante si la
    /// red está encendida y avisa.
    async fn change_acl(&self, f: impl FnOnce(&mut AclConfig)) -> anyhow::Result<()> {
        let acl = {
            let mut acl = self.acl.lock().expect("mutex envenenado");
            let mut new = acl.clone();
            f(&mut new);
            anyhow::ensure!(
                new.deny.len() <= shared::MAX_ACL && new.allow.len() <= shared::MAX_ACL,
                "como mucho {} direcciones por lista",
                shared::MAX_ACL
            );
            *acl = new.clone();
            new
        };
        self.save(&self.snapshot())?;
        let mut session = self.session.lock().await;
        if let Some(stdin) = session.as_mut().and_then(|s| s.stdin.as_mut()) {
            let mut line = serde_json::to_string(&HelperCommand::SetAcl {
                acl: acl.to_helper(),
            })?;
            line.push('\n');
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
        }
        drop(session);
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }

    /// Busca el fabricante de las MACs nuevas (no privadas).
    fn learn_vendors(&self, stations: &[Station]) {
        let missing: Vec<String> = {
            let vendors = self.vendors.lock().expect("mutex envenenado");
            stations
                .iter()
                .filter(|s| !shared::is_random_mac(&s.mac))
                .map(|s| oui(&s.mac))
                .filter(|o| !vendors.contains_key(o))
                .collect()
        };
        for prefix in missing {
            let vendor = hwdb_vendor(&prefix).unwrap_or_default();
            self.vendors
                .lock()
                .expect("mutex envenenado")
                .insert(prefix, vendor);
        }
    }

    fn save(&self, config: &Config) -> anyhow::Result<()> {
        let text = toml::to_string(config)?;
        super::features::write_private(&self.path, text.as_bytes())?;
        Ok(())
    }

    /// Cambia el nombre y la clave (se aplican la próxima vez que se
    /// encienda). Un nombre vacío vuelve al de por defecto.
    pub fn set_config(&self, ssid: &str, password: &str) -> anyhow::Result<()> {
        let ssid = if ssid.trim().is_empty() {
            self.default_ssid.clone()
        } else {
            ssid.trim().to_string()
        };
        shared::validate_ssid(&ssid).map_err(anyhow::Error::msg)?;
        shared::validate_password(password).map_err(anyhow::Error::msg)?;
        let config = Config {
            ssid: ssid.clone(),
            password: password.to_string(),
            ..self.snapshot()
        };
        self.save(&config)?;
        self.update(|st| {
            st.ssid = ssid;
            st.password = password.to_string();
        });
        Ok(())
    }

    /// Adaptador elegido (MAC de fábrica; vacío = automático).
    pub fn adapter(&self) -> String {
        self.adapter.lock().expect("mutex envenenado").clone()
    }

    /// Elige el adaptador Wi-Fi para la red: `auto`, la MAC, la interfaz
    /// (`wlp0s20f0u5`), la radio (`phy2`) o parte de su nombre. Se aplica la
    /// próxima vez que se encienda. Devuelve el adaptador elegido (`None` =
    /// automático).
    pub async fn set_adapter(&self, spec: &str) -> anyhow::Result<Option<WifiAdapter>> {
        let adapters = wifi_adapters().await;
        let chosen = pick_adapter(&adapters, spec)?;
        if let Some(a) = &chosen {
            anyhow::ensure!(a.ap, "{} no admite modo punto de acceso", a.label);
        }
        let mac = chosen.as_ref().map(|a| a.mac.clone()).unwrap_or_default();
        *self.adapter.lock().expect("mutex envenenado") = mac.clone();
        self.save(&self.snapshot())?;
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
        Ok(chosen)
    }

    /// La interfaz con la que se encendería (o está encendida) la red.
    pub async fn planned_iface(&self) -> Option<String> {
        match self.plan().await.ok()? {
            Plan::Dedicated { iface, .. } => Some(iface),
            Plan::Shared(wifi) => Some(wifi.name),
        }
    }

    /// Qué hacer al encender, según el adaptador elegido.
    async fn plan(&self) -> anyhow::Result<Plan> {
        let adapters = wifi_adapters().await;
        let wanted = self.adapter();
        let dedicated = |a: &WifiAdapter| Plan::Dedicated {
            iface: a.iface.clone().unwrap_or_default(),
            label: a.label.clone(),
        };
        if !wanted.is_empty() {
            let a = adapters
                .iter()
                .find(|a| a.mac.eq_ignore_ascii_case(&wanted))
                .ok_or_else(|| {
                    anyhow::anyhow!("el adaptador Wi-Fi elegido ({wanted}) no está conectado al PC")
                })?;
            anyhow::ensure!(a.iface.is_some(), "{} no tiene interfaz de red", a.label);
            anyhow::ensure!(a.ap, "{} no admite modo punto de acceso", a.label);
            if !a.connected {
                return Ok(dedicated(a));
            }
        } else if let Some(a) = adapters
            .iter()
            .find(|a| a.ap && !a.connected && a.iface.is_some())
        {
            return Ok(dedicated(a));
        }
        let wifi = match &wanted.is_empty() {
            true => base_wifi().await?,
            false => {
                let iface = adapters
                    .iter()
                    .find(|a| a.mac.eq_ignore_ascii_case(&wanted))
                    .and_then(|a| a.iface.clone())
                    .unwrap_or_default();
                shared::parse_iw_dev(&iw(&["dev"]).await?)
                    .into_iter()
                    .find(|i| i.name == iface)
                    .ok_or_else(|| anyhow::anyhow!("no se encontró la interfaz {iface}"))?
            }
        };
        Ok(Plan::Shared(wifi))
    }

    /// Texto del QR para conectarse.
    pub fn qr(&self) -> String {
        let st = self.status();
        shared::wifi_qr(&st.ssid, &st.password)
    }

    /// Marca «arrancando» ya, antes de que la tarea de [`Self::start`] llegue
    /// a ejecutarse (para que quien consulte el estado justo después no vea
    /// la red apagada y sin error).
    pub fn mark_starting(&self) {
        self.update(|st| {
            if !st.active {
                st.starting = true;
                st.error.clear();
            }
        });
    }

    /// Enciende el AP. Vuelve cuando está listo o cuando falla.
    pub async fn start(self: &Arc<Self>) -> anyhow::Result<()> {
        let mut session = self.session.lock().await;
        if session.is_some() {
            return Ok(());
        }
        self.update(|st| {
            st.error.clear();
            st.starting = true;
        });
        match self.spawn().await {
            Ok((child, stdin, ready)) => {
                *session = Some(Session {
                    child,
                    stdin: Some(stdin),
                });
                drop(session);
                self.wait_ready(ready).await
            }
            Err(err) if err.is::<NeedsAntenna>() => {
                drop(session);
                let _ = nmcli(&["connection", "delete", NM_CONNECTION]).await;
                tracing::info!("el canal de la Wi-Fi no sirve: se cambia de antena sola");
                Box::pin(self.switch_antenna_and_start()).await
            }
            Err(err) => {
                drop(session);
                let _ = nmcli(&["connection", "delete", NM_CONNECTION]).await;
                self.unpin().await;
                self.update(|st| {
                    st.starting = false;
                    st.error = err.to_string();
                });
                Err(err)
            }
        }
    }

    /// Pasa la Wi-Fi del PC a la antena compatible que se ofreció (ver
    /// [`Status::alternative`]) y enciende la red.
    pub async fn switch_antenna_and_start(self: &Arc<Self>) -> anyhow::Result<()> {
        let result = async {
            let base = base_wifi().await?;
            let plans = find_alternatives(&base.name, base.channel).await?;
            anyhow::ensure!(
                !plans.is_empty(),
                "no hay otra antena de esta red en un canal válido"
            );
            let found: Vec<String> = plans
                .iter()
                .map(|p| format!("{} (canal {}, señal {})", p.bssid, p.channel, p.signal))
                .collect();
            tracing::info!(antenas = ?found, "antenas candidatas");
            let uuid = nmcli(&["-g", "GENERAL.CON-UUID", "device", "show", &base.name])
                .await?
                .trim()
                .to_string();
            anyhow::ensure!(!uuid.is_empty(), "la Wi-Fi del PC no está conectada");
            let previous = unescape_terse(
                nmcli(&["-g", "802-11-wireless.bssid", "connection", "show", &uuid])
                    .await?
                    .trim(),
            );
            // Si quedó una restauración pendiente de este mismo perfil, lo
            // de antes es lo que guardaba ella, no la antena fijada ahora.
            let previous = std::fs::read_to_string(&self.pin_path)
                .ok()
                .and_then(|t| toml::from_str::<Pinned>(&t).ok())
                .filter(|p| p.connection == uuid)
                .map_or(previous, |p| p.previous_bssid);
            let pinned = Pinned {
                connection: uuid.clone(),
                previous_bssid: previous,
            };
            super::features::write_private(&self.pin_path, toml::to_string(&pinned)?.as_bytes())?;
            // Puede haber otro equipo con el mismo nombre de red (un
            // repetidor, un teléfono…) que no acepte la conexión: se prueban
            // hasta tres antenas antes de rendirse.
            let mut last_err = None;
            for plan in plans.iter().take(3) {
                tracing::info!(bssid = %plan.bssid, channel = plan.channel, "fijando otra antena para compartir internet");
                let label = format!("canal {} · señal {}", plan.channel, plan.signal);
                self.update(|st| st.switched = label);
                match self.try_antenna(&uuid, plan).await {
                    Ok(()) => return Ok(()),
                    Err(err) => {
                        tracing::warn!(bssid = %plan.bssid, %err, "esa antena no sirvió");
                        last_err = Some(err);
                    }
                }
            }
            let tried = plans.len().min(3);
            let err = last_err.expect("se probó al menos una antena");
            tracing::info!(%err, "ninguna antena aceptó al PC");
            Err(anyhow::anyhow!(
                "{} de tu red no {} al PC (pasa en redes en malla o con «band steering», \
                 que eligen ellas la antena de cada equipo). Cambia en el router el canal de 5 GHz \
                 a 149–161, conecta el PC a otra red o usa un adaptador Wi-Fi USB",
                if tried == 1 { "La otra antena".to_string() } else { format!("Las otras {tried} antenas") },
                if tried == 1 { "aceptó" } else { "aceptaron" },
            ))
        }
        .await;
        if let Err(err) = result {
            self.unpin().await;
            self.update(|st| {
                st.starting = false;
                st.error = err.to_string();
            });
            return Err(err);
        }
        self.update(|st| st.alternative.clear());
        self.start().await
    }

    /// Fija la Wi-Fi del PC a esa antena y espera a estar en su canal.
    async fn try_antenna(&self, uuid: &str, plan: &Antenna) -> anyhow::Result<()> {
        nmcli(&[
            "connection",
            "modify",
            uuid,
            "802-11-wireless.bssid",
            &plan.bssid,
        ])
        .await?;
        nmcli(&["connection", "up", uuid]).await?;
        for _ in 0..40 {
            if base_wifi()
                .await
                .is_ok_and(|b| b.channel == Some(plan.channel))
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        anyhow::bail!("la Wi-Fi del PC no se pasó al canal {}", plan.channel)
    }

    /// Deja el perfil de la Wi-Fi del PC como estaba (si se fijó una antena).
    async fn unpin(&self) {
        let Some(pinned) = std::fs::read_to_string(&self.pin_path)
            .ok()
            .and_then(|s| toml::from_str::<Pinned>(&s).ok())
        else {
            return;
        };
        tracing::info!("restaurando la antena de la Wi-Fi del PC");
        let restored = nmcli(&[
            "connection",
            "modify",
            &pinned.connection,
            "802-11-wireless.bssid",
            &pinned.previous_bssid,
        ])
        .await;
        if let Err(err) = &restored {
            // Pasa al apagar el PC (polkit ya se está cerrando): se deja el
            // archivo para restaurarla al arrancar otra vez el daemon. Si se
            // borrara, el perfil quedaría fijado a esa antena para siempre.
            tracing::warn!(%err, "no se pudo restaurar la antena; se reintentará al arrancar");
            return;
        }
        let _ = nmcli(&["connection", "up", &pinned.connection]).await;
        let _ = std::fs::remove_file(&self.pin_path);
        self.update(|st| st.switched.clear());
    }

    async fn wait_ready(
        self: &Arc<Self>,
        mut ready: watch::Receiver<Option<Result<(), String>>>,
    ) -> anyhow::Result<()> {
        let result = tokio::time::timeout(START_TIMEOUT, async {
            loop {
                if let Some(r) = ready.borrow_and_update().clone() {
                    return r;
                }
                if ready.changed().await.is_err() {
                    return Err("el ayudante terminó sin avisar".to_string());
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err("el punto de acceso no arrancó a tiempo".to_string()));
        if let Err(err) = &result {
            self.stop().await;
            self.update(|st| st.error = err.clone());
        }
        result.map_err(anyhow::Error::msg)
    }

    #[allow(clippy::type_complexity)]
    async fn spawn(
        self: &Arc<Self>,
    ) -> anyhow::Result<(
        Child,
        ChildStdin,
        watch::Receiver<Option<Result<(), String>>>,
    )> {
        if !Path::new(HELPER_PATH).is_file() {
            anyhow::bail!("falta el ayudante {HELPER_PATH} (se instala con el paquete de kushare)");
        }
        let (wifi, dedicated) = match self.plan().await? {
            Plan::Dedicated { iface, label } => {
                *self.active_label.lock().expect("mutex envenenado") = label;
                (
                    shared::WifiIface {
                        name: iface,
                        kind: "managed".into(),
                        channel: None,
                    },
                    true,
                )
            }
            Plan::Shared(wifi) => {
                self.active_label.lock().expect("mutex envenenado").clear();
                (wifi, false)
            }
        };
        // ¿Puede la tarjeta emitir en el canal en el que está? Si no, ver si
        // hay otra antena de la misma red a la que pasarse.
        if !dedicated
            && let Some(channel) = wifi.channel
            && shared::channel_no_ir(&phy_info(&wifi.name).await, channel)
        {
            let alt = find_alternative(&wifi.name, wifi.channel)
                .await
                .ok()
                .flatten()
                .map(|a| format!("canal {} · señal {}", a.channel, a.signal))
                .unwrap_or_default();
            let has_alt = !alt.is_empty();
            self.update(|st| st.alternative = alt);
            if has_alt && self.auto_antenna.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(NeedsAntenna.into());
            }
            if has_alt {
                // El botón «Usar la antena…» ofrece la solución.
                anyhow::bail!(
                    "la Wi-Fi del PC está en el canal {channel}, donde esta tarjeta no puede emitir"
                );
            }
            anyhow::bail!(shared::no_ir_error(channel));
        }
        self.update(|st| st.alternative.clear());
        let base = wifi.name;

        // Puente con DHCP + NAT (volátil: desaparece al reiniciar NM).
        let _ = nmcli(&["connection", "delete", NM_CONNECTION]).await;
        nmcli(&[
            "connection",
            "add",
            "save",
            "no",
            "type",
            "bridge",
            "ifname",
            BRIDGE,
            "con-name",
            NM_CONNECTION,
            "autoconnect",
            "no",
            "bridge.stp",
            "no",
            "ipv4.method",
            "shared",
            "ipv4.addresses",
            BRIDGE_ADDRESS,
            "ipv6.method",
            "ignore",
        ])
        .await?;
        nmcli(&["connection", "up", NM_CONNECTION]).await?;

        let st = self.status();
        let config = HelperConfig {
            base_iface: base,
            ssid: st.ssid,
            password: st.password,
            link_port: self.link_port.load(std::sync::atomic::Ordering::Relaxed),
            dedicated,
            acl: self.acl().to_helper(),
        };
        config.validate().map_err(anyhow::Error::msg)?;
        let mut child = Command::new("pkexec")
            .arg(HELPER_PATH)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| anyhow::anyhow!("no se pudo ejecutar pkexec: {e}"))?;
        let mut stdin = child.stdin.take().expect("piped");
        let mut line = serde_json::to_string(&config)?;
        line.push('\n');
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;

        let (ready_tx, ready_rx) = watch::channel(None);
        let stdout = child.stdout.take().expect("piped");
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                this.on_helper_line(&line, &ready_tx);
            }
            this.on_helper_exit(&ready_tx).await;
        });
        Ok((child, stdin, ready_rx))
    }

    fn on_helper_line(&self, line: &str, ready: &watch::Sender<Option<Result<(), String>>>) {
        tracing::debug!(line, "kushare-hotspot");
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "ready" => {
                let (channel, band) = rest.split_once(' ').unwrap_or((rest, ""));
                let label = self.active_label.lock().expect("mutex envenenado").clone();
                self.update(|st| {
                    st.active = true;
                    st.starting = false;
                    st.error.clear();
                    st.band = if label.is_empty() {
                        format!("{band} · canal {channel}")
                    } else {
                        format!("{band} · canal {channel} · {label}")
                    };
                });
                ready.send_replace(Some(Ok(())));
            }
            "clients" => {
                let n = rest.trim().parse().unwrap_or(0);
                self.update(|st| st.clients = n);
            }
            "stations" => {
                let list: Vec<Station> = serde_json::from_str(rest).unwrap_or_default();
                self.learn_vendors(&list);
                self.update(|st| {
                    st.clients = list.len() as u32;
                    st.stations = list;
                });
            }
            "error" => {
                self.update(|st| st.error = rest.to_string());
                if ready.borrow().is_none() {
                    ready.send_replace(Some(Err(rest.to_string())));
                }
            }
            _ => {}
        }
    }

    async fn on_helper_exit(&self, ready: &watch::Sender<Option<Result<(), String>>>) {
        let code = {
            let mut session = self.session.lock().await;
            let code = match session.as_mut() {
                Some(s) => s.child.wait().await.ok().and_then(|st| st.code()),
                None => None,
            };
            *session = None;
            code
        };
        let _ = nmcli(&["connection", "delete", NM_CONNECTION]).await;
        // pkexec: 126 = el usuario canceló el diálogo, 127 = no autorizado.
        let reason = match code {
            Some(126) => Some("se canceló la autorización".to_string()),
            Some(127) => Some("polkit no autorizó el punto de acceso".to_string()),
            _ => None,
        };
        if ready.borrow().is_none() {
            ready.send_replace(Some(Err(reason
                .clone()
                .unwrap_or_else(|| "el ayudante terminó".to_string()))));
        }
        self.update(|st| {
            st.active = false;
            st.starting = false;
            st.clients = 0;
            st.stations.clear();
            st.band.clear();
            if let Some(reason) = reason {
                st.error = reason;
            }
        });
    }

    /// Apaga el AP (el ayudante lo desmonta al ver cerrado su stdin).
    pub async fn stop(&self) {
        let stdin = {
            let mut session = self.session.lock().await;
            session.as_mut().and_then(|s| s.stdin.take())
        };
        drop(stdin);
        // Esperar a que el ayudante termine (lo recoge `on_helper_exit`, que
        // también quita el puente).
        for _ in 0..50 {
            if self.session.lock().await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = nmcli(&["connection", "delete", NM_CONNECTION]).await;
        self.unpin().await;
    }
}

/// Prefijo OUI de una MAC: `AABBCC`.
fn oui(mac: &str) -> String {
    mac.chars()
        .filter(|c| *c != ':')
        .take(6)
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Fabricante de un prefijo OUI según la base de datos de systemd.
fn hwdb_vendor(prefix: &str) -> Option<String> {
    let out = std::process::Command::new("systemd-hwdb")
        .args(["query", &format!("OUI:{prefix}")])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("ID_OUI_FROM_DATABASE="))
        .map(|v| v.trim().to_string())
}

async fn iw(args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("iw")
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .await
        .map_err(|_| anyhow::anyhow!("falta `iw` (instala el paquete iw)"))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `iw phy <phy> info` de la radio de `iface` (solo esa).
async fn phy_info(iface: &str) -> String {
    let Ok(phy) = std::fs::read_to_string(format!("/sys/class/net/{iface}/phy80211/name")) else {
        return String::new();
    };
    iw(&["phy", phy.trim(), "info"]).await.unwrap_or_default()
}

/// Los adaptadores Wi-Fi del PC, con lo que admite cada uno.
pub async fn wifi_adapters() -> Vec<WifiAdapter> {
    let iw_dev = shared::parse_iw_dev(&iw(&["dev"]).await.unwrap_or_default());
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/sys/class/ieee80211") else {
        return out;
    };
    let mut phys: Vec<_> = dir.filter_map(Result::ok).collect();
    phys.sort_by_key(|e| e.file_name());
    for entry in phys {
        let phy = entry.file_name().to_string_lossy().into_owned();
        let base = entry.path();
        let mac = std::fs::read_to_string(base.join("macaddress"))
            .map(|m| m.trim().to_lowercase())
            .unwrap_or_default();
        let device = std::fs::canonicalize(base.join("device")).unwrap_or_default();
        let usb = device.to_string_lossy().contains("/usb");
        let driver = std::fs::read_link(base.join("device/driver"))
            .ok()
            .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let product = std::fs::read_to_string(device.join("../product"))
            .map(|p| p.trim().to_string())
            .unwrap_or_default();
        let iface = std::fs::read_dir(base.join("device/net"))
            .ok()
            .and_then(|d| {
                d.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n != shared::AP_IFACE)
                    .min()
            });
        let connected = iface.as_ref().is_some_and(|i| {
            iw_dev
                .iter()
                .any(|d| &d.name == i && d.kind == "managed" && d.channel.is_some())
        });
        let info = iw(&["phy", &phy, "info"]).await.unwrap_or_default();
        out.push(WifiAdapter {
            label: adapter_label(&driver, &product, usb),
            ap: supports_ap(&info),
            phy,
            mac,
            iface,
            usb,
            connected,
        });
    }
    out
}

/// «RTL8822BU (USB)», «iwlwifi (integrada)».
fn adapter_label(driver: &str, product: &str, usb: bool) -> String {
    // El nombre del chip suele venir en el controlador (`rtw88_8822bu`).
    let chip = driver
        .rsplit('_')
        .next()
        .filter(|c| c.len() >= 4 && c.chars().any(|ch| ch.is_ascii_digit()) && driver.contains('_'))
        .map(|c| format!("RTL{}", c.to_uppercase()))
        .filter(|_| driver.starts_with("rtw") || driver.starts_with("rtl"));
    let vendor = match driver {
        d if d.starts_with("iwl") => Some("Intel"),
        d if d.starts_with("ath") => Some("Qualcomm Atheros"),
        d if d.starts_with("mt7") => Some("MediaTek"),
        d if d.starts_with("brcm") => Some("Broadcom"),
        _ => None,
    };
    let name = chip
        .or_else(|| vendor.map(str::to_string))
        .or_else(|| (!product.is_empty() && product.len() <= 24).then(|| product.to_string()))
        .unwrap_or_else(|| driver.to_string());
    format!("{name} ({})", if usb { "USB" } else { "integrada" })
}

/// Si `iw phy <phy> info` lista el modo AP.
fn supports_ap(info: &str) -> bool {
    info.split("Supported interface modes:")
        .nth(1)
        .map(|rest| {
            rest.lines()
                .skip(1)
                .take_while(|l| l.trim_start().starts_with('*'))
                .any(|l| l.trim().trim_start_matches('*').trim() == "AP")
        })
        .unwrap_or(false)
}

/// El adaptador que describe `spec` (`auto` → `None`).
fn pick_adapter(adapters: &[WifiAdapter], spec: &str) -> anyhow::Result<Option<WifiAdapter>> {
    let spec = spec.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let lower = spec.to_lowercase();
    adapters
        .iter()
        .find(|a| a.mac == lower || a.phy == lower || a.iface.as_deref() == Some(spec))
        .or_else(|| {
            adapters
                .iter()
                .find(|a| a.label.to_lowercase().contains(&lower))
        })
        .cloned()
        .map(Some)
        .ok_or_else(|| anyhow::anyhow!("no hay ningún adaptador Wi-Fi «{spec}»"))
}

/// La Wi-Fi del PC (y su canal, si está conectada).
async fn base_wifi() -> anyhow::Result<shared::WifiIface> {
    let ifaces = shared::parse_iw_dev(&iw(&["dev"]).await?);
    shared::base_iface(&ifaces)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("este PC no tiene Wi-Fi"))
}

/// La mejor de [`find_alternatives`].
async fn find_alternative(iface: &str, current: Option<u32>) -> anyhow::Result<Option<Antenna>> {
    Ok(find_alternatives(iface, current).await?.into_iter().next())
}

/// Otras antenas de la red a la que está conectado `iface` en canales en los
/// que la tarjeta sí puede emitir, de mejor a peor (ver [`pick_alternatives`]).
async fn find_alternatives(iface: &str, current: Option<u32>) -> anyhow::Result<Vec<Antenna>> {
    // Cada escaneo ve solo parte de las antenas (en una red real, uno traía
    // la del canal 153 y el siguiente las del 6): se juntan la lista guardada
    // y dos escaneos nuevos.
    let mut list = String::new();
    for rescan in ["no", "yes", "yes"] {
        let part = nmcli(&[
            "-t",
            "-f",
            "ACTIVE,SSID,BSSID,CHAN,SIGNAL",
            "device",
            "wifi",
            "list",
            "ifname",
            iface,
            "--rescan",
            rescan,
        ])
        .await;
        match part {
            Ok(text) => list.push_str(&text),
            Err(err) if list.is_empty() && rescan == "yes" => return Err(err),
            Err(err) => tracing::debug!(%err, "escaneo Wi-Fi fallido"),
        }
        if !list.ends_with('\n') && !list.is_empty() {
            list.push('\n');
        }
    }
    let phy = phy_info(iface).await;
    Ok(pick_alternatives(&list, current, |c| {
        shared::channel_no_ir(&phy, c)
    }))
}

/// Ordena las antenas de la misma red: primero las de 5 GHz (más rápidas, y
/// muchos routers con «band steering» ignoran en 2,4 GHz a quien puede ir por
/// 5), luego las del mismo router que la actual (comparten los bytes
/// centrales de la MAC; otro equipo con el mismo nombre de red puede no
/// aceptar la conexión) y luego por señal.
fn pick_alternatives(
    nmcli_list: &str,
    current: Option<u32>,
    no_ir: impl Fn(u32) -> bool,
) -> Vec<Antenna> {
    let rows: Vec<Vec<String>> = nmcli_list.lines().map(split_terse).collect();
    let Some(active) = rows.iter().find(|r| r.first().is_some_and(|a| a == "yes")) else {
        return Vec::new();
    };
    let (Some(ssid), Some(active_bssid)) = (active.get(1).cloned(), active.get(2).cloned()) else {
        return Vec::new();
    };
    if ssid.is_empty() {
        return Vec::new();
    }
    let router = |bssid: &str| -> Vec<String> {
        bssid
            .split(':')
            .skip(1)
            .take(2)
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let same_router = router(&active_bssid);
    let mut list: Vec<Antenna> = rows
        .iter()
        .filter(|r| r.len() >= 5 && r[1] == ssid)
        .filter_map(|r| {
            Some(Antenna {
                bssid: r[2].clone(),
                channel: r[3].parse().ok()?,
                signal: r[4].parse().ok()?,
            })
        })
        .filter(|a| Some(a.channel) != current && !no_ir(a.channel) && a.signal >= MIN_SIGNAL)
        .collect();
    // Varias listas juntas: cada antena una vez, con su mejor señal.
    list.sort_by(|a, b| a.bssid.cmp(&b.bssid).then(b.signal.cmp(&a.signal)));
    list.dedup_by(|a, b| a.bssid.eq_ignore_ascii_case(&b.bssid));
    list.sort_by_key(|a| {
        std::cmp::Reverse((a.channel > 14, router(&a.bssid) == same_router, a.signal))
    });
    list
}

/// Campos de una línea de `nmcli -t` (`:` separa; `\:` y `\\` escapan).
fn split_terse(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    fields.last_mut().expect("hay campo").push(n);
                }
            }
            ':' => fields.push(String::new()),
            c => fields.last_mut().expect("hay campo").push(c),
        }
    }
    fields
}

/// Quita los escapes de `nmcli -g` (`AA\:BB` → `AA:BB`).
fn unescape_terse(value: &str) -> String {
    split_terse(value).join(":")
}

/// `kushare-<nombre del host>` (o del dispositivo si no se puede leer),
/// recortado a los 32 bytes de un SSID.
fn default_ssid(device_name: &str) -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| device_name.trim().to_string());
    let mut ssid = format!("kushare-{host}");
    while ssid.len() > 32 {
        ssid.pop();
    }
    if shared::validate_ssid(&ssid).is_ok() {
        ssid
    } else {
        "kushare".to_string()
    }
}

async fn nmcli(args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("nmcli")
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .await
        .map_err(|e| {
            anyhow::anyhow!("no se pudo ejecutar nmcli (¿NetworkManager instalado?): {e}")
        })?;
    if !out.status.success() {
        anyhow::bail!(
            "nmcli {}: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_compatible_antenna() {
        let list = "no:INFINITUM:DC\\:8D\\:B7\\:C4\\:4A\\:00:6:84\n\
                    no:.\\:PC Puma FI\\:.:AA\\:46\\:8D\\:2A\\:F7\\:F4:136:67\n\
                    yes:.\\:PC Puma FI\\:.:AA\\:46\\:8D\\:2A\\:F8\\:3A:36:50\n\
                    no:.\\:PC Puma FI\\:.:A8\\:46\\:9D\\:2A\\:F8\\:25:11:47\n\
                    no:.\\:PC Puma FI\\:.:AA\\:46\\:8D\\:2A\\:F8\\:25:157:44\n";
        // 36 y 136 no sirven (36 «no IR», 136 DFS): queda 157 (5 GHz) frente a 11.
        let no_ir = |c: u32| (36..=48).contains(&c) || (52..=144).contains(&c);
        let alt = pick_alternatives(list, Some(36), no_ir);
        assert_eq!(alt[0].bssid, "AA:46:8D:2A:F8:25");
        assert_eq!(alt[0].channel, 157);
        assert!(pick_alternatives(list, Some(36), |_| true).is_empty());
        assert_eq!(unescape_terse("AA\\:46"), "AA:46");
    }

    #[test]
    fn prefers_antennas_of_the_same_router() {
        // Caso real: «area64» en el 44 («no IR»); en el 6 hay otro equipo con
        // el mismo nombre y más señal en ese momento, y la antena del router.
        let list = "yes:area64:5A\\:04\\:4F\\:89\\:98\\:FB:44:72\n\
                    no:area64:7A\\:8C\\:B5\\:21\\:BE\\:7A:6:96\n\
                    no:area64:5A\\:04\\:4F\\:29\\:98\\:FA:6:90\n\
                    no:area64:CC\\:75\\:E2\\:E0\\:00\\:CC:153:60\n";
        let alt = pick_alternatives(list, Some(44), |c| (36..=48).contains(&c));
        assert_eq!(alt.len(), 3);
        // Dos escaneos juntos: sin repetidos.
        let twice = format!("{list}{list}");
        assert_eq!(
            pick_alternatives(&twice, Some(44), |c| (36..=48).contains(&c)).len(),
            3
        );
        // En 2,4 GHz el router lo ignoraba (band steering): 5 GHz primero.
        assert_eq!(alt[0].bssid, "CC:75:E2:E0:00:CC");
        assert_eq!(alt[1].bssid, "5A:04:4F:29:98:FA");
        assert_eq!(alt[2].bssid, "7A:8C:B5:21:BE:7A");
    }

    #[test]
    fn adapters_have_readable_names() {
        assert_eq!(
            adapter_label("rtw88_8822bu", "802.11ac NIC", true),
            "RTL8822BU (USB)"
        );
        assert_eq!(adapter_label("iwlwifi", "", false), "Intel (integrada)");
        assert_eq!(adapter_label("mt7921u", "Wireless", true), "MediaTek (USB)");
        let modes = "\tSupported interface modes:\n\t\t * IBSS\n\t\t * managed\n\t\t * AP\n\t\t * AP/VLAN\n\tBand 1:\n";
        assert!(supports_ap(modes));
        assert!(!supports_ap(
            "\tSupported interface modes:\n\t\t * managed\n\tBand 1:\n"
        ));
    }

    #[test]
    fn default_ssid_fits() {
        assert!(default_ssid("REIMUV15").starts_with("kushare-"));
        assert!(default_ssid(&"ñ".repeat(40)).len() <= 32);
    }
}
