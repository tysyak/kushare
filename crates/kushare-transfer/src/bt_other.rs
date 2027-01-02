//! Bluetooth fuera de Linux (Windows y macOS): la misma interfaz que el
//! módulo de BlueZ (`bt.rs`) para que el daemon compile igual en todas
//! partes. Por ahora no hay motor: [`Session::new`] falla y el daemon sigue
//! solo por Wi-Fi, como en un Linux sin adaptador. Aquí irán RFCOMM de WinRT
//! (Windows) e IOBluetooth (macOS).

use kushare_core::TransferEvent;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Mutex as StdMutex;
use tokio::sync::mpsc;

use crate::session::TransferSession;

/// Conexión RFCOMM (provisional: sin motor no se crea ninguna).
pub type Stream = tokio::io::DuplexStream;

#[derive(Debug, Clone)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn unavailable<T>() -> Result<T> {
    Err(Error(format!(
        "Bluetooth aún no disponible en {}",
        std::env::consts::OS
    )))
}

/// Dirección MAC Bluetooth (`AA:BB:CC:DD:EE:FF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Address(pub [u8; 6]);

impl FromStr for Address {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() != 6 {
            return Err(Error(format!("dirección Bluetooth inválida: {s}")));
        }
        let mut out = [0u8; 6];
        for (byte, part) in out.iter_mut().zip(parts) {
            if part.len() != 2 {
                return Err(Error(format!("dirección Bluetooth inválida: {s}")));
            }
            *byte = u8::from_str_radix(part, 16)
                .map_err(|_| Error(format!("dirección Bluetooth inválida: {s}")))?;
        }
        Ok(Self(out))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{g:02X}")
    }
}

/// UUID de 128 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Uuid(u128);

impl Uuid {
    pub const fn from_u128(v: u128) -> Self {
        Self(v)
    }
}

impl FromStr for Uuid {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let hex: String = s.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 {
            return Err(Error(format!("UUID inválido: {s}")));
        }
        u128::from_str_radix(&hex, 16)
            .map(Self)
            .map_err(|_| Error(format!("UUID inválido: {s}")))
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let h = format!("{:032x}", self.0);
        write!(
            f,
            "{}-{}-{}-{}-{}",
            &h[..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..]
        )
    }
}

static PREFERRED_ADAPTER: StdMutex<Option<Address>> = StdMutex::new(None);

pub fn set_preferred_adapter(address: Option<Address>) {
    *PREFERRED_ADAPTER.lock().expect("mutex envenenado") = address;
}

pub fn preferred_adapter() -> Option<Address> {
    *PREFERRED_ADAPTER.lock().expect("mutex envenenado")
}

/// Sesión con la pila Bluetooth del sistema.
#[derive(Debug, Clone)]
pub struct Session;

impl Session {
    pub async fn new() -> Result<Self> {
        unavailable()
    }

    pub async fn adapter_names(&self) -> Result<Vec<String>> {
        unavailable()
    }

    pub fn adapter(&self, _name: &str) -> Result<Adapter> {
        unavailable()
    }
}

/// Adaptador Bluetooth local.
#[derive(Debug, Clone)]
pub struct Adapter {
    name: String,
}

impl Adapter {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub async fn address(&self) -> Result<Address> {
        unavailable()
    }

    pub async fn is_powered(&self) -> Result<bool> {
        unavailable()
    }

    pub async fn set_powered(&self, _on: bool) -> Result<()> {
        unavailable()
    }

    pub async fn device_addresses(&self) -> Result<Vec<Address>> {
        unavailable()
    }

    pub fn device(&self, _address: Address) -> Result<Device> {
        unavailable()
    }
}

/// Dispositivo remoto conocido por el adaptador.
#[derive(Debug, Clone)]
pub struct Device;

impl Device {
    pub async fn is_paired(&self) -> Result<bool> {
        unavailable()
    }

    pub async fn alias(&self) -> Result<String> {
        unavailable()
    }

    pub async fn connect_profile(&self, _uuid: &Uuid) -> Result<()> {
        unavailable()
    }

    pub async fn disconnect_profile(&self, _uuid: &Uuid) -> Result<()> {
        unavailable()
    }
}

/// El adaptador elegido (o el predeterminado).
pub async fn adapter(_session: &Session) -> Result<Adapter> {
    unavailable()
}

/// `KUSHARE_RFCOMM_UUID` en kushare-android (transferencias).
pub const KUSHARE_RFCOMM_UUID: Uuid = Uuid::from_u128(0xb4ac1500_6c92_4e64_8f1e_7e1a0cd4f6a1);
pub const KUSHARE_RFCOMM_CHANNEL: u16 = 19;
/// `KUSHARE_LINK_RFCOMM_UUID` en kushare-android (enlace persistente).
pub const KUSHARE_LINK_RFCOMM_UUID: Uuid = Uuid::from_u128(0x6f3a2d10_8c4e_4b7a_9e21_5d0c7b3e9a42);
pub const KUSHARE_LINK_RFCOMM_CHANNEL: u16 = 20;

/// Qué servicio RFCOMM publicar.
#[derive(Debug, Clone)]
pub struct ProfileSpec {
    pub uuid: Uuid,
    pub channel: u16,
    pub name: String,
    pub with_agent: bool,
}

impl ProfileSpec {
    pub fn transfer() -> Self {
        Self {
            uuid: KUSHARE_RFCOMM_UUID,
            channel: KUSHARE_RFCOMM_CHANNEL,
            name: "kushare".to_string(),
            with_agent: true,
        }
    }

    pub fn link() -> Self {
        Self {
            uuid: KUSHARE_LINK_RFCOMM_UUID,
            channel: KUSHARE_LINK_RFCOMM_CHANNEL,
            name: "kushare-link".to_string(),
            with_agent: false,
        }
    }
}

/// Servicio RFCOMM publicado (entrantes y salientes).
#[derive(Clone)]
pub struct BtService {
    _private: (),
}

impl BtService {
    pub async fn register(session: Session) -> anyhow::Result<Self> {
        Self::register_profile(session, ProfileSpec::transfer()).await
    }

    pub async fn register_profile(_session: Session, _spec: ProfileSpec) -> anyhow::Result<Self> {
        Ok(unavailable()?)
    }

    pub async fn run_acceptor<F, Fut>(&self, _handler: F) -> anyhow::Result<()>
    where
        F: Fn(Stream, Address) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        Ok(unavailable()?)
    }

    pub async fn run_receiver(
        &self,
        _download_dir: PathBuf,
        _events: mpsc::Sender<TransferEvent>,
    ) -> anyhow::Result<()> {
        Ok(unavailable()?)
    }

    pub async fn connect(&self, device_addr: Address) -> anyhow::Result<TransferSession<Stream>> {
        let stream = self.connect_raw(device_addr).await?;
        TransferSession::handshake_as_initiator(stream).await
    }

    pub async fn connect_raw(&self, _device_addr: Address) -> anyhow::Result<Stream> {
        Ok(unavailable()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_and_uuid_round_trip() {
        let a: Address = "00:1A:7D:da:71:11".parse().unwrap();
        assert_eq!(a.to_string(), "00:1A:7D:DA:71:11");
        assert!("00:1A:7D".parse::<Address>().is_err());
        let u: Uuid = "0000110a-0000-1000-8000-00805f9b34fb".parse().unwrap();
        assert_eq!(u.to_string(), "0000110a-0000-1000-8000-00805f9b34fb");
        assert_eq!(
            KUSHARE_RFCOMM_UUID.to_string(),
            "b4ac1500-6c92-4e64-8f1e-7e1a0cd4f6a1"
        );
    }
}
