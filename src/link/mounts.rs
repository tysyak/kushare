//! Montar las carpetas compartidas de otro PC (`~/kushare/<PC>`) con
//! `sshfs -o passive`: sshfs habla SFTP por su entrada/salida, que se
//! conecta a un canal `sftp` del enlace (ver [`super::streams`]). Se
//! desmonta al pedirlo, al perder la conexión o al cerrar el daemon.

use super::streams::Streams;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Mounts {
    streams: Arc<Streams>,
    /// peer → carpeta montada.
    active: Mutex<HashMap<String, PathBuf>>,
}

/// ¿Hay algo montado en `dir`? (según `/proc/self/mountinfo`)
fn is_mountpoint(dir: &Path) -> bool {
    let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    let target = dir.to_string_lossy();
    // Los espacios van escapados como \040 en mountinfo.
    let escaped = target.replace(' ', "\\040");
    info.lines()
        .any(|l| l.split_whitespace().nth(4) == Some(escaped.as_str()))
}

fn unmount_dir(dir: &Path) {
    if !is_mountpoint(dir) {
        return;
    }
    // -z: aunque algo lo tenga abierto (el gestor de archivos).
    let _ = std::process::Command::new("fusermount3")
        .args(["-u", "-z"])
        .arg(dir)
        .status();
}

/// `~/kushare/<nombre>` con un nombre seguro para carpeta.
pub fn default_dir(peer_name: &str) -> PathBuf {
    let name: String = peer_name
        .trim_start_matches("kushare @ ")
        .chars()
        .map(|c| if c == '/' || c.is_control() { '_' } else { c })
        .collect();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("kushare").join(name.trim())
}

impl Mounts {
    pub fn new(streams: Arc<Streams>) -> Arc<Self> {
        Arc::new(Self {
            streams,
            active: Mutex::new(HashMap::new()),
        })
    }

    pub fn list(&self) -> Vec<(String, PathBuf)> {
        self.active
            .lock()
            .expect("mutex envenenado")
            .iter()
            .map(|(p, d)| (p.clone(), d.clone()))
            .collect()
    }

    /// Monta las carpetas compartidas de `peer` en `dir`. Vuelve la carpeta
    /// cuando ya se puede usar.
    pub async fn mount(self: &Arc<Self>, peer: &str, dir: PathBuf) -> anyhow::Result<PathBuf> {
        if let Some(dir) = self.active.lock().expect("mutex envenenado").get(peer) {
            return Ok(dir.clone());
        }
        std::fs::create_dir_all(&dir)?;
        if is_mountpoint(&dir) {
            anyhow::bail!("{} ya tiene algo montado", dir.display());
        }
        if std::fs::read_dir(&dir)?.next().is_some() {
            anyhow::bail!("{} no está vacía", dir.display());
        }
        let (id, mut rx) = self.streams.open(peer, "sftp", Vec::new())?;
        Streams::accepted(&mut rx)
            .await
            .map_err(anyhow::Error::msg)?;
        let fsname = format!(
            "fsname=kushare:{},subtype=kushare",
            dir.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
                .replace(',', "_")
        );
        let mut child = tokio::process::Command::new("sshfs")
            .args(["-f", "-o", "passive,idmap=user,noatime", "-o", &fsname])
            .arg(format!(":{}", super::shares::JAIL_ROOT))
            .arg(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| anyhow::anyhow!("no se pudo ejecutar sshfs (¿instalado?): {e}"))?;
        let stdin = child.stdin.take().expect("stdin con pipe");
        let stdout = child.stdout.take().expect("stdout con pipe");
        self.active
            .lock()
            .expect("mutex envenenado")
            .insert(peer.to_string(), dir.clone());

        let this = self.clone();
        let (peer_owned, dir_owned) = (peer.to_string(), dir.clone());
        tokio::spawn(async move {
            let streams = this.streams.clone();
            let pump = tokio::spawn({
                let peer = peer_owned.clone();
                async move {
                    streams.pump(&peer, id, rx, stdout, stdin).await;
                    streams.close(&peer, id, String::new(), 0);
                }
            });
            let _ = child.wait().await;
            pump.abort();
            this.streams.close(&peer_owned, id, String::new(), 0);
            unmount_dir(&dir_owned);
            this.active
                .lock()
                .expect("mutex envenenado")
                .remove(&peer_owned);
            tracing::info!(dir = %dir_owned.display(), "otro PC desmontado");
        });

        // Esperar a que el montaje aparezca (sshfs negocia SFTP antes).
        for _ in 0..50 {
            if is_mountpoint(&dir) {
                tracing::info!(dir = %dir.display(), "otro PC montado");
                return Ok(dir);
            }
            if !self
                .active
                .lock()
                .expect("mutex envenenado")
                .contains_key(peer)
            {
                anyhow::bail!("sshfs terminó sin montar");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.unmount(peer);
        anyhow::bail!("el montaje no terminó a tiempo")
    }

    /// Desmonta (sshfs termina solo y se limpia el resto).
    pub fn unmount(&self, peer: &str) -> bool {
        let dir = self
            .active
            .lock()
            .expect("mutex envenenado")
            .get(peer)
            .cloned();
        match dir {
            Some(dir) => {
                unmount_dir(&dir);
                true
            }
            None => false,
        }
    }

    pub fn unmount_all(&self) {
        for (_, dir) in self.list() {
            unmount_dir(&dir);
        }
    }
}
