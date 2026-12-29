//! Partes del punto de acceso Wi-Fi («Compartir internet») que comparten el
//! daemon ([`super::hotspot`]) y el ayudante root `kushare-hotspot`
//! (src/bin/kushare-hotspot): validación, lectura de `iw` y el QR. Solo usa
//! std + serde para que el ayudante siga siendo pequeño y fácil de revisar.

use serde::{Deserialize, Serialize};

/// Interfaz virtual en modo AP que crea el ayudante.
pub const AP_IFACE: &str = "kshap0";
/// Puente de NetworkManager (`ipv4.method shared`: DHCP + NAT) al que se
/// une el AP.
pub const BRIDGE: &str = "kshbr0";
/// Ruta del ayudante instalado por el paquete (la única que acepta polkit).
pub const HELPER_PATH: &str = "/usr/lib/kushare/kushare-hotspot";

/// Lo que el daemon le pasa al ayudante por stdin (una línea JSON), para que
/// la clave no aparezca en la línea de órdenes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelperConfig {
    /// Interfaz Wi-Fi física sobre la que se crea el AP.
    pub base_iface: String,
    pub ssid: String,
    pub password: String,
    /// Puerto TCP del enlace de kushare, para abrirlo en firewalld (solo en
    /// tiempo de ejecución) en la zona del puente: así el teléfono también
    /// puede conectarse al PC por esta red. 0 = no tocar el cortafuegos.
    #[serde(default)]
    pub link_port: u16,
    /// `base_iface` es un adaptador libre (p. ej. un dongle USB) que se usa
    /// entero como punto de acceso: canal propio, sin interfaz virtual.
    #[serde(default)]
    pub dedicated: bool,
    /// Filtro por MAC (lista negra o blanca).
    #[serde(default)]
    pub acl: Acl,
}

impl HelperConfig {
    pub fn validate(&self) -> Result<(), String> {
        validate_iface(&self.base_iface)?;
        validate_ssid(&self.ssid)?;
        validate_password(&self.password)?;
        self.acl.validate()
    }
}

/// Qué hace el filtro por MAC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AclMode {
    /// Entra cualquiera con la clave.
    #[default]
    Off,
    /// Lista negra: entran todos menos los de `deny`.
    Deny,
    /// Lista blanca: solo entran los de `allow`.
    Allow,
}

impl AclMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Deny => "deny",
            Self::Allow => "allow",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "ninguno" | "sin" => Some(Self::Off),
            "deny" | "block" | "blacklist" | "negra" => Some(Self::Deny),
            "allow" | "whitelist" | "blanca" => Some(Self::Allow),
            _ => None,
        }
    }
}

/// Máximo de MACs por lista (el archivo de hostapd va entero en memoria).
pub const MAX_ACL: usize = 256;

/// Filtro por MAC que el daemon pasa al ayudante (al encender y con
/// [`HelperCommand::SetAcl`] mientras la red está encendida).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acl {
    pub mode: AclMode,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub allow: Vec<String>,
}

impl Acl {
    pub fn validate(&self) -> Result<(), String> {
        for list in [&self.deny, &self.allow] {
            if list.len() > MAX_ACL {
                return Err(format!("como mucho {MAX_ACL} direcciones por lista"));
            }
            if let Some(bad) = list.iter().find(|m| normalize_mac(m).as_deref() != Some(m)) {
                return Err(format!("MAC no válida: {bad:?}"));
            }
        }
        Ok(())
    }

    /// MACs que hostapd debe rechazar (además de la del propio PC).
    pub fn effective_deny(&self) -> &[String] {
        if self.mode == AclMode::Deny {
            &self.deny
        } else {
            &[]
        }
    }
}

/// Órdenes del daemon al ayudante, una línea JSON por stdin después de la
/// configuración.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum HelperCommand {
    /// Cambia el filtro por MAC sin apagar la red (si cambia entre lista
    /// blanca y no, hostapd se reinicia y los clientes se reconectan).
    SetAcl { acl: Acl },
}

/// `aa:bb:cc:dd:ee:ff` en minúsculas; acepta `-`, `.` o sin separadores.
pub fn normalize_mac(mac: &str) -> Option<String> {
    let hex: String = mac
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.'))
        .collect();
    if hex.len() != 12 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    let parts: Vec<&str> = (0..6).map(|i| &hex[i * 2..i * 2 + 2]).collect();
    Some(parts.join(":"))
}

/// MAC «privada» (aleatoria): bit de administración local en el primer
/// byte. Los teléfonos la usan por red; el fabricante no se puede saber.
pub fn is_random_mac(mac: &str) -> bool {
    u8::from_str_radix(mac.get(..2).unwrap_or("00"), 16).is_ok_and(|b| b & 0x02 != 0)
}

/// Un dispositivo conectado a la red compartida (lo manda el ayudante con
/// `stations <json>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    pub mac: String,
    /// IP que le dio el DHCP (vacío si aún no tiene).
    #[serde(default)]
    pub ip: String,
    /// Nombre que dio al pedir IP (vacío si no dio ninguno).
    #[serde(default)]
    pub hostname: String,
    /// dBm (0 = desconocida).
    #[serde(default)]
    pub signal: i32,
    #[serde(default)]
    pub connected_secs: u64,
}

/// Lee `iw dev <ap> station dump`.
pub fn parse_station_dump(output: &str) -> Vec<Station> {
    let mut out: Vec<Station> = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Station ") {
            if let Some(mac) = rest.split_whitespace().next().and_then(normalize_mac) {
                out.push(Station {
                    mac,
                    ..Station::default()
                });
            }
        } else if let Some(last) = out.last_mut() {
            let (key, value) = line.split_once(':').unwrap_or((line, ""));
            let first = value.split_whitespace().next().unwrap_or("");
            match key.trim() {
                "signal" => last.signal = first.parse().unwrap_or(0),
                "connected time" => last.connected_secs = first.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    out
}

/// Concesiones del DHCP de NetworkManager (dnsmasq):
/// `<caduca> <mac> <ip> <nombre|*> <id|*>` → (mac, ip, nombre).
pub fn parse_leases(text: &str) -> Vec<(String, String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let _expiry = it.next()?;
            let mac = normalize_mac(it.next()?)?;
            let ip = it.next()?.to_string();
            let name = it.next().filter(|n| *n != "*").unwrap_or("");
            // Solo caracteres de nombre de equipo (llega de la red).
            let name: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                .take(63)
                .collect();
            Some((mac, ip, name))
        })
        .collect()
}

/// Qué añadir y qué quitar para pasar de `old` a `new`.
pub fn acl_diff(old: &[String], new: &[String]) -> (Vec<String>, Vec<String>) {
    let add = new.iter().filter(|m| !old.contains(m)).cloned().collect();
    let remove = old.iter().filter(|m| !new.contains(m)).cloned().collect();
    (add, remove)
}

/// Nombre de red: 1–32 bytes, sin caracteres de control (irían tal cual al
/// archivo de hostapd).
pub fn validate_ssid(ssid: &str) -> Result<(), String> {
    if ssid.is_empty() || ssid.len() > 32 {
        return Err("el nombre de la red debe tener entre 1 y 32 bytes".into());
    }
    if ssid.chars().any(char::is_control) {
        return Err("el nombre de la red no puede tener caracteres de control".into());
    }
    Ok(())
}

/// Clave WPA2-PSK: 8–63 caracteres ASCII imprimibles.
pub fn validate_password(password: &str) -> Result<(), String> {
    if !(8..=63).contains(&password.len()) {
        return Err("la clave debe tener entre 8 y 63 caracteres".into());
    }
    if !password.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err("la clave solo admite caracteres ASCII imprimibles (sin acentos ni ñ)".into());
    }
    Ok(())
}

/// Nombre de interfaz de red: `[a-z0-9]`, 1–15 caracteres.
pub fn validate_iface(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 15
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err(format!("nombre de interfaz no válido: {name:?}"));
    }
    Ok(())
}

/// Una interfaz de `iw dev`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiIface {
    pub name: String,
    /// `managed`, `AP`, `P2P-device`…
    pub kind: String,
    /// Canal en uso (solo si está conectada).
    pub channel: Option<u32>,
}

/// Lee la salida de `iw dev`.
pub fn parse_iw_dev(output: &str) -> Vec<WifiIface> {
    let mut ifaces: Vec<WifiIface> = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("Interface ") {
            ifaces.push(WifiIface {
                name: name.trim().to_string(),
                kind: String::new(),
                channel: None,
            });
        } else if let Some(last) = ifaces.last_mut() {
            if let Some(kind) = line.strip_prefix("type ") {
                last.kind = kind.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("channel ") {
                last.channel = rest.split_whitespace().next().and_then(|c| c.parse().ok());
            }
        }
    }
    ifaces
}

/// La interfaz Wi-Fi de este PC sobre la que montar el AP: la que está en
/// modo cliente (`managed`), preferiblemente conectada.
pub fn base_iface(ifaces: &[WifiIface]) -> Option<&WifiIface> {
    let managed = || {
        ifaces
            .iter()
            .filter(|i| i.kind == "managed" && i.name != AP_IFACE)
    };
    managed()
        .find(|i| i.channel.is_some())
        .or_else(|| managed().next())
}

/// Si `iw list` dice que la tarjeta admite AP a la vez que sigue conectada
/// (una combinación con `managed` y `AP`).
pub fn supports_concurrent_ap(iw_list: &str) -> bool {
    let mut in_combos = false;
    for line in iw_list.lines() {
        let line = line.trim();
        if line.starts_with("valid interface combinations") {
            in_combos = true;
        } else if in_combos {
            if line.starts_with('*') && line.contains("managed") && line.contains("AP") {
                return true;
            }
            if !line.starts_with('*') && !line.starts_with("total") && !line.is_empty() {
                in_combos = false;
            }
        }
    }
    false
}

/// Modo de hostapd y nombre de la banda para un canal.
pub fn band(channel: u32) -> (&'static str, &'static str) {
    if channel <= 14 {
        ("g", "2,4 GHz")
    } else {
        ("a", "5 GHz")
    }
}

/// Si `iw phy <phy> info` marca `channel` como «no IR»: la tarjeta no puede
/// emitir ahí por su cuenta (normativa), así que no puede ser punto de
/// acceso en él. Hay que pasarle la salida de UNA radio: con varias
/// tarjetas, `iw phy` a secas mezcla sus canales.
pub fn channel_no_ir(iw_phy: &str, channel: u32) -> bool {
    let tag = format!("[{channel}]");
    iw_phy
        .lines()
        .filter(|l| l.contains("MHz") && l.contains(&tag))
        .any(|l| l.contains("no IR") || l.contains("disabled"))
}

/// Error para el usuario cuando el canal no sirve.
pub fn no_ir_error(channel: u32) -> String {
    format!(
        "la Wi-Fi del PC está en el canal {channel}, donde esta tarjeta no puede emitir: \
         conéctala a un punto de acceso en otro canal (2,4 GHz, o 5 GHz 149–165) o usa un adaptador Wi-Fi USB"
    )
}

/// Si la radio tiene `channel` y puede ser punto de acceso en él (sin «no
/// IR», ni desactivado, ni detección de radar).
pub fn channel_usable(iw_phy: &str, channel: u32) -> bool {
    let tag = format!("[{channel}]");
    let mut lines = iw_phy
        .lines()
        .filter(|l| l.contains("MHz") && l.contains(&tag))
        .peekable();
    lines.peek().is_some()
        && lines.all(|l| {
            !l.contains("no IR") && !l.contains("disabled") && !l.contains("radar detection")
        })
}

/// Canal para un adaptador dedicado: 5 GHz si se puede (más rápido y menos
/// saturado), si no 2,4 GHz.
pub fn dedicated_channel(iw_phy: &str) -> u32 {
    [149, 153, 157, 161, 36, 40, 44, 48, 6, 1, 11]
        .into_iter()
        .find(|&c| channel_usable(iw_phy, c))
        .unwrap_or(FALLBACK_CHANNEL)
}

/// Líneas de hostapd para usar más ancho de canal en 5 GHz con un adaptador
/// dedicado: 80 MHz (VHT) si la radio lo admite y los 4 canales del bloque
/// valen, si no 40 MHz con la pareja, si no nada (20 MHz).
pub fn wide_config(iw_phy: &str, channel: u32) -> String {
    if channel <= 14 {
        return String::new();
    }
    // Bloques de 80 MHz: 36–48 (centro 42), 52–64 (58), 100–112 (106),
    // 116–128 (122), 132–144 (138), 149–161 (155).
    let first = match channel {
        36..=48 => 36,
        52..=64 => 52,
        100..=112 => 100,
        116..=128 => 116,
        132..=144 => 132,
        149..=161 => 149,
        _ => return String::new(),
    };
    // Pareja de 40 MHz: la de abajo va con HT40+, la de arriba con HT40-.
    let upper = (channel - first) % 8 == 4;
    let partner = if upper { channel - 4 } else { channel + 4 };
    if !channel_usable(iw_phy, partner) {
        return String::new();
    }
    let ht = format!(
        "ht_capab=[{}][SHORT-GI-20][SHORT-GI-40]\n",
        if upper { "HT40-" } else { "HT40+" }
    );
    let vht = iw_phy.contains("VHT Capabilities")
        && (0..4).all(|i| channel_usable(iw_phy, first + 4 * i));
    if vht {
        let sgi = if iw_phy.contains("short GI (80 MHz)") {
            "vht_capab=[SHORT-GI-80]\n"
        } else {
            ""
        };
        format!(
            "{ht}{sgi}vht_oper_chwidth=1\nvht_oper_centr_freq_seg0_idx={}\n",
            first + 6
        )
    } else {
        ht
    }
}

/// País que conoce alguna radio (`iw reg get`), para que un adaptador USB
/// en el dominio «00» (mundial: 5 GHz solo escucha) pueda emitir en 5 GHz.
pub fn known_country(iw_reg_get: &str) -> Option<String> {
    iw_reg_get
        .lines()
        .filter_map(|l| l.trim().strip_prefix("country "))
        .filter_map(|rest| rest.split(':').next())
        .map(str::trim)
        .find(|cc| cc.len() == 2 && *cc != "00" && cc.bytes().all(|b| b.is_ascii_uppercase()))
        .map(str::to_string)
}

/// Canal si el PC no está conectado por Wi-Fi: en 2,4 GHz, porque en 5 GHz
/// la radio suele no poder emitir sin una red que le diga el país («no IR»).
pub const FALLBACK_CHANNEL: u32 = 6;

/// Texto del QR de Wi-Fi que entienden las cámaras de Android e iOS.
pub fn wifi_qr(ssid: &str, password: &str) -> String {
    fn esc(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if matches!(c, '\\' | ';' | ',' | ':' | '"') {
                out.push('\\');
            }
            out.push(c);
        }
        out
    }
    format!("WIFI:T:WPA;S:{};P:{};;", esc(ssid), esc(password))
}

/// Alfabeto de las claves generadas: sin caracteres que se confunden al
/// leerlos (0/O, 1/l/I).
const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Clave aleatoria de `len` caracteres (con rechazo para no sesgar).
pub fn random_password(len: usize) -> String {
    let mut out = String::with_capacity(len);
    let limit = 256 - (256 % ALPHABET.len());
    while out.len() < len {
        let mut buf = [0u8; 32];
        if getrandom::fill(&mut buf).is_err() {
            continue;
        }
        for b in buf {
            if (b as usize) < limit && out.len() < len {
                out.push(ALPHABET[b as usize % ALPHABET.len()] as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macs_are_normalized() {
        assert_eq!(
            normalize_mac("AA-BB-CC-DD-EE-0F").as_deref(),
            Some("aa:bb:cc:dd:ee:0f")
        );
        assert_eq!(
            normalize_mac("aabb.ccdd.ee0f").as_deref(),
            Some("aa:bb:cc:dd:ee:0f")
        );
        assert_eq!(normalize_mac("aa:bb:cc:dd:ee"), None);
        assert_eq!(normalize_mac("aa:bb:cc:dd:ee:zz"), None);
        assert!(is_random_mac("ae:5e:46:c3:c3:5e"));
        assert!(!is_random_mac("f0:d5:bf:00:00:01"));
    }

    #[test]
    fn station_dump_and_leases() {
        let dump = "Station AE:5E:46:C3:C3:5E (on kshap0)\n\tinactive time:\t20 ms\n\
                    \tsignal:  \t-53 [-55, -56] dBm\n\tconnected time:\t125 seconds\n\
                    Station f0:d5:bf:00:00:01 (on kshap0)\n\tsignal:\t-70 dBm\n";
        let st = parse_station_dump(dump);
        assert_eq!(st.len(), 2);
        assert_eq!(st[0].mac, "ae:5e:46:c3:c3:5e");
        assert_eq!((st[0].signal, st[0].connected_secs), (-53, 125));
        assert_eq!(st[1].signal, -70);
        let leases = "1798500000 ae:5e:46:c3:c3:5e 10.42.100.23 Armor-28 01:ae\n\
                      1798500000 f0:d5:bf:00:00:01 10.42.100.40 * *\n\
                      1798500000 00:11:22:33:44:55 10.42.100.41 mal\x1bnombre *\n";
        let l = parse_leases(leases);
        assert_eq!(
            l[0],
            (
                "ae:5e:46:c3:c3:5e".into(),
                "10.42.100.23".into(),
                "Armor-28".into()
            )
        );
        assert_eq!(l[1].2, "");
        assert_eq!(l[2].2, "malnombre");
    }

    #[test]
    fn acl_diff_and_validation() {
        let a = vec![
            "aa:aa:aa:aa:aa:aa".to_string(),
            "bb:bb:bb:bb:bb:bb".to_string(),
        ];
        let b = vec![
            "bb:bb:bb:bb:bb:bb".to_string(),
            "cc:cc:cc:cc:cc:cc".to_string(),
        ];
        assert_eq!(acl_diff(&a, &b), (vec![b[1].clone()], vec![a[0].clone()]));
        let mut acl = Acl {
            mode: AclMode::Deny,
            deny: a.clone(),
            allow: vec![],
        };
        assert!(acl.validate().is_ok());
        assert_eq!(acl.effective_deny(), a.as_slice());
        acl.mode = AclMode::Allow;
        assert!(acl.effective_deny().is_empty());
        acl.deny.push("AA:BB:CC:DD:EE:FF".into()); // sin normalizar
        assert!(acl.validate().is_err());
        let cmd = HelperCommand::SetAcl {
            acl: Acl::default(),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(json.starts_with(r#"{"cmd":"set_acl""#), "{json}");
        assert_eq!(serde_json::from_str::<HelperCommand>(&json).unwrap(), cmd);
    }

    #[test]
    fn validation() {
        assert!(validate_ssid("kushare-pc").is_ok());
        assert!(validate_ssid("").is_err());
        assert!(validate_ssid(&"x".repeat(33)).is_err());
        assert!(validate_ssid("a\nb").is_err());
        assert!(validate_password("12345678").is_ok());
        assert!(validate_password("1234567").is_err());
        assert!(validate_password("contraseña1").is_err());
        assert!(validate_password("abc\ndefgh").is_err());
        assert!(validate_iface("wlp0s20f3").is_ok());
        assert!(validate_iface("wlan0;rm").is_err());
        assert!(validate_iface("../x").is_err());
    }

    #[test]
    fn dedicated_channel_is_picked_per_radio() {
        // `iw phy phy2 info` de un RTL8822BU y de un AX201 (5 GHz «no IR»).
        let usb = "\t\t\t* 2412.0 MHz [1] (20.0 dBm)\n\t\t\t* 2437.0 MHz [6] (20.0 dBm)\n\t\t\t* 5180.0 MHz [36] (20.0 dBm)\n\t\t\t* 5260.0 MHz [52] (20.0 dBm) (no IR, radar detection)\n\t\t\t* 5745.0 MHz [149] (20.0 dBm)\n";
        let ax = "\t\t\t* 2437.0 MHz [6] (22.0 dBm)\n\t\t\t* 5180.0 MHz [36] (22.0 dBm) (no IR)\n\t\t\t* 5745.0 MHz [149] (22.0 dBm) (no IR)\n";
        assert_eq!(dedicated_channel(usb), 149);
        assert_eq!(dedicated_channel(ax), 6);
        assert!(!channel_usable(usb, 52));
        assert!(!channel_usable(usb, 165), "canal que la radio no tiene");
        assert!(channel_no_ir(ax, 36) && !channel_no_ir(usb, 36));
        assert_eq!(dedicated_channel(""), FALLBACK_CHANNEL);
    }

    #[test]
    fn wide_channels() {
        let ch =
            |c: u32, extra: &str| format!("\t\t\t* {} MHz [{c}] (20.0 dBm){extra}\n", 5000 + 5 * c);
        let mut phy = String::from("\t\tVHT Capabilities (0x03d071b2):\n\t\t\tshort GI (80 MHz)\n");
        for c in [149, 153, 157, 161] {
            phy.push_str(&ch(c, ""));
        }
        let w = wide_config(&phy, 149);
        assert!(w.contains("[HT40+]") && w.contains("vht_oper_chwidth=1"));
        assert!(w.contains("vht_oper_centr_freq_seg0_idx=155") && w.contains("SHORT-GI-80"));
        assert!(wide_config(&phy, 153).contains("[HT40-]"));
        // Sin el 161: solo 40 MHz (149+153).
        let no161 = phy.replace(&ch(161, ""), &ch(161, " (no IR)"));
        let w = wide_config(&no161, 149);
        assert!(w.contains("[HT40+]") && !w.contains("vht_oper"));
        // Sin pareja (el 157 no vale): 161 a 20 MHz.
        let no157 = phy.replace(&ch(157, ""), &ch(157, " (no IR)"));
        assert_eq!(wide_config(&no157, 161), "");
        assert_eq!(wide_config(&phy, 6), "");
    }

    #[test]
    fn country_comes_from_any_radio() {
        let reg = "global\ncountry 00: DFS-UNSET\n\t(2402 - 2472 @ 40)\n\nphy#0 (self-managed)\ncountry MX: DFS-UNSET\n";
        assert_eq!(known_country(reg).as_deref(), Some("MX"));
        assert_eq!(known_country("global\ncountry 00: DFS-UNSET\n"), None);
    }

    #[test]
    fn iw_dev_is_parsed() {
        let out = "phy#0\n\tUnnamed/non-netdev interface\n\t\twdev 0x2\n\t\ttype P2P-device\n\tInterface wlp0s20f3\n\t\tifindex 3\n\t\tssid SSA_N3\n\t\ttype managed\n\t\tchannel 149 (5745 MHz), width: 80 MHz, center1: 5775 MHz\n\tInterface kshap0\n\t\ttype AP\n";
        let ifaces = parse_iw_dev(out);
        assert_eq!(ifaces.len(), 2);
        assert_eq!(ifaces[0].channel, Some(149));
        assert_eq!(base_iface(&ifaces).unwrap().name, "wlp0s20f3");
        assert_eq!(band(149), ("a", "5 GHz"));
        assert_eq!(band(6), ("g", "2,4 GHz"));
    }

    #[test]
    fn no_ir_channels() {
        let phy = "\t\t\t* 2412.0 MHz [1] (22.0 dBm)\n\t\t\t* 5180.0 MHz [36] (22.0 dBm) (no IR)\n\t\t\t* 5745.0 MHz [149] (22.0 dBm)\n\t\t\t* 5260.0 MHz [52] (disabled)\n";
        assert!(channel_no_ir(phy, 36));
        assert!(channel_no_ir(phy, 52));
        assert!(!channel_no_ir(phy, 149));
        assert!(!channel_no_ir(phy, 1));
    }

    #[test]
    fn concurrent_ap_from_iw_list() {
        let list = "\tvalid interface combinations:\n\t\t * #{ managed } <= 1, #{ AP, P2P-client, P2P-GO } <= 1, #{ P2P-device } <= 1,\n\t\t   total <= 3, #channels <= 1\n\tHT Capability overrides:\n";
        assert!(supports_concurrent_ap(list));
        assert!(!supports_concurrent_ap(
            "\tvalid interface combinations:\n\t\t * #{ managed } <= 1, #{ P2P-device } <= 1,\n"
        ));
    }

    // La ida y vuelta de `wifi_qr` con el parser del escáner está en
    // `link::qr::tests` (este archivo también lo compila el ayudante).

    #[test]
    fn random_passwords() {
        let a = random_password(12);
        assert_eq!(a.len(), 12);
        assert!(validate_password(&a).is_ok());
        assert!(a.bytes().all(|b| ALPHABET.contains(&b)));
        assert_ne!(a, random_password(12));
    }
}
