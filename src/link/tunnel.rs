//! Lado cliente del socket local del daemon (`tunnel.sock`, ver
//! [`super::streams::Streams::serve_local`]): abrir un canal hacia otro PC y
//! leer sus tramas. Lo usan `kushare rsh` (rsync) y `kushare screen` (VNC).

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::io::{ReadHalf, WriteHalf};

use super::local_socket::Stream;

/// Abre un canal `service` hacia `peer`. Vuelve cuando el otro PC lo aceptó.
pub async fn connect(
    peer: &str,
    service: &str,
    args: Vec<String>,
) -> anyhow::Result<(BufReader<ReadHalf<Stream>>, WriteHalf<Stream>)> {
    let sock = super::local_socket::connect(&super::streams::Streams::socket_path())
        .await
        .map_err(|e| anyhow::anyhow!("el daemon de kushare no está corriendo: {e}"))?;
    let (read, mut write) = tokio::io::split(sock);
    let request = super::streams::LocalRequest {
        peer: peer.to_string(),
        service: service.into(),
        args,
    };
    write
        .write_all(format!("{}\n", serde_json::to_string(&request)?).as_bytes())
        .await?;
    let mut read = BufReader::new(read);
    let mut status = String::new();
    read.read_line(&mut status).await?;
    if let Some(err) = status.strip_prefix("ERR ") {
        anyhow::bail!("{}", err.trim());
    }
    if status.trim() != "OK" {
        anyhow::bail!("respuesta inesperada del daemon");
    }
    Ok((read, write))
}

/// Copia las tramas de datos del daemon a `out` hasta la trama final.
/// Devuelve el código de salida y el mensaje del otro lado (255 si la
/// conexión se cortó sin trama final).
pub async fn copy_frames(
    read: &mut (impl AsyncRead + Unpin),
    out: &mut (impl AsyncWrite + Unpin),
) -> (i32, String) {
    loop {
        let mut head = [0u8; 5];
        if read.read_exact(&mut head).await.is_err() {
            return (255, "se cortó la conexión con el otro PC".into());
        }
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let mut data = vec![0u8; len];
        if read.read_exact(&mut data).await.is_err() {
            return (255, "se cortó la conexión con el otro PC".into());
        }
        if head[0] == 0 {
            if out.write_all(&data).await.is_err() || out.flush().await.is_err() {
                return (0, String::new());
            }
            continue;
        }
        if data.len() < 4 {
            return (255, String::new());
        }
        let code = i32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        return (
            code,
            String::from_utf8_lossy(&data[4..]).trim_end().to_string(),
        );
    }
}

/// Abre un canal y devuelve todo lo que mande el otro lado (para respuestas
/// cortas, como la lista de pantallas).
pub async fn fetch(peer: &str, service: &str, args: Vec<String>) -> anyhow::Result<Vec<u8>> {
    // `_write` sigue abierto: cerrarlo cerraría el canal antes de la respuesta.
    let (mut read, _write) = connect(peer, service, args).await?;
    let mut out = Vec::new();
    let (code, message) = copy_frames(&mut read, &mut out).await;
    if code != 0 {
        anyhow::bail!(
            "{}",
            if message.is_empty() {
                "el otro PC falló".into()
            } else {
                message
            }
        );
    }
    Ok(out)
}
