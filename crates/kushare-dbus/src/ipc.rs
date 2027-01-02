//! Transporte de la API del daemon. En Linux es el bus de sesión de D-Bus;
//! en Windows y macOS no hay bus, así que el daemon escucha en un socket
//! local ([`crate::local_socket`]) y cada cliente habla D-Bus «entre pares»
//! (p2p) con él: las mismas llamadas y señales, sin bus de por medio.

use std::path::PathBuf;

/// Socket de la API fuera de Linux.
pub fn socket_path() -> PathBuf {
    crate::local_socket::runtime_dir().join("daemon.sock")
}

/// Conexión de un cliente (CLI, GUI, TUI) con el daemon.
pub async fn client() -> zbus::Result<zbus::Connection> {
    #[cfg(target_os = "linux")]
    {
        zbus::Connection::session().await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let stream = crate::local_socket::connect(&socket_path())
            .await
            .map_err(|e| zbus::Error::InputOutput(std::sync::Arc::new(e)))?;
        builder(stream).p2p().build().await
    }
}

/// Lado del daemon de una conexión p2p recién aceptada.
pub fn server_builder(
    stream: crate::local_socket::Stream,
) -> zbus::Result<zbus::connection::Builder<'static>> {
    builder(stream).p2p().server(zbus::Guid::generate())
}

#[cfg(unix)]
fn builder(stream: crate::local_socket::Stream) -> zbus::connection::Builder<'static> {
    zbus::connection::Builder::unix_stream(stream)
}

#[cfg(windows)]
fn builder(stream: crate::local_socket::Stream) -> zbus::connection::Builder<'static> {
    // La tubería ya solo admite al usuario: sin autenticación de D-Bus.
    zbus::connection::Builder::socket(pipe::Pipe(stream))
        .auth_mechanism(zbus::connection::AuthMechanism::Anonymous)
}

#[cfg(windows)]
mod pipe {
    use crate::local_socket::Stream;
    use std::io;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf as Rd, WriteHalf as Wr};
    use zbus::connection::AuthMechanism;
    use zbus::connection::socket::{ReadHalf, Socket, Split, WriteHalf};

    /// La tubería con nombre como transporte de zbus.
    pub struct Pipe(pub Stream);

    #[derive(Debug)]
    pub struct PipeRead(Rd<Stream>);

    #[derive(Debug)]
    pub struct PipeWrite(Wr<Stream>);

    impl Socket for Pipe {
        type ReadHalf = PipeRead;
        type WriteHalf = PipeWrite;

        fn split(self) -> Split<PipeRead, PipeWrite> {
            let (read, write) = tokio::io::split(self.0);
            Split::new(PipeRead(read), PipeWrite(write))
        }
    }

    #[async_trait::async_trait]
    impl ReadHalf for PipeRead {
        async fn recvmsg(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf).await
        }

        fn auth_mechanism(&self) -> AuthMechanism {
            AuthMechanism::Anonymous
        }
    }

    #[async_trait::async_trait]
    impl WriteHalf for PipeWrite {
        // El parámetro solo de Unix tiene que estar (aunque se quite al
        // compilar): `async_trait` genera las vidas contándolo.
        async fn sendmsg(
            &mut self,
            buffer: &[u8],
            #[cfg(unix)] _fds: &[std::os::fd::BorrowedFd<'_>],
        ) -> io::Result<usize> {
            self.0.write(buffer).await
        }

        async fn close(&mut self) -> io::Result<()> {
            self.0.shutdown().await
        }
    }
}
