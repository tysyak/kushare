//! `kushare-hotspot`: ayudante root del punto de acceso Wi-Fi («Compartir
//! internet»). Lo lanza el daemon con `pkexec` (acción de polkit
//! `org.kushare.hotspot`, instalado en `/usr/lib/kushare/`) y vive mientras
//! el AP esté encendido.
//!
//! - Lee **una línea JSON** por stdin ([`HelperConfig`]): así la clave no
//!   aparece en la línea de órdenes. Todo se valida otra vez aquí.
//! - Crea la interfaz virtual `kshap0` (modo AP) sobre la Wi-Fi del PC, en
//!   el **mismo canal** en el que esta ya está conectada (las tarjetas que
//!   admiten cliente + AP a la vez suelen exigirlo), y arranca `hostapd`
//!   unido al puente `kshbr0`, que el daemon crea con NetworkManager
//!   (DHCP + NAT).
//! - Informa por stdout, una línea por evento: `ready <canal> <banda>`,
//!   `clients <n>`, `stations <json>` (MAC, IP y nombre del DHCP, señal),
//!   `error <texto>`.
//! - Después de la configuración acepta órdenes por stdin, una línea JSON
//!   cada una ([`shared::HelperCommand`]): cambiar la lista negra o blanca
//!   en caliente, por el socket de control de hostapd (solo root).
//! - Si la Wi-Fi del PC cambia de canal, reinicia `hostapd` en el nuevo.
//! - Con `dedicated` (un adaptador libre, p. ej. un dongle USB) usa esa
//!   interfaz entera como AP, en su propio canal (5 GHz si la radio puede,
//!   si no 2,4), y al terminar la devuelve a modo cliente y a NetworkManager.
//! - Cuando se cierra stdin (el daemon lo para o se muere) lo desmonta todo.
//!
//! Solo ejecuta `iw`, `ip` y `hostapd`, buscados en rutas fijas del sistema.

#[allow(dead_code)]
#[path = "../../link/hotspot_shared.rs"]
mod shared;

use shared::{AP_IFACE, Acl, AclMode, BRIDGE, HelperCommand, HelperConfig, Station};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const RUN_DIR: &str = "/run/kushare-hotspot";
/// Cada cuánto se mira el canal de la Wi-Fi del PC y los clientes.
const CHECK_EVERY: Duration = Duration::from_secs(10);
/// Socket de control de hostapd (dentro de RUN_DIR, 0700 root).
const CTRL_DIR: &str = "/run/kushare-hotspot/ctrl";
/// Concesiones del DHCP de NetworkManager en el puente.
const LEASES: &str = "/var/lib/NetworkManager/dnsmasq-kshbr0.leases";

enum Event {
    /// stdin cerrado: hay que apagar.
    Stop,
    /// Orden del daemon.
    Command(HelperCommand),
    /// Línea de la salida de hostapd (con su generación: al reiniciarlo
    /// por un cambio de canal, lo que diga el anterior se ignora).
    Hostapd(u32, String),
    /// hostapd terminó.
    HostapdExited(u32),
    Tick,
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Busca un programa en las rutas del sistema (nunca en el PATH heredado).
fn tool(name: &str) -> Result<PathBuf, String> {
    ["/usr/sbin", "/usr/bin", "/sbin", "/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("falta `{name}` (instala el paquete {name})"))
}

fn run(program: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("no se pudo ejecutar {}: {e}", program.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{} {}: {}",
            program.display(),
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

struct Tools {
    iw: PathBuf,
    ip: PathBuf,
    hostapd: PathBuf,
    /// Para que NetworkManager no se adueñe de la interfaz del AP.
    nmcli: Option<PathBuf>,
    /// Si firewalld está activo: abrir el enlace de kushare en el puente.
    firewall_cmd: Option<PathBuf>,
}

/// Lo que se abrió en firewalld (para quitarlo al apagar).
struct Firewall {
    zone: String,
    rules: Vec<String>,
}

/// Abre en firewalld, solo en tiempo de ejecución, el puerto del enlace y
/// mDNS en la zona del puente (NetworkManager lo pone en `nm-shared`, que
/// solo deja pasar DHCP, DNS y SSH). No toca la configuración permanente.
fn open_firewall(tools: &Tools, port: u16) -> Option<Firewall> {
    let fw = tools.firewall_cmd.as_ref()?;
    if port == 0 || run(fw, &["--state"]).is_err() {
        return None;
    }
    let zone = run(fw, &[&format!("--get-zone-of-interface={BRIDGE}")])
        .ok()?
        .trim()
        .to_string();
    if zone.is_empty()
        || !zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let mut rules = Vec::new();
    for rule in [
        format!("--add-port={port}/tcp"),
        "--add-service=mdns".to_string(),
    ] {
        if run(fw, &[&format!("--zone={zone}"), &rule]).is_ok() {
            rules.push(rule);
        }
    }
    Some(Firewall { zone, rules })
}

fn close_firewall(tools: &Tools, fw: Option<Firewall>) {
    let (Some(cmd), Some(fw)) = (&tools.firewall_cmd, fw) else {
        return;
    };
    for rule in fw.rules {
        let rule = rule.replacen("--add-", "--remove-", 1);
        let _ = run(cmd, &[&format!("--zone={}", fw.zone), &rule]);
    }
}

/// Canal actual de la Wi-Fi del PC (o el de reserva si no está conectada).
fn current_channel(tools: &Tools, base: &str) -> u32 {
    run(&tools.iw, &["dev"])
        .ok()
        .and_then(|out| {
            shared::parse_iw_dev(&out)
                .into_iter()
                .find(|i| i.name == base)
                .and_then(|i| i.channel)
        })
        .unwrap_or(shared::FALLBACK_CHANNEL)
}

/// `iw phy <phy> info` de la radio de `iface` (solo esa: con varias
/// tarjetas, `iw phy` mezcla sus canales).
fn phy_info(tools: &Tools, iface: &str) -> String {
    std::fs::read_to_string(format!("/sys/class/net/{iface}/phy80211/name"))
        .ok()
        .and_then(|phy| run(&tools.iw, &["phy", phy.trim(), "info"]).ok())
        .unwrap_or_default()
}

/// MAC actuales de las otras interfaces Wi-Fi del PC (no deben poder
/// conectarse al AP: ver `write_config`).
fn other_wifi_macs(ap: &str) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    dir.filter_map(Result::ok)
        .filter(|e| e.file_name() != ap && e.path().join("phy80211").exists())
        .filter_map(|e| std::fs::read_to_string(e.path().join("address")).ok())
        .map(|mac| mac.trim().to_string())
        .filter(|mac| !mac.is_empty())
        .collect()
}

/// MAC de la interfaz virtual: la de la Wi-Fi con el bit de «administrada
/// localmente» y el último byte cambiado, para que no coincidan.
fn ap_mac(base: &str) -> Result<String, String> {
    let raw = std::fs::read_to_string(format!("/sys/class/net/{base}/address"))
        .map_err(|e| format!("no se pudo leer la MAC de {base}: {e}"))?;
    let mut bytes: Vec<u8> = raw
        .trim()
        .split(':')
        .map(|h| u8::from_str_radix(h, 16))
        .collect::<Result<_, _>>()
        .map_err(|_| format!("MAC de {base} ilegible"))?;
    if bytes.len() != 6 {
        return Err(format!("MAC de {base} ilegible"));
    }
    bytes[0] = (bytes[0] | 0x02) & !0x01;
    bytes[5] ^= 0x01;
    Ok(bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":"))
}

fn write_config(
    cfg: &HelperConfig,
    acl: &Acl,
    ap: &str,
    channel: u32,
    country: Option<&str>,
    extra: &str,
) -> Result<PathBuf, String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(RUN_DIR)
        .map_err(|e| format!("no se pudo crear {RUN_DIR}: {e}"))?;
    let path = Path::new(RUN_DIR).join("hostapd.conf");
    // Un cliente con la misma MAC que la Wi-Fi del PC (p. ej. si se clonó la
    // del teléfono para entrar en una red con registro por MAC) confunde a la
    // tarjeta: el router de la red del PC lo expulsa y hostapd se cae. Mejor
    // rechazar a ese cliente.
    let deny = Path::new(RUN_DIR).join("deny.mac");
    let accept = Path::new(RUN_DIR).join("accept.mac");
    let mut macs = other_wifi_macs(ap);
    macs.extend(acl.effective_deny().iter().cloned());
    write_private(&deny, format!("{}\n", macs.join("\n")).as_bytes())?;
    write_private(&accept, format!("{}\n", acl.allow.join("\n")).as_bytes())?;
    // Lista blanca: solo entran los de accept.mac (y nunca los de deny.mac).
    let acl_lines = if acl.mode == AclMode::Allow {
        format!(
            "macaddr_acl=1\naccept_mac_file={}\ndeny_mac_file={}\n",
            accept.display(),
            deny.display()
        )
    } else {
        format!("macaddr_acl=0\ndeny_mac_file={}\n", deny.display())
    };
    let (mode, _) = shared::band(channel);
    let wide = if mode == "a" {
        format!("ieee80211n=1\nieee80211ac=1\n{extra}")
    } else {
        "ieee80211n=1\n".to_string()
    };
    // `ssid2` en hexadecimal: admite cualquier nombre (UTF-8, comillas…)
    // sin riesgo de colar otra línea en el archivo. La clave ya se validó
    // como ASCII imprimible sin saltos de línea.
    let country = country
        .map(|cc| format!("country_code={cc}\nieee80211d=1\n"))
        .unwrap_or_default();
    let text = format!(
        "interface={ap}\nbridge={BRIDGE}\ndriver=nl80211\nssid2={}\nutf8_ssid=1\n{country}\
         hw_mode={mode}\nchannel={channel}\n{wide}wmm_enabled=1\n{acl_lines}\
         ctrl_interface={CTRL_DIR}\nctrl_interface_group=0\n\
         wpa=2\nwpa_key_mgmt=WPA-PSK\nrsn_pairwise=CCMP\nwpa_passphrase={}\n",
        hex(cfg.ssid.as_bytes()),
        cfg.password
    );
    write_private(&path, text.as_bytes())?;
    Ok(path)
}

fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("no se pudo escribir {}: {e}", path.display()))?;
    file.write_all(data)
        .map_err(|e| format!("no se pudo escribir {}: {e}", path.display()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn create_iface(tools: &Tools, base: &str) -> Result<(), String> {
    // Restos de una ejecución anterior que no se pudo limpiar.
    let _ = run(&tools.iw, &["dev", AP_IFACE, "del"]);
    run(
        &tools.iw,
        &["dev", base, "interface", "add", AP_IFACE, "type", "__ap"],
    )?;
    // NetworkManager ve una Wi-Fi nueva, la pasa a modo cliente y wpa_supplicant
    // la ocupa: hostapd ya no podría levantarla («Device or resource busy»).
    if let Some(nmcli) = &tools.nmcli {
        for _ in 0..20 {
            if run(nmcli, &["device", "set", AP_IFACE, "managed", "no"]).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    run(&tools.ip, &["link", "set", AP_IFACE, "down"])?;
    run(&tools.iw, &["dev", AP_IFACE, "set", "type", "__ap"])?;
    let mac = ap_mac(base)?;
    run(&tools.ip, &["link", "set", AP_IFACE, "address", &mac])?;
    Ok(())
}

fn start_hostapd(
    tools: &Tools,
    conf: &Path,
    generation: u32,
    tx: &mpsc::Sender<Event>,
) -> Result<Child, String> {
    let mut child = Command::new(&tools.hostapd)
        .arg(conf)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("no se pudo arrancar hostapd: {e}"))?;
    let stdout = child.stdout.take().expect("piped");
    let tx = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(Event::Hostapd(generation, line));
        }
        let _ = tx.send(Event::HostapdExited(generation));
    });
    Ok(child)
}

/// Prepara un adaptador dedicado: fuera de NetworkManager y en modo AP.
fn prepare_dedicated(tools: &Tools, iface: &str) -> Result<(), String> {
    if let Some(nmcli) = &tools.nmcli {
        let _ = run(nmcli, &["device", "disconnect", iface]);
        run(nmcli, &["device", "set", iface, "managed", "no"])?;
    }
    run(&tools.ip, &["link", "set", iface, "down"])?;
    run(&tools.iw, &["dev", iface, "set", "type", "__ap"])?;
    // La MAC de fábrica (NetworkManager pone una aleatoria al buscar redes).
    if let Some(phy) = std::fs::read_to_string(format!("/sys/class/net/{iface}/phy80211/name")).ok()
        && let Ok(mac) =
            std::fs::read_to_string(format!("/sys/class/ieee80211/{}/macaddress", phy.trim()))
    {
        let _ = run(&tools.ip, &["link", "set", iface, "address", mac.trim()]);
    }
    Ok(())
}

/// Devuelve el adaptador dedicado a modo cliente y a NetworkManager.
fn release_dedicated(tools: &Tools, iface: &str) {
    let _ = run(&tools.ip, &["link", "set", iface, "down"]);
    let _ = run(&tools.iw, &["dev", iface, "set", "type", "managed"]);
    if let Some(nmcli) = &tools.nmcli {
        let _ = run(nmcli, &["device", "set", iface, "managed", "yes"]);
    }
}

/// Dispositivos conectados, con la IP y el nombre que dieron al DHCP.
fn stations(tools: &Tools, ap: &str) -> Vec<Station> {
    let mut list = run(&tools.iw, &["dev", ap, "station", "dump"])
        .map(|out| shared::parse_station_dump(&out))
        .unwrap_or_default();
    let leases = std::fs::read_to_string(LEASES)
        .map(|t| shared::parse_leases(&t))
        .unwrap_or_default();
    for st in &mut list {
        if let Some((_, ip, name)) = leases.iter().find(|(mac, _, _)| *mac == st.mac) {
            st.ip = ip.clone();
            st.hostname = name.clone();
        }
    }
    list
}

/// Manda una orden al socket de control de hostapd y espera «OK».
fn hostapd_ctrl(ap: &str, cmd: &str) -> Result<(), String> {
    use std::os::unix::net::UnixDatagram;
    let local = Path::new(RUN_DIR).join(format!("ctrl-client-{}", std::process::id()));
    let _ = std::fs::remove_file(&local);
    let sock = UnixDatagram::bind(&local).map_err(|e| format!("socket de control: {e}"))?;
    let result = (|| {
        sock.connect(Path::new(CTRL_DIR).join(ap))
            .map_err(|e| format!("socket de control de hostapd: {e}"))?;
        sock.set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        sock.send(cmd.as_bytes()).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 256];
        let n = sock
            .recv(&mut buf)
            .map_err(|e| format!("hostapd no contestó: {e}"))?;
        let reply = String::from_utf8_lossy(&buf[..n]);
        if reply.trim() == "OK" {
            Ok(())
        } else {
            Err(format!("hostapd: {cmd} → {}", reply.trim()))
        }
    })();
    let _ = std::fs::remove_file(&local);
    result
}

/// Aplica el cambio de listas a hostapd en marcha. Añadir a la negra o
/// quitar de la blanca echa al instante a quien ya estuviera dentro.
fn apply_acl_live(ap: &str, old: &Acl, new: &Acl) -> Result<(), String> {
    let (add, remove) = shared::acl_diff(old.effective_deny(), new.effective_deny());
    for mac in &add {
        hostapd_ctrl(ap, &format!("DENY_ACL ADD_MAC {mac}"))?;
    }
    for mac in &remove {
        hostapd_ctrl(ap, &format!("DENY_ACL DEL_MAC {mac}"))?;
    }
    // Primero se añade y luego se quita: quitar de la blanca desconecta a
    // quien no esté en ella.
    let (add, remove) = shared::acl_diff(&old.allow, &new.allow);
    for mac in &add {
        hostapd_ctrl(ap, &format!("ACCEPT_ACL ADD_MAC {mac}"))?;
    }
    for mac in &remove {
        hostapd_ctrl(ap, &format!("ACCEPT_ACL DEL_MAC {mac}"))?;
    }
    Ok(())
}

/// Para hostapd con SIGTERM (desasocia a los clientes y deja la radio en
/// orden) y solo lo mata a la fuerza si no termina en 3 s.
fn stop_hostapd(child: &mut Option<Child>) {
    let Some(mut c) = child.take() else { return };
    if let Ok(pid) = i32::try_from(c.id()) {
        // SAFETY: kill(2) con el pid de un hijo nuestro aún sin recoger.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        for _ in 0..30 {
            if matches!(c.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = c.kill();
    let _ = c.wait();
}

fn cleanup(tools: &Tools, cfg: &HelperConfig, child: &mut Option<Child>) {
    stop_hostapd(child);
    if cfg.dedicated {
        release_dedicated(tools, &cfg.base_iface);
    } else {
        let _ = run(&tools.iw, &["dev", AP_IFACE, "del"]);
    }
    let _ = std::fs::remove_file(Path::new(RUN_DIR).join("hostapd.conf"));
    let _ = std::fs::remove_file(Path::new(RUN_DIR).join("deny.mac"));
    let _ = std::fs::remove_file(Path::new(RUN_DIR).join("accept.mac"));
}

pub fn main() {
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        say("error no se recibió la configuración");
        std::process::exit(2);
    }
    let cfg: HelperConfig = match serde_json::from_str(&line) {
        Ok(cfg) => cfg,
        Err(_) => {
            say("error configuración ilegible");
            std::process::exit(2);
        }
    };
    if let Err(err) = cfg.validate() {
        say(&format!("error {err}"));
        std::process::exit(2);
    }
    let tools = match (|| {
        Ok::<_, String>(Tools {
            iw: tool("iw")?,
            ip: tool("ip")?,
            hostapd: tool("hostapd")?,
            nmcli: tool("nmcli").ok(),
            firewall_cmd: tool("firewall-cmd").ok(),
        })
    })() {
        Ok(t) => t,
        Err(err) => {
            say(&format!("error {err}"));
            std::process::exit(3);
        }
    };
    if !Path::new("/sys/class/net").join(&cfg.base_iface).exists() {
        say(&format!("error no existe la interfaz {}", cfg.base_iface));
        std::process::exit(2);
    }
    if !Path::new("/sys/class/net")
        .join(&cfg.base_iface)
        .join("phy80211")
        .exists()
    {
        say(&format!(
            "error {} no es una interfaz Wi-Fi",
            cfg.base_iface
        ));
        std::process::exit(2);
    }

    let (tx, rx) = mpsc::channel();
    // stdin: cuando se cierra, se apaga todo.
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut line = String::new();
            let stdin = std::io::stdin();
            while stdin.read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
                // Lo que no se entienda se ignora (un daemon más nuevo).
                if let Ok(cmd) = serde_json::from_str::<HelperCommand>(&line) {
                    let _ = tx.send(Event::Command(cmd));
                }
                line.clear();
            }
            let _ = tx.send(Event::Stop);
        });
    }
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            while tx.send(Event::Tick).is_ok() {
                std::thread::sleep(CHECK_EVERY);
            }
        });
    }

    let firewall = open_firewall(&tools, cfg.link_port);
    let mut child: Option<Child> = None;
    let ap = if cfg.dedicated {
        cfg.base_iface.clone()
    } else {
        AP_IFACE.to_string()
    };
    let country = run(&tools.iw, &["reg", "get"])
        .ok()
        .and_then(|r| shared::known_country(&r));
    let mut channel = if cfg.dedicated {
        shared::dedicated_channel(&phy_info(&tools, &cfg.base_iface))
    } else {
        current_channel(&tools, &cfg.base_iface)
    };
    let mut generation = 0u32;
    // Con adaptador dedicado en 5 GHz: más ancho de canal (se quita si
    // hostapd no arranca con él).
    let mut wide = cfg.dedicated;
    let mut acl = cfg.acl.clone();
    let start = |channel: u32,
                 wide: bool,
                 generation: u32,
                 acl: &Acl,
                 child: &mut Option<Child>|
     -> Result<(), String> {
        stop_hostapd(child);
        if cfg.dedicated {
            prepare_dedicated(&tools, &cfg.base_iface)?;
        } else {
            if shared::channel_no_ir(&phy_info(&tools, &cfg.base_iface), channel) {
                return Err(shared::no_ir_error(channel));
            }
            create_iface(&tools, &cfg.base_iface)?;
        }
        let extra = if wide {
            shared::wide_config(&phy_info(&tools, &cfg.base_iface), channel)
        } else {
            String::new()
        };
        let conf = write_config(&cfg, acl, &ap, channel, country.as_deref(), &extra)?;
        *child = Some(start_hostapd(&tools, &conf, generation, &tx)?);
        Ok(())
    };
    if let Err(err) = start(channel, wide, generation, &acl, &mut child) {
        say(&format!("error {err}"));
        cleanup(&tools, &cfg, &mut child);
        close_firewall(&tools, firewall);
        std::process::exit(1);
    }

    let mut ready = false;
    let mut last: Option<Vec<Station>> = None;
    let report = |last: &mut Option<Vec<Station>>| {
        let now = stations(&tools, &ap);
        if last.as_ref() != Some(&now) {
            if last.as_ref().is_none_or(|l| l.len() != now.len()) {
                say(&format!("clients {}", now.len()));
            }
            say(&format!(
                "stations {}",
                serde_json::to_string(&now).unwrap_or_else(|_| "[]".into())
            ));
            *last = Some(now);
        }
    };
    for event in rx {
        match event {
            Event::Stop => break,
            Event::Hostapd(g, _) | Event::HostapdExited(g) if g != generation => {}
            Event::Hostapd(_, line) => {
                if line.contains("AP-ENABLED") {
                    ready = true;
                    say(&format!("ready {channel} {}", shared::band(channel).1));
                } else if line.contains("AP-STA-CONNECTED") || line.contains("AP-STA-DISCONNECTED")
                {
                    report(&mut last);
                } else if !(ready || cfg.dedicated && channel > 14)
                    && (line.contains("Could not")
                        || line.contains("Failed")
                        || line.contains("failed"))
                {
                    say(&format!("error hostapd: {}", line.trim()));
                }
            }
            Event::HostapdExited(_) if cfg.dedicated && !ready && channel > 14 => {
                // Algunos adaptadores no levantan el AP con canal ancho, o en
                // 5 GHz aunque la radio diga que puede: primero a 20 MHz,
                // luego en 2,4 GHz.
                if wide {
                    wide = false;
                } else {
                    channel = shared::FALLBACK_CHANNEL;
                }
                generation += 1;
                if let Err(err) = start(channel, wide, generation, &acl, &mut child) {
                    say(&format!("error {err}"));
                    break;
                }
            }
            Event::HostapdExited(_) => {
                say("error hostapd se detuvo (¿la tarjeta no admite AP en este canal?)");
                break;
            }
            Event::Tick => {
                let now = if cfg.dedicated {
                    channel
                } else {
                    current_channel(&tools, &cfg.base_iface)
                };
                if ready && now != channel {
                    // La Wi-Fi del PC se movió: el AP tiene que seguirla.
                    channel = now;
                    ready = false;
                    generation += 1;
                    if let Err(err) = start(channel, wide, generation, &acl, &mut child) {
                        say(&format!("error {err}"));
                        break;
                    }
                } else if ready {
                    // También recoge la IP y el nombre, que llegan después.
                    report(&mut last);
                }
            }
            Event::Command(HelperCommand::SetAcl { acl: new }) => {
                if let Err(err) = new.validate() {
                    say(&format!("error {err}"));
                    continue;
                }
                let old = std::mem::replace(&mut acl, new);
                // Los archivos siempre al día (por si hostapd se reinicia).
                let extra = if wide {
                    shared::wide_config(&phy_info(&tools, &cfg.base_iface), channel)
                } else {
                    String::new()
                };
                let written = write_config(&cfg, &acl, &ap, channel, country.as_deref(), &extra);
                // Entrar o salir de la lista blanca cambia `macaddr_acl`:
                // hace falta reiniciar hostapd (los clientes se reconectan).
                let restart = (old.mode == AclMode::Allow) != (acl.mode == AclMode::Allow)
                    || written.is_err()
                    || (ready && apply_acl_live(&ap, &old, &acl).is_err());
                if restart && ready {
                    ready = false;
                    generation += 1;
                    if let Err(err) = start(channel, wide, generation, &acl, &mut child) {
                        say(&format!("error {err}"));
                        break;
                    }
                }
                report(&mut last);
            }
        }
    }
    cleanup(&tools, &cfg, &mut child);
    close_firewall(&tools, firewall);
}
