//! Explorador de archivos (lado que comparte; hoy, la app de Android): el
//! PC lista, descarga, sube y crea carpetas dentro de una raíz (el
//! almacenamiento interno del teléfono). Las rutas llegan relativas, con
//! `/`; nada puede salir de la raíz, ni con `..` ni con enlaces simbólicos.
//!
//! Desactivado mientras no haya raíz ([`FsServer::set_root`]): entonces se
//! contesta `disabled` y se rechazan las subidas.

use crate::LinkManager;
use crate::files::{FileReceiver, FileSender, Received, SendOptions, done_feature};
use crate::pb::{self, feature::Kind as F};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Error que entiende el PC: el teléfono no comparte sus archivos.
pub const DISABLED: &str = "disabled";
/// Como mucho tantas entradas por carpeta (una carpeta enorme no debe
/// atascar el enlace).
const MAX_ENTRIES: usize = 5000;

/// Ruta relativa limpia: solo nombres normales (sin `..`, `/` inicial ni
/// prefijos). "" o "." = la raíz.
pub fn normalize(rel: &str) -> anyhow::Result<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(rel.trim_start_matches('/')).components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            _ => anyhow::bail!("ruta no válida"),
        }
    }
    Ok(out)
}

/// Raíz que se comparte.
#[derive(Debug, Clone)]
pub struct FsRoot {
    root: PathBuf,
}

impl FsRoot {
    pub fn new(root: &Path) -> anyhow::Result<Self> {
        let root = std::fs::canonicalize(root)?;
        if !root.is_dir() {
            anyhow::bail!("{} no es una carpeta", root.display());
        }
        Ok(Self { root })
    }

    /// Ruta real de `rel`, comprobando que (siguiendo enlaces) queda dentro
    /// de la raíz. Si no existe, se comprueba su carpeta.
    pub fn resolve(&self, rel: &str) -> anyhow::Result<PathBuf> {
        let path = self.root.join(normalize(rel)?);
        let check = match std::fs::canonicalize(&path) {
            Ok(real) => real,
            Err(_) => {
                let parent = path.parent().unwrap_or(&self.root);
                let name = path.file_name().map(PathBuf::from).unwrap_or_default();
                std::fs::canonicalize(parent)
                    .map_err(|_| anyhow::anyhow!("no existe la carpeta"))?
                    .join(name)
            }
        };
        if !check.starts_with(&self.root) {
            anyhow::bail!("ruta fuera de la carpeta compartida");
        }
        Ok(check)
    }

    /// Entradas de una carpeta: primero carpetas, luego por nombre.
    pub fn list(&self, rel: &str) -> anyhow::Result<Vec<pb::FsEntry>> {
        let dir = self.resolve(rel)?;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&dir)?.flatten() {
            // `metadata` sigue enlaces: así un enlace a carpeta se ve como carpeta.
            let Ok(meta) = std::fs::metadata(entry.path()) else {
                continue;
            };
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            entries.push(pb::FsEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                dir: meta.is_dir(),
                size: if meta.is_dir() { 0 } else { meta.len() },
                modified_ms,
            });
            if entries.len() >= MAX_ENTRIES {
                break;
            }
        }
        entries.sort_by(|a, b| {
            b.dir
                .cmp(&a.dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(entries)
    }

    pub fn mkdir(&self, rel: &str) -> anyhow::Result<()> {
        if normalize(rel)?.as_os_str().is_empty() {
            anyhow::bail!("falta el nombre de la carpeta");
        }
        let path = self.resolve(rel)?;
        std::fs::create_dir(&path)?;
        Ok(())
    }

    /// Carpeta de destino de una subida (tiene que existir).
    pub fn dest_dir(&self, rel: &str) -> anyhow::Result<PathBuf> {
        let dir = self.resolve(rel)?;
        if !dir.is_dir() {
            anyhow::bail!("la carpeta de destino no existe");
        }
        Ok(dir)
    }
}

/// Atiende las peticiones del explorador.
pub struct FsServer {
    root: Mutex<Option<FsRoot>>,
    sender: Arc<FileSender>,
    receiver: tokio::sync::Mutex<FileReceiver>,
}

impl FsServer {
    /// `sender` es el mismo que recibe los `FileDone` (para las descargas).
    pub fn new(sender: Arc<FileSender>) -> Self {
        Self {
            root: Mutex::new(None),
            sender,
            receiver: tokio::sync::Mutex::new(FileReceiver::new()),
        }
    }

    /// `None` = no compartir (lo predeterminado).
    pub fn set_root(&self, root: Option<&Path>) -> anyhow::Result<()> {
        let root = root.map(FsRoot::new).transpose()?;
        *self.root.lock().expect("mutex envenenado") = root;
        Ok(())
    }

    fn root(&self) -> Option<FsRoot> {
        self.root.lock().expect("mutex envenenado").clone()
    }

    /// Procesa un mensaje del explorador; `None` si no es suyo. Las
    /// subidas sin carpeta de destino (envíos normales) no son suyas.
    /// Devuelve `Some(Some(_))` con cada archivo subido que termina (para
    /// que la app lo dé a conocer a la galería).
    pub async fn on_feature(
        &self,
        manager: &LinkManager,
        peer: &str,
        kind: &F,
    ) -> Option<Option<Received>> {
        match kind {
            F::FsListRequest(req) => {
                let reply = match self.root() {
                    None => Err(DISABLED.to_string()),
                    Some(root) => {
                        let path = req.path.clone();
                        tokio::task::spawn_blocking(move || root.list(&path))
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|r| r.map_err(|e| format!("{e:#}")))
                    }
                };
                let (entries, error) = match reply {
                    Ok(e) => (e, String::new()),
                    Err(e) => (Vec::new(), e),
                };
                manager.send_feature(
                    peer,
                    pb::Feature {
                        kind: Some(F::FsList(pb::FsList {
                            request_id: req.request_id,
                            path: req.path.clone(),
                            entries,
                            error,
                        })),
                    },
                );
                Some(None)
            }
            F::FsMkdir(req) => {
                let result = match self.root() {
                    None => Err(DISABLED.to_string()),
                    Some(root) => root.mkdir(&req.path).map_err(|e| format!("{e:#}")),
                };
                send_result(manager, peer, req.request_id, result);
                Some(None)
            }
            F::FsGet(req) => {
                let Some(root) = self.root() else {
                    send_result(manager, peer, req.request_id, Err(DISABLED.into()));
                    return Some(None);
                };
                let manager = manager.clone();
                let sender = self.sender.clone();
                let peer = peer.to_string();
                let req = req.clone();
                tokio::spawn(async move {
                    let result = send_paths(&manager, &sender, &peer, &root, &req.paths).await;
                    send_result(
                        &manager,
                        &peer,
                        req.request_id,
                        result.map_err(|e| format!("{e:#}")),
                    );
                });
                Some(None)
            }
            F::FileChunk(chunk) if !chunk.dest_dir.is_empty() => {
                let root = self.root();
                let mut receiver = self.receiver.lock().await;
                let got = receiver
                    .on_chunk(peer, chunk, |c| match &root {
                        None => anyhow::bail!(DISABLED),
                        Some(root) => root.dest_dir(&c.dest_dir),
                    })
                    .await;
                drop(receiver);
                match got {
                    Ok(None) => Some(None),
                    Ok(Some(received)) => {
                        manager.send_feature(
                            peer,
                            done_feature(chunk.transfer_id, Ok(&received.saved_as)),
                        );
                        Some(Some(received))
                    }
                    Err(err) => {
                        tracing::warn!(?err, "falló una subida del explorador");
                        manager.send_feature(
                            peer,
                            done_feature(chunk.transfer_id, Err(format!("{err:#}"))),
                        );
                        Some(None)
                    }
                }
            }
            F::FileCancel(cancel) => {
                self.receiver.lock().await.on_cancel(peer, cancel).await;
                Some(None)
            }
            _ => None,
        }
    }
}

async fn send_paths(
    manager: &LinkManager,
    sender: &FileSender,
    peer: &str,
    root: &FsRoot,
    paths: &[String],
) -> anyhow::Result<()> {
    let count = paths.len() as u32;
    for (i, rel) in paths.iter().enumerate() {
        let path = root.resolve(rel)?;
        if !path.is_file() {
            anyhow::bail!("{rel}: no es un archivo (las carpetas aún no se pueden descargar)");
        }
        let opts = SendOptions {
            index: i as u32 + 1,
            count,
            ..Default::default()
        };
        sender
            .send_path(manager, peer, &path, &opts, |_, _| {})
            .await?;
    }
    Ok(())
}

fn send_result(manager: &LinkManager, peer: &str, request_id: u64, result: Result<(), String>) {
    let (ok, error) = match result {
        Ok(()) => (true, String::new()),
        Err(e) => (false, e),
    };
    manager.send_feature(
        peer,
        pb::Feature {
            kind: Some(F::FsResult(pb::FsResult {
                request_id,
                ok,
                error,
            })),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_rejects_escapes() {
        assert_eq!(normalize("").unwrap(), PathBuf::new());
        assert_eq!(
            normalize("/DCIM/Camera").unwrap(),
            PathBuf::from("DCIM/Camera")
        );
        assert_eq!(normalize("./a/./b").unwrap(), PathBuf::from("a/b"));
        assert!(normalize("../etc").is_err());
        assert!(normalize("a/../../b").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn root_lists_and_stays_inside() {
        let base = tempfile::tempdir().unwrap();
        let root_dir = base.path().join("raiz");
        std::fs::create_dir_all(root_dir.join("DCIM")).unwrap();
        std::fs::write(root_dir.join("b.txt"), b"hola").unwrap();
        std::fs::write(root_dir.join("A.txt"), b"x").unwrap();
        std::fs::write(base.path().join("secreto"), b"no").unwrap();
        // Enlace que intenta salir de la raíz.
        std::os::unix::fs::symlink(base.path().join("secreto"), root_dir.join("fuga")).unwrap();

        let root = FsRoot::new(&root_dir).unwrap();
        let names: Vec<_> = root
            .list("")
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.dir, e.size))
            .collect();
        assert_eq!(names[0], ("DCIM".into(), true, 0));
        assert_eq!(names[1], ("A.txt".into(), false, 1));
        assert_eq!(names[2], ("b.txt".into(), false, 4));
        assert!(root.resolve("fuga").is_err());
        assert!(root.resolve("../secreto").is_err());
        assert!(root.resolve("DCIM").is_ok());

        root.mkdir("DCIM/Nueva").unwrap();
        assert!(root_dir.join("DCIM/Nueva").is_dir());
        assert!(root.mkdir("").is_err());
        assert!(root.dest_dir("no-existe").is_err());
        assert_eq!(
            root.dest_dir("DCIM").unwrap(),
            root.resolve("DCIM").unwrap()
        );
    }
}
