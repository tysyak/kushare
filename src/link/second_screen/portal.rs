//! KDE Plasma y GNOME (y cualquier escritorio cuyo portal lo admita):
//! monitor virtual con el portal `org.freedesktop.portal.ScreenCast` (fuente
//! de tipo VIRTUAL = 4) dentro de una sesión `RemoteDesktop` para el ratón.
//! La primera vez el escritorio pregunta; el permiso se recuerda con el
//! `restore_token` (`~/.config/kushare/portal-token`).
//!
//! En GNOME 45+ es el único camino: Mutter solo deja usar sus APIs
//! `org.gnome.Mutter.ScreenCast/RemoteDesktop` a gnome-remote-desktop y al
//! portal (`MetaDbusAccessChecker`); a los demás no les contesta.

use kushare_link::pb;
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const DEST: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const RD: &str = "org.freedesktop.portal.RemoteDesktop";
const SC: &str = "org.freedesktop.portal.ScreenCast";

const REFUSED: &str = "se rechazó compartir la pantalla en el PC";

/// El usuario dijo que no en el diálogo (no probar otro camino).
pub fn is_refusal(err: &anyhow::Error) -> bool {
    err.to_string() == REFUSED
}

fn token_path() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("", "", "kushare").map(|d| d.config_dir().join("portal-token"))
}

pub struct VirtualMonitor {
    pub node: u32,
    fd: Mutex<Option<OwnedFd>>,
    rt: Arc<tokio::runtime::Runtime>,
    rd: zbus::Proxy<'static>,
    session: OwnedObjectPath,
}

/// Llama a un método del portal que contesta con la señal `Response` de
/// su `Request` y devuelve los resultados.
async fn call(
    conn: &zbus::Connection,
    proxy: &zbus::Proxy<'_>,
    method: &str,
    args: impl serde::Serialize + zbus::zvariant::DynamicType,
    token: &str,
) -> anyhow::Result<HashMap<String, OwnedValue>> {
    // La ruta del Request se puede calcular antes (así no se pierde la señal).
    let sender = conn
        .unique_name()
        .map(|n| n.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let request_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let request =
        zbus::Proxy::new(conn, DEST, request_path, "org.freedesktop.portal.Request").await?;
    let mut responses = request.receive_signal("Response").await?;
    // zbus no pone límite a las llamadas: si el portal no encuentra el
    // backend del escritorio, la respuesta no llega nunca.
    let _: OwnedObjectPath = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        proxy.call(method, &args),
    )
    .await
    .map_err(|_| anyhow::anyhow!("el portal del escritorio no contesta ({method})"))??;
    use futures_util::StreamExt;
    let msg = tokio::time::timeout(std::time::Duration::from_secs(120), responses.next())
        .await
        .map_err(|_| anyhow::anyhow!("el escritorio no respondió (¿se cerró el diálogo?)"))?
        .ok_or_else(|| anyhow::anyhow!("se cerró el portal"))?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
    match code {
        0 => Ok(results),
        1 => anyhow::bail!(REFUSED),
        _ => anyhow::bail!("el portal falló ({method})"),
    }
}

impl VirtualMonitor {
    pub fn start() -> anyhow::Result<Self> {
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()?,
        );
        let (rd, session, node, fd) = rt.block_on(async {
            let conn = zbus::Connection::session().await?;
            let rd = zbus::Proxy::new(&conn, DEST, PATH, RD).await?;
            let sc = zbus::Proxy::new(&conn, DEST, PATH, SC).await?;
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from("kushare1"));
            opts.insert("session_handle_token", Value::from("kushare"));
            let r = call(&conn, &rd, "CreateSession", (opts,), "kushare1").await?;
            let session: String = r
                .get("session_handle")
                .and_then(|v| v.downcast_ref::<String>().ok())
                .ok_or_else(|| anyhow::anyhow!("el portal no dio la sesión"))?;
            let session = OwnedObjectPath::try_from(session)?;
            // Dispositivos: puntero (2); que se recuerde el permiso (2 = siempre).
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from("kushare2"));
            opts.insert("types", Value::from(2u32));
            opts.insert("persist_mode", Value::from(2u32));
            if let Some(token) = token_path().and_then(|p| std::fs::read_to_string(p).ok()) {
                opts.insert("restore_token", Value::from(token.trim().to_string()));
            }
            call(&conn, &rd, "SelectDevices", (&session, opts), "kushare2").await?;
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from("kushare3"));
            opts.insert("types", Value::from(4u32)); // VIRTUAL
            opts.insert("cursor_mode", Value::from(2u32)); // dibujado
            call(&conn, &sc, "SelectSources", (&session, opts), "kushare3").await?;
            let mut opts: HashMap<&str, Value> = HashMap::new();
            opts.insert("handle_token", Value::from("kushare4"));
            let r = call(&conn, &rd, "Start", (&session, "", opts), "kushare4").await?;
            if let Some(token) = r
                .get("restore_token")
                .and_then(|v| v.downcast_ref::<String>().ok())
                && let Some(path) = token_path()
            {
                // La carpeta puede no existir aún (PC recién instalado): sin
                // ella el permiso no se recordaba y el diálogo salía siempre.
                let saved = path
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&path, token));
                if let Err(err) = saved {
                    tracing::warn!(%err, "no se pudo guardar el permiso del portal");
                }
            }
            let streams: Vec<(u32, HashMap<String, OwnedValue>)> = r
                .get("streams")
                .cloned()
                .and_then(|v| v.try_into().ok())
                .ok_or_else(|| anyhow::anyhow!("el portal no dio ninguna pantalla"))?;
            let node = streams
                .first()
                .map(|s| s.0)
                .ok_or_else(|| anyhow::anyhow!("el portal no dio ninguna pantalla"))?;
            let opts: HashMap<&str, Value> = HashMap::new();
            let fd: zbus::zvariant::OwnedFd =
                sc.call("OpenPipeWireRemote", &(&session, opts)).await?;
            anyhow::Ok((rd, session, node, OwnedFd::from(fd)))
        })?;
        tracing::info!(node, "portal: monitor virtual");
        Ok(Self {
            node,
            fd: Mutex::new(Some(fd)),
            rt,
            rd,
            session,
        })
    }

    /// Descriptor de PipeWire del portal (para `pipewiresrc fd=…`).
    pub fn take_fd(&self) -> Option<OwnedFd> {
        self.fd.lock().expect("mutex envenenado").take()
    }

    /// Ratón absoluto. `size` = tamaño del monitor virtual si se conoce (en
    /// GNOME lo fija la tubería); si no, se aproxima con 1920×1080.
    pub fn pointer(
        &self,
        size: Option<(u32, u32)>,
    ) -> impl FnMut(&pb::PointerInput) + Send + use<> {
        let (rt, rd, session, node) = (
            self.rt.clone(),
            self.rd.clone(),
            self.session.clone(),
            self.node,
        );
        // El portal usa píxeles del monitor.
        let (w, h) = size.unwrap_or((1920, 1080));
        move |p: &pb::PointerInput| {
            let (rd, session) = (rd.clone(), session.clone());
            let (x, y) = (p.x as f64 * w as f64, p.y as f64 * h as f64);
            let (press, release, sx, sy) = (p.press, p.release, p.scroll_x, p.scroll_y);
            let r = rt.block_on(async move {
                let o = || HashMap::<&str, Value>::new();
                rd.call_method("NotifyPointerMotionAbsolute", &(&session, o(), node, x, y))
                    .await?;
                for (bit, code) in [(1u32, 0x110i32), (2, 0x111), (4, 0x112)] {
                    if press & bit != 0 {
                        rd.call_method("NotifyPointerButton", &(&session, o(), code, 1u32))
                            .await?;
                    }
                    if release & bit != 0 {
                        rd.call_method("NotifyPointerButton", &(&session, o(), code, 0u32))
                            .await?;
                    }
                }
                if sx != 0.0 || sy != 0.0 {
                    rd.call_method(
                        "NotifyPointerAxis",
                        &(&session, o(), sx as f64 * 10.0, sy as f64 * 10.0),
                    )
                    .await?;
                }
                anyhow::Ok(())
            });
            if let Err(err) = r {
                tracing::debug!(%err, "ratón por el portal");
            }
        }
    }
}

impl super::Teardown for VirtualMonitor {
    fn teardown(&mut self) {
        let session = self.session.clone();
        let _ = self.rt.block_on(async move {
            let conn = zbus::Connection::session().await?;
            let s =
                zbus::Proxy::new(&conn, DEST, session, "org.freedesktop.portal.Session").await?;
            s.call_method("Close", &()).await?;
            anyhow::Ok(())
        });
    }
}
