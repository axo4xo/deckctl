//! Probes against the captured hardware tree.
use crate::fake::FakeDeck;
use deckctl::telemetry::{self, SessionKind, Tri};

#[test]
fn a_captured_deck_is_understood() {
    let snapshot = telemetry::gather(&FakeDeck::new().machine());
    assert_eq!(snapshot.identity.product, "Steam Deck OLED (Galileo)");
    assert_eq!(snapshot.identity.os, "steamos");
    assert_eq!(snapshot.session, SessionKind::Gamescope);
    let panel = snapshot.displays.iter().find(|d| d.internal).unwrap();
    assert_eq!((panel.connected, panel.lit), (Tri::Yes, Tri::Yes));
    assert_eq!(snapshot.displays.len(), 2, "writeback connectors are not screens");
    assert_eq!(snapshot.power.ac, Tri::Yes);
    assert!(snapshot.power.battery_health.value.is_some_and(|v| (50.0..=110.0).contains(&v)));
    assert!(snapshot.gpu.temperature.value.is_some_and(|v| (10.0..=100.0).contains(&v)));
    assert!(snapshot.memory.total.value.is_some_and(|v| v > 14_000.0));
    let wifi = snapshot.network.iter().find(|i| i.name == "wlan0").unwrap();
    assert_eq!((wifi.wireless, wifi.driver.as_str()), (true, "ath11k_pci"));
    assert_eq!(wifi.addresses, ["192.0.2.10/24"]);
}

#[test]
fn missing_sensors_are_unknown_not_zero_and_not_an_error() {
    let deck = FakeDeck::new();
    for path in ["sys/class/hwmon", "sys/class/power_supply", "sys/class/drm", "proc/meminfo", "proc/stat", "etc"] {
        deck.remove(path);
    }
    let snapshot = telemetry::gather(&deck.machine());
    for metric in [
        &snapshot.gpu.temperature,
        &snapshot.gpu.usage,
        &snapshot.fan,
        &snapshot.power.battery_percent,
        &snapshot.power.battery_power,
        &snapshot.memory.available,
        &snapshot.cpu.usage,
    ] {
        assert!(metric.value.is_none() && metric.unknown.is_some(), "{metric:?}");
    }
    assert_eq!(snapshot.power.ac, Tri::Unknown);
    assert!(snapshot.displays.is_empty());
    assert_eq!(snapshot.identity.machine, "unknown");
}

#[test]
fn unreadable_numbers_stay_unknown() {
    let deck = FakeDeck::new();
    for text in ["", "garbage", "-", "\u{fffd}"] {
        deck.write("sys/class/power_supply/BAT1/capacity", text);
        assert!(telemetry::gather(&deck.machine()).power.battery_percent.value.is_none(), "{text:?}");
    }
}
