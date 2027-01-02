//! Control desde el teléfono fuera de Linux: todavía sin motor (llegará con
//! `SendInput` en Windows y `CGEvent` en macOS). Misma interfaz que
//! `remote_input.rs`.

#![allow(dead_code)]

use kushare_link::pb;
use std::sync::Arc;

/// Lo que llega del teléfono.
pub enum Command {
    Pointer(pb::PointerInput),
    Key(pb::KeyInput),
}

pub struct RemoteInput;

impl RemoteInput {
    pub fn start(_clipboard: Arc<super::clipboard::Clipboard>) -> Arc<Self> {
        Arc::new(Self)
    }

    pub fn send(&self, command: Command) {
        let _ = match command {
            Command::Pointer(_) => "puntero",
            Command::Key(_) => "tecla",
        };
        tracing::debug!("control remoto: {}", super::unsupported_msg());
    }
}

pub fn uinput_usable() -> Result<(), String> {
    Err(super::unsupported_msg())
}
