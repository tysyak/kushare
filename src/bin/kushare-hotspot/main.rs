//! Ayudante root de «Compartir internet» (hostapd, iw, NetworkManager): solo
//! existe en Linux. El código está en `helper.rs`.

#[cfg(target_os = "linux")]
#[path = "helper.rs"]
mod helper;

#[cfg(target_os = "linux")]
fn main() {
    helper::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("kushare-hotspot solo funciona en Linux");
    std::process::exit(1);
}
