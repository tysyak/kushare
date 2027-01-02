//! Subcomandos de la CLI que controlan el enlace del daemon en marcha vía
//! D-Bus (ver [`super::dbus`]). No arrancan nada por sí mismos.

use clap::{Subcommand, ValueEnum};
use futures_util::StreamExt;
use std::io::Write;
use std::time::Duration;

use super::dbus::DaemonProxy;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Way {
    /// Recibir aquí las notificaciones del dispositivo.
    In,
    /// Enviar las notificaciones de aquí al dispositivo.
    Out,
    /// Ambas direcciones.
    Both,
}

impl Way {
    fn directions(self) -> &'static [&'static str] {
        match self {
            Way::In => &["in"],
            Way::Out => &["out"],
            Way::Both => &["in", "out"],
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Toggle {
    On,
    Off,
}

#[derive(Subcommand, Debug)]
pub enum LinkCommand {
    /// Lista los dispositivos emparejados y los encontrados en el último escaneo.
    Devices,
    /// Cierra el daemon en marcha.
    Quit,
    /// Busca dispositivos kushare en la red (no hay escaneo continuo).
    Scan {
        /// Segundos de búsqueda.
        #[arg(default_value_t = 15)]
        seconds: u32,
    },
    /// Empareja con un dispositivo visible en la red (id, prefijo del id o
    /// nombre), por su dirección IP:puerto (si la red bloquea mDNS) o por
    /// Bluetooth (dirección MAC de un dispositivo ya vinculado).
    Pair {
        device: String,
        /// Aceptar el PIN sin preguntar (el otro lado debe confirmarlo igual).
        #[arg(long)]
        yes: bool,
    },
    /// Olvida un dispositivo emparejado (en ambos lados).
    Unpair { device: String },
    /// Manda archivos a otro PC emparejado por el enlace (cifrado, sin
    /// confirmar allí; llegan a su carpeta de Descargas).
    SendTo {
        device: String,
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
    },
    /// Activa o desactiva las notificaciones con un dispositivo.
    Notif {
        state: Toggle,
        device: String,
        #[arg(value_enum, default_value = "both")]
        way: Way,
    },
    /// Muestra las apps conocidas y cuáles están bloqueadas.
    Apps { device: String },
    /// Bloquea las notificaciones de una app en una dirección.
    Block {
        device: String,
        #[arg(value_enum)]
        way: Way,
        app: String,
    },
    /// Desbloquea las notificaciones de una app en una dirección.
    Unblock {
        device: String,
        #[arg(value_enum)]
        way: Way,
        app: String,
    },
    /// Batería, timbre, llamada, reproductores y salidas de audio de un dispositivo.
    Status { device: String },
    /// Controla los reproductores del dispositivo. Sin reproductor: todos
    /// (`kushare media <disp> pause` = pausar todo).
    Media {
        device: String,
        #[arg(value_enum)]
        action: MediaVerb,
        /// id o parte del nombre del reproductor (ver `kushare status`).
        player: Option<String>,
    },
    /// Lista las salidas de audio del dispositivo o elige una (id o parte del nombre).
    Audio {
        device: String,
        output: Option<String>,
    },
    /// Bloquea la pantalla de un dispositivo vinculado (teléfono o PC).
    Lock { device: String },
    /// Retira el permiso de un teléfono para controlar este PC (también
    /// «Permitir siempre»); la próxima vez se vuelve a preguntar.
    RemoteForget { device: String },
    /// Explora los archivos del teléfono (hay que activarlo en la app:
    /// Ajustes → Explorar archivos desde el PC). Sin acción, lista la raíz.
    PhoneFiles {
        device: String,
        #[command(subcommand)]
        action: Option<PhoneFilesAction>,
    },
    /// Ve y controla la pantalla del teléfono en una ventana (como scrcpy;
    /// solo por Wi-Fi).
    PhoneScreen {
        device: String,
        #[arg(long, short)]
        profile: Option<super::screen::Profile>,
    },
    /// Usa el teléfono como segunda pantalla de este PC (`--mirror X`:
    /// reflejar esa pantalla; `--stop`: cerrarla).
    SecondScreen {
        device: String,
        #[arg(long)]
        mirror: Option<String>,
        #[arg(long)]
        stop: bool,
    },
    /// Escribe texto o pulsa una tecla en otro dispositivo
    /// (`--key enter`, `--key c --mod ctrl`; en el teléfono también
    /// `back`, `home-screen`, `recents`).
    Type {
        device: String,
        /// Texto a escribir.
        text: Option<String>,
        #[arg(long)]
        key: Option<String>,
        /// ctrl, alt, shift, super (se puede repetir).
        #[arg(long = "mod")]
        modifiers: Vec<String>,
    },
    /// Hace sonar el teléfono para encontrarlo, aunque esté en silencio
    /// (`--stop` lo para).
    Find {
        device: String,
        #[arg(long)]
        stop: bool,
    },
    /// Cambia el modo de timbre del teléfono.
    Ringer {
        device: String,
        #[arg(value_enum)]
        mode: RingerVerb,
    },
    /// Controla la llamada en curso del teléfono.
    Call {
        device: String,
        #[arg(value_enum)]
        action: CallVerb,
    },
    /// Tonos DTMF en la llamada en curso (menús de voz, extensiones): «1», «123#».
    Dtmf { device: String, digits: String },
    /// Oír en el PC la música y las llamadas del teléfono (Bluetooth A2DP + HFP).
    PhoneAudio { device: String, state: Toggle },
    /// Lista las fotos del teléfono (más recientes primero) o descarga una.
    Photos {
        device: String,
        /// Descargar la foto con este id a la carpeta de descargas.
        #[arg(long)]
        download: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset: u32,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Borrar del teléfono la foto con este id (puede pedir confirmarlo allí).
        #[arg(long)]
        delete: Option<String>,
    },
    /// SMS del teléfono: sin más, las conversaciones; con `--thread`, sus
    /// mensajes; con `--to` y un texto, manda un SMS.
    Sms {
        device: String,
        #[arg(long)]
        thread: Option<String>,
        /// Número al que mandar el SMS.
        #[arg(long)]
        to: Option<String>,
        /// Texto del SMS (con `--to`).
        text: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Registro de llamadas del teléfono.
    Calls {
        device: String,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Llama desde el teléfono (admite letras: 1-800-FLORES).
    Dial { device: String, number: String },
    /// Busca en los contactos del teléfono.
    Contacts {
        device: String,
        search: Option<String>,
    },
    /// Notificaciones que hay ahora en el teléfono; `--dismiss <key>` descarta una.
    PhoneNotifs {
        device: String,
        #[arg(long)]
        dismiss: Option<String>,
    },
    /// El teléfono como micrófono del PC (fuente «Micrófono de <teléfono>»).
    Mic {
        #[command(subcommand)]
        action: MicAction,
    },
    /// El teléfono como webcam del PC (cámara virtual v4l2loopback o PipeWire).
    Webcam {
        #[command(subcommand)]
        action: WebcamAction,
    },
    /// Carpetas que este PC comparte con los otros PCs emparejados (para que
    /// las exploren, monten o sincronicen). Sin argumentos, las lista.
    Share {
        #[command(subcommand)]
        action: Option<ShareAction>,
    },
    /// Monta las carpetas compartidas de otro PC (por defecto en `~/kushare/<PC>`).
    Mount {
        device: String,
        dir: Option<std::path::PathBuf>,
    },
    /// Desmonta otro PC montado con `kushare mount`.
    Umount { device: String },
    /// Carpetas sincronizadas con otro PC (rsync por el enlace). Sin
    /// argumentos, las lista.
    Sync {
        #[command(subcommand)]
        action: Option<SyncAction>,
    },
    /// Para `rsync -e "kushare rsh"`: lleva la orden `rsync --server` del
    /// otro lado por el enlace (no es una shell: solo rsync, en la jaula).
    Rsh {
        host: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Ver y controlar la pantalla de otro PC (VNC por el enlace; allí se pide permiso).
    Screen {
        device: String,
        /// Pantalla del otro PC (`--list` las muestra); `all` abre una ventana por pantalla.
        #[arg(long, short)]
        output: Option<String>,
        /// Solo ver, sin teclado ni ratón.
        #[arg(long)]
        view_only: bool,
        /// Lista las pantallas del otro PC.
        #[arg(long)]
        list: bool,
        /// Cambia en caliente la ventana ya abierta a otra pantalla (`next` = la siguiente).
        #[arg(long, value_name = "PANTALLA")]
        switch: Option<String>,
        /// Calidad o fluidez (se recuerda para ese PC; por defecto, el último usado).
        #[arg(long, short)]
        profile: Option<super::screen::Profile>,
    },
    /// Compartir internet: el PC crea una red Wi-Fi para el teléfono (QR para conectarse).
    Hotspot {
        #[command(subcommand)]
        action: HotspotAction,
    },
    /// Compartir internet por el cable USB (avanzado: depuración USB y adb; VPN en el teléfono).
    UsbInternet {
        #[command(subcommand)]
        action: UsbInternetAction,
    },
    /// Plugins (paquetes aparte, p. ej. kushare-plugin-iqos): sin argumentos los lista con sus tarjetas.
    Plugins {
        #[command(subcommand)]
        action: Option<PluginsAction>,
    },
    /// Escáner de QR del teléfono e historial de códigos leídos.
    Qr {
        #[command(subcommand)]
        action: QrAction,
    },
    /// Historial del portapapeles (`--clear` lo borra; `--copy <n>` copia una entrada).
    Clipboard {
        #[arg(long)]
        clear: bool,
        #[arg(long)]
        copy: Option<usize>,
    },
    /// Ajustes del daemon (sin argumentos los lista): clipboard-sync,
    /// clipboard-history, photo-prefetch, update-check.
    Setting {
        name: Option<String>,
        #[arg(value_enum)]
        state: Option<Toggle>,
    },
    /// Adaptador Bluetooth que usa kushare si hay varios (sin argumento los
    /// lista): `auto`, su MAC, `hciN` o parte del nombre (`usb`).
    BtAdapter { adapter: Option<String> },
    /// Salidas y entradas de audio del PC; `--output`/`--input` elige (id o parte del nombre).
    PcAudio {
        #[arg(long)]
        output: Option<String>,
        #[arg(long)]
        input: Option<String>,
    },
    /// Busca una versión nueva de kushare (`--download` la descarga verificada).
    Update {
        #[arg(long)]
        download: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum WebcamAction {
    /// Lista las cámaras del teléfono (frontal, traseras, infrarroja…).
    Cameras {
        device: String,
    },
    /// Empieza: `--camera` acepta el id o parte de la etiqueta («frontal», «tele»…).
    Start {
        device: String,
        #[arg(long)]
        camera: Option<String>,
        /// Dónde crear la cámara virtual: auto (v4l2loopback si está; si no,
        /// PipeWire), v4l2 o pipewire (sin módulo del kernel ni root).
        #[arg(long, default_value = "auto")]
        backend: String,
    },
    Stop,
    Status,
}

#[derive(Subcommand, Debug)]
pub enum PhoneFilesAction {
    /// Lista una carpeta del teléfono (rutas relativas al almacenamiento interno).
    Ls {
        #[arg(default_value = "")]
        path: String,
    },
    /// Descarga archivos del teléfono a Descargas.
    Get {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Sube archivos a una carpeta del teléfono ("" o "/" = la raíz).
    Put {
        dest: String,
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
    },
    /// Crea una carpeta en el teléfono.
    Mkdir { path: String },
}

#[derive(Subcommand, Debug)]
pub enum ShareAction {
    /// Comparte una carpeta (de solo lectura salvo con `--rw`).
    Add {
        path: std::path::PathBuf,
        /// Nombre con el que la ve el otro PC (por defecto, el de la carpeta).
        #[arg(long)]
        name: Option<String>,
        /// El otro PC puede escribir, borrar y sincronizar hacia ella.
        #[arg(long)]
        rw: bool,
    },
    /// Deja de compartirla (por su nombre).
    Remove { name: String },
}

#[derive(Subcommand, Debug)]
pub enum SyncAction {
    /// Nuevo par: carpeta local ↔ carpeta compartida del otro PC
    /// (`Musica` o `Musica/2026`). Por defecto copia de este PC al otro.
    Add {
        device: String,
        local: std::path::PathBuf,
        remote: String,
        /// Del otro PC a este.
        #[arg(long)]
        pull: bool,
        /// Borrar en el destino lo que ya no esté en el origen.
        #[arg(long)]
        delete: bool,
    },
    /// Sincroniza ahora un par (su número) o todos.
    Run { number: Option<usize> },
    /// Quita un par (no borra archivos).
    Remove { number: usize },
}

#[derive(Subcommand, Debug)]
pub enum HotspotAction {
    /// Enciende la red (puede pedir la contraseña de administrador) y muestra el QR.
    On {
        /// Si el canal de la Wi-Fi del PC no sirve, pasarse sin preguntar a
        /// otra antena compatible de la misma red (mientras esté encendida).
        #[arg(long)]
        switch_antenna: bool,
    },
    /// Apaga la red.
    Off,
    /// Estado: nombre, banda, clientes conectados.
    Status,
    /// Muestra el QR para conectarse con la cámara del teléfono.
    Qr,
    /// Cambia el nombre de la red y la clave (se aplican al encenderla).
    Config {
        #[arg(long)]
        ssid: Option<String>,
        /// Clave WPA2 (8–63 caracteres ASCII).
        #[arg(long, conflicts_with = "random")]
        password: Option<String>,
        /// Genera una clave aleatoria.
        #[arg(long)]
        random: bool,
    },
    /// Manda la red al teléfono para que ofrezca conectarse (sin escanear).
    Send { device: String },
    /// Adaptador Wi-Fi para la red (sin argumento los lista): `auto`, su MAC,
    /// la interfaz o parte del nombre (`usb`). Uno libre (p. ej. un dongle
    /// USB) lleva la red entera, sin depender de la Wi-Fi del PC.
    Adapter { adapter: Option<String> },
    /// Dispositivos conectados: nombre, IP, MAC, fabricante y señal.
    Clients,
    /// Filtro por MAC (sin argumento muestra las listas): `off`, `deny`
    /// (lista negra: entran todos menos los bloqueados) o `allow` (lista
    /// blanca: solo entran los permitidos; si está vacía se añaden los
    /// conectados).
    Filter { mode: Option<String> },
    /// Bloquea una MAC (la echa si está conectada y activa la lista negra si
    /// no había filtro).
    Block {
        mac: String,
        /// Nombre para recordarla (por defecto, el del dispositivo).
        #[arg(long)]
        name: Option<String>,
    },
    /// Añade una MAC a la lista blanca.
    Allow {
        mac: String,
        #[arg(long)]
        name: Option<String>,
    },
    /// Quita una MAC de las listas.
    Unlist { mac: String },
}

#[derive(Subcommand, Debug)]
pub enum UsbInternetAction {
    /// Lo enciende: el teléfono abre una VPN (la primera vez pide permiso).
    On { device: String },
    /// Lo apaga.
    Off,
    /// Estado y datos transferidos.
    Status,
}

#[derive(Subcommand, Debug)]
pub enum PluginsAction {
    /// Lista los plugins instalados con su estado y tarjetas.
    List,
    /// Muestra las tarjetas de un plugin.
    Show { id: String },
    /// Lo activa (arranca ahora y al iniciar el daemon).
    On { id: String },
    /// Lo desactiva.
    Off { id: String },
    /// Pulsa un botón de una tarjeta (`kushare plugins show <id>` da los identificadores).
    Action {
        id: String,
        card: String,
        action: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum MicAction {
    /// Empieza: aparece la entrada «Micrófono de <teléfono>» (`kushare_mic`).
    Start {
        device: String,
        /// Usarla como entrada predeterminada mientras esté en marcha.
        #[arg(long)]
        default: bool,
    },
    Stop,
    Status,
}

#[derive(Subcommand, Debug)]
pub enum QrAction {
    /// Abre el escáner en el teléfono; lo leído llega al PC con un aviso.
    Scan { device: String },
    /// Códigos leídos (el número es el que usan open/copy/save/forget).
    List,
    /// Abre en el navegador (solo si es una web http/https).
    Open { index: u32 },
    /// Copia al portapapeles del PC.
    Copy { index: u32 },
    /// Guarda el texto en Descargas.
    Save { index: u32 },
    /// Borra uno del historial (`--all`: todos).
    Forget {
        index: Option<i32>,
        #[arg(long)]
        all: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum MediaVerb {
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RingerVerb {
    Normal,
    Vibrate,
    Silent,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CallVerb {
    Answer,
    Reject,
    Hangup,
    Mute,
    Unmute,
}

fn verb<T: ValueEnum>(v: T) -> String {
    v.to_possible_value()
        .map(|p| p.get_name().to_string())
        .unwrap_or_default()
}

/// Busca un elemento por id exacto o por parte del nombre (sin mayúsculas).
fn pick<'a, T>(
    items: &'a [T],
    query: &str,
    id: impl Fn(&T) -> &str,
    name: impl Fn(&T) -> &str,
) -> anyhow::Result<&'a T> {
    if let Some(item) = items.iter().find(|i| id(i) == query) {
        return Ok(item);
    }
    let q = query.to_lowercase();
    let matches: Vec<&T> = items
        .iter()
        .filter(|i| name(i).to_lowercase().contains(&q) || id(i).to_lowercase().contains(&q))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => anyhow::bail!("ninguno coincide con {query:?}"),
        _ => anyhow::bail!("{query:?} es ambiguo; usa el id"),
    }
}

/// El daemon, si está corriendo (para que otros subcomandos le deleguen).
pub async fn daemon_if_running() -> Option<DaemonProxy<'static>> {
    proxy().await.ok()
}

async fn proxy() -> anyhow::Result<DaemonProxy<'static>> {
    kushare_dbus::connect().await.map_err(|_| {
        anyhow::anyhow!("el daemon de kushare no está corriendo (lánzalo con `kushare`)")
    })
}

pub async fn run(command: LinkCommand) -> anyhow::Result<()> {
    // Lo que no necesita D-Bus (o no siempre).
    let command = match command {
        LinkCommand::Rsh { host, command } => return rsh(&host, command).await,
        LinkCommand::Screen {
            device,
            output,
            view_only,
            list,
            switch,
            profile,
        } => {
            if let Some(output) = switch {
                super::tunnel::fetch(&device, "screen-switch", vec![output]).await?;
                return Ok(());
            }
            return screen(&device, output, view_only, list, profile).await;
        }
        LinkCommand::Share { action } => return share(action),
        LinkCommand::Sync { action: None } => return sync_list(),
        LinkCommand::Sync {
            action: Some(SyncAction::Run { number }),
        } => return sync_run(number),
        LinkCommand::Sync {
            action: Some(SyncAction::Remove { number }),
        } => {
            let job = super::syncs::remove(number)?;
            println!(
                "Quitado: {} ↔ {}:{}",
                job.local.display(),
                job.peer_name,
                job.remote
            );
            return Ok(());
        }
        other => other,
    };
    let daemon = proxy().await?;
    match command {
        LinkCommand::Rsh { .. } | LinkCommand::Share { .. } | LinkCommand::Screen { .. } => {
            unreachable!("atendido arriba")
        }
        LinkCommand::Sync { action } => {
            let Some(SyncAction::Add {
                device,
                local,
                remote,
                pull,
                delete,
            }) = action
            else {
                unreachable!("atendido arriba")
            };
            // El id y el nombre del PC, del daemon.
            let peers = daemon.peers().await?;
            let lower = device.to_lowercase();
            let peer = peers
                .iter()
                .find(|p| {
                    p.0 == device || p.0.starts_with(&device) || p.1.to_lowercase().contains(&lower)
                })
                .ok_or_else(|| {
                    anyhow::anyhow!("ningún dispositivo emparejado coincide con {device:?}")
                })?;
            if peer.2 != "desktop" {
                anyhow::bail!("«{}» no es un PC", peer.1);
            }
            let local = std::path::absolute(&local)?;
            if !local.is_dir() {
                anyhow::bail!("{} no es una carpeta", local.display());
            }
            let n = super::syncs::add(super::syncs::SyncJob {
                peer: peer.0.clone(),
                peer_name: peer.1.clone(),
                local,
                remote,
                pull,
                delete,
            })?;
            println!("Añadida como número {n}. Para copiar ahora: kushare sync run {n}");
        }
        LinkCommand::Mount { device, dir } => {
            let dir = match dir {
                Some(d) => std::path::absolute(d)?.to_string_lossy().into_owned(),
                None => String::new(),
            };
            let path = daemon.mount(&device, &dir).await?;
            println!("Montado en {path}");
        }
        LinkCommand::Umount { device } => {
            if daemon.unmount(&device).await? {
                println!("Desmontado.");
            } else {
                println!("No estaba montado.");
            }
        }
        LinkCommand::Devices => {
            println!(
                "Este equipo: {} ({})",
                daemon.device_name().await?,
                daemon.device_id().await?
            );
            let peers = daemon.peers().await?;
            println!("\nEmparejados:");
            if peers.is_empty() {
                println!("  (ninguno)");
            }
            for (id, name, kind, connected, transport, out, inn, _bt) in peers {
                let state = if connected {
                    format!("conectado por {transport}")
                } else {
                    "desconectado".into()
                };
                println!(
                    "  {name} [{kind}] {id}\n    {state} · enviar: {} · recibir: {}",
                    onoff(out),
                    onoff(inn)
                );
            }
            let discovered = daemon.discovered().await?;
            println!("\nEncontrados en el último escaneo (`kushare scan`):");
            if discovered.is_empty() {
                println!("  (ninguno)");
            }
            for (id, name, addr) in discovered {
                println!(
                    "  {name} {id} ({addr})  →  kushare pair {}",
                    &id[..8.min(id.len())]
                );
            }
        }
        LinkCommand::Quit => {
            daemon.quit().await?;
            println!("Daemon cerrado.");
        }
        LinkCommand::Scan { seconds } => {
            daemon.scan(seconds).await?;
            println!("Buscando durante {seconds} s…");
            let mut seen = std::collections::HashSet::new();
            for _ in 0..seconds {
                tokio::time::sleep(Duration::from_secs(1)).await;
                for (id, name, addr) in daemon.discovered().await? {
                    if seen.insert(id.clone()) {
                        println!(
                            "  {name} {id} ({addr})  →  kushare pair {}",
                            &id[..8.min(id.len())]
                        );
                    }
                }
            }
            if seen.is_empty() {
                println!(
                    "No se encontró ningún dispositivo sin emparejar. Si la red aísla a los clientes,"
                );
                println!(
                    "empareja por Bluetooth: `kushare pair <MAC>` (con el dispositivo ya vinculado)."
                );
            }
        }
        LinkCommand::Pair { device, yes } => pair(&daemon, &device, yes).await?,
        LinkCommand::Unpair { device } => {
            daemon.unpair(&device).await?;
            println!("Desemparejado.");
        }
        LinkCommand::SendTo { device, files } => {
            // El daemon puede tener otro directorio de trabajo: rutas absolutas.
            let paths = files
                .iter()
                .map(|f| std::path::absolute(f).map(|p| p.to_string_lossy().into_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            daemon.send_files(&device, paths).await?;
            println!(
                "Enviando {} archivo(s); se avisará al terminar.",
                files.len()
            );
        }
        LinkCommand::Notif { state, device, way } => {
            for dir in way.directions() {
                daemon
                    .set_direction(&device, dir, matches!(state, Toggle::On))
                    .await?;
            }
            println!("Hecho.");
        }
        LinkCommand::Apps { device } => {
            let (local, remote, out_blocked, in_blocked) = daemon.apps(&device).await?;
            println!("Apps de este equipo (enviar):");
            for (id, name) in local {
                let mark = if out_blocked.contains(&id) {
                    "bloqueada"
                } else {
                    "se envía"
                };
                println!("  {name} ({id}): {mark}");
            }
            println!("\nApps del dispositivo (recibir):");
            for (id, name) in remote {
                let mark = if in_blocked.contains(&id) {
                    "bloqueada"
                } else {
                    "se recibe"
                };
                println!("  {name} ({id}): {mark}");
            }
        }
        LinkCommand::Block { device, way, app } => {
            set_blocked(&daemon, &device, way, &app, true).await?
        }
        LinkCommand::Unblock { device, way, app } => {
            set_blocked(&daemon, &device, way, &app, false).await?
        }
        LinkCommand::Status { device } => {
            let ((has_bat, percent, charging), ringer, call, players, _, outputs, finding) =
                daemon.peer_state(&device).await?;
            if finding {
                println!("Sonando para encontrarlo (`kushare find --stop` lo para).");
            }
            if has_bat {
                let c = if charging { " (cargando)" } else { "" };
                println!("Batería: {percent} %{c}");
            }
            if !ringer.is_empty() {
                let r = match ringer.as_str() {
                    "silent" => "silencio",
                    "vibrate" => "vibración",
                    _ => "sonido",
                };
                println!("Timbre: {r}");
            }
            if call.0 != "idle" {
                let who = if call.2.is_empty() { &call.1 } else { &call.2 };
                println!("Llamada: {} {who}", call.0);
            }
            println!("Reproductores:");
            if players.is_empty() {
                println!("  (ninguno)");
            }
            for p in &players {
                let what = [p.2.as_str(), p.3.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" — ");
                println!("  {} [{}] {what}\n    id: {}", p.1, p.5, p.0);
                // Progreso (extrapolado si está sonando) y carátula.
                let (art, position, duration, at) = &p.10;
                if *duration > 0 {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as i64);
                    let pos = if p.5 == "playing" {
                        position + (now - at).max(0)
                    } else {
                        *position
                    }
                    .clamp(0, *duration);
                    let fmt = |ms: i64| format!("{}:{:02}", ms / 60_000, (ms / 1000) % 60);
                    println!("    {} / {}", fmt(pos), fmt(*duration));
                }
                if !art.is_empty() {
                    println!("    carátula: {art}");
                }
            }
            println!("Salidas de audio:");
            if outputs.is_empty() {
                println!("  (ninguna)");
            }
            for (id, name, active) in &outputs {
                println!("  {} {name}  ({id})", if *active { "*" } else { " " });
            }
        }
        LinkCommand::Media {
            device,
            action,
            player,
        } => {
            let player_id = match player {
                Some(q) => {
                    let players = daemon.peer_state(&device).await?.3;
                    pick(&players, &q, |p| &p.0, |p| &p.1)?.0.clone()
                }
                None => String::new(),
            };
            daemon
                .media_command(&device, &player_id, &verb(action))
                .await?;
            println!("Hecho.");
        }
        LinkCommand::Audio { device, output } => {
            let (.., selectable, outputs, _) = daemon.peer_state(&device).await?;
            match output {
                None => {
                    for (id, name, active) in &outputs {
                        println!("{} {name}  ({id})", if *active { "*" } else { " " });
                    }
                }
                Some(q) => {
                    if !selectable {
                        anyhow::bail!("ese dispositivo no permite elegir la salida a distancia");
                    }
                    let out = pick(&outputs, &q, |o| &o.0, |o| &o.1)?;
                    daemon.set_audio_output(&device, &out.0).await?;
                    println!("Salida: {}", out.1);
                }
            }
        }
        LinkCommand::PhoneScreen { device, profile } => {
            let profile = profile.unwrap_or_default();
            let gui = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("kushare-gui")))
                .filter(|p| p.exists())
                .unwrap_or_else(|| "kushare-gui".into());
            println!(
                "{}",
                kushare_i18n::tf("cli.phone_screen_opening", &[("device", &device)])
            );
            let status = tokio::process::Command::new(gui)
                .arg("--phone-screen")
                .arg(&device)
                .arg(profile.name())
                .status()
                .await?;
            if !status.success() {
                anyhow::bail!("kushare-gui --phone-screen terminó con {status}");
            }
        }
        LinkCommand::SecondScreen {
            device,
            mirror,
            stop,
        } => {
            if stop {
                daemon.second_screen_stop(&device).await?;
            } else {
                daemon
                    .second_screen(&device, mirror.as_deref().unwrap_or(""))
                    .await?;
                println!(
                    "{}",
                    kushare_i18n::tf("cli.second_screen_asked", &[("device", &device)])
                );
            }
        }
        LinkCommand::PhoneFiles { device, action } => {
            match action.unwrap_or(PhoneFilesAction::Ls {
                path: String::new(),
            }) {
                PhoneFilesAction::Ls { path } => {
                    for (name, dir, size, modified) in daemon.phone_files(&device, &path).await? {
                        if dir {
                            println!("{}  {:>10}  {name}/", fmt_date(modified), "");
                        } else {
                            println!("{}  {:>10}  {name}", fmt_date(modified), human_bytes(size));
                        }
                    }
                }
                PhoneFilesAction::Get { paths } => {
                    let n = paths.len();
                    daemon.phone_files_get(&device, paths).await?;
                    println!(
                        "{}",
                        kushare_i18n::tf("cli.phone_files_getting", &[("count", &n.to_string())])
                    );
                }
                PhoneFilesAction::Put { dest, files } => {
                    let paths = files
                        .iter()
                        .map(|p| {
                            std::fs::canonicalize(p)
                                .map(|p| p.to_string_lossy().into_owned())
                                .map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?;
                    daemon.phone_files_put(&device, paths, &dest).await?;
                    println!(
                        "{}",
                        kushare_i18n::tf(
                            "cli.phone_files_putting",
                            &[("count", &files.len().to_string())]
                        )
                    );
                }
                PhoneFilesAction::Mkdir { path } => {
                    daemon.phone_files_mkdir(&device, &path).await?;
                }
            }
        }
        LinkCommand::RemoteForget { device } => {
            daemon.forget_remote_control(&device).await?;
            println!(
                "{}",
                kushare_i18n::tf("cli.remote_forgotten", &[("device", &device)])
            );
        }
        LinkCommand::Lock { device } => {
            daemon.lock_device(&device).await?;
            println!("{}", kushare_i18n::tf("cli.locked", &[("device", &device)]));
        }
        LinkCommand::Type {
            device,
            text,
            key,
            modifiers,
        } => {
            if text.is_none() && key.is_none() {
                anyhow::bail!("{}", kushare_i18n::t("cli.type_nothing"));
            }
            daemon
                .send_key(
                    &device,
                    key.as_deref().unwrap_or(""),
                    text.as_deref().unwrap_or(""),
                    modifiers,
                )
                .await?;
        }
        LinkCommand::Find { device, stop } => {
            daemon.find_phone(&device, !stop).await?;
            println!(
                "{}",
                if stop {
                    "Ya no suena."
                } else {
                    "Sonando: silencíalo en la pantalla del teléfono (o `kushare find --stop`)."
                }
            );
        }
        LinkCommand::Ringer { device, mode } => {
            daemon.set_ringer(&device, &verb(mode)).await?;
            println!("Hecho.");
        }
        LinkCommand::Call { device, action } => {
            daemon.call_command(&device, &verb(action)).await?;
            println!("Hecho.");
        }
        LinkCommand::Dtmf { device, digits } => {
            let via = match daemon.dtmf(&device, &digits).await?.as_str() {
                "phone" => "el teléfono",
                "bluetooth" => "Bluetooth manos libres",
                _ => "el audio de la llamada",
            };
            println!("Tonos enviados: {digits} (por {via})");
        }
        LinkCommand::PhoneAudio { device, state } => {
            let on = matches!(state, Toggle::On);
            let profiles = daemon.phone_audio(&device, on).await?;
            if on {
                println!("Audio del teléfono en el PC: {}", profiles.join(" y "));
            } else {
                println!("Audio del teléfono devuelto al teléfono.");
            }
        }
        LinkCommand::Photos {
            device,
            download,
            offset,
            limit,
            delete,
        } => match (download, delete) {
            (_, Some(id)) => match daemon.delete_photo(&device, &id).await?.as_str() {
                "confirm" => println!("Confírmalo en el teléfono (te llegó un aviso)."),
                _ => println!("Borrada."),
            },
            (Some(id), None) => {
                println!("Descargando…");
                println!("Guardada en {}", daemon.save_photo(&device, &id, "").await?);
            }
            (None, None) => {
                let (total, photos) = daemon.photos(&device, offset, limit).await?;
                println!(
                    "{total} fotos; mostrando {} desde la {offset}:",
                    photos.len()
                );
                for (id, name, _date, w, h, size, _thumb, _orig) in photos {
                    println!("  {id:>8}  {name}  {w}×{h}  {} KB", size / 1024);
                }
                println!("Descargar: kushare photos {device} --download <id>");
            }
        },
        LinkCommand::Sms {
            device,
            thread,
            to,
            text,
            limit,
        } => match (to, thread) {
            (Some(to), _) => {
                let text = text.ok_or_else(|| anyhow::anyhow!("falta el texto del SMS"))?;
                daemon.send_sms(&device, &to, &text).await?;
                println!("Enviado.");
            }
            (None, Some(thread)) => {
                let mut msgs = daemon.sms_messages(&device, &thread, limit, 0).await?;
                msgs.reverse();
                for (_id, _addr, body, date, outgoing, _read, failed) in msgs {
                    let who = if outgoing {
                        "→ enviado"
                    } else {
                        "← recibido"
                    };
                    let mark = if failed { " (falló)" } else { "" };
                    println!("[{}] {who}{mark}: {body}", fmt_date(date));
                }
            }
            (None, None) => {
                let (total, threads) = daemon.sms_threads(&device, 0, limit).await?;
                println!("{total} conversaciones:");
                for (id, address, name, snippet, date, unread, _count, _out) in threads {
                    let who = if name.is_empty() { address } else { name };
                    let dot = if unread { "●" } else { " " };
                    let snippet: String = snippet.chars().take(60).collect();
                    println!("{dot} {id:>6}  {}  {who}: {snippet}", fmt_date(date));
                }
                println!("Leer: kushare sms {device} --thread <id>");
            }
        },
        LinkCommand::Calls { device, limit } => {
            for (number, name, date, duration, kind, _photo) in
                daemon.call_log(&device, limit).await?
            {
                let who = if name.is_empty() {
                    number
                } else {
                    format!("{name} ({number})")
                };
                println!(
                    "{}  {kind:<9} {who}  {}:{:02}",
                    fmt_date(date),
                    duration / 60,
                    duration % 60
                );
            }
        }
        LinkCommand::Dial { device, number } => {
            daemon.dial(&device, &number).await?;
            println!("Llamando desde el teléfono…");
        }
        LinkCommand::Contacts { device, search } => {
            let search = search.map(|s| s.to_lowercase());
            for (name, numbers, starred, _photo) in daemon.contacts(&device, false).await? {
                if search.as_ref().is_some_and(|q| {
                    !name.to_lowercase().contains(q) && !numbers.iter().any(|n| n.contains(q))
                }) {
                    continue;
                }
                let star = if starred { "★" } else { " " };
                println!("{star} {name}: {}", numbers.join(", "));
            }
        }
        LinkCommand::PhoneNotifs { device, dismiss } => match dismiss {
            Some(key) => {
                daemon.dismiss_phone_notification(&device, &key).await?;
                println!("Descartada.");
            }
            None => {
                for (key, _app_id, app, title, text, date, _icon, _actions) in
                    daemon.phone_notifications(&device).await?
                {
                    println!(
                        "[{}] {app} · {title}\n    {text}\n    key: {key}",
                        fmt_date(date)
                    );
                }
            }
        },
        LinkCommand::Webcam { action } => match action {
            WebcamAction::Cameras { device } => {
                for (id, label, _) in daemon.cameras(&device).await? {
                    println!("  {id:>3}  {label}");
                }
            }
            WebcamAction::Start {
                device,
                camera,
                backend,
            } => {
                let camera = match camera {
                    Some(q) => {
                        let cameras = daemon.cameras(&device).await?;
                        pick(&cameras, &q, |c| &c.0, |c| &c.1)?.0.clone()
                    }
                    None => String::new(),
                };
                let path = daemon.webcam_start(&device, &camera, &backend).await?;
                println!(
                    "Webcam en {path}: elígela en la app (navegador, OBS, videollamada…). \
                     `kushare webcam stop` la para."
                );
            }
            WebcamAction::Stop => {
                daemon.webcam_stop().await?;
                println!("Webcam parada.");
            }
            WebcamAction::Status => {
                let (active, peer, camera, path, fps, error) = daemon.webcam_status().await?;
                if peer.is_empty() {
                    println!("La webcam no está en marcha.");
                } else {
                    let state = if active { "activa" } else { "arrancando" };
                    let camera = if camera.is_empty() {
                        "por defecto"
                    } else {
                        &camera
                    };
                    println!("Webcam {state} · {path} · cámara {camera} · {fps} fps");
                    if !error.is_empty() {
                        println!("Error del teléfono: {error}");
                    }
                }
            }
        },
        LinkCommand::Mic { action } => match action {
            MicAction::Start { device, default } => {
                let codec = daemon.mic_start(&device, default).await?;
                println!(
                    "Micrófono del teléfono en «{}» ({codec}). `kushare mic stop` lo para.",
                    super::mic::SOURCE_NAME
                );
                if default {
                    println!("Es la entrada predeterminada hasta que lo pares.");
                }
            }
            MicAction::Stop => {
                daemon.mic_stop().await?;
                println!("Micrófono parado.");
            }
            MicAction::Status => {
                let (active, peer, codec, level, error, default) = daemon.mic_status().await?;
                if peer.is_empty() {
                    println!("El micrófono no está en marcha.");
                } else {
                    let state = if active { "activo" } else { "arrancando" };
                    let bars = "█".repeat((level as usize * 20).div_ceil(1000).min(20));
                    let default = if default { " · predeterminado" } else { "" };
                    println!("Micrófono {state} · {codec}{default} · nivel {bars:<20}");
                    if !error.is_empty() {
                        println!("Error del teléfono: {error}");
                    }
                }
            }
        },
        LinkCommand::Hotspot { action } => hotspot(&daemon, action).await?,
        LinkCommand::UsbInternet { action } => usb_internet(&daemon, action).await?,
        LinkCommand::Plugins { action } => plugins(&daemon, action).await?,
        LinkCommand::Qr { action } => match action {
            QrAction::Scan { device } => {
                daemon.qr_scan(&device).await?;
                println!("Escáner abierto en el teléfono: lo que leas llegará aquí con un aviso.");
            }
            QrAction::List => {
                let list = daemon.qr_history().await?;
                if list.is_empty() {
                    println!("Aún no hay códigos (`kushare qr scan <disp>`).");
                }
                for (i, (text, format, date, kind, _)) in list.iter().enumerate() {
                    let short: String = text.chars().take(70).collect();
                    println!(
                        "{i:>3}  [{}] {kind:<7} {}  ({format})",
                        fmt_date(*date),
                        short.replace('\n', " ")
                    );
                }
            }
            QrAction::Open { index } => {
                daemon.qr_open(index).await?;
                println!("Abierto en el navegador.");
            }
            QrAction::Copy { index } => {
                daemon.qr_copy(index).await?;
                println!("Copiado.");
            }
            QrAction::Save { index } => {
                println!("Guardado en {}", daemon.qr_save(index).await?);
            }
            QrAction::Forget { index, all } => {
                let index = if all { -1 } else { index.unwrap_or(-2) };
                if index == -2 {
                    anyhow::bail!("indica el número o --all");
                }
                daemon.qr_forget(index).await?;
                println!("Borrado.");
            }
        },
        LinkCommand::Clipboard { clear, copy } => {
            if clear {
                daemon.clipboard_forget(-1).await?;
                println!("Historial borrado.");
            } else if let Some(i) = copy {
                let history = daemon.clipboard_history().await?;
                let (text, _, _) = history
                    .get(i)
                    .ok_or_else(|| anyhow::anyhow!("no hay entrada {i}"))?;
                daemon.clipboard_copy(text).await?;
                println!("Copiado.");
            } else {
                let history = daemon.clipboard_history().await?;
                if history.is_empty() {
                    println!(
                        "Historial vacío (actívalo con `kushare setting clipboard-history on`)."
                    );
                }
                for (i, (text, date, source)) in history.iter().enumerate() {
                    let from = if source.is_empty() { "PC" } else { source };
                    let short: String = text.chars().take(70).collect();
                    println!(
                        "{i:>3}  [{}] {from}: {}",
                        fmt_date(*date),
                        short.replace('\n', " ")
                    );
                }
            }
        }
        LinkCommand::Setting { name, state } => match (name, state) {
            (Some(name), Some(state)) => {
                daemon
                    .set_setting(&name, matches!(state, Toggle::On))
                    .await?;
                println!("Hecho.");
            }
            _ => {
                for (name, on) in daemon.settings().await? {
                    println!("  {name:<18} {}", if on { "sí" } else { "no" });
                }
            }
        },
        LinkCommand::BtAdapter { adapter } => {
            if let Some(spec) = adapter {
                let label = daemon.set_bt_adapter(&spec).await?;
                println!("Adaptador Bluetooth: {label}.");
            }
            let (chosen, rows) = daemon.bt_adapters().await?;
            print_adapters("Adaptadores Bluetooth", &chosen, &rows);
            if !chosen.is_empty() {
                println!(
                    "El teléfono tiene que estar vinculado por Bluetooth con este adaptador (`kushare pair <MAC del teléfono>` o los ajustes de Bluetooth)."
                );
            }
        }
        LinkCommand::PcAudio { output, input } => {
            let (outputs, inputs) = daemon.local_audio().await?;
            let pick = |list: &[(String, String, bool)], q: &str| {
                let q = q.to_lowercase();
                list.iter()
                    .find(|(id, name, _)| *id == q || name.to_lowercase().contains(&q))
                    .map(|(id, _, _)| id.clone())
                    .ok_or_else(|| anyhow::anyhow!("no hay ninguna que coincida con {q:?}"))
            };
            if let Some(q) = output {
                daemon
                    .set_local_audio("output", &pick(&outputs, &q)?)
                    .await?;
                println!("Hecho.");
            } else if let Some(q) = input {
                daemon.set_local_audio("input", &pick(&inputs, &q)?).await?;
                println!("Hecho.");
            } else {
                for (title, list) in [("Salidas", &outputs), ("Entradas", &inputs)] {
                    println!("{title}:");
                    for (_id, name, active) in list {
                        println!("  {} {name}", if *active { "●" } else { " " });
                    }
                }
            }
        }
        LinkCommand::Update { download } => {
            let (current, latest, page, asset, _url) = daemon.check_update(true).await?;
            if !crate::update::is_newer(&latest, &current) {
                println!("Tienes la última versión ({current}).");
            } else if download {
                println!("Descargando kushare {latest}…");
                let path = daemon.download_update().await?;
                println!("Descargado y verificado: {path}");
                if let Some(kind) = crate::update::package_kind()
                    && let Some(cmd) =
                        crate::update::install_command(kind, std::path::Path::new(&path))
                {
                    println!("Instálalo con: sudo {}", cmd[1..].join(" "));
                }
            } else {
                println!("Hay una versión nueva: {latest} (tienes {current}).\n{page}");
                if !asset.is_empty() {
                    println!("Descárgala con: kushare update --download");
                }
            }
        }
    }
    Ok(())
}

/// Fecha local legible ("2026-11-07 14:03") de unos milisegundos UNIX.
fn fmt_date(ms: i64) -> String {
    let secs = ms / 1000;
    // Sin dependencias de zona horaria: `date` hace la conversión local.
    std::process::Command::new("date")
        .args(["-d", &format!("@{secs}"), "+%Y-%m-%d %H:%M"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| secs.to_string())
}

async fn set_blocked(
    daemon: &DaemonProxy<'_>,
    device: &str,
    way: Way,
    app: &str,
    block: bool,
) -> anyhow::Result<()> {
    for dir in way.directions() {
        daemon.set_app_blocked(device, dir, app, block).await?;
    }
    println!("Hecho.");
    Ok(())
}

fn onoff(enabled: bool) -> &'static str {
    if enabled { "sí" } else { "no" }
}

async fn pair(daemon: &DaemonProxy<'_>, device: &str, yes: bool) -> anyhow::Result<()> {
    // Suscribirse ANTES de pedir el emparejado para no perder el PIN.
    let mut requested = daemon.receive_pairing_requested().await?;
    let mut finished = daemon.receive_pairing_finished().await?;
    let target = daemon.pair(device).await?;
    println!("Conectando con {target}… (confirma también en el otro dispositivo)");
    // Por Bluetooth o IP aún no se conoce el device_id: se toma el del primer PIN.
    let mut id = if target.parse::<kushare_transfer::bt::Address>().is_ok()
        || target.parse::<std::net::SocketAddr>().is_ok()
    {
        None
    } else {
        Some(target)
    };

    let outcome = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            tokio::select! {
                Some(sig) = requested.next() => {
                    let args = sig.args()?;
                    if id.as_ref().is_some_and(|id| *id != args.peer_id) {
                        continue;
                    }
                    let peer = id.get_or_insert_with(|| args.peer_id.clone()).clone();
                    println!("\nPIN: {}   ({})", args.pin, args.name);
                    let accept = yes || ask("¿El otro dispositivo muestra el mismo PIN? [s/N] ").await;
                    if !daemon.respond_pairing(&peer, accept).await? {
                        println!("(ya se respondió desde la notificación)");
                    }
                }
                Some(sig) = finished.next() => {
                    let args = sig.args()?;
                    if id.as_ref().is_none_or(|id| *id == args.peer_id) {
                        return anyhow::Ok(args.accepted);
                    }
                }
                else => anyhow::bail!("se perdió la conexión con el daemon"),
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("tiempo agotado esperando el emparejado"))??;

    if outcome {
        println!("Emparejado.");
        Ok(())
    } else {
        anyhow::bail!("el emparejado no se completó (rechazado o expirado)")
    }
}

async fn ask(question: &str) -> bool {
    print!("{question}");
    let _ = std::io::stdout().flush();
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).ok();
        matches!(
            line.trim().to_lowercase().as_str(),
            "s" | "si" | "sí" | "y" | "yes"
        )
    })
    .await
    .unwrap_or(false)
}

/// `kushare hotspot …`.
/// Lista de adaptadores: `▶` el que se usa, `(elegido)` / automático.
fn print_adapters(title: &str, chosen: &str, rows: &[kushare_dbus::AdapterRow]) {
    let mode = if chosen.is_empty() {
        "automático".to_string()
    } else {
        rows.iter()
            .find(|r| r.0.eq_ignore_ascii_case(chosen))
            .map(|r| r.2.clone())
            .unwrap_or_else(|| format!("{chosen} (no conectado)"))
    };
    println!("{title} (elegido: {mode}):");
    if rows.is_empty() {
        println!("  (ninguno)");
    }
    for (id, name, label, in_use, ok, detail) in rows {
        let mark = if *in_use { "▶" } else { " " };
        let detail = if detail.is_empty() {
            String::new()
        } else {
            format!(" — {detail}")
        };
        let warn = if *ok { "" } else { " ✗" };
        println!("  {mark} {name:<14} {id}  {label}{warn}{detail}");
    }
}

async fn hotspot(daemon: &DaemonProxy<'_>, action: HotspotAction) -> anyhow::Result<()> {
    match action {
        HotspotAction::On { switch_antenna } => {
            daemon.hotspot_start().await?;
            println!("Encendiendo la red (si lo pide, escribe tu contraseña de administrador)…");
            if let Err(err) = wait_hotspot(daemon).await {
                let alternative = daemon.hotspot_status().await?.7;
                if alternative.is_empty() {
                    return Err(err);
                }
                println!("{err}");
                let yes = switch_antenna
                    || {
                        print!(
                            "¿Pasar la Wi-Fi del PC a otra antena de la misma red ({alternative}) mientras la red esté encendida? [s/N] "
                        );
                        std::io::stdout().flush()?;
                        let mut answer = String::new();
                        std::io::stdin().read_line(&mut answer)?;
                        matches!(answer.trim(), "s" | "S" | "si" | "sí" | "y")
                    };
                if !yes {
                    anyhow::bail!("red sin encender");
                }
                println!("Cambiando de antena (la Wi-Fi del PC se corta unos segundos)…");
                daemon.hotspot_switch_antenna().await?;
                wait_hotspot(daemon).await?;
            }
            print_hotspot(daemon, true).await?;
            println!(
                "`kushare hotspot send <teléfono>` le manda la red sin escanear; `kushare hotspot off` la apaga."
            );
        }
        HotspotAction::Off => {
            daemon.hotspot_stop().await?;
            println!("Red apagada.");
        }
        HotspotAction::Status => print_hotspot(daemon, false).await?,
        HotspotAction::Qr => print_hotspot(daemon, true).await?,
        HotspotAction::Config {
            ssid,
            password,
            random,
        } => {
            let (_, _, cur_ssid, cur_password, ..) = daemon.hotspot_status().await?;
            let password = if random {
                daemon.hotspot_random_password().await?
            } else {
                password.unwrap_or(cur_password)
            };
            let ssid = ssid.unwrap_or(cur_ssid);
            daemon.hotspot_set_config(&ssid, &password).await?;
            print_hotspot(daemon, false).await?;
            if daemon.hotspot_status().await?.0 {
                println!("Los cambios se aplican la próxima vez que enciendas la red.");
            }
        }
        HotspotAction::Send { device } => {
            if !daemon.hotspot_status().await?.0 {
                println!("Ojo: la red está apagada (`kushare hotspot on`).");
            }
            daemon.hotspot_send(&device).await?;
            println!("Red enviada: el teléfono te preguntará si quieres conectarte.");
        }
        HotspotAction::Adapter { adapter } => {
            if let Some(spec) = adapter {
                let label = daemon.set_wifi_adapter(&spec).await?;
                println!("Adaptador Wi-Fi para la red: {label}.");
                if daemon.hotspot_status().await?.0 {
                    println!("Se aplica la próxima vez que enciendas la red.");
                }
            }
            let (chosen, rows) = daemon.wifi_adapters().await?;
            print_adapters("Adaptadores Wi-Fi", &chosen, &rows);
        }
        HotspotAction::Clients => {
            if !daemon.hotspot_status().await?.0 {
                println!("La red está apagada.");
            }
            print_hotspot_clients(&daemon.hotspot_clients().await?);
        }
        HotspotAction::Filter { mode } => {
            if let Some(mode) = mode {
                daemon.hotspot_set_filter(&mode).await?;
            }
            print_hotspot_acl(&daemon.hotspot_acl().await?);
        }
        HotspotAction::Block { mac, name } => {
            daemon
                .hotspot_block(&mac, name.as_deref().unwrap_or(""))
                .await?;
            println!("Bloqueado: {mac}.");
            print_hotspot_acl(&daemon.hotspot_acl().await?);
        }
        HotspotAction::Allow { mac, name } => {
            daemon
                .hotspot_allow(&mac, name.as_deref().unwrap_or(""))
                .await?;
            println!("Permitido: {mac}.");
            print_hotspot_acl(&daemon.hotspot_acl().await?);
        }
        HotspotAction::Unlist { mac } => {
            daemon.hotspot_unlist(&mac).await?;
            println!("Quitado de las listas: {mac}.");
            print_hotspot_acl(&daemon.hotspot_acl().await?);
        }
    }
    Ok(())
}

/// Una línea por dispositivo conectado a la red compartida.
fn print_hotspot_clients(rows: &[kushare_dbus::HotspotClientRow]) {
    if rows.is_empty() {
        println!("Nadie conectado.");
        return;
    }
    for (mac, ip, name, vendor, random, signal, secs, list, is_kushare) in rows {
        let name = match (name.is_empty(), *is_kushare) {
            (true, _) => "(sin nombre)".to_string(),
            (false, true) => format!("{name} (kushare)"),
            (false, false) => name.clone(),
        };
        let maker = if *random {
            "MAC privada".to_string()
        } else if vendor.is_empty() {
            "fabricante desconocido".to_string()
        } else {
            vendor.clone()
        };
        let ip = if ip.is_empty() { "sin IP aún" } else { ip };
        let signal = if *signal == 0 {
            String::new()
        } else {
            format!(" · {signal} dBm")
        };
        let list = match list.as_str() {
            "deny" => " [bloqueado]",
            "allow" => " [permitido]",
            _ => "",
        };
        println!(
            "  {name} · {ip} · {mac} ({maker}){signal} · {}{list}",
            short_duration(*secs)
        );
    }
}

fn short_duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

fn print_hotspot_acl((mode, deny, allow): &kushare_dbus::HotspotAclRow) {
    let state = match mode.as_str() {
        "deny" => "lista negra (entran todos menos los bloqueados)",
        "allow" => "lista blanca (solo entran los permitidos)",
        _ => "sin filtro (entra cualquiera con la clave)",
    };
    println!("Filtro por MAC: {state}");
    for (title, list) in [("Bloqueados", deny), ("Permitidos", allow)] {
        if list.is_empty() {
            continue;
        }
        println!("{title}:");
        for (mac, label) in list {
            if label.is_empty() {
                println!("  {mac}");
            } else {
                println!("  {mac}  {label}");
            }
        }
    }
    if mode == "deny" && deny.is_empty() || mode == "allow" && allow.is_empty() {
        println!("(la lista está vacía)");
    }
}

/// Espera a que la red termine de encenderse (el daemon lo hace en segundo
/// plano: polkit tarda lo que tarde el usuario).
async fn wait_hotspot(daemon: &DaemonProxy<'_>) -> anyhow::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    loop {
        let (active, starting, _, _, _, _, error, ..) = daemon.hotspot_status().await?;
        if active {
            return Ok(());
        }
        if !starting {
            anyhow::bail!(if error.is_empty() {
                "no se pudo encender la red".into()
            } else {
                error
            });
        }
        if std::time::Instant::now() > deadline {
            anyhow::bail!("la red no se encendió a tiempo");
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}

async fn print_hotspot(daemon: &DaemonProxy<'_>, qr: bool) -> anyhow::Result<()> {
    use std::io::IsTerminal;
    let (active, starting, ssid, password, band, clients, error, alternative, switched) =
        daemon.hotspot_status().await?;
    let state = if active {
        format!("encendida · {band} · {clients} conectado(s)")
    } else if starting {
        "encendiéndose".to_string()
    } else {
        "apagada".to_string()
    };
    println!("Red «{ssid}» ({state})\nClave: {password}");
    if !error.is_empty() {
        println!("Último error: {error}");
    }
    if active && clients > 0 {
        print_hotspot_clients(&daemon.hotspot_clients().await?);
    }
    if active && !switched.is_empty() {
        println!(
            "La Wi-Fi del PC usa otra antena de su red ({switched}) mientras la red esté encendida; al apagarla vuelve a la de antes."
        );
    }
    if !active && !alternative.is_empty() {
        println!(
            "Hay otra antena de tu red que sí sirve ({alternative}): `kushare hotspot on --switch-antenna`."
        );
    }
    if qr {
        let text = daemon.hotspot_qr().await?;
        // Negro sobre blanco: la cámara no lee un QR invertido.
        let color = std::io::stdout().is_terminal();
        println!();
        for line in super::qr_text::qr_lines(&text) {
            if color {
                println!("  \x1b[30;107m{line}\x1b[0m");
            } else {
                println!("  {line}");
            }
        }
        println!("\nEscanéalo con la cámara del teléfono para conectarte.");
    }
    Ok(())
}

/// `kushare usb-internet …`.
async fn plugins(daemon: &DaemonProxy<'_>, action: Option<PluginsAction>) -> anyhow::Result<()> {
    let list = |json: String| -> anyhow::Result<Vec<kushare_plugin::PluginInfo>> {
        Ok(serde_json::from_str(&json)?)
    };
    match action.unwrap_or(PluginsAction::List) {
        PluginsAction::List => {
            let plugins = list(daemon.plugins().await?)?;
            if plugins.is_empty() {
                println!(
                    "No hay plugins instalados (se instalan aparte, p. ej. el paquete kushare-plugin-iqos)."
                );
            }
            for p in &plugins {
                print_plugin(p, false);
            }
        }
        PluginsAction::Show { id } => {
            let plugins = list(daemon.plugins().await?)?;
            let p = plugins
                .iter()
                .find(|p| p.id == id)
                .ok_or_else(|| anyhow::anyhow!("no hay ningún plugin {id:?}"))?;
            print_plugin(p, true);
        }
        PluginsAction::On { id } => {
            daemon.plugin_set_enabled(&id, true).await?;
            println!("Plugin {id} activado.");
        }
        PluginsAction::Off { id } => {
            daemon.plugin_set_enabled(&id, false).await?;
            println!("Plugin {id} desactivado.");
        }
        PluginsAction::Action { id, card, action } => {
            daemon.plugin_action(&id, &card, &action).await?;
            println!("Hecho.");
        }
    }
    Ok(())
}

fn print_plugin(p: &kushare_plugin::PluginInfo, ids: bool) {
    use kushare_plugin::Widget;
    let state = match (p.enabled, p.running) {
        (false, _) => "desactivado".to_string(),
        (true, true) => "en marcha".to_string(),
        (true, false) if !p.error.is_empty() => format!("parado: {}", p.error),
        (true, false) => "arrancando".to_string(),
    };
    if p.device.is_empty() {
        println!("{} ({}) — {state}", p.name, p.id);
    } else {
        println!("{} · {} ({}) — {state}", p.name, p.device, p.id);
    }
    if !p.description.is_empty() {
        println!("  {}", p.description);
    }
    for card in &p.cards {
        let mut title = card.title.clone();
        if !card.subtitle.is_empty() {
            title.push_str(&format!(" · {}", card.subtitle));
        }
        if !card.available {
            title.push_str(" (no disponible)");
        }
        if ids {
            title.push_str(&format!("  [{}]", card.id));
        }
        println!("  ▸ {title}");
        for w in &card.widgets {
            match w {
                Widget::Value { label, text } => println!("      {label}: {text}"),
                Widget::Gauge {
                    label,
                    percent,
                    text,
                } => {
                    let filled = usize::from(*percent) / 10;
                    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled));
                    let extra = if text.is_empty() {
                        String::new()
                    } else {
                        format!(" · {text}")
                    };
                    println!("      {label}: {bar} {percent} %{extra}");
                }
                Widget::Status { label, ok, text } => {
                    let mark = if *ok { "✓" } else { "✗" };
                    let extra = if text.is_empty() {
                        String::new()
                    } else {
                        format!(" {text}")
                    };
                    println!("      {label}: {mark}{extra}");
                }
                Widget::Button { id, label } if ids => println!("      [{label}] → {id}"),
                Widget::Button { .. } | Widget::Unknown => {}
            }
        }
    }
}

async fn usb_internet(daemon: &DaemonProxy<'_>, action: UsbInternetAction) -> anyhow::Result<()> {
    match action {
        UsbInternetAction::On { device } => {
            daemon.usbnet_start(&device).await?;
            println!("Esperando al teléfono (la primera vez acepta la conexión VPN de kushare)…");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(150);
            loop {
                let (active, starting, _, _, error) = daemon.usbnet_status().await?;
                if active {
                    break;
                }
                if !starting {
                    anyhow::bail!(if error.is_empty() {
                        "no se pudo compartir internet por USB".into()
                    } else {
                        error
                    });
                }
                if std::time::Instant::now() > deadline {
                    anyhow::bail!("el teléfono no se conectó a tiempo");
                }
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            println!(
                "El teléfono ya usa el internet del PC por el cable. `kushare usb-internet off` lo apaga."
            );
        }
        UsbInternetAction::Off => {
            daemon.usbnet_stop().await?;
            println!("Internet por USB apagado.");
        }
        UsbInternetAction::Status => {
            let (active, starting, rx, tx, error) = daemon.usbnet_status().await?;
            let state = if active {
                format!("activo · ↓ {} ↑ {}", human_bytes(rx), human_bytes(tx))
            } else if starting {
                "esperando al teléfono".to_string()
            } else {
                "apagado".to_string()
            };
            println!("Internet por USB: {state}");
            if !error.is_empty() {
                println!("Último error: {error}");
            }
        }
    }
    Ok(())
}

fn human_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MiB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.0} KiB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

/// `kushare share`: lista, añade o quita carpetas compartidas.
fn share(action: Option<ShareAction>) -> anyhow::Result<()> {
    match action {
        None => {
            let shares = super::shares::list();
            if shares.is_empty() {
                println!("No compartes ninguna carpeta con otros PCs.");
                println!("Para compartir una: kushare share add <carpeta> [--rw]");
            }
            for s in shares {
                let mode = if s.writable {
                    "lectura y escritura"
                } else {
                    "solo lectura"
                };
                println!("  {}  →  {}  ({mode})", s.name, s.path.display());
            }
        }
        Some(ShareAction::Add { path, name, rw }) => {
            let name = super::shares::add(&path, name.as_deref(), rw)?;
            println!(
                "Compartida como «{name}» ({}). Los PCs emparejados la ven al montar o sincronizar.",
                if rw {
                    "lectura y escritura"
                } else {
                    "solo lectura"
                }
            );
        }
        Some(ShareAction::Remove { name }) => {
            super::shares::remove(&name)?;
            println!("Ya no se comparte «{name}».");
        }
    }
    Ok(())
}

fn sync_list() -> anyhow::Result<()> {
    let jobs = super::syncs::list();
    if jobs.is_empty() {
        println!("No hay carpetas sincronizadas.");
        println!(
            "Para añadir una: kushare sync add <PC> <carpeta local> <carpeta compartida del PC> [--pull] [--delete]"
        );
    }
    for (i, j) in jobs.iter().enumerate() {
        let arrow = if j.pull { "←" } else { "→" };
        let delete = if j.delete {
            " (borra en el destino)"
        } else {
            ""
        };
        println!(
            "  {}. {} {arrow} {}:{}{delete}",
            i + 1,
            j.local.display(),
            j.peer_name,
            j.remote
        );
    }
    Ok(())
}

/// Ejecuta rsync para un par o todos, con su progreso en esta terminal.
fn sync_run(number: Option<usize>) -> anyhow::Result<()> {
    let jobs = super::syncs::list();
    let selected: Vec<(usize, &super::syncs::SyncJob)> = match number {
        Some(n) => vec![(
            n,
            jobs.get(n.wrapping_sub(1))
                .ok_or_else(|| anyhow::anyhow!("no hay sincronización número {n}"))?,
        )],
        None => jobs.iter().enumerate().map(|(i, j)| (i + 1, j)).collect(),
    };
    if selected.is_empty() {
        anyhow::bail!("no hay carpetas sincronizadas (`kushare sync add …`)");
    }
    let exe = std::env::current_exe()?;
    let mut failed = 0;
    for (n, job) in selected {
        let arrow = if job.pull { "←" } else { "→" };
        println!(
            "{n}. {} {arrow} {}:{}",
            job.local.display(),
            job.peer_name,
            job.remote
        );
        let status = super::syncs::rsync_command(job, &exe).status()?;
        if !status.success() {
            failed += 1;
            eprintln!("   falló ({status})");
        }
    }
    if failed > 0 {
        anyhow::bail!("{failed} sincronización(es) fallaron");
    }
    Ok(())
}

/// `rsync -e "kushare rsh"`: rsync llama `kushare rsh <PC> rsync --server …`.
/// Se pide al daemon un canal `rsync` hacia ese PC por su socket local y
/// se conecta con la entrada/salida de este proceso.
async fn rsh(host: &str, command: Vec<String>) -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt;
    if command.first().map(String::as_str) != Some("rsync") {
        anyhow::bail!("kushare rsh solo lleva rsync (`rsync -e \"kushare rsh\" …`)");
    }
    // rsync da a su «shell remota» la salida en modo no bloqueante: si este
    // lado escribe más rápido de lo que rsync lee, write() falla con EAGAIN
    // y la copia se corta a medias. Como ssh, se vuelve a modo bloqueante.
    #[cfg(unix)]
    for fd in [0, 1] {
        // SAFETY: fcntl sobre los descriptores estándar de este proceso.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 && flags & libc::O_NONBLOCK != 0 {
                libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK);
            }
        }
    }
    let (mut read, mut write) = super::tunnel::connect(host, "rsync", command).await?;
    let up = tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        let _ = tokio::io::copy(&mut stdin, &mut write).await;
        let _ = write.shutdown().await;
    });
    // Tramas del daemon: datos y, al final, el código de salida y los
    // errores del rsync del otro PC.
    let mut stdout = tokio::io::stdout();
    let (code, message) = super::tunnel::copy_frames(&mut read, &mut stdout).await;
    if !message.is_empty() {
        eprintln!("{message}");
    }
    up.abort();
    // La lectura de stdin de tokio vive en un hilo bloqueado que no se puede
    // cancelar: sin salir aquí, el proceso (y el rsync que lo espera) no
    // terminaría nunca.
    std::process::exit(code)
}

/// Pantallas de otro PC.
pub async fn screen_outputs(device: &str) -> anyhow::Result<Vec<super::screen::Output>> {
    let json = super::tunnel::fetch(device, "screen-outputs", Vec::new()).await?;
    Ok(serde_json::from_slice(&json)?)
}

/// `kushare screen`: un visor VNC por pantalla pedida, cada uno contra un
/// puerto local que lleva sus conexiones al otro PC por el enlace.
async fn screen(
    device: &str,
    output: Option<String>,
    view_only: bool,
    list: bool,
    profile: Option<super::screen::Profile>,
) -> anyhow::Result<()> {
    if list {
        let outputs = screen_outputs(device).await?;
        if outputs.is_empty() {
            println!("{}", kushare_i18n::t("cli.screen_no_outputs"));
        }
        for o in outputs {
            println!("  {}  {}×{}  {}", o.name, o.width, o.height, o.description);
        }
        return Ok(());
    }
    let targets = match output.as_deref() {
        Some("all") => screen_outputs(device)
            .await?
            .into_iter()
            .map(|o| o.name)
            .collect(),
        Some(name) => vec![name.to_string()],
        None => vec![String::new()],
    };
    // El perfil se recuerda por PC (por su id, que no cambia con el nombre).
    let key = match proxy().await {
        Ok(d) => d
            .resolve_pc(device)
            .await
            .unwrap_or_else(|_| device.to_string()),
        Err(_) => device.to_string(),
    };
    let profile = match profile {
        Some(p) => {
            if let Err(err) = super::screen::save_profile(&key, p) {
                tracing::debug!(?err, "no se pudo guardar el perfil");
            }
            p
        }
        None => super::screen::saved_profile(&key),
    };
    println!(
        "{}",
        kushare_i18n::tf(
            "cli.screen_waiting",
            &[("device", &device), ("profile", &profile.name())]
        )
    );
    let sessions: Vec<_> = targets
        .into_iter()
        .map(|out| {
            let device = device.to_string();
            tokio::spawn(async move { screen_session(device, out, view_only, profile).await })
        })
        .collect();
    let mut failed = None;
    for s in sessions {
        if let Ok(Err(err)) = s.await {
            failed = Some(err);
        }
    }
    match failed {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

async fn screen_session(
    device: String,
    output: String,
    view_only: bool,
    profile: super::screen::Profile,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let mut viewer = super::screen::viewer_command(port, profile)?;
    viewer
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Si `kushare screen` muere (la GUI lo cierra para cambiar de perfil),
    // el visor se cierra con él.
    // SAFETY: prctl es seguro entre fork y exec.
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        viewer.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut viewer = tokio::process::Command::from(viewer)
        .kill_on_drop(true)
        .spawn()?;
    let (errors_tx, mut errors) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut args = vec![output.clone()];
    if view_only {
        args.push("view".into());
    }
    args.extend(profile.server_args());
    loop {
        tokio::select! {
            _ = viewer.wait() => break,
            Some(err) = errors.recv() => {
                // Sin permiso (o sin wayvnc allí): no tiene sentido seguir.
                let _ = viewer.kill().await;
                anyhow::bail!("{err}");
            }
            conn = listener.accept() => {
                let Ok((conn, _)) = conn else { continue };
                let (device, args, errors) = (device.clone(), args.clone(), errors_tx.clone());
                tokio::spawn(async move {
                    let (mut read, mut write) = match super::tunnel::connect(&device, "vnc", args).await {
                        Ok(pair) => pair,
                        Err(err) => {
                            let _ = errors.send(format!("{err:#}"));
                            return;
                        }
                    };
                    let (mut tcp_read, mut tcp_write) = conn.into_split();
                    let up = tokio::spawn(async move {
                        let _ = tokio::io::copy(&mut tcp_read, &mut write).await;
                    });
                    let (code, message) =
                        super::tunnel::copy_frames(&mut read, &mut tcp_write).await;
                    up.abort();
                    if code != 0 && !message.is_empty() {
                        let _ = errors.send(message);
                    }
                });
            }
        }
    }
    Ok(())
}
