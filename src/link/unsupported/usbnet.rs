//! «Compartir internet» por USB fuera de Linux: no disponible (necesita un
//! `tun` de NetworkManager). Misma interfaz que `usbnet.rs`.

use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub active: bool,
    pub starting: bool,
    pub error: String,
}

pub struct UsbNet {
    changed: watch::Sender<u64>,
}

impl UsbNet {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            changed: watch::channel(0).0,
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn status(&self) -> (Status, u64, u64) {
        (Status::default(), 0, 0)
    }

    pub fn mark_starting(&self) {}

    pub async fn start(
        self: &Arc<Self>,
        _features: Arc<super::features::Features>,
        _peer: String,
    ) -> anyhow::Result<()> {
        anyhow::bail!("{}", super::unsupported_msg())
    }

    pub async fn on_phone_state(&self, _active: bool, _error: String) {}

    pub async fn stop(&self) {}
}
