//! Plugin de ejemplo: cuenta segundos, suma con un botón y puede «caerse»
//! a propósito para probar que el daemon lo reinicia.

use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use kushare_plugin::{Card, Host, LogLevel, ToPlugin, Widget};

fn card(seconds: u64, clicks: u32) -> Card {
    Card::new("demo", "Plugin de ejemplo")
        .subtitle("funciona")
        .icon("info")
        .widget(Widget::value("En marcha", format!("{seconds} s")))
        .widget(Widget::gauge("Progreso", (seconds % 101) as u8, ""))
        .widget(Widget::status(
            "Pulsaciones pares",
            clicks.is_multiple_of(2),
            clicks.to_string(),
        ))
        .widget(Widget::button("click", "Sumar"))
        .widget(Widget::button("crash", "Simular fallo"))
}

fn main() {
    let host = Host::new();
    let messages = host.messages();
    let (mut seconds, mut clicks) = (0u64, 0u32);
    host.state(&[card(seconds, clicks)]);
    loop {
        match messages.recv_timeout(Duration::from_secs(1)) {
            Ok(ToPlugin::Action { action, .. }) if action == "click" => clicks += 1,
            Ok(ToPlugin::Action { action, .. }) if action == "crash" => {
                host.log(LogLevel::Warn, "fallo simulado");
                std::process::exit(3);
            }
            Ok(ToPlugin::Action { .. }) => {}
            Ok(ToPlugin::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => seconds += 1,
        }
        host.state(&[card(seconds, clicks)]);
    }
}
