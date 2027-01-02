//! `kushare doctor`: diagnóstico de los problemas típicos (puerto, firewall,
//! mDNS, Bluetooth, servidor de notificaciones, otros puentes) con el
//! comando exacto para arreglar cada uno. Funciona con o sin el daemon.

use std::process::Command;

const LINK_PORT: u16 = crate::link::DEFAULT_LINK_PORT;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Bad,
    Info,
}

struct Report {
    lines: Vec<String>,
    problems: usize,
}

impl Report {
    fn line(&mut self, level: Level, text: impl AsRef<str>) {
        let mark = match level {
            Level::Ok => "✓",
            Level::Warn => "!",
            Level::Bad => "✗",
            Level::Info => "·",
        };
        if matches!(level, Level::Warn | Level::Bad) {
            self.problems += 1;
        }
        self.lines.push(format!("  {mark} {}", text.as_ref()));
    }

    fn fix(&mut self, command: impl AsRef<str>) {
        self.lines.push(format!("      → {}", command.as_ref()));
    }

    fn section(&mut self, title: &str) {
        self.lines.push(String::new());
        self.lines.push(title.to_string());
    }
}

/// Ejecuta un comando y devuelve su salida estándar si terminó bien.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

pub async fn run_doctor(pcs_only: bool) -> anyhow::Result<()> {
    let mut r = Report {
        lines: vec!["Diagnóstico de kushare".into()],
        problems: 0,
    };
    if pcs_only {
        pcs_section(&mut r).await;
        return finish(r);
    }

    // --- Daemon y puerto ---------------------------------------------------
    r.section("Daemon y puerto");
    let mut port = LINK_PORT;
    match kushare_dbus::connect().await {
        Ok(daemon) => {
            port = daemon.link_port().await.unwrap_or(LINK_PORT);
            let peers = daemon.peers().await.unwrap_or_default();
            r.line(
                Level::Ok,
                format!(
                    "el daemon está corriendo ({} emparejado(s), {} conectado(s))",
                    peers.len(),
                    peers.iter().filter(|p| p.3).count()
                ),
            );
            if port == LINK_PORT {
                r.line(
                    Level::Ok,
                    format!("el enlace escucha en el puerto {port}/tcp"),
                );
            } else {
                r.line(Level::Warn, format!("el puerto {LINK_PORT} estaba ocupado: el enlace usa {port}/tcp (cambia en cada arranque)"));
                r.fix(format!("libera el {LINK_PORT} o fija otro con `kushare --link-port <puerto>` y ábrelo en el firewall"));
            }
        }
        Err(_) => {
            r.line(Level::Warn, "el daemon no está corriendo");
            if cfg!(target_os = "linux") {
                r.fix("systemctl --user enable --now kushare   (o lanza `kushare`)");
            } else {
                r.fix("abre kushare-gui (arranca el servicio) o lanza `kushare`");
            }
            match std::net::TcpListener::bind(("0.0.0.0", LINK_PORT)) {
                Ok(_) => r.line(Level::Ok, format!("el puerto {LINK_PORT}/tcp está libre")),
                Err(_) => {
                    let owner = run("ss", &["-ltnpH", &format!("sport = :{LINK_PORT}")])
                        .map(|s| s.split_whitespace().last().unwrap_or_default().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "otro programa".into());
                    r.line(Level::Warn, format!("el puerto {LINK_PORT}/tcp está ocupado por {owner}; el daemon usará otro libre"));
                }
            }
        }
    }

    // --- Red ----------------------------------------------------------------
    r.section("Red");
    #[cfg(target_os = "linux")]
    let interfaces = linux_interfaces(&mut r);
    #[cfg(not(target_os = "linux"))]
    for iface in if_addrs::get_if_addrs().unwrap_or_default() {
        if !iface.is_loopback() && iface.ip().is_ipv4() {
            r.line(Level::Info, format!("{}: {}", iface.name, iface.ip()));
        }
    }
    r.line(
        Level::Info,
        "si el teléfono y el PC no se ven ni con `ping`, la red aísla a los clientes: empareja por Bluetooth (ver FAQ)",
    );

    #[cfg(target_os = "linux")]
    linux_sections(&mut r, port, &interfaces).await;
    #[cfg(not(target_os = "linux"))]
    other_os_sections(&mut r, port);

    pcs_section(&mut r).await;
    finish(r)
}

/// Lo propio de Linux: firewalld/ufw, BlueZ, servidor de notificaciones,
/// v4l2loopback/PipeWire, uinput, pantallas y compartir internet.
#[cfg(target_os = "linux")]
async fn linux_sections(r: &mut Report, port: u16, interfaces: &[(String, String)]) {
    // --- Firewall -------------------------------------------------------------
    r.section("Firewall");
    let port_rule = format!("{port}/tcp");
    if run("firewall-cmd", &["--state"]).is_some_and(|s| s.trim() == "running") {
        let zones = run("firewall-cmd", &["--get-active-zones"]).unwrap_or_default();
        // Formato: "zona\n  interfaces: a b\n  sources: ..."
        let mut current: Option<String> = None;
        let mut zone_ifaces: Vec<(String, Vec<String>)> = Vec::new();
        for line in zones.lines() {
            if !line.starts_with(char::is_whitespace) {
                current = Some(
                    line.split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                );
            } else if let (Some(zone), Some(list)) =
                (&current, line.trim().strip_prefix("interfaces:"))
            {
                zone_ifaces.push((
                    zone.clone(),
                    list.split_whitespace().map(str::to_string).collect(),
                ));
            }
        }
        let relevant: Vec<&(String, Vec<String>)> = zone_ifaces
            .iter()
            .filter(|(_, ifs)| ifs.iter().any(|i| interfaces.iter().any(|(n, _)| n == i)))
            .collect();
        if relevant.is_empty() {
            r.line(
                Level::Info,
                "firewalld activo, pero ninguna interfaz con IP está en una zona activa",
            );
        }
        for (zone, ifs) in relevant {
            let services = run(
                "firewall-cmd",
                &[&format!("--zone={zone}"), "--list-services"],
            )
            .unwrap_or_default();
            let ports = run("firewall-cmd", &[&format!("--zone={zone}"), "--list-ports"])
                .unwrap_or_default();
            let target = run(
                "firewall-cmd",
                &["--permanent", &format!("--zone={zone}"), "--get-target"],
            )
            .unwrap_or_default();
            let open_all = matches!(target.trim(), "ACCEPT");
            let has_mdns = open_all || services.split_whitespace().any(|s| s == "mdns");
            let has_port = open_all || ports.split_whitespace().any(|p| p == port_rule);
            let where_ = format!("firewalld, zona `{zone}` ({})", ifs.join(", "));
            if has_port {
                r.line(Level::Ok, format!("{where_}: {port_rule} abierto"));
            } else {
                r.line(
                    Level::Bad,
                    format!(
                        "{where_}: {port_rule} cerrado (el teléfono no podrá conectarse por Wi-Fi)"
                    ),
                );
                r.fix(format!("sudo firewall-cmd --zone={zone} --permanent --add-port={port_rule} && sudo firewall-cmd --reload"));
            }
            if has_mdns {
                r.line(Level::Ok, format!("{where_}: mDNS permitido"));
            } else {
                r.line(
                    Level::Bad,
                    format!("{where_}: mDNS bloqueado (`kushare scan` no encontrará nada)"),
                );
                r.fix(format!("sudo firewall-cmd --zone={zone} --permanent --add-service=mdns && sudo firewall-cmd --reload"));
            }
        }
        r.line(Level::Info, "firewall-cmd: cada --add-service/--add-port en su propia llamada (algunas versiones no los admiten juntos)");
    } else if which("ufw") {
        match run("ufw", &["status"]) {
            Some(status) if status.contains("inactive") => {
                r.line(Level::Ok, "ufw instalado pero inactivo")
            }
            Some(status) => {
                let has_port = status
                    .lines()
                    .any(|l| l.starts_with(&port.to_string()) && l.contains("ALLOW"));
                let has_mdns = status
                    .lines()
                    .any(|l| l.starts_with("5353") && l.contains("ALLOW"));
                if has_port {
                    r.line(Level::Ok, format!("ufw: {port_rule} permitido"));
                } else {
                    r.line(Level::Bad, format!("ufw: {port_rule} no permitido"));
                    r.fix(format!("sudo ufw allow {port_rule}"));
                }
                if has_mdns {
                    r.line(Level::Ok, "ufw: mDNS (5353/udp) permitido");
                } else {
                    r.line(Level::Bad, "ufw: mDNS (5353/udp) no permitido");
                    r.fix("sudo ufw allow 5353/udp");
                }
            }
            None => {
                r.line(
                    Level::Warn,
                    "ufw instalado, pero leer su estado requiere root",
                );
                r.fix(format!("sudo ufw status   (y si está activo: sudo ufw allow {port_rule} && sudo ufw allow 5353/udp)"));
            }
        }
    } else {
        r.line(Level::Ok, "no se detectó firewalld ni ufw");
    }

    // --- Bluetooth ------------------------------------------------------------
    r.section("Bluetooth");
    crate::link::bt_adapter::apply_from_config();
    let adapters = crate::link::bt_adapter::list().await;
    if adapters.len() > 1 {
        let chosen = kushare_transfer::bt::preferred_adapter();
        r.line(
            Level::Info,
            format!(
                "{} adaptadores: {} (elegido: {})",
                adapters.len(),
                adapters
                    .iter()
                    .map(|a| format!("{} {}", a.name, a.label))
                    .collect::<Vec<_>>()
                    .join(", "),
                chosen.map_or_else(|| "automático".to_string(), |c| c.to_string())
            ),
        );
        r.fix("elige uno con `kushare bt-adapter <hciN|MAC|usb>` (o `auto`)");
    }
    match kushare_transfer::bt::Session::new().await {
        Ok(session) => match kushare_transfer::bt::adapter(&session).await {
            Ok(adapter) => {
                let address = adapter
                    .address()
                    .await
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                if adapter.is_powered().await.unwrap_or(false) {
                    r.line(
                        Level::Ok,
                        format!("adaptador {} ({address}) encendido", adapter.name()),
                    );
                } else {
                    r.line(
                        Level::Warn,
                        format!(
                            "adaptador {} apagado: sin enlace por Bluetooth",
                            adapter.name()
                        ),
                    );
                    r.fix("bluetoothctl power on");
                }
            }
            Err(_) => r.line(
                Level::Warn,
                "no hay adaptador Bluetooth: el enlace solo funcionará por Wi-Fi",
            ),
        },
        Err(_) => {
            r.line(Level::Warn, "BlueZ (bluetoothd) no responde");
            r.fix("sudo systemctl enable --now bluetooth");
        }
    }

    // --- Notificaciones -------------------------------------------------------
    r.section("Notificaciones");
    match kushare_tray::Notifier::connect().await {
        Ok(notifier) => {
            let caps = notifier.capabilities().await;
            if caps.is_empty() {
                r.line(
                    Level::Bad,
                    "no hay servidor de notificaciones (org.freedesktop.Notifications)",
                );
            } else if caps.iter().any(|c| c == "inline-reply") {
                r.line(Level::Ok, "servidor con respuesta en línea (inline-reply)");
            } else if which("zenity") || which("kdialog") {
                r.line(
                    Level::Ok,
                    "servidor sin inline-reply: se responderá con un diálogo (zenity/kdialog)",
                );
            } else {
                r.line(Level::Warn, "servidor sin inline-reply y sin zenity ni kdialog: no se podrá responder desde el PC");
                r.fix("instala zenity (o kdialog)");
            }
        }
        Err(_) => r.line(Level::Bad, "no se pudo conectar al bus de sesión D-Bus"),
    }
    for (process, name) in [("kdeconnectd", "KDE Connect"), ("gsconnect", "GSConnect")] {
        if run("pgrep", &["-x", process]).is_some() {
            r.line(
                Level::Warn,
                format!("{name} está corriendo: si también sincroniza notificaciones, las verás duplicadas"),
            );
            r.fix(format!("desactiva el plugin de notificaciones de {name}"));
        }
    }

    // --- Webcam y micrófono ------------------------------------------------------
    r.section("Webcam y micrófono del teléfono");
    let v4l2 = crate::link::webcam::find_device();
    let pipewire = crate::link::webcam::pipewire_available();
    match &v4l2 {
        Some(dev) => r.line(
            Level::Ok,
            format!("cámara virtual v4l2loopback: {}", dev.display()),
        ),
        None => r.line(Level::Info, "sin v4l2loopback (opcional)"),
    }
    if pipewire {
        r.line(
            Level::Ok,
            "cámara virtual de PipeWire disponible (GStreamer + pipewiresink)",
        );
    } else {
        r.line(Level::Info, "sin GStreamer con pipewiresink (opcional)");
    }
    if v4l2.is_none() && !pipewire {
        r.line(Level::Warn, "no se puede usar el teléfono como webcam");
        r.fix("instala gst-plugin-pipewire y gst-plugins-bad (sin root), o v4l2loopback-dkms");
    }
    if which("pactl") {
        r.line(
            Level::Ok,
            "pactl disponible: el teléfono puede ser micrófono del PC",
        );
    } else {
        r.line(
            Level::Warn,
            "falta pactl: no se puede usar el teléfono como micrófono",
        );
        r.fix("instala libpulse (pactl) con pipewire-pulse");
    }

    r.section("Control remoto desde el teléfono (touchpad y teclado)");
    let gnome = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|d| d.eq_ignore_ascii_case("GNOME"));
    if gnome {
        r.line(
            Level::Ok,
            "GNOME: se usa su API RemoteDesktop (no hace falta /dev/uinput)",
        );
    } else {
        match crate::link::remote_input::uinput_usable() {
            Ok(()) => r.line(
                Level::Ok,
                "/dev/uinput accesible (ratón y teclas del teléfono)",
            ),
            Err(e) => {
                r.line(
                    Level::Warn,
                    format!(
                        "no se puede usar /dev/uinput ({e}): el teléfono no podrá mover el ratón"
                    ),
                );
                r.fix("sudo modprobe uinput && sudo udevadm trigger --sysname-match=uinput (el paquete instala la regla udev)");
            }
        }
    }

    r.section("Pantallas teléfono ⇄ PC");
    r.line(
        Level::Info,
        format!(
            "segunda pantalla: {}",
            crate::link::second_screen::SecondScreen::describe()
        ),
    );
    if which("gst-launch-1.0") {
        r.line(
            Level::Ok,
            "GStreamer instalado (vídeo H.264 de las pantallas)",
        );
    } else {
        r.line(
            Level::Warn,
            "falta GStreamer (gst-launch-1.0): sin pantalla del teléfono ni segunda pantalla",
        );
        r.fix("instala gstreamer, gst-plugins-good, gst-plugins-bad, gst-plugins-ugly (x264) y gst-libav");
    }

    r.section("Compartir internet (red Wi-Fi para el teléfono)");
    {
        use crate::link::hotspot_shared as hs;
        let mut ok = true;
        match run("iw", &["dev"]) {
            Some(out) => match hs::base_iface(&hs::parse_iw_dev(&out)) {
                Some(iface) => {
                    let phy = std::fs::read_to_string(format!(
                        "/sys/class/net/{}/phy80211/name",
                        iface.name
                    ))
                    .ok()
                    .and_then(|p| run("iw", &["phy", p.trim(), "info"]));
                    if let Some(c) = iface.channel
                        && phy.is_some_and(|p| hs::channel_no_ir(&p, c))
                    {
                        r.line(Level::Warn, hs::no_ir_error(c));
                        r.fix("al encender la red kushare ofrece pasarse a otra antena de la misma red, si la hay");
                    }
                    let channel = iface
                        .channel
                        .map(|c| format!("{} · canal {c}", hs::band(c).1))
                        .unwrap_or_else(|| "sin conectar".to_string());
                    r.line(Level::Ok, format!("Wi-Fi {} ({channel})", iface.name));
                }
                None => {
                    r.line(
                        Level::Info,
                        "este PC no tiene Wi-Fi: no puede compartir internet así",
                    );
                    ok = false;
                }
            },
            None => {
                r.line(Level::Warn, "falta iw");
                r.fix("instala el paquete iw");
                ok = false;
            }
        }
        let wifi = crate::link::hotspot::wifi_adapters().await;
        if let Some(free) = wifi
            .iter()
            .find(|a| a.ap && !a.connected && a.iface.is_some())
        {
            r.line(
                Level::Ok,
                format!(
                    "adaptador libre {} ({}): la red va entera en él, en su propio canal",
                    free.label,
                    free.iface.as_deref().unwrap_or_default()
                ),
            );
        }
        if wifi.len() > 1 {
            r.fix("elige el adaptador de la red con `kushare hotspot adapter <interfaz|usb|auto>`");
        }
        if ok {
            if run("iw", &["list"]).is_some_and(|l| hs::supports_concurrent_ap(&l)) {
                r.line(
                    Level::Ok,
                    "la tarjeta puede ser punto de acceso sin desconectarse",
                );
            } else {
                r.line(
                    Level::Warn,
                    "la tarjeta no anuncia punto de acceso + cliente a la vez: puede no funcionar",
                );
            }
        }
        if which("hostapd") || std::path::Path::new("/usr/sbin/hostapd").is_file() {
            r.line(Level::Ok, "hostapd instalado");
        } else {
            r.line(Level::Warn, "falta hostapd: no se puede compartir internet");
            r.fix("instala el paquete hostapd");
        }
        if std::path::Path::new(hs::HELPER_PATH).is_file()
            && std::path::Path::new("/usr/share/polkit-1/actions/org.kushare.hotspot.policy")
                .is_file()
        {
            r.line(Level::Ok, "ayudante y regla de polkit instalados");
        } else {
            r.line(
                Level::Warn,
                format!("falta {} o su regla de polkit", hs::HELPER_PATH),
            );
            r.fix("reinstala el paquete de kushare");
        }
        if !which("nmcli") {
            r.line(
                Level::Warn,
                "falta nmcli: hace falta NetworkManager para dar internet a la red",
            );
            r.fix("instala y activa NetworkManager");
        }
        // Internet por cable USB (opcional).
        match run("adb", &["devices"]) {
            Some(out) => {
                let devices: Vec<&str> = out
                    .lines()
                    .skip_while(|l| !l.starts_with("List of devices"))
                    .skip(1)
                    .filter(|l| l.contains('\t'))
                    .collect();
                let ready = devices.iter().filter(|l| l.ends_with("\tdevice")).count();
                let unauthorized = devices.iter().any(|l| l.ends_with("\tunauthorized"));
                let (level, msg) = match ready {
                    1 => (
                        Level::Ok,
                        "adb ve el teléfono: se puede compartir internet por USB",
                    ),
                    0 if unauthorized => (
                        Level::Info,
                        "el teléfono no ha autorizado a este PC por adb (internet por USB)",
                    ),
                    0 => (
                        Level::Info,
                        "internet por USB: conecta el teléfono con la depuración USB activada",
                    ),
                    _ => (
                        Level::Info,
                        "hay varios dispositivos adb: para internet por USB deja solo el teléfono",
                    ),
                };
                r.line(level, msg);
            }
            None => r.line(
                Level::Info,
                "sin adb (opcional): no se puede compartir internet por USB",
            ),
        }
    }
}

/// Windows y macOS: lo que hay (y lo que aún no) y cómo abrir la red.
#[cfg(not(target_os = "linux"))]
fn other_os_sections(r: &mut Report, port: u16) {
    r.section("Firewall");
    if cfg!(windows) {
        r.line(
            Level::Info,
            "Windows pregunta la primera vez si kushare puede usar la red: acepta en redes privadas",
        );
        r.line(
            Level::Info,
            format!("si el teléfono u otro PC no conecta, abre el puerto {port}/tcp (en una consola de administrador):"),
        );
        r.fix(format!(
            "netsh advfirewall firewall add rule name=kushare dir=in action=allow protocol=TCP localport={port} profile=private"
        ));
    } else {
        r.line(
            Level::Info,
            "si el cortafuegos de macOS está activo, permite «kushare» en Ajustes del Sistema → Red → Cortafuegos",
        );
    }

    r.section("Notificaciones");
    if cfg!(windows) {
        r.line(
            Level::Ok,
            "notificaciones de Windows con botones y respuesta",
        );
    } else {
        r.line(
            Level::Info,
            "las notificaciones nativas de macOS aún no están: solo se registran",
        );
    }

    r.section("Aún no disponible en este sistema");
    r.line(
        Level::Info,
        "Bluetooth, segunda pantalla, webcam y micrófono virtuales, control remoto y compartir internet",
    );
}

/// Interfaces IPv4 activas según `ip -br`, marcando la de la ruta por defecto.
#[cfg(target_os = "linux")]
fn linux_interfaces(r: &mut Report) -> Vec<(String, String)> {
    let interfaces: Vec<(String, String)> = run("ip", &["-4", "-br", "addr"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let name = parts.next()?.to_string();
            let state = parts.next()?;
            let addr = parts.next()?.to_string();
            (name != "lo" && state != "DOWN").then_some((name, addr))
        })
        .collect();
    let default_iface = run("ip", &["route", "show", "default"]).and_then(|s| {
        s.split_whitespace()
            .skip_while(|w| *w != "dev")
            .nth(1)
            .map(str::to_string)
    });
    for (name, addr) in &interfaces {
        let mark = if Some(name) == default_iface.as_ref() {
            " (ruta por defecto)"
        } else {
            ""
        };
        r.line(Level::Info, format!("{name}: {addr}{mark}"));
    }
    interfaces
}

fn finish(mut r: Report) -> anyhow::Result<()> {
    r.lines.push(String::new());
    r.lines.push(if r.problems == 0 {
        "Todo en orden.".to_string()
    } else {
        let faq = if cfg!(target_os = "linux") {
            "/usr/share/doc/kushare/FAQ.md"
        } else {
            "https://github.com/tysyak/kushare/blob/main/FAQ.md"
        };
        format!("{} aviso(s). Más ayuda: FAQ.md ({faq})", r.problems)
    });
    println!("{}", r.lines.join("\n"));
    Ok(())
}

/// Redes IPv4 locales (dirección, máscara) sin loopback.
fn local_networks() -> Vec<(std::net::Ipv4Addr, std::net::Ipv4Addr)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => Some((v4.ip, v4.netmask)),
            _ => None,
        })
        .collect()
}

/// ¿`ip` está en la misma subred que alguna interfaz de este PC?
fn same_subnet(ip: std::net::Ipv4Addr, nets: &[(std::net::Ipv4Addr, std::net::Ipv4Addr)]) -> bool {
    nets.iter().any(|(local, mask)| {
        let m = u32::from(*mask);
        u32::from(*local) & m == u32::from(ip) & m
    })
}

/// Tiempo de conexión TCP (el mejor de 3 intentos), o `None` si no conecta.
async fn tcp_latency(addr: std::net::SocketAddr) -> Option<std::time::Duration> {
    let mut best: Option<std::time::Duration> = None;
    for _ in 0..3 {
        let start = std::time::Instant::now();
        let ok = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tokio::net::TcpStream::connect(addr),
        )
        .await
        .is_ok_and(|r| r.is_ok());
        if !ok {
            continue;
        }
        let took = start.elapsed();
        best = Some(best.map_or(took, |b| b.min(took)));
    }
    best
}

/// Enlace entre PCs: qué otros PCs con kushare se ven en la red, si su
/// puerto es alcanzable desde aquí, la latencia y las herramientas que
/// necesitan archivos, carpetas sincronizadas y pantalla remota.
async fn pcs_section(r: &mut Report) {
    r.section("Otros PCs (enlace entre PCs)");
    let daemon = match kushare_dbus::connect().await {
        Ok(d) => d,
        Err(_) => {
            r.line(Level::Info, "sin daemon: no se puede buscar otros PCs");
            return;
        }
    };
    // Un escaneo corto para tener direcciones frescas.
    let _ = daemon.scan(4).await;
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    let nets = local_networks();
    let own = daemon.device_id().await.unwrap_or_default();
    let mut found = 0;
    for (id, name, kind, addr, paired, connected) in
        daemon.link_addresses().await.unwrap_or_default()
    {
        // Teléfonos fuera; los no emparejados no dicen su tipo y se incluyen.
        if id == own || kind == "android" {
            continue;
        }
        found += 1;
        let state = match (paired, connected) {
            (true, true) => "emparejado y conectado",
            (true, false) => "emparejado, sin conexión ahora",
            _ => "visto en la red, sin emparejar",
        };
        let unknown = if kind.is_empty() {
            " · tipo desconocido (kushare antiguo)"
        } else {
            ""
        };
        r.line(
            Level::Info,
            format!("{name} ({}): {state}{unknown}", &id[..id.len().min(8)]),
        );
        let Ok(sock) = addr.parse::<std::net::SocketAddr>() else {
            r.line(
                Level::Warn,
                format!("  {name}: sin dirección conocida (no se ve por mDNS)"),
            );
            r.fix("pulsa Buscar o `kushare scan` con los dos PCs en la misma red");
            continue;
        };
        if sock.ip().is_loopback() {
            r.line(
                Level::Info,
                "  en este mismo PC (otra instancia de pruebas)",
            );
        } else if let std::net::IpAddr::V4(v4) = sock.ip() {
            if same_subnet(v4, &nets) {
                r.line(Level::Ok, format!("  misma red ({})", sock.ip()));
            } else {
                r.line(
                    Level::Warn,
                    format!(
                        "  {} no está en tu subred: puede que no se vean (VPN, otra red)",
                        sock.ip()
                    ),
                );
            }
        }
        match tcp_latency(sock).await {
            Some(t) => {
                let ms = t.as_secs_f64() * 1000.0;
                if ms > 30.0 {
                    r.line(
                        Level::Warn,
                        format!("  puerto {} alcanzable, pero lento: {ms:.0} ms (Wi-Fi con ahorro de energía o saturada)", sock.port()),
                    );
                } else {
                    r.line(
                        Level::Ok,
                        format!("  puerto {} alcanzable ({ms:.1} ms)", sock.port()),
                    );
                }
            }
            None => {
                r.line(Level::Bad, format!("  no se puede abrir {sock} desde aquí"));
                r.fix(format!(
                    "en {name}: `sudo firewall-cmd --permanent --add-port={}/tcp && sudo firewall-cmd --reload`; si ni `ping {}` responde, la red aísla a los clientes",
                    sock.port(),
                    sock.ip()
                ));
            }
        }
    }
    if found == 0 {
        r.line(
            Level::Info,
            "no se ve ningún otro PC con kushare (¿misma red? ¿daemon corriendo allí?)",
        );
    } else {
        r.line(
            Level::Info,
            "la otra dirección (de ese PC hacia este) se comprueba con `kushare doctor` allí",
        );
    }
    // Herramientas para archivos, carpetas sincronizadas y pantalla remota.
    let tools: [(&str, &[&str], &str); 4] = [
        ("rsync", &["rsync"], "carpetas sincronizadas"),
        (
            "sshfs",
            &["sshfs"],
            "montar el otro PC en el gestor de archivos",
        ),
        (
            "wayvnc",
            &["wayvnc"],
            "que otro PC vea/controle esta pantalla",
        ),
        (
            "visor VNC",
            &["vncviewer", "remmina", "krdc"],
            "ver/controlar la pantalla de otro PC",
        ),
    ];
    for (label, programs, purpose) in tools {
        if programs.iter().any(|p| which(p)) {
            r.line(Level::Ok, format!("{label} instalado ({purpose})"));
        } else {
            r.line(Level::Info, format!("sin {label} (opcional: {purpose})"));
        }
    }
    // Carpetas compartidas: se sirven con sftp-server/rsync dentro de
    // bubblewrap; comprobar que la jaula se puede crear de verdad.
    let shares = crate::link::shares::list();
    let jail_ok = run(
        "bwrap",
        &[
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--unshare-all",
            "/usr/bin/true",
        ],
    )
    .is_some();
    let sftp = crate::link::shares::sftp_server().is_ok();
    match (jail_ok, sftp) {
        (true, true) => r.line(
            Level::Ok,
            format!(
                "se pueden compartir carpetas (bubblewrap y sftp-server); compartidas: {}",
                if shares.is_empty() {
                    "ninguna (`kushare share add <carpeta>`)".to_string()
                } else {
                    shares
                        .iter()
                        .map(|s| s.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ),
        ),
        (false, _) => {
            r.line(
                Level::Warn,
                "bubblewrap no puede crear la jaula: otros PCs no podrán ver tus carpetas compartidas",
            );
            r.fix("instala bubblewrap; en Ubuntu 24.04+ permite los espacios de nombres de usuario a bwrap (perfil de AppArmor)");
        }
        (true, false) => {
            r.line(
                Level::Warn,
                "falta sftp-server: otros PCs no podrán montar ni explorar tus carpetas",
            );
            r.fix("instala OpenSSH (Arch: openssh · Debian/Ubuntu: openssh-sftp-server · Fedora: openssh-server)");
        }
    }
}
