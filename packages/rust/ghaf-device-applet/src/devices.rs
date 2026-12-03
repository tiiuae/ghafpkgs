/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
//! Every passed-through device the user may block or move between VMs.
use std::time::Duration;

use cosmic::iced::futures::future::join_all;
use serde_json::{Value, json};

use crate::api::{self, Event, PciDevice, UsbDevice};
use crate::killswitch::Device;

pub const GUI_VM: &str = "gui-vm";

const UNKNOWN_DEVICE: &str = "<unknown device>";
const WIRED_ICON: &str = "network-wired-symbolic";
const NOTIFICATION_NAME_LEN: usize = 20;
const LIST_ATTEMPTS: u32 = 5;
const LIST_RETRY_DELAY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DeviceId {
    Usb(String),
    Pci(String),
}

impl DeviceId {
    fn bus(&self) -> &'static str {
        match self {
            Self::Usb(_) => "usb",
            Self::Pci(_) => "pci",
        }
    }

    fn selector(&self) -> (&'static str, &str) {
        match self {
            Self::Usb(node) => ("device_node", node),
            Self::Pci(address) => ("address", address),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: DeviceId,
    pub name: String,
    pub category: Option<Device>,
    pub icon: &'static str,
    /// VM the device is attached to; `None` when blocked.
    pub vm: Option<String>,
    pub allowed_vms: Vec<String>,
}

/// Missing or all-digit names fall back to the vendor, then to
/// `<unknown device>`; underscores become spaces.
fn display_name(name: Option<&str>, vendor: Option<&str>) -> String {
    let usable = |n: &&str| !n.is_empty() && !n.chars().all(|c| c.is_ascii_digit());
    name.filter(usable)
        .or(vendor.filter(usable))
        .map_or_else(|| UNKNOWN_DEVICE.into(), |n| n.replace('_', " "))
}

/// (class, subclass, protocol) of each interface; malformed ones are skipped.
fn usb_interfaces(text: &str) -> Vec<(u8, u8, u8)> {
    text.split(':')
        .filter_map(|i| {
            let byte = |at: usize| u8::from_str_radix(i.get(at..at + 2)?, 16).ok();
            Some((byte(0)?, byte(2)?, byte(4)?))
        })
        .collect()
}

fn usb_icon(interfaces: &str) -> &'static str {
    let ifaces = usb_interfaces(interfaces);
    let has = |m: fn(&(u8, u8, u8)) -> bool| ifaces.iter().any(m);
    if has(|i| i.0 == 0x03 && i.2 == 1) {
        "input-keyboard-symbolic"
    } else if has(|i| i.0 == 0x03 && i.2 == 2) {
        "input-mouse-symbolic"
    } else if has(|i| i.0 == 0x08) {
        "drive-removable-media-symbolic"
    } else if has(|i| i.0 == 0x0b) {
        "auth-smartcard-symbolic"
    } else if has(|i| i.0 == 0x0e) {
        "camera-web-symbolic"
    } else if has(|i| i.0 == 0x01) {
        "audio-card-symbolic"
    } else {
        "drive-harddisk-usb-symbolic"
    }
}

fn pci_icon(class: Option<u32>, subclass: Option<u32>) -> &'static str {
    match (class, subclass) {
        (Some(0x02), Some(0x00)) => WIRED_ICON,
        (Some(0x02), _) => "network-wireless-symbolic",
        (Some(0x04), _) => "audio-card-symbolic",
        _ => "computer-symbolic",
    }
}

/// Allowed VMs without the "None" choice, which the toggle replaces.
fn choices(allowed: Option<Vec<String>>) -> Vec<String> {
    allowed
        .unwrap_or_default()
        .into_iter()
        .filter(|vm| !vm.eq_ignore_ascii_case("none"))
        .collect()
}

pub fn build(
    usb: Vec<UsbDevice>,
    pci: Vec<PciDevice>,
    tagged: &[(Device, Vec<DeviceId>)],
) -> Vec<Entry> {
    let category = |id: &DeviceId| {
        tagged
            .iter()
            .find(|(_, ids)| ids.contains(id))
            .map(|(device, _)| *device)
    };

    let usb = usb.into_iter().filter_map(|d| {
        Some(Entry {
            id: DeviceId::Usb(d.device_node?),
            name: display_name(d.product_name.as_deref(), d.vendor_name.as_deref()),
            category: None,
            icon: usb_icon(d.interfaces.as_deref().unwrap_or_default()),
            vm: d.vm,
            allowed_vms: choices(d.allowed_vms),
        })
    });
    // GPU and display devices are passed to gui-vm, which runs this applet.
    let pci = pci
        .into_iter()
        .filter(|d| !d.allowed_vms.iter().flatten().any(|vm| vm == GUI_VM))
        .filter_map(|d| {
            Some(Entry {
                id: DeviceId::Pci(d.address?),
                name: display_name(d.device_name.as_deref(), d.vendor_name.as_deref()),
                category: None,
                icon: pci_icon(d.pci_class, d.pci_subclass),
                vm: d.vm,
                allowed_vms: choices(d.allowed_vms),
            })
        });

    let mut entries: Vec<Entry> = Vec::new();
    for mut entry in usb.chain(pci).filter(|e| !e.allowed_vms.is_empty()) {
        entry.category = category(&entry.id);
        // The net tag also covers built-in Ethernet, which must not be called Wi-Fi.
        match entry.category {
            Some(Device::WiFi) if entry.icon == WIRED_ICON => entry.name = "Ethernet".into(),
            Some(device) => {
                entry.icon = device.icon();
                entry.name = device.label().into();
            }
            None => {}
        }
        let base = entry.name.clone();
        let mut n = 1;
        while entries.iter().any(|e| e.name == entry.name) {
            entry.name = format!("{base}({n})");
            n += 1;
        }
        entries.push(entry);
    }
    entries.sort_by_key(|e| {
        let rank = e.category.map_or(Device::ALL.len(), |d| {
            Device::ALL.iter().position(|&a| a == d).unwrap_or(0)
        });
        (rank, e.name.to_lowercase())
    });
    entries
}

async fn tagged_ids(port: u32, device: Device) -> Result<(Device, Vec<DeviceId>), String> {
    let resp = api::call(
        port,
        json!({"action": format!("{}_list", device.bus()), "tag": device.tag()}),
    )
    .await?;
    let usb = resp.usb_devices.unwrap_or_default().into_iter();
    let pci = resp.pci_devices.unwrap_or_default().into_iter();
    let ids = usb
        .filter_map(|d| d.device_node.map(DeviceId::Usb))
        .chain(pci.filter_map(|d| d.address.map(DeviceId::Pci)))
        .collect();
    Ok((device, ids))
}

pub async fn list(port: u32) -> Result<Vec<Entry>, String> {
    let usb = api::call(port, json!({"action": "usb_list"}));
    let pci = api::call(port, json!({"action": "pci_list"}));
    let tags = join_all(Device::ALL.map(|d| tagged_ids(port, d)));
    let (usb, pci, tags) = tokio::join!(usb, pci, tags);
    let fail = |e| format!("Device fetch failed: {e}");
    let tagged = tags
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(fail)?;
    Ok(build(
        usb.map_err(fail)?.usb_devices.unwrap_or_default(),
        pci.map_err(fail)?.pci_devices.unwrap_or_default(),
        &tagged,
    ))
}

/// `list`, retried while the device manager may still be starting.
pub async fn list_retry(port: u32) -> Result<Vec<Entry>, String> {
    let mut attempt = 1;
    loop {
        match list(port).await {
            Err(e) if attempt < LIST_ATTEMPTS => {
                tracing::error!("{e}, trying again ({attempt})");
                attempt += 1;
                tokio::time::sleep(LIST_RETRY_DELAY).await;
            }
            result => return result,
        }
    }
}

fn attach_msg(id: &DeviceId, vm: Option<&str>) -> Value {
    let (key, value) = id.selector();
    let mut msg = json!({"action": format!("{}_attach", id.bus()), key: value});
    if let Some(vm) = vm {
        msg["vm"] = vm.into();
    }
    msg
}

fn detach_msg(id: &DeviceId) -> Value {
    let (key, value) = id.selector();
    json!({"action": format!("{}_detach", id.bus()), key: value})
}

/// Attach to `vm`, or, without one, to the VM the device manager last used.
pub async fn attach(port: u32, id: DeviceId, vm: Option<String>) -> Result<(), String> {
    api::call(port, attach_msg(&id, vm.as_deref()))
        .await
        .map(|_| ())
}

pub async fn detach(port: u32, id: DeviceId) -> Result<(), String> {
    api::call(port, detach_msg(&id)).await.map(|_| ())
}

/// The USB device an event is about, with a short name for a notification.
pub fn event_device(ev: &Event) -> Option<(DeviceId, String)> {
    let dev = ev.usb_device.as_ref()?;
    let full = display_name(dev.product_name.as_deref(), dev.vendor_name.as_deref());
    let mut name: String = full.chars().take(NOTIFICATION_NAME_LEN).collect();
    if full.chars().count() > NOTIFICATION_NAME_LEN {
        name.truncate(name.trim_end().len());
        name.push('…');
    }
    Some((DeviceId::Usb(dev.device_node.clone()?), name))
}

/// For a `usb_select_vm` event with VMs to choose from, the device and a
/// short name for the notification.
pub fn pending_device(ev: &Event) -> Option<(DeviceId, String)> {
    if ev.event != "usb_select_vm" || ev.allowed_vms.as_ref().is_none_or(Vec::is_empty) {
        return None;
    }
    event_device(ev)
}

pub fn is_change(event: &str) -> bool {
    matches!(
        event,
        "usb_attached"
            | "usb_detached"
            | "usb_connected"
            | "usb_disconnected"
            | "pci_attached"
            | "pci_detached"
            | "pci_connected"
            | "pci_disconnected"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb(node: &str, name: &str, ifaces: &str, vm: Option<&str>, allowed: &[&str]) -> UsbDevice {
        UsbDevice {
            device_node: Some(node.into()),
            product_name: Some(name.into()),
            interfaces: Some(ifaces.into()),
            vm: vm.map(Into::into),
            allowed_vms: Some(allowed.iter().map(|s| (*s).to_string()).collect()),
            ..Default::default()
        }
    }

    fn pci(addr: &str, name: &str, class: u32, vm: Option<&str>, allowed: &[&str]) -> PciDevice {
        PciDevice {
            address: Some(addr.into()),
            device_name: Some(name.into()),
            pci_class: Some(class),
            vm: vm.map(Into::into),
            allowed_vms: Some(allowed.iter().map(|s| (*s).to_string()).collect()),
            ..Default::default()
        }
    }

    #[test]
    fn display_names() {
        assert_eq!(display_name(None, None), "<unknown device>");
        assert_eq!(display_name(Some("1234"), None), "<unknown device>");
        assert_eq!(display_name(Some("1234"), Some("Logitech")), "Logitech");
        assert_eq!(
            display_name(Some("Ultra_Fit"), Some("SanDisk")),
            "Ultra Fit"
        );
    }

    #[test]
    fn usb_interfaces_parse() {
        assert_eq!(usb_interfaces(":030101:030102:"), [(3, 1, 1), (3, 1, 2)]);
        assert_eq!(usb_interfaces(":0e0100:zz:"), [(0x0e, 1, 0)]);
        assert!(usb_interfaces("").is_empty());
    }

    #[test]
    fn icons_by_category_class_and_fallback() {
        assert_eq!(usb_icon(":030101:030102:"), "input-keyboard-symbolic");
        assert_eq!(usb_icon(":030102:"), "input-mouse-symbolic");
        assert_eq!(usb_icon(":080650:"), "drive-removable-media-symbolic");
        assert_eq!(usb_icon(":0b0000:"), "auth-smartcard-symbolic");
        assert_eq!(usb_icon(":0e0100:0e0200:"), "camera-web-symbolic");
        assert_eq!(usb_icon(":010100:"), "audio-card-symbolic");
        assert_eq!(usb_icon(":ff0000:"), "drive-harddisk-usb-symbolic");
        assert_eq!(pci_icon(Some(2), Some(0)), "network-wired-symbolic");
        assert_eq!(pci_icon(Some(2), Some(0x80)), "network-wireless-symbolic");
        assert_eq!(pci_icon(Some(4), Some(3)), "audio-card-symbolic");
        assert_eq!(pci_icon(None, None), "computer-symbolic");

        let cam = DeviceId::Usb("/cam".into());
        let entries = build(
            vec![usb(
                "/cam",
                "Integrated_RGB_Camera",
                ":0e0100:",
                Some("chrome-vm"),
                &["chrome-vm"],
            )],
            vec![],
            &[(Device::Camera, vec![cam])],
        );
        assert_eq!(entries[0].icon, Device::Camera.icon());
        assert_eq!(entries[0].category, Some(Device::Camera));
    }

    #[test]
    fn build_filters_gui_vm_pci_and_unassignable_devices() {
        let entries = build(
            vec![
                usb("/kbd", "Keyboard", ":030101:", Some("gui-vm"), &["gui-vm"]),
                usb("/none", "NoVms", ":080650:", None, &[]),
                usb("/onlynone", "OnlyNone", ":080650:", None, &["None"]),
            ],
            vec![
                pci("0000:00:02.0", "Iris Xe", 3, Some("gui-vm"), &["gui-vm"]),
                pci("0000:01:00.0", "dGPU", 3, None, &["gui-vm", "app-vm"]),
                pci(
                    "0000:00:14.3",
                    "Wi-Fi 6E AX211",
                    2,
                    Some("net-vm"),
                    &["net-vm"],
                ),
            ],
            &[],
        );
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Keyboard", "Wi-Fi 6E AX211"]);
    }

    #[test]
    fn build_removes_none_and_orders_privacy_first() {
        let mic = DeviceId::Pci("0000:00:1f.3".into());
        let wifi = DeviceId::Pci("0000:00:14.3".into());
        let entries = build(
            vec![usb(
                "/stick",
                "aaa_stick",
                ":080650:",
                None,
                &["chrome-vm", "none", "business-vm"],
            )],
            vec![
                pci("0000:00:14.3", "Wi-Fi", 2, None, &["net-vm"]),
                pci(
                    "0000:00:1f.3",
                    "HD Audio",
                    4,
                    Some("audio-vm"),
                    &["audio-vm", "None"],
                ),
                pci("0000:00:1f.6", "Ethernet", 2, Some("net-vm"), &["net-vm"]),
            ],
            &[(Device::Microphone, vec![mic]), (Device::WiFi, vec![wifi])],
        );
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Microphone", "Wi-Fi", "aaa stick", "Ethernet"]);
        assert_eq!(entries[0].allowed_vms, ["audio-vm"]);
        assert_eq!(entries[2].allowed_vms, ["chrome-vm", "business-vm"]);
        assert_eq!(entries[1].vm, None);
    }

    #[test]
    fn build_names_privacy_devices_by_category() {
        let a: &[&str] = &["chrome-vm"];
        let ids = vec![DeviceId::Usb("/a".into()), DeviceId::Usb("/b".into())];
        let entries = build(
            vec![
                usb("/a", "Cam One", ":0e0100:", None, a),
                usb("/b", "Cam Two", ":0e0100:", None, a),
            ],
            vec![],
            &[(Device::Camera, ids)],
        );
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Camera", "Camera(1)"]);
    }

    #[test]
    fn build_names_tagged_ethernet_by_type() {
        let a: &[&str] = &["net-vm"];
        let mut eth = pci("0000:00:1f.6", "I219-LM", 2, Some("net-vm"), a);
        eth.pci_subclass = Some(0);
        let mut wifi = pci("0000:00:14.3", "AX211", 2, Some("net-vm"), a);
        wifi.pci_subclass = Some(0x80);
        let ids = vec![
            DeviceId::Pci("0000:00:1f.6".into()),
            DeviceId::Pci("0000:00:14.3".into()),
        ];
        let entries = build(vec![], vec![eth, wifi], &[(Device::WiFi, ids)]);
        let names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.icon)).collect();
        assert_eq!(
            names,
            [
                ("Ethernet", "network-wired-symbolic"),
                ("Wi-Fi", Device::WiFi.icon())
            ]
        );
    }

    #[test]
    fn build_disambiguates_duplicate_names() {
        let a: &[&str] = &["chrome-vm"];
        let entries = build(
            vec![
                usb("/a", "Disk", ":080650:", None, a),
                usb("/b", "Disk", ":080650:", None, a),
                usb("/c", "Disk", ":080650:", None, a),
            ],
            vec![],
            &[],
        );
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Disk", "Disk(1)", "Disk(2)"]);
    }

    #[test]
    fn pending_only_for_select_vm_with_choices() {
        let ev = Event {
            event: "usb_select_vm".into(),
            usb_device: Some(usb(
                "/dev/bus/usb/002/003",
                "A_Very_Long_Product_Name_Here",
                "",
                None,
                &[],
            )),
            vm: None,
            allowed_vms: Some(vec!["chrome-vm".into()]),
        };
        assert_eq!(
            pending_device(&ev),
            Some((
                DeviceId::Usb("/dev/bus/usb/002/003".into()),
                "A Very Long Product…".into()
            ))
        );
        assert_eq!(
            pending_device(&Event {
                allowed_vms: Some(vec![]),
                ..ev.clone()
            }),
            None
        );
        assert_eq!(
            pending_device(&Event {
                event: "usb_connected".into(),
                ..ev
            }),
            None
        );
    }

    #[test]
    fn change_events() {
        for e in [
            "usb_attached",
            "pci_detached",
            "usb_connected",
            "pci_disconnected",
        ] {
            assert!(is_change(e), "{e}");
        }
        assert!(!is_change("usb_select_vm"));
    }

    #[test]
    fn attach_and_detach_messages() {
        let usb = DeviceId::Usb("/n".into());
        let pci = DeviceId::Pci("0000:00:14.3".into());
        assert_eq!(
            attach_msg(&usb, Some("chrome-vm")),
            json!({"action": "usb_attach", "device_node": "/n", "vm": "chrome-vm"})
        );
        assert_eq!(
            attach_msg(&pci, None),
            json!({"action": "pci_attach", "address": "0000:00:14.3"})
        );
        assert_eq!(
            detach_msg(&usb),
            json!({"action": "usb_detach", "device_node": "/n"})
        );
    }
}
