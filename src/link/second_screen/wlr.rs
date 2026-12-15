//! Captura de una salida con `zwlr_screencopy_manager_v1` (memoria
//! compartida) y ratón absoluto en ella con `zwlr_virtual_pointer_v1`.
//! Vale para Hyprland, sway, niri y el resto de compositores wlroots.

use anyhow::Context;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

/// Una salida vista en el registro.
struct OutputInfo {
    output: wl_output::WlOutput,
    name: String,
}

#[derive(Default)]
struct State {
    outputs: Vec<OutputInfo>,
    /// Lo que anuncia el cuadro en curso.
    format: Option<(wl_shm::Format, u32, u32, u32)>,
    buffer_done: bool,
    ready: bool,
    failed: bool,
    y_invert: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(o) = state.outputs.get_mut(*index)
        {
            o.name = name;
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event as E;
        match event {
            E::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => state.format = Some((format, width, height, stride)),
            E::BufferDone => state.buffer_done = true,
            E::Flags {
                flags: WEnum::Value(flags),
            } => state.y_invert = flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
            E::Ready { .. } => state.ready = true,
            E::Failed => state.failed = true,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(State: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(State: wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(State: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(State: ZwlrScreencopyManagerV1);
wayland_client::delegate_noop!(State: ZwlrVirtualPointerManagerV1);
wayland_client::delegate_noop!(State: ZwlrVirtualPointerV1);

/// Memoria compartida con el compositor para un cuadro.
struct ShmBuffer {
    _fd: OwnedFd,
    ptr: *mut u8,
    len: usize,
    buffer: wl_buffer::WlBuffer,
    key: (wl_shm::Format, u32, u32, u32),
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        // SAFETY: región mapeada por nosotros con este tamaño.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

// El puntero solo se usa desde el hilo de la captura.
unsafe impl Send for ShmBuffer {}

fn connect() -> anyhow::Result<(
    Connection,
    EventQueue<State>,
    State,
    wayland_client::globals::GlobalList,
)> {
    let conn = Connection::connect_to_env().context("sin sesión Wayland")?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let mut state = State::default();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" && global.version >= 4 {
            let index = state.outputs.len();
            let output: wl_output::WlOutput =
                globals
                    .registry()
                    .bind(global.name, global.version.min(4), &qh, index);
            state.outputs.push(OutputInfo {
                output,
                name: String::new(),
            });
        }
    }
    queue.roundtrip(&mut state)?;
    Ok((conn, queue, state, globals))
}

fn find_output(state: &State, name: &str) -> anyhow::Result<wl_output::WlOutput> {
    state
        .outputs
        .iter()
        .find(|o| o.name == name)
        .map(|o| o.output.clone())
        .ok_or_else(|| anyhow::anyhow!("no hay ninguna pantalla «{name}»"))
}

/// Cuadro capturado (BGRx/RGBx según `format`), con su `stride`.
pub struct Frame<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// Nombre del formato para `rawvideoparse` (bgrx, rgbx…).
    pub gst_format: &'static str,
    pub y_invert: bool,
}

pub struct Capture {
    _conn: Connection,
    queue: EventQueue<State>,
    state: State,
    manager: ZwlrScreencopyManagerV1,
    shm: wl_shm::WlShm,
    output: wl_output::WlOutput,
    buffer: Option<ShmBuffer>,
}

impl Capture {
    pub fn open(output_name: &str) -> anyhow::Result<Self> {
        let (conn, queue, state, globals) = connect()?;
        let qh = queue.handle();
        let manager: ZwlrScreencopyManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(|_| {
            anyhow::anyhow!("el compositor no permite capturar la pantalla (wlr-screencopy)")
        })?;
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ())?;
        let output = find_output(&state, output_name)?;
        Ok(Self {
            _conn: conn,
            queue,
            state,
            manager,
            shm,
            output,
            buffer: None,
        })
    }

    /// Captura un cuadro (con el cursor) y lo presta hasta el siguiente.
    pub fn grab(&mut self) -> anyhow::Result<Frame<'_>> {
        let qh = self.queue.handle();
        self.state.format = None;
        self.state.buffer_done = false;
        self.state.ready = false;
        self.state.failed = false;
        let frame = self.manager.capture_output(1, &self.output, &qh, ());
        let v3 = self.manager.version() >= 3;
        while !(self.state.failed
            || (self.state.format.is_some() && (self.state.buffer_done || !v3)))
        {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        if self.state.failed {
            frame.destroy();
            anyhow::bail!("el compositor no dio el cuadro");
        }
        let key = self.state.format.expect("formato anunciado");
        if self.buffer.as_ref().is_none_or(|b| b.key != key) {
            self.buffer = None;
            self.buffer = Some(self.new_buffer(key)?);
        }
        let buf = self.buffer.as_ref().expect("búfer creado");
        frame.copy(&buf.buffer);
        while !(self.state.ready || self.state.failed) {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        frame.destroy();
        if self.state.failed {
            anyhow::bail!("falló la copia del cuadro");
        }
        let (format, width, height, stride) = key;
        let gst_format = match format {
            wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888 => "bgrx",
            wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888 => "rgbx",
            other => anyhow::bail!("formato de pantalla no soportado: {other:?}"),
        };
        // SAFETY: memoria mapeada de `len` bytes, viva mientras `self.buffer`.
        let data = unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) };
        Ok(Frame {
            data,
            width,
            height,
            stride,
            gst_format,
            y_invert: self.state.y_invert,
        })
    }

    fn new_buffer(&self, key: (wl_shm::Format, u32, u32, u32)) -> anyhow::Result<ShmBuffer> {
        let (format, width, height, stride) = key;
        let len = (stride * height) as usize;
        // SAFETY: llamadas al sistema con argumentos válidos.
        let raw = unsafe { libc::memfd_create(c"kushare-screen".as_ptr(), libc::MFD_CLOEXEC) };
        if raw < 0 {
            anyhow::bail!("memfd_create: {}", std::io::Error::last_os_error());
        }
        // SAFETY: descriptor recién creado.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        if unsafe { libc::ftruncate(fd.as_raw_fd(), len as i64) } != 0 {
            anyhow::bail!("ftruncate: {}", std::io::Error::last_os_error());
        }
        // SAFETY: mapeo compartido del memfd entero.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            anyhow::bail!("mmap: {}", std::io::Error::last_os_error());
        }
        let qh = self.queue.handle();
        let pool = self.shm.create_pool(fd.as_fd(), len as i32, &qh, ());
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            format,
            &qh,
            (),
        );
        pool.destroy();
        Ok(ShmBuffer {
            _fd: fd,
            ptr: ptr.cast(),
            len,
            buffer,
            key,
        })
    }
}

/// Ratón absoluto en una salida (conexión propia: no espera a la captura).
pub struct Pointer {
    _conn: Connection,
    queue: EventQueue<State>,
    state: State,
    pointer: ZwlrVirtualPointerV1,
    start: std::time::Instant,
}

impl Pointer {
    pub fn open(output_name: &str) -> anyhow::Result<Self> {
        let (conn, queue, state, globals) = connect()?;
        let qh = queue.handle();
        let manager: ZwlrVirtualPointerManagerV1 = globals
            .bind(&qh, 1..=2, ())
            .map_err(|_| anyhow::anyhow!("el compositor no ofrece ratón virtual"))?;
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ())?;
        let output = find_output(&state, output_name)?;
        let pointer = if manager.version() >= 2 {
            manager.create_virtual_pointer_with_output(Some(&seat), Some(&output), &qh, ())
        } else {
            manager.create_virtual_pointer(Some(&seat), &qh, ())
        };
        Ok(Self {
            _conn: conn,
            queue,
            state,
            pointer,
            start: std::time::Instant::now(),
        })
    }

    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    /// Posición 0..1 en la salida, botones (1 izq., 2 der., 4 central) y rueda.
    pub fn send(
        &mut self,
        x: f32,
        y: f32,
        press: u32,
        release: u32,
        scroll_x: f32,
        scroll_y: f32,
    ) -> anyhow::Result<()> {
        const EXTENT: u32 = 10_000;
        let t = self.time();
        let p = &self.pointer;
        p.motion_absolute(
            t,
            (x.clamp(0.0, 1.0) * EXTENT as f32) as u32,
            (y.clamp(0.0, 1.0) * EXTENT as f32) as u32,
            EXTENT,
            EXTENT,
        );
        p.frame();
        let buttons = [(1u32, 0x110u32), (2, 0x111), (4, 0x112)];
        for (bit, code) in buttons {
            if press & bit != 0 {
                p.button(t, code, wl_pointer::ButtonState::Pressed);
                p.frame();
            }
        }
        for (bit, code) in buttons {
            if release & bit != 0 {
                p.button(t, code, wl_pointer::ButtonState::Released);
                p.frame();
            }
        }
        for (axis, value) in [
            (wl_pointer::Axis::VerticalScroll, scroll_y),
            (wl_pointer::Axis::HorizontalScroll, scroll_x),
        ] {
            if value != 0.0 {
                p.axis_source(wl_pointer::AxisSource::Wheel);
                // 15 = lo que mueve un «clic» de rueda en la mayoría de compositores.
                p.axis(t, axis, (value * 15.0) as f64);
                p.frame();
            }
        }
        self.queue.flush()?;
        // Atender lo que mande el compositor (no hay eventos que nos importen).
        self.queue.dispatch_pending(&mut self.state)?;
        Ok(())
    }
}
