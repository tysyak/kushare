//! Codificador H.264 (`gst-launch-1.0` como subproceso) y separación del
//! flujo Annex-B en fotogramas («access units»).

use std::os::fd::{AsRawFd, OwnedFd};

/// Parte final de la tubería: codificador de baja latencia → Annex-B por
/// la salida estándar. `KUSHARE_H264_ENCODER` sustituye al codificador
/// (p. ej. `nvh264enc` o `vah264enc`, con sus opciones).
pub fn encoder(bitrate: u32, fps: u32) -> String {
    let kbps = (bitrate / 1000).clamp(500, 50_000);
    let gop = fps * 2;
    let enc = std::env::var("KUSHARE_H264_ENCODER")
        .ok()
        .filter(|e| !e.trim().is_empty())
        .unwrap_or_else(|| {
        match available_encoder() {
            Some("openh264enc") => format!(
                "openh264enc bitrate={} gop-size={gop} complexity=low rate-control=bitrate",
                kbps * 1000
            ),
            Some("vah264enc") => format!("vah264enc bitrate={kbps} key-int-max={gop} b-frames=0"),
            Some("nvh264enc") => {
                format!("nvh264enc bitrate={kbps} gop-size={gop} preset=low-latency-hq zerolatency=true bframes=0")
            }
            // x264enc, o ninguno (gst-launch dirá qué falta). Perfil baseline:
            // lo decodifica cualquier teléfono.
            _ => format!(
                "x264enc tune=zerolatency speed-preset=ultrafast bitrate={kbps} \
                 key-int-max={gop} bframes=0 byte-stream=true aud=true sliced-threads=true ! \
                 video/x-h264,profile=constrained-baseline"
            ),
        }
    });
    format!(
        "videoconvert ! {enc} ! h264parse config-interval=-1 ! \
         video/x-h264,stream-format=byte-stream,alignment=au ! fdsink fd=1 sync=false"
    )
}

/// Primer codificador H.264 instalado, por preferencia: x264 (CPU, el más
/// estable), openh264 (Fedora sin RPM Fusion), VA-API y NVENC.
fn available_encoder() -> Option<&'static str> {
    static CHOICE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *CHOICE.get_or_init(|| {
        ["x264enc", "openh264enc", "vah264enc", "nvh264enc"]
            .into_iter()
            .find(|e| {
                std::process::Command::new("gst-inspect-1.0")
                    .arg(e)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            })
    })
}

/// Arranca `gst-launch-1.0` con la tubería (separada por espacios). Con
/// `fd`, se le pasa como descriptor 3 (el del portal de PipeWire).
pub fn spawn(pipeline: &str, fd: Option<OwnedFd>) -> anyhow::Result<std::process::Child> {
    let mut cmd = std::process::Command::new("gst-launch-1.0");
    cmd.arg("-q")
        .args(pipeline.split_whitespace())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let raw = fd.as_ref().map(|f| f.as_raw_fd());
    // SAFETY: solo llamadas async-signal-safe entre fork y exec.
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            if let Some(raw) = raw
                && libc::dup2(raw, 3) < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| {
        anyhow::anyhow!("no se pudo arrancar gst-launch-1.0 ({e}); ¿está GStreamer?")
    })?;
    drop(fd);
    // Errores de GStreamer al registro.
    if let Some(err) = child.stderr.take() {
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                tracing::info!(target: "kushare::gst", "{line}");
            }
        });
    }
    Ok(child)
}

/// Junta bytes Annex-B y devuelve fotogramas completos (con si son clave).
/// Un fotograma empieza en un AUD (9), SPS (7), PPS (8) o SEI (6) tras una
/// porción, o en una porción (1/5) con `first_mb_in_slice == 0` tras otra.
#[derive(Default)]
pub struct AccessUnits {
    buf: Vec<u8>,
    /// Inicio del fotograma en curso dentro de `buf`.
    au_start: usize,
    /// Hasta dónde se buscó ya.
    scanned: usize,
    has_slice: bool,
    key: bool,
}

impl AccessUnits {
    pub fn push(&mut self, data: &[u8]) -> Vec<(Vec<u8>, bool)> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        // Se analiza cada NAL completa: la que empieza en un código de inicio
        // y termina en el siguiente.
        let mut i = self.scanned;
        while let Some((start, hdr)) = find_start(&self.buf, i) {
            if hdr >= self.buf.len() {
                break;
            }
            let nal = self.buf[hdr] & 0x1f;
            // first_mb_in_slice == 0 ⇔ primer bit del cuerpo a 1 (Exp-Golomb).
            let first_slice =
                matches!(nal, 1 | 5) && self.buf.get(hdr + 1).is_some_and(|b| b & 0x80 != 0);
            let begins_au = match nal {
                6..=9 => self.has_slice,
                1 | 5 => self.has_slice && first_slice,
                _ => false,
            };
            if begins_au && start > self.au_start {
                out.push((self.buf[self.au_start..start].to_vec(), self.key));
                self.au_start = start;
                self.has_slice = false;
                self.key = false;
            }
            if matches!(nal, 1 | 5) {
                self.has_slice = true;
            }
            if nal == 5 {
                self.key = true;
            }
            i = hdr + 1;
        }
        self.scanned = i.saturating_sub(0);
        // Compactar lo ya entregado.
        if self.au_start > 0 {
            self.buf.drain(..self.au_start);
            self.scanned -= self.au_start.min(self.scanned);
            self.au_start = 0;
        }
        out
    }
}

/// Siguiente código de inicio (`00 00 01` o `00 00 00 01`) desde `from`:
/// (dónde empieza el código, dónde empieza la cabecera de la NAL).
fn find_start(buf: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 {
            if buf[i + 2] == 1 {
                let start = if i > 0 && buf[i - 1] == 0 { i - 1 } else { i };
                return Some((start, i + 3));
            }
            if buf[i + 2] == 0 {
                i += 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nal(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, kind];
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn splits_on_aud_and_marks_keyframes() {
        let mut stream = Vec::new();
        stream.extend(nal(0x09, &[0xf0]));
        stream.extend(nal(0x67, &[1, 2, 3])); // SPS
        stream.extend(nal(0x68, &[4])); // PPS
        stream.extend(nal(0x65, &[0x88, 9, 9])); // IDR
        stream.extend(nal(0x09, &[0xf0]));
        stream.extend(nal(0x41, &[0x9a, 7])); // P
        stream.extend(nal(0x09, &[0xf0]));
        let mut au = AccessUnits::default();
        // Troceado raro para probar que se acumula bien.
        let mut got = Vec::new();
        for chunk in stream.chunks(3) {
            got.extend(au.push(chunk));
        }
        assert_eq!(got.len(), 2);
        assert!(got[0].1, "el primero es clave");
        assert!(!got[1].1);
        assert_eq!(&got[1].0[..5], &[0, 0, 0, 1, 0x09]);
    }

    #[test]
    fn splits_without_aud_on_first_slice() {
        let mut stream = Vec::new();
        stream.extend(nal(0x65, &[0x88]));
        stream.extend(nal(0x41, &[0x9a])); // nuevo fotograma (first_mb = 0)
        stream.extend(nal(0x41, &[0x40])); // otra porción del mismo (first_mb ≠ 0)
        stream.extend(nal(0x41, &[0x9a]));
        let mut au = AccessUnits::default();
        let got = au.push(&stream);
        assert_eq!(got.len(), 2);
        assert!(got[0].1);
        assert_eq!(got[1].0.len(), 12);
    }
}
