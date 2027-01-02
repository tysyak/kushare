#[cfg(all(feature = "bluetooth", target_os = "linux"))]
pub mod bt;
// Windows y macOS: la misma interfaz, aún sin motor (ver `bt_other.rs`).
#[cfg(all(feature = "bluetooth", any(windows, target_os = "macos")))]
#[path = "bt_other.rs"]
pub mod bt;
pub mod framing;
pub mod rx;
pub mod session;
pub mod tx;

pub use rx::{Consent, Receiver, handle_connection, handle_connection_with_consent};
pub use session::{SessionReader, SessionWriter, TransferSession};
pub use tx::Sender;
