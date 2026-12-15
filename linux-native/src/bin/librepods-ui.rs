//! Presentation only. Bluetooth, configuration writes and audio live in the service.
use iced::{
    Element, Length, Subscription, Task,
    widget::{button, checkbox, column, container, row, scrollable, text, text_input},
};
use linux_native::{
    control::{self, Status},
    settings::{Kind, SETTINGS},
};
#[derive(Default)]
struct App {
    status: Option<Status>,
    connection_error: String,
    command_error: String,
    note: String,
    polling: bool,
    busy: bool,
    rename: String,
    adaptive: String,
    cycle: u8,
    diagnostics: bool,
}
#[derive(Debug, Clone)]
enum Message {
    Tick,
    Status(Result<Box<Status>, String>),
    Toggle,
    Set(&'static str, String),
    Refresh,
    Name(String),
    Rename,
    Adaptive(String),
    SetAdaptive,
    Cycle(u8, bool),
    SetCycle,
    Finished(Result<String, String>),
    Diagnostics(bool),
}
impl App {
    fn new() -> (Self, Task<Message>) {
        let mut app = Self::default();
        let task = app.poll();
        (app, task)
    }
    fn poll(&mut self) -> Task<Message> {
        if self.polling {
            return Task::none();
        }
        self.polling = true;
        Task::perform(
            async {
                control::client_status()
                    .await
                    .map(Box::new)
                    .map_err(|e| e.to_string())
            },
            Message::Status,
        )
    }
    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tick => return self.poll(),
            Message::Status(result) => {
                self.polling = false;
                match result {
                    Ok(s) => {
                        self.status = Some(*s);
                        self.connection_error.clear();
                    }
                    Err(e) => {
                        self.status = None;
                        self.connection_error = format!("Service unavailable: {e}");
                    }
                }
            }
            Message::Name(s) => self.rename = s,
            Message::Adaptive(s) => self.adaptive = s,
            Message::Cycle(bit, on) => {
                if on {
                    self.cycle |= bit
                } else {
                    self.cycle &= !bit
                }
            }
            Message::Diagnostics(on) => self.diagnostics = on,
            Message::Finished(result) => {
                self.busy = false;
                match result {
                    Ok(note) => {
                        self.note = note;
                        self.command_error.clear();
                    }
                    Err(e) => {
                        self.command_error = e;
                        self.note.clear();
                    }
                }
                return self.poll();
            }
            message => {
                if self.busy {
                    return Task::none();
                }
                self.busy = true;
                self.command_error.clear();
                self.note.clear();
                let enabled = self.status.as_ref().is_some_and(|s| s.enabled);
                let name = self.rename.clone();
                let adaptive = self.adaptive.clone();
                let cycle = [(1, "off"), (2, "anc"), (4, "transparency"), (8, "adaptive")]
                    .into_iter()
                    .filter(|(b, _)| self.cycle & b != 0)
                    .map(|(_, v)| v)
                    .collect::<Vec<_>>()
                    .join(",");
                return Task::perform(
                    async move {
                        let result = match message {
                            Message::Toggle => control::client_enable(!enabled).await,
                            Message::Set(setting, value) => {
                                control::client_setting(setting, &value).await
                            }
                            Message::SetAdaptive => {
                                control::client_setting("adaptive-strength", &adaptive).await
                            }
                            Message::SetCycle => {
                                control::client_setting("noise-cycle", &cycle).await
                            }
                            Message::Rename => control::client_rename(&name).await,
                            Message::Refresh => control::client_refresh().await,
                            _ => unreachable!(),
                        };
                        result.map(|_|"Request sent. Settings below show values reported by your AirPods; use Refresh if needed.".into()).map_err(|e|e.to_string())
                    },
                    Message::Finished,
                );
            }
        }
        Task::none()
    }
    fn view(&self) -> Element<'_, Message> {
        let accent = iced::Color::from_rgb8(255, 100, 0);
        let mut body = column![
            text("LIBREPODS").size(30).color(accent),
            text("AirPods controls and high-quality microphone").size(16)
        ]
        .spacing(16);
        if let Some(s) = &self.status {
            let headset = &s.headset;
            body = body.push(text(headset.information.get("name").unwrap_or(&s.device)).size(22));
            if s.connected {
                let mut batteries = row![].spacing(18);
                for (name, battery) in &headset.batteries {
                    batteries = batteries.push(text(format!(
                        "{}: {} · {}",
                        name,
                        battery
                            .percent
                            .map(|v| format!("{v}%"))
                            .unwrap_or_else(|| "unknown".into()),
                        battery.state
                    )));
                }
                body = body.push(batteries);
                if let Some(ears) = &headset.ears {
                    body = body.push(
                        text(format!("Primary: {}   Secondary: {}", ears[0], ears[1])).size(14),
                    );
                }
            }
            body=body.push(text(if !s.enabled {"Microphone disabled"}else{match s.state.as_str(){
                "recording"=>"Microphone in use", "ready"=>"Microphone ready — select it in your recording app",
                "audio-unavailable"=>"Microphone unavailable — headset controls remain connected",
                "fault"=>"Capture stopped — close the recording stream or disable and re-enable the microphone",
                _=>"Waiting for AirPods connection",
            }}));
            body = body.push(action(
                if s.enabled {
                    "Disable microphone"
                } else {
                    "Enable microphone"
                },
                (!self.busy).then_some(Message::Toggle),
            ));
            if !s.microphone_error.is_empty() {
                body = body.push(text(&s.microphone_error));
            }
            if !s.battery_provider_error.is_empty() {
                body = body.push(text(format!(
                    "Desktop battery integration: {}",
                    s.battery_provider_error
                )));
            }
            if !s.media_error.is_empty() {
                body = body.push(text(format!(
                    "Optional media integration: {}",
                    s.media_error
                )));
            }
            if !s.error.is_empty() {
                body = body.push(text(&s.error));
            }
            if s.connected {
                body = body.push(text("HEADSET SETTINGS").size(18).color(accent));
                for setting in SETTINGS
                    .iter()
                    .filter(|s| matches!(s.kind, Kind::Mode | Kind::Toggle))
                {
                    let options: &[(&str, &str)] = if matches!(setting.kind, Kind::Mode) {
                        &[
                            ("Off", "off"),
                            ("Noise Cancellation", "anc"),
                            ("Transparency", "transparency"),
                            ("Adaptive", "adaptive"),
                        ]
                    } else {
                        &[("On", "on"), ("Off", "off")]
                    };
                    let selected = headset.settings.get(setting.name);
                    let mut choices = row![].spacing(6);
                    for &(label, value) in options {
                        let selected = selected.is_some_and(|v| v == value);
                        let mut choice = button(text(label)).style(if selected {
                            button::primary
                        } else {
                            button::secondary
                        });
                        if !self.busy {
                            choice = choice.on_press(Message::Set(setting.name, value.into()));
                        }
                        choices = choices.push(choice);
                    }
                    let label = text(setting.label);
                    if matches!(setting.kind, Kind::Mode) {
                        body = body.push(label).push(choices);
                    } else {
                        body = body.push(row![label.width(Length::Fill), choices].spacing(16));
                    }
                    if selected.is_none() {
                        body = body.push(text("Not reported by headset").size(13));
                    }
                }
                body=body.push(text("Conversation Awareness enables the headset feature. Optional player-volume integration is configured in the service.").size(13));
                let reported = headset
                    .settings
                    .get("adaptive-strength")
                    .map(String::as_str)
                    .unwrap_or("not reported");
                body = body.push(text(format!(
                    "Adaptive filtering: {reported} (0 = more noise, 100 = more filtering)"
                )));
                body = body.push(
                    row![
                        text_input("0–100", &self.adaptive)
                            .on_input(Message::Adaptive)
                            .width(100),
                        action("Apply", (!self.busy).then_some(Message::SetAdaptive))
                    ]
                    .spacing(12),
                );
                body = body.push(text(format!(
                    "Stem cycle: {}",
                    headset
                        .settings
                        .get("noise-cycle")
                        .map(String::as_str)
                        .unwrap_or("not reported")
                )));
                let mut cycle = row![].spacing(12);
                for (bit, label) in [(1, "Off"), (2, "ANC"), (4, "Transparency"), (8, "Adaptive")] {
                    cycle = cycle.push(
                        checkbox(self.cycle & bit != 0)
                            .label(label)
                            .on_toggle(move |v| Message::Cycle(bit, v)),
                    );
                }
                body = body.push(cycle).push(action(
                    "Apply selected cycle",
                    (!self.busy).then_some(Message::SetCycle),
                ));
                body = body.push(
                    row![
                        text_input("New AirPods name", &self.rename).on_input(Message::Name),
                        action("Rename", (!self.busy).then_some(Message::Rename))
                    ]
                    .spacing(12),
                );
                body = body.push(action(
                    "Refresh headset status",
                    (!self.busy).then_some(Message::Refresh),
                ));
                for key in ["model", "firmware"] {
                    if let Some(value) = headset.information.get(key) {
                        body = body.push(text(format!("{key}: {value}")).size(13));
                    }
                }
            }
            body = body.push(
                checkbox(self.diagnostics)
                    .label("Show diagnostics")
                    .on_toggle(Message::Diagnostics),
            );
            if self.diagnostics {
                body=body.push(text(format!("{} · packets {} · decode errors {} · malformed {} · underruns {} · dropped samples {}",s.device,s.audio_packets,s.decode_errors,s.malformed_packets,s.underruns,s.dropped_samples)).size(13));
            }
        } else {
            body=body.push(text("Start the LibrePods user service for your paired AirPods. See the setup instructions included with the application."));
        }
        for error in [&self.connection_error, &self.command_error] {
            if !error.is_empty() {
                body = body.push(text(error).color(accent));
            }
        }
        if !self.note.is_empty() {
            body = body.push(text(&self.note).size(13));
        }
        body=body.push(text("Playback and device selection stay in your system audio settings. Closing this window keeps the service running.").size(13));
        scrollable(container(body).padding(24).width(Length::Fill)).into()
    }
}
fn action<'a>(label: &'a str, message: Option<Message>) -> Element<'a, Message> {
    let mut b = button(label).style(|theme, status| {
        let mut s = button::primary(theme, status);
        s.border.radius = 0.into();
        s
    });
    if let Some(m) = message {
        b = b.on_press(m);
    }
    b.into()
}
fn main() -> iced::Result {
    iced::application(App::new, App::update, App::view)
        .title("LibrePods")
        .subscription(|_| {
            Subscription::batch([
                iced::time::every(std::time::Duration::from_secs(1)).map(|_| Message::Tick)
            ])
        })
        .window(iced::window::Settings {
            size: iced::Size::new(680., 760.),
            min_size: Some(iced::Size::new(600., 400.)),
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: "org.librepods.Client".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
}
