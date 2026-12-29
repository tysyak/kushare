//! Explorador de archivos del teléfono (`FsListRequest`/`FsGet`/`FsMkdir`).
//! Lo atiende `kushare_link::fs::FsServer` en la app; las subidas van por
//! `FileTransfers::send_to` (con carpeta de destino) y las descargas llegan
//! como archivos normales a Descargas.

use super::{F, Features, REQUEST_TIMEOUT, SLOW_REQUEST_TIMEOUT, phone_error};
use kushare_link::pb;
use std::time::Duration;

/// Una descarga puede tardar mucho por Bluetooth (≈ 40 KiB/s).
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

/// Mensaje claro si el teléfono no comparte sus archivos.
fn fs_error(code: &str) -> String {
    if code == kushare_link::fs::DISABLED {
        "el teléfono no comparte sus archivos (kushare → Ajustes → Explorar archivos desde el PC)"
            .into()
    } else {
        phone_error(code)
    }
}

impl Features {
    /// Contenido de una carpeta del teléfono ("" = la raíz).
    pub async fn phone_fs_list(
        &self,
        peer_id: &str,
        path: &str,
    ) -> anyhow::Result<Vec<pb::FsEntry>> {
        self.bulk_for_request(peer_id).await;
        let path = path.to_string();
        let reply = self
            .request(
                peer_id,
                |request_id| F::FsListRequest(pb::FsListRequest { request_id, path }),
                SLOW_REQUEST_TIMEOUT,
            )
            .await?;
        match reply {
            F::FsList(l) if l.error.is_empty() => Ok(l.entries),
            F::FsList(l) => anyhow::bail!("{}", fs_error(&l.error)),
            _ => anyhow::bail!("respuesta inesperada del teléfono"),
        }
    }

    pub async fn phone_fs_mkdir(&self, peer_id: &str, path: &str) -> anyhow::Result<()> {
        let path = path.to_string();
        let reply = self
            .request(
                peer_id,
                |request_id| F::FsMkdir(pb::FsMkdir { request_id, path }),
                REQUEST_TIMEOUT,
            )
            .await?;
        fs_result(reply)
    }

    /// Pide archivos al teléfono y espera a que termine de mandarlos (llegan
    /// a Descargas como cualquier archivo recibido).
    pub async fn phone_fs_get(&self, peer_id: &str, paths: Vec<String>) -> anyhow::Result<()> {
        if paths.is_empty() {
            anyhow::bail!("no hay archivos que descargar");
        }
        self.bulk_for_request(peer_id).await;
        let reply = self
            .request(
                peer_id,
                |request_id| F::FsGet(pb::FsGet { request_id, paths }),
                DOWNLOAD_TIMEOUT,
            )
            .await?;
        fs_result(reply)
    }
}

fn fs_result(reply: F) -> anyhow::Result<()> {
    match reply {
        F::FsResult(r) if r.ok => Ok(()),
        F::FsResult(r) => anyhow::bail!("{}", fs_error(&r.error)),
        _ => anyhow::bail!("respuesta inesperada del teléfono"),
    }
}
