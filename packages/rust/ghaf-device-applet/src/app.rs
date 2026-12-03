/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
use std::collections::{HashMap, HashSet};

use cosmic::app::Core;
use cosmic::applet::{menu_button, padded_control};
use cosmic::iced::advanced::text;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::platform_specific::shell::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::{Length, Limits, Subscription, window};
use cosmic::widget::{self, divider, icon, toggler};
use cosmic::{Application, Element, Task};

use crate::api::{self, Event};
use crate::config;
use crate::devices::{self, DeviceId, Entry};
use crate::killswitch;

const ICON: &str = "ghaf-device-applet-symbolic";
const ICON_ATTENTION: &str = "ghaf-device-applet-alert-symbolic";
const PRIVACY_ICON: &str = "security-high-symbolic";
const POPUP_MAX_HEIGHT: f32 = 600.0;
/// Just wide enough for "Privacy mode" with its icon and toggle; the passthrough
/// column takes the rest, where device names are long.
const PRIVACY_COLUMN_WIDTH: f32 = 242.0;
const POPUP_WIDTH: f32 = 581.0;
/// Heights of a device row and of a VM choice on the COSMIC default theme, both
/// measured on the device; text metrics alone undercount the row.
const ONE_LINE_ROW: f32 = 54.0;
const OPTION_ROW: f32 = 25.0;
const ICON_SIZE: u16 = 24;
const LOCK_SIZE: u16 = 12;
const ICON_SPACING: u16 = 12;
const POPUP_PADDING: u16 = 10;
/// Vertical padding of a VM choice, and an indent that centres its radio under
/// the row icon, measured on the device.
const OPTION_PADDING: [u16; 2] = [4, 29];
/// Radio circle diameter, matched to the caption line.
const RADIO_SIZE: f32 = 14.0;
/// Alpha of a device's caption and lock icon relative to its name.
const SECONDARY_ALPHA: f32 = 0.7;
const NOTIFICATION_TIMEOUT_MS: u32 = 10_000;

pub fn run(port: u32) -> cosmic::iced::Result {
    cosmic::applet::run::<DeviceApplet>(port)
}

#[derive(Debug, Clone, PartialEq)]
enum Busy {
    Blocking,
    Unblocking,
    Moving(String),
}

#[derive(Debug, Clone)]
pub enum Message {
    TogglePopup,
    /// Open the popup if it is closed; sent when the new-device notification is clicked.
    OpenPopup,
    PopupClosed(window::Id),
    /// Device list read at the given generation.
    Loaded(u64, Result<Vec<Entry>, String>),
    /// Open or close a device's VM choices.
    Expand(DeviceId),
    Toggle(DeviceId, bool),
    Select(DeviceId, String),
    /// Block (`true`) or unblock (`false`) every privacy device.
    BlockAll(bool),
    /// A command for these devices finished; `Err` carries its message.
    Applied(Vec<DeviceId>, Result<(), String>),
    Event(Event),
}

pub struct DeviceApplet {
    core: Core,
    port: u32,
    popup: Option<window::Id>,
    entries: Vec<Entry>,
    /// Devices the host asked the user to assign to a VM, listed under New
    /// devices until the popup that shows them closes.
    pending: HashSet<DeviceId>,
    /// Devices left detached with no VM chosen; attaching needs a VM choice.
    unassigned: HashSet<DeviceId>,
    /// Devices plugged in whose attach or VM prompt has not arrived yet.
    connected: HashSet<DeviceId>,
    expanded: Option<DeviceId>,
    busy: HashMap<DeviceId, Busy>,
    /// Bumped by every command and read, so only the latest read is applied.
    generation: u64,
    loaded: bool,
    load_error: Option<String>,
    command_error: Option<String>,
}

impl Application for DeviceApplet {
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = u32;
    type Message = Message;
    const APP_ID: &'static str = config::APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, port: Self::Flags) -> (Self, Task<cosmic::Action<Message>>) {
        let app = Self {
            core,
            port,
            popup: None,
            entries: Vec::new(),
            pending: HashSet::new(),
            unassigned: HashSet::new(),
            connected: HashSet::new(),
            expanded: None,
            busy: HashMap::new(),
            generation: 0,
            loaded: false,
            load_error: None,
            command_error: None,
        };
        let task = Task::perform(devices::list_retry(port), |r| {
            cosmic::Action::App(Message::Loaded(0, r))
        });
        (app, task)
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn view(&self) -> Element<'_, Message> {
        let icon = if self.pending.is_empty() {
            ICON
        } else {
            ICON_ATTENTION
        };
        self.core
            .applet
            .icon_button(icon)
            .on_press_down(Message::TogglePopup)
            .into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if self.popup != Some(id) {
            return widget::text("").into();
        }
        let spacing = cosmic::theme::spacing();
        let separator = || {
            padded_control(divider::horizontal::default())
                .padding([spacing.space_xxs, spacing.space_s])
        };

        let mut content = widget::column::with_capacity(3);
        for e in self.load_error.iter().chain(&self.command_error) {
            content = content.push(padded_control(widget::text::body(e.as_str())));
        }

        let (privacy, other): (Vec<&Entry>, Vec<&Entry>) =
            self.entries.iter().partition(|e| e.category.is_some());
        let (pending, rest): (Vec<&Entry>, Vec<&Entry>) = other
            .into_iter()
            .partition(|e| self.pending.contains(&e.id));
        let list_height = list_max_height();

        let mut left = widget::column::with_capacity(3);
        if privacy.is_empty() {
            left = left.push(padded_control(widget::text::body("No privacy devices")));
        } else {
            let all_blocked = privacy.iter().all(|e| !self.enabled(e));
            let privacy_mode = widget::row::with_capacity(3)
                .push(row_icon(PRIVACY_ICON))
                .push(
                    widget::text::body("Privacy mode")
                        .class(cosmic::theme::Text::Custom(name_text))
                        .width(Length::Fill),
                )
                .push(
                    toggler(all_blocked)
                        .on_toggle_maybe(self.busy.is_empty().then_some(Message::BlockAll)),
                )
                .spacing(ICON_SPACING)
                .align_y(Vertical::Center);
            let list = widget::column::with_capacity(privacy.len())
                .extend(privacy.iter().map(|e| self.device_row(e, self.is_open(e))));
            left = left
                .push(padded_control(privacy_mode))
                .push(separator())
                .push(widget::container(widget::scrollable(list)).max_height(list_height));
        }

        let passthrough = widget::row::with_capacity(2)
            .push(row_icon("drive-harddisk-usb-symbolic"))
            .push(
                widget::text::body("Device passthrough")
                    .class(cosmic::theme::Text::Custom(name_text))
                    .width(Length::Fill),
            )
            .spacing(ICON_SPACING)
            .align_y(Vertical::Center);
        let mut right = widget::column::with_capacity(3)
            .push(padded_control(passthrough))
            .push(separator());
        if pending.is_empty() && rest.is_empty() {
            right = right.push(padded_control(widget::text::body("No passthrough devices")));
        } else {
            let mut list = widget::column::with_capacity(pending.len() + rest.len() + 2);
            if !pending.is_empty() {
                list = list
                    .push(padded_control(widget::text::caption_heading("New devices")))
                    .extend(pending.iter().map(|e| self.device_row(e, self.is_open(e))));
                if !rest.is_empty() {
                    list = list.push(separator());
                }
            }
            let list = list.extend(rest.iter().map(|e| self.device_row(e, self.is_open(e))));
            right = right.push(widget::container(widget::scrollable(list)).max_height(list_height));
        }

        content = content.push(
            widget::row::with_capacity(3)
                .push(left.width(Length::Fixed(PRIVACY_COLUMN_WIDTH)))
                .push(divider::vertical::default())
                .push(right.width(Length::Fill))
                .height(Length::Shrink),
        );

        self.core
            .applet
            .popup_container(content.padding([POPUP_PADDING, 0]))
            // popup_container caps its autosize at one 360 px column.
            .limits(
                Limits::NONE
                    .min_height(1.0)
                    .min_width(POPUP_WIDTH)
                    .max_width(POPUP_WIDTH)
                    .max_height(POPUP_MAX_HEIGHT),
            )
            .into()
    }

    fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        match message {
            Message::OpenPopup => {
                if self.popup.is_none() {
                    return self.update(Message::TogglePopup);
                }
            }
            Message::TogglePopup => {
                if let Some(p) = self.popup.take() {
                    self.leave_new_devices();
                    return destroy_popup(p);
                }
                let new_id = window::Id::unique();
                self.popup = Some(new_id);
                let mut popup_settings = self.core.applet.get_popup_settings(
                    self.core.main_window_id().unwrap(),
                    new_id,
                    None,
                    None,
                    None,
                );
                popup_settings.positioner.size_limits = Limits::NONE
                    .min_width(POPUP_WIDTH)
                    .max_width(POPUP_WIDTH)
                    .max_height(POPUP_MAX_HEIGHT);
                self.load_error = None;
                self.command_error = None;
                self.expanded = None;
                // Notifications keep the list current, but may have been
                // missed while the listener was reconnecting.
                return Task::batch([get_popup(popup_settings), self.refresh()]);
            }
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                    self.leave_new_devices();
                }
            }
            Message::Loaded(generation, result) => {
                // The startup read is generation 0 and must survive early bumps.
                if generation != self.generation && !(generation == 0 && !self.loaded) {
                    return Task::none();
                }
                match result {
                    Ok(entries) => {
                        let detached =
                            |id: &DeviceId| entries.iter().any(|e| &e.id == id && e.vm.is_none());
                        self.pending.retain(detached);
                        self.unassigned.retain(detached);
                        self.entries = entries;
                        self.loaded = true;
                        self.load_error = None;
                    }
                    Err(e) => {
                        tracing::error!("{e}");
                        self.load_error = Some(e);
                    }
                }
            }
            Message::Expand(id) => {
                self.expanded = (self.expanded.as_ref() != Some(&id)).then_some(id);
            }
            Message::Toggle(id, enabled) => {
                if self.busy.contains_key(&id) {
                    return Task::none();
                }
                tracing::info!("{id:?} {}", if enabled { "unblocked" } else { "blocked" });
                let busy = if enabled {
                    Busy::Unblocking
                } else {
                    Busy::Blocking
                };
                let port = self.port;
                let command = {
                    let id = id.clone();
                    async move {
                        if enabled {
                            devices::attach(port, id, None).await
                        } else {
                            devices::detach(port, id).await
                        }
                    }
                };
                return self.run(vec![(id, busy)], command);
            }
            Message::Select(id, vm) => {
                if self.busy.contains_key(&id) {
                    return Task::none();
                }
                tracing::info!("Passing {id:?} to {vm}");
                self.expanded = None;
                let command = devices::attach(self.port, id.clone(), Some(vm.clone()));
                return self.run(vec![(id, Busy::Moving(vm))], command);
            }
            Message::BlockAll(block) => {
                tracing::info!(
                    "All privacy devices {}",
                    if block { "blocked" } else { "unblocked" }
                );
                let busy = if block {
                    Busy::Blocking
                } else {
                    Busy::Unblocking
                };
                let ids = self
                    .entries
                    .iter()
                    .filter(|e| e.category.is_some())
                    .map(|e| (e.id.clone(), busy.clone()))
                    .collect();
                return self.run(ids, killswitch::set_all(self.port, !block));
            }
            Message::Applied(ids, result) => {
                match result {
                    Ok(()) => {
                        for id in &ids {
                            self.pending.remove(id);
                            self.unassigned.remove(id);
                        }
                    }
                    Err(e) => {
                        tracing::error!("Device error: {e}");
                        self.command_error = Some(format!("Device error: {e}"));
                    }
                }
                for id in &ids {
                    self.busy.remove(id);
                }
                // Read the real state back, so a row never shows a state the
                // device did not reach.
                return self.refresh();
            }
            Message::Event(event) => {
                tracing::debug!("Device manager event: {event:?}");
                if let Some((id, name)) = devices::pending_device(&event) {
                    self.connected.remove(&id);
                    if self.pending.insert(id) {
                        return Task::batch([notify_new_device(name, None), self.refresh()]);
                    }
                    return self.refresh();
                }
                if let Some((id, name)) = devices::event_device(&event) {
                    match event.event.as_str() {
                        "usb_connected" => {
                            self.connected.insert(id);
                        }
                        "usb_disconnected" => {
                            self.connected.remove(&id);
                        }
                        "usb_attached" if self.connected.remove(&id) => {
                            return Task::batch([
                                notify_new_device(name, event.vm),
                                self.refresh(),
                            ]);
                        }
                        _ => {}
                    }
                }
                if devices::is_change(&event.event) {
                    return self.refresh();
                }
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run_with(self.port, api::events).map(Message::Event)
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

impl DeviceApplet {
    /// New devices are offered once; unchosen ones stay detached in the list.
    fn leave_new_devices(&mut self) {
        self.unassigned.extend(self.pending.drain());
        self.expanded = None;
    }

    fn refresh(&mut self) -> Task<cosmic::Action<Message>> {
        self.generation += 1;
        let generation = self.generation;
        Task::perform(devices::list(self.port), move |r| {
            cosmic::Action::App(Message::Loaded(generation, r))
        })
    }

    /// Mark `ids` busy, run `command`, and report it as `Applied`.
    fn run(
        &mut self,
        ids: Vec<(DeviceId, Busy)>,
        command: impl Future<Output = Result<(), String>> + Send + 'static,
    ) -> Task<cosmic::Action<Message>> {
        self.generation += 1;
        self.command_error = None;
        let done: Vec<DeviceId> = ids.iter().map(|(id, _)| id.clone()).collect();
        self.busy.extend(ids);
        Task::future(async move { cosmic::Action::App(Message::Applied(done, command.await)) })
    }

    fn is_open(&self, entry: &Entry) -> bool {
        self.expanded.as_ref() == Some(&entry.id)
    }

    /// Toggle position: the requested state while a command runs.
    fn enabled(&self, entry: &Entry) -> bool {
        match self.busy.get(&entry.id) {
            Some(Busy::Blocking) => false,
            Some(Busy::Unblocking | Busy::Moving(_)) => true,
            None => entry.vm.is_some(),
        }
    }

    fn caption(&self, entry: &Entry) -> String {
        match self.busy.get(&entry.id) {
            Some(Busy::Blocking) => "Blocking…".into(),
            Some(Busy::Unblocking) => "Unblocking…".into(),
            Some(Busy::Moving(vm)) => format!("Moving to {vm}…"),
            None if self.pending.contains(&entry.id) => "Choose a VM".into(),
            None => entry.vm.clone().unwrap_or_else(|| "Blocked".into()),
        }
    }

    /// Icon, one-line name and caption, toggle; when `open`, the VMs it can move to.
    fn device_row(&self, entry: &Entry, open: bool) -> Element<'static, Message> {
        let spacing = cosmic::theme::spacing();
        let busy = self.busy.contains_key(&entry.id);
        let pending = self.pending.contains(&entry.id);
        let unassigned = self.unassigned.contains(&entry.id);
        let expandable = (entry.allowed_vms.len() > 1 || unassigned) && !busy;
        let open = open || pending;

        let caption = self.caption(entry);
        let caption: Element<'static, Message> = if entry.allowed_vms.len() == 1
            && !busy
            && !pending
            && entry.vm.as_deref() == Some(caption.as_str())
        {
            widget::row::with_capacity(2)
                .push(
                    icon::from_name("changes-prevent-symbolic")
                        .size(LOCK_SIZE)
                        .icon()
                        // Symbolic SVGs are tinted with the colour's RGB only, so dim with opacity.
                        .opacity(SECONDARY_ALPHA),
                )
                .push(secondary_caption(caption))
                .spacing(spacing.space_xxs)
                .align_y(Vertical::Center)
                .into()
        } else {
            secondary_caption(caption).into()
        };
        let text = widget::column::with_capacity(2)
            .push(
                widget::text::body(entry.name.clone())
                    .wrapping(text::Wrapping::None)
                    .ellipsize(text::Ellipsize::End(text::EllipsizeHeightLimit::Lines(1)))
                    .width(Length::Fill),
            )
            .push(caption)
            .width(Length::Fill);
        let head = menu_button(
            widget::row::with_capacity(2)
                .push(row_icon(entry.icon))
                .push(text)
                .spacing(ICON_SPACING)
                .align_y(Vertical::Center),
        )
        .width(Length::Fill)
        .on_press_maybe((expandable && !pending).then(|| Message::Expand(entry.id.clone())));
        // Full name on hover. The tooltip wraps the whole button: libcosmic's button
        // offsets overlays of its content by its own position a second time.
        let head = widget::tooltip(
            head,
            widget::text::body(entry.name.clone()),
            widget::tooltip::Position::Bottom,
        );

        let id = entry.id.clone();
        let mut row = widget::row::with_capacity(2).push(head);
        if !pending {
            let toggle = toggler(self.enabled(entry)).on_toggle_maybe(
                (!busy && !unassigned).then_some(move |on| Message::Toggle(id.clone(), on)),
            );
            let toggle: Element<'static, Message> = if unassigned {
                widget::tooltip(
                    toggle,
                    widget::text::body("Choose a VM for this device first"),
                    widget::tooltip::Position::Bottom,
                )
                .into()
            } else {
                toggle.into()
            };
            row = row.push(widget::container(toggle).padding([0, spacing.space_m, 0, 0]));
        }
        let row = row.align_y(Vertical::Center);

        let mut column = widget::column::with_capacity(1 + entry.allowed_vms.len()).push(row);
        if open && !busy && (expandable || pending) {
            let current = entry
                .vm
                .as_ref()
                .and_then(|vm| entry.allowed_vms.iter().position(|o| o == vm));
            for (i, vm) in entry.allowed_vms.iter().enumerate() {
                let (id, vm_owned) = (entry.id.clone(), vm.clone());
                let select = Message::Select(id.clone(), vm_owned.clone());
                column = column.push(
                    menu_button(
                        widget::radio(secondary_caption(vm.clone()), i, current, move |_| {
                            Message::Select(id.clone(), vm_owned.clone())
                        })
                        .size(RADIO_SIZE),
                    )
                    .padding(OPTION_PADDING)
                    .on_press(select),
                );
            }
        }
        column.into()
    }
}

/// Five rows plus one open list of three VM choices.
fn list_max_height() -> f32 {
    5.0 * ONE_LINE_ROW + 3.0 * OPTION_ROW
}

/// Text colour of an applet menu button, so plain rows match the device names.
fn name_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    theme.cosmic().background(theme.transparent).on.into()
}

fn secondary_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    name_color(theme).scale_alpha(SECONDARY_ALPHA)
}

fn name_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    cosmic::iced::widget::text::Style {
        color: Some(name_color(theme)),
        ..Default::default()
    }
}

fn secondary_caption(caption: String) -> widget::Text<'static, cosmic::Theme> {
    widget::text::caption(caption).class(cosmic::theme::Text::Custom(|theme| {
        cosmic::iced::widget::text::Style {
            color: Some(secondary_color(theme)),
            ..Default::default()
        }
    }))
}

fn row_icon(name: &'static str) -> Element<'static, Message> {
    widget::container(icon::from_name(name).size(ICON_SIZE))
        .width(Length::Fixed(f32::from(ICON_SIZE)))
        .height(Length::Fixed(f32::from(ICON_SIZE)))
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .into()
}

/// `vm` is where the device manager attached it; `None` when it waits for a choice.
fn notify_new_device(name: String, vm: Option<String>) -> Task<cosmic::Action<Message>> {
    let body = vm.map_or_else(
        || "Open the Ghaf devices applet to configure passthrough for this device".into(),
        |vm| format!("Attached to {vm}"),
    );
    Task::future(async move {
        let clicked = tokio::task::spawn_blocking(move || {
            let handle = notify_rust::Notification::new()
                .appname("Ghaf devices")
                .summary(&format!("New USB device: {name}"))
                .body(&body)
                .icon(ICON)
                .action("default", "Open")
                .timeout(notify_rust::Timeout::Milliseconds(NOTIFICATION_TIMEOUT_MS))
                .show()?;
            let mut clicked = false;
            // Blocks until the notification is clicked, dismissed or times out.
            handle.wait_for_action(|action| clicked = action == "default");
            Ok::<_, notify_rust::error::Error>(clicked)
        })
        .await;
        match clicked {
            Ok(Ok(true)) => cosmic::Action::App(Message::OpenPopup),
            Ok(Err(e)) => {
                tracing::warn!("Failed to show notification: {e}");
                cosmic::Action::None
            }
            Err(e) => {
                tracing::warn!("Notification thread failed: {e}");
                cosmic::Action::None
            }
            Ok(Ok(false)) => cosmic::Action::None,
        }
    })
}
