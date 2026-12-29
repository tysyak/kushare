//! Transporte con iconos (en lugar de las palabras «Bluetooth» / «Wi-Fi») y
//! etiquetas de los dispositivos conectados.

use crate::daemon::Peer;
use crate::icons::Icon;
use crate::style::{self, Design};
use iced::widget::{Row, container, row, text, tooltip};
use iced::{Alignment, Color, Element, Padding};
use kushare_i18n::t;

/// Iconos del transporte: ᛒ, Wi-Fi o los dos (híbrido), con el nombre al pasar el ratón.
pub fn transport_icons<'a, M: 'a>(p: &Peer, size: f32, color: Color) -> Element<'a, M> {
    let mut icons = row![].spacing(2).align_y(Alignment::Center);
    if p.over_bt() {
        icons = icons.push(Icon::Bluetooth.view(size, color));
    }
    if p.over_wifi() {
        icons = icons.push(Icon::Wifi.view(size, color));
    }
    let label = match (p.over_bt(), p.over_wifi()) {
        (true, true) => t("gui.via.hybrid"),
        (true, false) => t("gui.via.bluetooth"),
        (false, true) => t("gui.via.wifi"),
        _ => return icons.into(),
    };
    tooltip(
        icons,
        container(text(label).size(12))
            .padding(6)
            .style(container::rounded_box),
        tooltip::Position::Bottom,
    )
    .into()
}

/// Etiqueta de un dispositivo: nombre + iconos. Píldora en Expressive y
/// Adwaita; esquinas pequeñas en Linear y Fluent.
pub fn peer_chip<'a, M: 'a>(p: &Peer, bg: Color, fg: Color) -> Element<'a, M> {
    let radius = match style::design() {
        Design::Expressive | Design::Adwaita => 999.0,
        Design::Linear => 6.0,
        Design::Fluent => 4.0,
    };
    container(
        row![
            text(p.name.clone()).size(14).color(fg),
            transport_icons(p, 15.0, fg)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([4, 10]))
    .style(move |_| container::Style {
        background: Some(bg.into()),
        border: iced::Border {
            radius: radius.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

/// Los dispositivos conectados como etiquetas que bajan de línea si no caben.
pub fn peer_chips<'a, M: 'a>(peers: &[&Peer], bg: Color, fg: Color) -> Element<'a, M> {
    Row::with_children(peers.iter().map(|p| peer_chip(p, bg, fg)))
        .spacing(6)
        .wrap()
        .vertical_spacing(6)
        .into()
}
