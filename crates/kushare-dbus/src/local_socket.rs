//! Sockets locales entre procesos del mismo usuario: socket Unix (0600, en
//! `$XDG_RUNTIME_DIR/kushare`) en Linux y macOS, tubería con nombre en
//! Windows (`\\.\pipe\kushare-<usuario>-<nombre>`, solo clientes locales).
//!
//! Lo usan la API del daemon fuera de Linux ([`crate::ipc`]), el túnel de
//! `kushare rsh`/`kushare screen` y el visor de la pantalla del teléfono.

use std::io;
use std::path::{Path, PathBuf};

/// Carpeta de los sockets del daemon: `$XDG_RUNTIME_DIR/kushare` (o la
/// temporal del sistema).
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("kushare")
}

#[cfg(unix)]
pub type Stream = tokio::net::UnixStream;

#[cfg(windows)]
pub use windows::Stream;

/// Escucha en `path` (en Windows solo cuenta el nombre del archivo).
pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(windows)]
    inner: windows::Listener,
}

impl Listener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
            let _ = std::fs::remove_file(path);
            let inner = tokio::net::UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self { inner })
        }
        #[cfg(windows)]
        {
            Ok(Self {
                inner: windows::Listener::bind(&windows::pipe_name(path))?,
            })
        }
    }

    pub async fn accept(&self) -> io::Result<Stream> {
        #[cfg(unix)]
        {
            self.inner.accept().await.map(|(s, _)| s)
        }
        #[cfg(windows)]
        {
            self.inner.accept().await
        }
    }
}

/// Conecta con el socket de `path`.
pub async fn connect(path: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(path).await
    }
    #[cfg(windows)]
    {
        windows::connect(&windows::pipe_name(path)).await
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::Path;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use tokio::sync::Mutex;

    /// `\\.\pipe\kushare-<usuario>-<nombre del archivo>`.
    pub fn pipe_name(path: &Path) -> String {
        let user = std::env::var("USERNAME").unwrap_or_default();
        let file = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!(r"\\.\pipe\kushare-{user}-{file}")
    }

    /// Un extremo de la tubería: el servidor o el cliente.
    #[derive(Debug)]
    pub enum Stream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    pub struct Listener {
        name: String,
        /// Instancia que espera al siguiente cliente.
        next: Mutex<NamedPipeServer>,
    }

    impl Listener {
        pub fn bind(name: &str) -> io::Result<Self> {
            // `first_pipe_instance`: falla si otro proceso ya creó la tubería
            // (nadie puede suplantar al daemon). `reject_remote_clients` está
            // activado por defecto.
            let first = ServerOptions::new()
                .first_pipe_instance(true)
                .create(name)?;
            Ok(Self {
                name: name.to_string(),
                next: Mutex::new(first),
            })
        }

        pub async fn accept(&self) -> io::Result<Stream> {
            let mut next = self.next.lock().await;
            next.connect().await?;
            let fresh = ServerOptions::new().create(&self.name)?;
            Ok(Stream::Server(std::mem::replace(&mut *next, fresh)))
        }
    }

    pub async fn connect(name: &str) -> io::Result<Stream> {
        const ERROR_PIPE_BUSY: i32 = 231;
        loop {
            match ClientOptions::new().open(name) {
                Ok(client) => return Ok(Stream::Client(client)),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    impl AsyncRead for Stream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_read(cx, buf),
                Stream::Client(s) => Pin::new(s).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for Stream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_write(cx, buf),
                Stream::Client(s) => Pin::new(s).poll_write(cx, buf),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_flush(cx),
                Stream::Client(s) => Pin::new(s).poll_flush(cx),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_shutdown(cx),
                Stream::Client(s) => Pin::new(s).poll_shutdown(cx),
            }
        }
    }
}
