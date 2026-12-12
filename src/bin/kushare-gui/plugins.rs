//! Página *Plugins*: las tarjetas que mandan los plugins del PC, instalados
//! aparte, dibujadas a partir de sus widgets declarativos, y un interruptor
//! para activar o desactivar cada uno. La página solo sale en el menú si hay
//! alguno instalado. Los plugins de un teléfono (p. ej. el IQOS) se dibujan
//! en su página *Teléfono* ([`App::phone_plugins`]).

use super::*;
use iced::widget::column;
use kushare_plugin::{Card, PluginInfo, Widget};

#[derive(Debug, Clone, Default)]
pub struct PluginsState {
    pub list: Vec<PluginInfo>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Load,
    Loaded(Vec<PluginInfo>),
    Toggle(String, bool),
    Action(String, String, String),
}

impl App {
    pub(crate) fn plugins_update(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::Load => {
                let Some(d) = self.daemon.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        d.plugins()
                            .await
                            .ok()
                            .and_then(|json| serde_json::from_str(&json).ok())
                            .unwrap_or_default()
                    },
                    |list| Message::Plugins(Msg::Loaded(list)),
                )
            }
            Msg::Loaded(list) => {
                self.plugins.list = list;
                Task::none()
            }
            Msg::Toggle(id, on) => {
                if let Some(p) = self.plugins.list.iter_mut().find(|p| p.id == id) {
                    p.enabled = on;
                }
                self.call(String::new(), move |d| async move {
                    d.plugin_set_enabled(&id, on).await
                })
                .chain(Task::done(Message::Plugins(Msg::Load)))
            }
            Msg::Action(id, card, action) => self.call(String::new(), move |d| async move {
                d.plugin_action(&id, &card, &action).await
            }),
        }
    }

    /// Plugins de este PC (los de los teléfonos tienen `device`).
    pub(crate) fn local_plugins(&self) -> impl Iterator<Item = &PluginInfo> {
        self.plugins.list.iter().filter(|p| p.device.is_empty())
    }

    /// Tarjetas de los plugins del teléfono `peer`, para su página.
    pub(crate) fn phone_plugins<'a>(&'a self, c: Colors, peer: &str) -> Vec<Element<'a, Message>> {
        let prefix = format!("{peer}/");
        self.plugins
            .list
            .iter()
            .filter(|p| p.id.starts_with(&prefix))
            .flat_map(|p| {
                p.cards
                    .iter()
                    .map(move |card| self.plugin_card(c, &p.id, card))
            })
            .collect()
    }

    pub(crate) fn plugins_view(&self, c: Colors) -> Element<'_, Message> {
        let mut col =
            column![self.title(c, t("gui.nav.plugins"), t("gui.plugins.subtitle").into())]
                .spacing(14);
        if self.local_plugins().next().is_none() {
            col = col.push(text(t("gui.plugins.empty")).color(c.on_surface_variant));
        }
        for p in self.local_plugins() {
            let state = match (p.enabled, p.running) {
                (false, _) => t("gui.plugins.disabled").to_string(),
                (true, true) => t("gui.plugins.running").to_string(),
                (true, false) if !p.error.is_empty() => {
                    tf("gui.plugins.stopped", &[("error", &p.error)])
                }
                (true, false) => t("gui.plugins.starting").to_string(),
            };
            let id = p.id.clone();
            col = col.push(
                container(
                    row![
                        column![
                            text(p.name.clone()).size(18).font(BOLD),
                            text(if p.description.is_empty() {
                                state
                            } else {
                                format!("{} · {state}", p.description)
                            })
                            .size(13)
                            .color(c.on_surface_variant),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        toggler(p.enabled)
                            .on_toggle(move |on| Message::Plugins(Msg::Toggle(id.clone(), on)))
                            .size(26)
                            .style(style::toggler(c)),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding(Padding::from([4, 4])),
            );
            for card in &p.cards {
                col = col.push(self.plugin_card(c, &p.id, card));
            }
        }
        col.into()
    }

    fn plugin_card<'a>(&self, c: Colors, plugin: &str, card: &'a Card) -> Element<'a, Message> {
        let fg = if card.available {
            c.on_surface
        } else {
            c.on_surface_variant
        };
        let icon = match card.icon.as_str() {
            "battery" => Icon::Battery,
            "bluetooth" => Icon::Bluetooth,
            "phone" => Icon::Phone,
            "camera" => Icon::Camera,
            _ => Icon::Apps,
        };
        let mut header =
            column![text(card.title.as_str()).size(20).font(BOLD).color(fg)].spacing(2);
        if !card.subtitle.is_empty() {
            header = header.push(
                text(card.subtitle.as_str())
                    .size(13)
                    .color(c.on_surface_variant),
            );
        }
        let mut body = column![
            row![
                shape_icon(
                    icon,
                    Blob::Cookie9,
                    if card.available {
                        c.primary
                    } else {
                        c.secondary_container
                    },
                    if card.available {
                        c.on_primary
                    } else {
                        c.on_secondary_container
                    },
                    52.0,
                    0.0
                ),
                header.width(Length::Fill),
            ]
            .spacing(16)
            .align_y(Alignment::Center)
        ]
        .spacing(10);
        let mut buttons = row![].spacing(8);
        let mut has_buttons = false;
        for w in &card.widgets {
            match w {
                Widget::Value { label, text: value } => {
                    body = body.push(
                        row![
                            text(label.as_str())
                                .size(14)
                                .color(c.on_surface_variant)
                                .width(Length::FillPortion(2)),
                            text(value.as_str())
                                .size(14)
                                .font(SEMIBOLD)
                                .width(Length::FillPortion(3)),
                        ]
                        .spacing(12),
                    );
                }
                Widget::Gauge {
                    label,
                    percent,
                    text: extra,
                } => {
                    let value = if extra.is_empty() {
                        format!("{percent} %")
                    } else {
                        format!("{percent} % · {extra}")
                    };
                    let bar = iced::widget::progress_bar(0.0..=100.0, f32::from(*percent))
                        .girth(8)
                        .style(move |_: &Theme| iced::widget::progress_bar::Style {
                            background: c.container_highest.into(),
                            bar: c.primary.into(),
                            border: iced::Border {
                                radius: 4.0.into(),
                                ..Default::default()
                            },
                        });
                    body = body.push(
                        column![
                            row![
                                text(label.as_str())
                                    .size(14)
                                    .color(c.on_surface_variant)
                                    .width(Length::Fill),
                                text(value).size(14).font(SEMIBOLD),
                            ],
                            bar,
                        ]
                        .spacing(6),
                    );
                }
                Widget::Status {
                    label,
                    ok,
                    text: extra,
                } => {
                    let (icon, color) = if *ok {
                        (Icon::Check, c.primary)
                    } else {
                        (Icon::Close, c.error)
                    };
                    body = body.push(
                        row![
                            text(label.as_str())
                                .size(14)
                                .color(c.on_surface_variant)
                                .width(Length::FillPortion(2)),
                            row![icon.view(18.0, color), text(extra.as_str()).size(14)]
                                .spacing(6)
                                .align_y(Alignment::Center)
                                .width(Length::FillPortion(3)),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    );
                }
                Widget::Button { id, label } => {
                    has_buttons = true;
                    let msg = Message::Plugins(Msg::Action(
                        plugin.to_string(),
                        card.id.clone(),
                        id.clone(),
                    ));
                    buttons = buttons.push(
                        button(text(label.as_str()).size(13).font(SEMIBOLD))
                            .padding(Padding::from([8, 16]))
                            .style(style::button(c, ButtonKind::Tonal))
                            .on_press(msg),
                    );
                }
                Widget::Unknown => {}
            }
        }
        if has_buttons {
            body = body.push(buttons.wrap().vertical_spacing(6));
        }
        container(body)
            .padding(20)
            .width(Length::Fill)
            .style(style::card(c.container_high, c.on_surface, Shape::Wide))
            .into()
    }
}
