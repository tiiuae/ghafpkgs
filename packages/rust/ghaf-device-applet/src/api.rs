/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
//! Client for the device manager API (vhotplug or ghaf-device-manager):
//! newline-delimited JSON over vsock.
use std::io;
use std::time::Duration;

use cosmic::iced::futures::Stream;
use cosmic::iced::futures::channel::mpsc;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio_vsock::{VsockAddr, VsockStream};

pub const HOST_CID: u32 = 2;
pub const DEFAULT_PORT: u32 = 2000;

const RECONNECT_DELAY: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct UsbDevice {
    pub device_node: Option<String>,
    pub vendor_name: Option<String>,
    pub product_name: Option<String>,
    /// udev `ID_USB_INTERFACES`: `:ccsspp:` per interface, in hex.
    pub interfaces: Option<String>,
    pub vm: Option<String>,
    pub allowed_vms: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PciDevice {
    pub address: Option<String>,
    pub vendor_name: Option<String>,
    pub device_name: Option<String>,
    pub pci_class: Option<u32>,
    pub pci_subclass: Option<u32>,
    pub vm: Option<String>,
    pub allowed_vms: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Response {
    result: Option<String>,
    error: Option<String>,
    pub usb_devices: Option<Vec<UsbDevice>>,
    pub pci_devices: Option<Vec<PciDevice>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Event {
    pub event: String,
    pub usb_device: Option<UsbDevice>,
    pub vm: Option<String>,
    pub allowed_vms: Option<Vec<String>>,
}

async fn connect(port: u32) -> io::Result<BufReader<VsockStream>> {
    let stream = VsockStream::connect(VsockAddr::new(HOST_CID, port)).await?;
    Ok(BufReader::new(stream))
}

async fn read_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    Ok((reader.read_line(&mut line).await? > 0).then_some(line))
}

/// Send one JSON message and read one JSON reply line.
async fn request<S>(stream: &mut BufReader<S>, msg: &Value) -> io::Result<Response>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream.write_all(format!("{msg}\n").as_bytes()).await?;
    let line = read_line(stream)
        .await?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"))?;
    serde_json::from_str(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn check(resp: Response) -> Result<Response, String> {
    if resp.result.as_deref() == Some("ok") {
        Ok(resp)
    } else {
        Err(resp.error.unwrap_or_else(|| "unknown error".into()))
    }
}

/// Send `msg` on a new connection and return its reply, or the error it carries.
pub async fn call(port: u32, msg: Value) -> Result<Response, String> {
    let mut stream = connect(port)
        .await
        .map_err(|e| format!("cannot reach the device manager on vsock port {port}: {e}"))?;
    check(
        request(&mut stream, &msg)
            .await
            .map_err(|e| e.to_string())?,
    )
}

/// Call `on_event` for every JSON line until the connection closes, which is
/// reported as an error so the caller reconnects.
async fn read_events<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    mut on_event: impl FnMut(Event),
) -> io::Result<()> {
    while let Some(line) = read_line(reader).await? {
        match serde_json::from_str::<Event>(&line) {
            Ok(event) => on_event(event),
            Err(e) => tracing::error!("Invalid JSON in notification ({e}): {}", line.trim()),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "notification connection closed by remote",
    ))
}

async fn listen(port: u32, output: &mut mpsc::Sender<Event>) -> io::Result<()> {
    let mut stream = connect(port).await?;
    let resp = request(&mut stream, &json!({"action": "enable_notifications"})).await?;
    check(resp).map_err(io::Error::other)?;
    tracing::info!("Listening for device manager notifications on port {port}");
    read_events(&mut stream, |event| {
        if let Err(e) = output.try_send(event) {
            tracing::warn!("Dropping notification: {e}");
        }
    })
    .await
}

/// Endless stream of device manager notifications; reconnects after failures.
pub fn events(port: &u32) -> impl Stream<Item = Event> + use<> {
    let port = *port;
    cosmic::iced::stream::channel(16, async move |mut output: mpsc::Sender<Event>| {
        loop {
            if let Err(e) = listen(port, &mut output).await {
                tracing::warn!(
                    "Notification listener error: {e}; reconnecting in {}s",
                    RECONNECT_DELAY.as_secs()
                );
            }
            tokio::time::sleep(RECONNECT_DELAY).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncWriteExt, BufReader, duplex};

    #[test]
    fn list_reply_parses_both_buses() {
        let resp: Response = serde_json::from_str(
            r#"{"result":"ok",
                "usb_devices":[{"device_node":"/dev/bus/usb/001/004","vendor_name":"SanDisk",
                  "product_name":"Ultra_Fit","interfaces":":080650:","vm":"chrome-vm",
                  "allowed_vms":["chrome-vm","business-vm"],"vid":"0781"}],
                "pci_devices":[{"address":"0000:00:14.3","device_name":"Wi-Fi 6E AX211",
                  "vendor_name":"Intel Corporation","pci_class":2,"vm":null,"allowed_vms":["net-vm"]}]}"#,
        )
        .unwrap();
        let usb = &resp.usb_devices.unwrap()[0];
        assert_eq!(usb.interfaces.as_deref(), Some(":080650:"));
        assert_eq!(usb.vm.as_deref(), Some("chrome-vm"));
        let pci = &resp.pci_devices.unwrap()[0];
        assert_eq!(pci.pci_class, Some(2));
        assert_eq!(pci.vm, None);
    }

    #[test]
    fn event_parses_from_json() {
        let ev: Event = serde_json::from_str(
            r#"{"event":"usb_select_vm","usb_device":{"device_node":"/x","product_name":"P","vid":"1234"},"allowed_vms":["gui-vm"]}"#,
        )
        .unwrap();
        assert_eq!(ev.event, "usb_select_vm");
        assert_eq!(ev.usb_device.unwrap().device_node.as_deref(), Some("/x"));
    }

    #[test]
    fn check_rejects_failed_replies() {
        let ok = Response {
            result: Some("ok".into()),
            ..Default::default()
        };
        assert!(check(ok).is_ok());
        let failed = Response {
            result: Some("failed".into()),
            error: Some("VM not running".into()),
            ..Default::default()
        };
        assert_eq!(check(failed).unwrap_err(), "VM not running");
        assert_eq!(check(Response::default()).unwrap_err(), "unknown error");
    }

    #[tokio::test]
    async fn request_sends_one_line_and_parses_reply() {
        let (client, server) = duplex(1024);
        let server = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            let line = read_line(&mut server).await.unwrap().unwrap();
            server
                .write_all(b"{\"result\":\"ok\",\"usb_devices\":[]}\n")
                .await
                .unwrap();
            line
        });

        let resp = request(&mut BufReader::new(client), &json!({"action": "usb_list"}))
            .await
            .unwrap();

        assert_eq!(resp.result.as_deref(), Some("ok"));
        assert_eq!(server.await.unwrap(), "{\"action\":\"usb_list\"}\n");
    }

    #[tokio::test]
    async fn request_fails_when_connection_closes_without_reply() {
        let (client, server) = duplex(1024);
        let server = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            read_line(&mut server).await.unwrap();
        });

        let result = request(&mut BufReader::new(client), &json!({"action": "usb_list"})).await;
        server.await.unwrap();

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn read_events_yields_valid_lines_until_eof() {
        let (mut tx, rx) = duplex(1024);
        tx.write_all(b"{\"event\":\"usb_connected\"}\nnot json\n{\"event\":\"usb_select_vm\"}\n")
            .await
            .unwrap();
        drop(tx);

        let mut got = Vec::new();
        let result = read_events(&mut BufReader::new(rx), |e| got.push(e.event)).await;

        assert!(
            result.is_err(),
            "EOF must be reported so the caller reconnects"
        );
        assert_eq!(got, ["usb_connected", "usb_select_vm"]);
    }
}
