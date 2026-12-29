//! BlueZ exposes the adapter, paired devices and optional batteries in a
//! single ObjectManager snapshot. Never start a pairing or a scan here (#4875).
use super::{bluetooth::{BluetoothSnapshot, Device}, radio::Power, output_of, run_silent};
use serde_json::Value;

fn objects() -> Option<Value> {
    let text = output_of(&["busctl", "--system", "--auto-start=no", "--timeout=2s", "--allow-interactive-authorization=no",
        "--json=short", "call", "org.bluez", "/", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects"])?;
    let mut reply: Value = serde_json::from_str(&text).ok()?;
    (reply["type"] == "a{oa{sa{sv}}}").then(|| reply["data"][0].take())
}

fn adapter(objects: &Value) -> Option<(&str, Power)> {
    objects.as_object()?.iter().filter_map(|(path, obj)| {
        let on = obj["org.bluez.Adapter1"]["Powered"]["data"].as_bool()?;
        Some((path.as_str(), if on { Power::On } else { Power::Off }))
    }).max_by_key(|(_, p)| *p == Power::On)
}

fn device(obj: &Value, adapter: &str) -> Option<Device> {
    let d = &obj["org.bluez.Device1"];
    if d["Adapter"]["data"].as_str()? != adapter || d["Paired"]["data"] != true { return None; }
    let name = d["Alias"]["data"].as_str().or_else(|| d["Name"]["data"].as_str())?.to_owned();
    let address = d["Address"]["data"].as_str()?.to_owned();
    let connected = d["Connected"]["data"] == true;
    let battery = obj["org.bluez.Battery1"]["Percentage"]["data"].as_u64().filter(|n| *n <= 100).map(|n| n as u8);
    // A paired headset need not be streaming now. Don't claim music or
    // voice is active just because the device advertises that profile.
    let audio = d["UUIDs"]["data"].as_array().into_iter().flatten().filter_map(Value::as_str)
        .any(|id| matches!(id.to_ascii_lowercase().as_str(),
            "00001108-0000-1000-8000-00805f9b34fb" | "0000110b-0000-1000-8000-00805f9b34fb" |
            "0000111e-0000-1000-8000-00805f9b34fb"))
        || matches!(d["Icon"]["data"].as_str(), Some("audio-headset" | "audio-headphones" | "audio-card"));
    Some(Device { name, address: Some(address), connected, battery, audio, ..Default::default() })
}

fn decode(objects: &Value) -> BluetoothSnapshot {
    let Some((path, power)) = adapter(objects) else { return BluetoothSnapshot::default() };
    let mut snap = BluetoothSnapshot { available: true, power, ..Default::default() };
    if power == Power::On && let Some(objects) = objects.as_object() {
        snap.devices = objects.values().filter_map(|d| device(d, path)).collect();
        snap.devices.sort_by_cached_key(|d| (!d.connected, d.name.to_lowercase()));
        snap.connected = snap.devices.iter().filter(|d| d.connected).map(|d| d.name.clone()).collect();
    }
    snap
}

pub(super) fn read() -> BluetoothSnapshot {
    objects().as_ref().map(decode).unwrap_or_default()
}

pub(super) fn power() -> Option<Power> {
    adapter(&objects()?).map(|(_, power)| power)
}

pub(super) fn enable(on: bool) {
    if let Some(objects) = objects() && let Some((path, _)) = adapter(&objects) {
        run_silent(&["busctl", "--system", "--auto-start=no", "--allow-interactive-authorization=no", "--timeout=5s",
            "set-property", "org.bluez", path, "org.bluez.Adapter1", "Powered", "b", if on { "true" } else { "false" }]);
    }
}

fn sound_path<'a>(objects: &'a Value, address: &str) -> Option<&'a str> {
    let (adapter, Power::On) = adapter(objects)? else { return None };
    objects.as_object()?.iter().find_map(|(path, obj)| {
        let d = device(obj, adapter)?;
        (d.audio && d.address.as_deref() == Some(address)).then_some(path.as_str())
    })
}

pub(super) fn connect(address: &str, connect: bool) -> Result<usize, String> {
    // Resolve again so a stale click cannot pair a new device or target a
    // different adapter that took the old object's place.
    if let Some(objects) = objects() && let Some(path) = sound_path(&objects, address)
        && run_silent(&["busctl", "--system", "--auto-start=no", "--timeout=12s", "--allow-interactive-authorization=no",
            "call", "org.bluez", path, "org.bluez.Device1", if connect { "Connect" } else { "Disconnect" }])
    {
        return Ok(1);
    }
    Err("BlueZ could not change the paired device's connection".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_paired_audio_devices_of_the_powered_adapter_can_be_switched() {
        let mut objects = json!({
            "/a": { "org.bluez.Adapter1": { "Powered": { "data": false } } },
            "/b": { "org.bluez.Adapter1": { "Powered": { "data": true } } },
        });
        for (path, adapter, paired, connected, class) in [
            ("/a/1", "/a", true, true, "audio-headset"),
            ("/b/1", "/b", false, true, "audio-headset"),
            ("/b/2", "/b", true, false, "input-keyboard"),
            ("/b/3", "/b", true, true, "audio-headset"),
        ] {
            objects[path] = json!({
                "org.bluez.Device1": {
                    "Adapter": {"data": adapter}, "Alias": {"data": path}, "Address": {"data": path},
                    "Paired": {"data": paired}, "Connected": {"data": connected}, "Icon": {"data": class}
                },
                "org.bluez.Battery1": {"Percentage": {"data": 88}}
            });
        }
        let got = decode(&objects);
        assert_eq!(got.power, Power::On);
        assert_eq!(got.connected, ["/b/3"]);
        assert_eq!(got.devices.len(), 2);
        assert_eq!(got.devices[0].battery, Some(88));
        assert_eq!(sound_path(&objects, "/b/3"), Some("/b/3"));
        for path in ["/b/2", "/b/1", "/a/1", "/missing"] { assert!(sound_path(&objects, path).is_none()); }
        assert!(!decode(&Value::Null).available);
    }
}
