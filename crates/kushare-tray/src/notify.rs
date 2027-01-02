//! Notificaciones de escritorio: tipos comunes y el motor de cada sistema
//! (freedesktop por D-Bus en Linux, toasts en Windows; en macOS, por ahora,
//! solo el registro). Todos exponen el mismo [`Notifier`].

use kushare_core::TransferEvent;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
#[path = "notify_fdo.rs"]
mod backend;
#[cfg(windows)]
#[path = "notify_windows.rs"]
mod backend;
#[cfg(not(any(target_os = "linux", windows)))]
#[path = "notify_log.rs"]
mod backend;

pub use backend::Notifier;

/// Clave de acción que kushare usa para "Responder" (se usa con
/// [`MirrorNotification::inline_reply_placeholder`]).
pub const INLINE_REPLY_ACTION: &str = "inline-reply";

/// Una notificación a mostrar con todas las opciones que usa kushare.
#[derive(Debug, Clone, Default)]
pub struct MirrorNotification {
    /// Id a reemplazar (0 = nueva).
    pub replaces_id: u32,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub icon_path: Option<PathBuf>,
    /// (clave, etiqueta) de cada botón.
    pub actions: Vec<(String, String)>,
    /// Si es `Some`, el servidor tiene `inline-reply` y se pide un campo de
    /// respuesta con ese texto de ejemplo (llega por `Replied`).
    pub inline_reply_placeholder: Option<String>,
    /// Sin caducidad (para el PIN o mensajes que no deben desaparecer).
    pub persistent: bool,
}

/// Señales del servidor de notificaciones sobre notificaciones de kushare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifierEvent {
    ActionInvoked { id: u32, action: String },
    Closed { id: u32, by_user: bool },
    Replied { id: u32, text: String },
}

impl Notifier<'_> {
    /// Traduce un [`TransferEvent`] a una notificación legible.
    pub async fn notify_transfer_event(&self, event: &TransferEvent) -> anyhow::Result<()> {
        match event {
            TransferEvent::IncomingRequest {
                device_name,
                file_name,
                ..
            } => {
                self.notify(
                    "kushare",
                    &format!("Recibiendo \"{file_name}\" de {device_name}"),
                )
                .await?;
            }
            TransferEvent::Completed {
                device_name,
                file_name,
                ..
            } => {
                self.notify(
                    "kushare",
                    &format!("Archivo recibido de {device_name}: {file_name}"),
                )
                .await?;
            }
            TransferEvent::Failed { file_name, reason } => {
                self.notify(
                    "kushare",
                    &format!("Error al transferir \"{file_name}\": {reason}"),
                )
                .await?;
            }
            TransferEvent::Progress { .. } => {
                // El progreso se refleja en el tooltip del tray (ver
                // `crate::tray::tooltip_for_event`), no en una notificación
                // nueva por cada chunk.
            }
        }
        Ok(())
    }
}
