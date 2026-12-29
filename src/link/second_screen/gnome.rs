//! GNOME sin portal (respaldo; ver `portal.rs`): en GNOME 45+ Mutter no
//! contesta a estas llamadas salvo en modo inseguro, así que cada paso
//! tiene un límite de tiempo.
//!
//! Monitor virtual con `org.gnome.Mutter.ScreenCast.RecordVirtual`
//! (lo mismo que usa gnome-remote-desktop para «extender»), enlazado a una
//! sesión `org.gnome.Mutter.RemoteDesktop` para mover el ratón en él. Sin
//! diálogos: son APIs de la sesión del usuario.
//!
//! El tamaño del monitor lo decide quien consume el vídeo de PipeWire: la
//! tubería de GStreamer pide `width`/`height` justo después de `pipewiresrc`.

use kushare_link::pb;
use std::collections::HashMap;
use std::sync::Arc;
use zbus::zvariant::{OwnedObjectPath, Value};

const SC: &str = "org.gnome.Mutter.ScreenCast";
const RD: &str = "org.gnome.Mutter.RemoteDesktop";

pub struct VirtualMonitor {
    pub node: u32,
    rt: Arc<tokio::runtime::Runtime>,
    rd_session: zbus::Proxy<'static>,
    stream_path: OwnedObjectPath,
    size: (u32, u32),
}

impl VirtualMonitor {
    pub fn start(w: u32, h: u32) -> anyhow::Result<Self> {
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()?,
        );
        let setup = async {
            let conn = zbus::Connection::session().await?;
            let rd = zbus::Proxy::new(&conn, RD, "/org/gnome/Mutter/RemoteDesktop", RD).await?;
            let rd_path: OwnedObjectPath = rd
                .call("CreateSession", &())
                .await
                .map_err(|e| anyhow::anyhow!("Mutter RemoteDesktop: {e}"))?;
            let rd_session = zbus::Proxy::new(&conn, RD, rd_path, format!("{RD}.Session")).await?;
            let session_id: String = rd_session.get_property("SessionId").await?;
            let sc = zbus::Proxy::new(&conn, SC, "/org/gnome/Mutter/ScreenCast", SC).await?;
            let mut props: HashMap<&str, Value> = HashMap::new();
            props.insert("remote-desktop-session-id", Value::from(session_id));
            let sc_path: OwnedObjectPath = sc.call("CreateSession", &(props,)).await?;
            let sc_session = zbus::Proxy::new(&conn, SC, sc_path, format!("{SC}.Session")).await?;
            let mut props: HashMap<&str, Value> = HashMap::new();
            // 1 = cursor dibujado en la imagen.
            props.insert("cursor-mode", Value::from(1u32));
            props.insert("is-platform", Value::from(true));
            let stream_path: OwnedObjectPath = sc_session
                .call("RecordVirtual", &(props,))
                .await
                .map_err(|e| anyhow::anyhow!("Mutter no creó el monitor virtual: {e}"))?;
            let stream =
                zbus::Proxy::new(&conn, SC, stream_path.clone(), format!("{SC}.Stream")).await?;
            let mut added = stream.receive_signal("PipeWireStreamAdded").await?;
            // Arrancar la sesión de escritorio remoto arranca también la captura.
            rd_session.call_method("Start", &()).await?;
            use futures_util::StreamExt;
            let msg = tokio::time::timeout(std::time::Duration::from_secs(10), added.next())
                .await
                .map_err(|_| anyhow::anyhow!("Mutter no dio el vídeo del monitor virtual"))?
                .ok_or_else(|| anyhow::anyhow!("Mutter cerró la sesión"))?;
            let (node,): (u32,) = msg.body().deserialize()?;
            anyhow::Ok((rd_session, stream_path, node))
        };
        let (rd_session, stream_path, node) = rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), setup)
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "Mutter no contestó (GNOME solo deja crear monitores virtuales por el \
                         portal: comprueba que xdg-desktop-portal-gnome está instalado)"
                    )
                })?
        })?;
        tracing::info!(node, w, h, "GNOME: monitor virtual");
        Ok(Self {
            node,
            rt,
            rd_session,
            stream_path,
            size: (w, h),
        })
    }

    /// Ratón absoluto en el monitor virtual.
    pub fn pointer(&self) -> impl FnMut(&pb::PointerInput) + Send + use<> {
        let rt = self.rt.clone();
        let session = self.rd_session.clone();
        let stream = self.stream_path.to_string();
        let (w, h) = self.size;
        move |p: &pb::PointerInput| {
            let session = session.clone();
            let stream = stream.clone();
            let (x, y) = (p.x as f64 * w as f64, p.y as f64 * h as f64);
            let (press, release, sx, sy) = (p.press, p.release, p.scroll_x, p.scroll_y);
            let r = rt.block_on(async move {
                session
                    .call_method("NotifyPointerMotionAbsolute", &(stream.as_str(), x, y))
                    .await?;
                for (bit, code) in [(1u32, 0x110i32), (2, 0x111), (4, 0x112)] {
                    if press & bit != 0 {
                        session
                            .call_method("NotifyPointerButton", &(code, true))
                            .await?;
                    }
                }
                for (bit, code) in [(1u32, 0x110i32), (2, 0x111), (4, 0x112)] {
                    if release & bit != 0 {
                        session
                            .call_method("NotifyPointerButton", &(code, false))
                            .await?;
                    }
                }
                if sx != 0.0 || sy != 0.0 {
                    session
                        .call_method(
                            "NotifyPointerAxis",
                            &(sx as f64 * 10.0, sy as f64 * 10.0, 4u32),
                        )
                        .await?;
                }
                anyhow::Ok(())
            });
            if let Err(err) = r {
                tracing::debug!(%err, "ratón en el monitor virtual de GNOME");
            }
        }
    }
}

impl super::Teardown for VirtualMonitor {
    fn teardown(&mut self) {
        let session = self.rd_session.clone();
        let _ = self
            .rt
            .block_on(async move { session.call_method("Stop", &()).await });
    }
}
