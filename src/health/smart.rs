use serde_json::Value;

use super::{Attribute, Reading};

pub(super) fn parse(device: &str, json: &Value) -> Reading {
    let status = json["smartctl"]["exit_status"].as_u64().unwrap_or(0);
    let nvme = &json["nvme_smart_health_information_log"];
    let serial = text(&json["serial_number"]);
    let metadata = |field: &Value| public_text(field, serial.as_deref());
    // Bit 3 reports a failing drive. Bits 4–7 concern attributes and logs, not access.
    let passed = if status & 0x08 != 0 { Some(false) } else { json["smart_status"]["passed"].as_bool() };
    let mut reading = Reading {
        device: match serial.as_deref() {
            Some(id) if device.contains(id) => device.replace(id, "[redacted]"),
            _ => device.to_owned(),
        },
        model: metadata(&json["model_name"]).or_else(|| metadata(&json["scsi_model_name"])),
        protocol: metadata(&json["device"]["protocol"]),
        firmware: metadata(&json["firmware_version"]).or_else(|| metadata(&json["scsi_revision"])),
        interface: interface(json, serial.as_deref()),
        features: features(json),
        serial,
        read_bytes: data_bytes(&nvme["data_units_read"]),
        written_bytes: data_bytes(&nvme["data_units_written"]),
        capacity_bytes: capacity(json),
        passed,
        prefail_warning: status & 0x10 != 0,
        temperature_c: json["temperature"]["current"].as_i64().or_else(|| nvme["temperature"].as_i64()),
        power_on_hours: json["power_on_time"]["hours"].as_u64().or_else(|| nvme["power_on_hours"].as_u64()),
        power_cycles: json["power_cycle_count"].as_u64().or_else(|| nvme["power_cycles"].as_u64()),
        endurance_used_percent: json["endurance_used"]["current_percent"]
            .as_u64()
            .or_else(|| nvme["percentage_used"].as_u64()),
        spare_percent: json["spare_available"]["current_percent"].as_u64().or_else(|| nvme["available_spare"].as_u64()),
        spare_threshold_percent: json["spare_available"]["threshold_percent"]
            .as_u64()
            .or_else(|| nvme["available_spare_threshold"].as_u64()),
        critical_warning: nvme["critical_warning"].as_u64().or_else(|| json["smart_status"]["nvme"]["value"].as_u64()),
        media_errors: nvme["media_errors"].as_u64(),
        ..Reading::default()
    };
    reading.problem =
        problem(json, status, reading.passed.is_some() || reading.critical_warning.is_some()).map(str::to_owned);

    ata_attributes(&mut reading, &json["ata_smart_attributes"]["table"]);
    nvme_attributes(&mut reading, nvme);
    reading
}

fn ata_attributes(reading: &mut Reading, table: &Value) {
    // ATA IDs and normalized scores alone do not identify a counter or its units.
    let Some(table) = table.as_array() else { return };
    for attr in table.iter().filter(|v| v.is_object()) {
        let name = public_text(&attr["name"], reading.serial.as_deref());
        let id = attr["id"].as_u64();
        if name.is_none() && id.is_none() {
            continue;
        }
        let raw = &attr["raw"];
        reading.attributes.push(Attribute {
            id,
            name: name.unwrap_or_else(|| "Unknown".into()),
            value: attr["value"].as_u64(),
            worst: attr["worst"].as_u64(),
            threshold: attr["thresh"].as_u64(),
            raw: ata_raw(raw, reading.serial.as_deref()),
        });
        let field = match attr["name"].as_str() {
            Some("Current_Pending_Sector" | "Current_Pending_Sector_Count") => &mut reading.pending_sectors,
            Some("Reallocated_Sector_Ct" | "Reallocated_Sector_Count") => &mut reading.reallocated_sectors,
            Some("Offline_Uncorrectable" | "Offline_Uncorrectable_Sector_Ct") => &mut reading.offline_uncorrectable,
            Some("Power_On_Hours") => &mut reading.power_on_hours,
            Some("Power_Cycle_Count") => &mut reading.power_cycles,
            _ => continue,
        };
        if field.is_none() {
            *field = raw["value"].as_u64();
        }
    }
}

// Preserve formatted numbers, including temperature ranges and power-on times,
// without copying free-form diagnostic text into the report.
fn ata_raw(raw: &Value, serial: Option<&str>) -> String {
    public_text(&raw["string"], serial)
        .filter(|s| {
            s.contains(|c: char| c.is_ascii_digit())
                && s.split(|c: char| !c.is_ascii_alphabetic()).all(|word| {
                    matches!(word, "" | "Min" | "Max" | "h" | "m" | "s" | "ms" | "C")
                        || word.trim_start_matches('x').bytes().all(|b| b.is_ascii_hexdigit())
                })
        })
        .or_else(|| raw["value"].as_number().map(ToString::to_string))
        .unwrap_or_else(|| "—".into())
}

fn nvme_attributes(reading: &mut Reading, nvme: &Value) {
    let Some(log) = nvme.as_object() else { return };
    for (name, value) in log {
        if !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || name.contains("serial")
            || reading.serial.as_ref().is_some_and(|id| name.contains(id))
        {
            continue;
        }
        if let Some(n) = value.as_number() {
            reading.attributes.push(Attribute { name: name.clone(), raw: n.to_string(), ..Attribute::default() });
        } else if name == "temperature_sensors"
            && let Some(sensors) = value.as_array()
        {
            for (i, sensor) in sensors.iter().enumerate() {
                if let Some(n) = sensor.as_number() {
                    reading.attributes.push(Attribute {
                        name: format!("temperature_sensor_{}", i + 1),
                        raw: n.to_string(),
                        ..Attribute::default()
                    });
                }
            }
        }
    }
}

// NVMe reports thousands of 512-byte blocks. Zero means the count is unavailable.
fn data_bytes(units: &Value) -> Option<u64> {
    units.as_u64().filter(|&n| n != 0)?.checked_mul(512_000)
}

fn interface(json: &Value, serial: Option<&str>) -> Option<String> {
    if let Some(version) = public_text(&json["nvme_version"]["string"], serial) {
        return Some(if version.starts_with("NVMe") { version } else { format!("NVMe {version}") });
    }
    let version = public_text(&json["sata_version"]["string"], serial)
        .or_else(|| public_text(&json["ata_version"]["string"], serial))
        .or_else(|| public_text(&json["scsi_version"], serial));
    let speed = public_text(&json["interface_speed"]["current"]["string"], serial);
    match (version, speed) {
        (Some(version), Some(speed)) => Some(format!("{version} ({speed})")),
        (version, speed) => version.or(speed),
    }
}

fn features(json: &Value) -> Vec<String> {
    let ata = &json["ata_smart_data"]["capabilities"];
    let admin = &json["nvme_optional_admin_commands"];
    let commands = &json["nvme_optional_nvm_commands"];
    [
        ("SMART", json["smart_support"]["available"] == true || json["smart_support"]["enabled"] == true),
        ("TRIM", json["trim"]["supported"] == true),
        ("Write cache", json["write_cache"]["supported"] == true),
        ("Read look-ahead", json["read_lookahead"]["supported"] == true),
        ("APM", json["ata_apm"]["supported"] == true),
        ("AAM", json["ata_aam"]["supported"] == true),
        ("Self-test", ata["self_tests_supported"] == true || admin["self_test"] == true),
        ("Error logging", ata["error_logging_supported"] == true),
        ("Firmware download", admin["firmware_download"] == true),
        ("Namespace management", admin["namespace_management"] == true),
        ("Dataset management", commands["dataset_management"] == true),
        ("Write zeroes", commands["write_zeroes"] == true),
        ("Verify", commands["verify"] == true),
        ("Copy", commands["copy"] == true),
    ]
    .into_iter()
    .filter(|(_, supported)| *supported)
    .map(|(name, _)| name.to_owned())
    .collect()
}

fn capacity(json: &Value) -> Option<u64> {
    let bytes = |v: &Value| v.as_u64().filter(|n| *n > 0);
    bytes(&json["user_capacity"]["bytes"]).or_else(|| bytes(&json["nvme_total_capacity"])).or_else(|| {
        match json["nvme_namespaces"].as_array()?.as_slice() {
            [namespace] => bytes(&namespace["capacity"]["bytes"]),
            _ => None,
        }
    })
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty() && !s.contains(char::is_control)).map(str::to_owned)
}

fn public_text(value: &Value, serial: Option<&str>) -> Option<String> {
    text(value).filter(|s| serial.is_none_or(|id| !s.contains(id)))
}

fn problem(json: &Value, status: u64, has_health: bool) -> Option<&'static str> {
    if json["smart_support"]["available"] == false {
        return Some("SMART unsupported");
    }
    if json["smart_support"]["enabled"] == false {
        return Some("SMART disabled");
    }
    if status & 0x07 == 0 && has_health {
        return None;
    }
    if matches!(json["power_mode"]["name"].as_str(), Some("STANDBY" | "STANDBY_Y" | "SLEEP")) {
        return Some("drive in standby");
    }
    // Messages can contain device paths and serial numbers. Return only fixed labels.
    if let Some(messages) = json["smartctl"]["messages"].as_array() {
        for message in messages {
            let msg = message["string"].as_str().unwrap_or_default().to_ascii_lowercase();
            if msg.contains("permission denied") || msg.contains("operation not permitted") {
                return Some("permission denied");
            }
            if msg.contains("standby") || msg.contains("sleep mode") {
                return Some("drive in standby");
            }
            if msg.contains("unsupported") || msg.contains("not supported") || msg.contains("unknown usb bridge") {
                return Some("SMART unsupported");
            }
        }
    }
    Some(if status & 1 != 0 {
        "invalid smartctl arguments"
    } else if status & 2 != 0 {
        "cannot open drive"
    } else if status & 4 != 0 {
        "incomplete SMART data"
    } else {
        "SMART status unavailable"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scsi_uses_the_reported_revision_and_version() {
        let r = parse(
            "/dev/sdb",
            &json!({
                "scsi_model_name":"Example HDD", "scsi_revision":"AB01", "scsi_version":"SPC-4"
            }),
        );
        assert_eq!(r.model.as_deref(), Some("Example HDD"));
        assert_eq!(r.firmware.as_deref(), Some("AB01"));
        assert_eq!(r.interface.as_deref(), Some("SPC-4"));
    }

    #[test]
    fn nvme_logs_include_numeric_fields_and_preserve_sensor_numbers() {
        let r = parse(
            "/dev/nvme0",
            &json!({
                "firmware_version":" FW12 ",
                "nvme_version":{"string":"1.4"},
                "nvme_optional_admin_commands":{"self_test":true},
                "nvme_optional_nvm_commands":{"dataset_management":true,"write_zeroes":false},
                "nvme_smart_health_information_log":{
                    "data_units_read":123,
                    "data_units_written":0,
                    "media_errors":0,
                    "temperature_sensors":[-1,null,42],
                    "description":"do not expose",
                    "vendor":{"name":"do not expose"},
                    "serial_number":666
                }
            }),
        );
        assert_eq!(r.firmware.as_deref(), Some("FW12"));
        assert_eq!(r.interface.as_deref(), Some("NVMe 1.4"));
        assert_eq!(r.features, ["Self-test", "Dataset management"]);
        assert_eq!(r.read_bytes, Some(62_976_000));
        assert_eq!(r.written_bytes, None);
        assert!(r.attributes.iter().any(|a| a.name == "data_units_written" && a.raw == "0"));
        assert_eq!(r.attributes.len(), 5);
        assert!(r.attributes.iter().all(|a| a.id.is_none() && a.value.is_none()));
        assert!(r.attributes.iter().any(|a| a.name == "temperature_sensor_1" && a.raw == "-1"));
        assert!(r.attributes.iter().any(|a| a.name == "temperature_sensor_3" && a.raw == "42"));
        assert!(r.attributes.iter().any(|a| a.name == "data_units_read" && a.raw == "123"));
    }

    #[test]
    fn unknown_and_overflowing_unit_counts_do_not_become_byte_totals() {
        let r = parse(
            "/dev/nvme0",
            &json!({
                "nvme_smart_health_information_log":{"data_units_read":u64::MAX,"data_units_written":-1}
            }),
        );
        assert_eq!(r.read_bytes, None);
        assert_eq!(r.written_bytes, None);
        assert!(r.attributes.iter().any(|a| a.raw == u64::MAX.to_string()));
        let empty = parse("/dev/sda", &json!({}));
        assert!(empty.firmware.is_none() && empty.interface.is_none());
        assert!(empty.features.is_empty() && empty.attributes.is_empty());
        assert!(empty.read_bytes.is_none() && empty.written_bytes.is_none());
    }

    #[test]
    fn ata_preserves_normalized_and_formatted_raw_values_without_guessing_transfer_units() {
        let r = parse(
            "/dev/sda",
            &json!({
                "ata_version":{"string":"ACS-3"}, "sata_version":{"string":"SATA 3.2"},
                "interface_speed":{"current":{"string":"6.0 Gb/s"}},
                "smart_support":{"available":true}, "trim":{"supported":true},
                "ata_smart_data":{"capabilities":{"self_tests_supported":true}},
                "ata_smart_attributes":{"table":[
                    {"id":194,"name":"Temperature_Celsius","value":75,"worst":64,"thresh":5,
                     "raw":{"value":36,"string":"36 (Min/Max 12/51)"}},
                    {"id":241,"name":"Total_LBAs_Written","raw":{"value":500}},
                    {"id":242,"name":"Total_LBAs_Read","raw":{"value":1000}},
                    {"id":254}, null
                ]}
            }),
        );
        assert_eq!(r.interface.as_deref(), Some("SATA 3.2 (6.0 Gb/s)"));
        assert_eq!(r.features, ["SMART", "TRIM", "Self-test"]);
        assert_eq!(r.attributes.len(), 4);
        let a = &r.attributes[0];
        assert_eq!(a.name, "Temperature_Celsius");
        assert_eq!((a.id, a.value, a.worst, a.threshold), (Some(194), Some(75), Some(64), Some(5)));
        assert_eq!(a.raw, "36 (Min/Max 12/51)");
        assert_eq!(r.attributes[1].raw, "500");
        assert_eq!(r.attributes[3].name, "Unknown");
        assert_eq!((r.read_bytes, r.written_bytes), (None, None));
    }

    #[test]
    fn serial_and_unstructured_messages_never_reach_attributes() {
        let r = parse(
            "/dev/disk/by-id/ata-private-id",
            &json!({
                "serial_number":"private-id", "firmware_version":"fw private-id",
                "ata_smart_attributes":{"table":[
                    {"id":1,"name":"private-id","raw":{"value":12,"string":"12 private-id"}},
                    {"id":2,"name":"Vendor","raw":{"string":"12 raw device message"}}
                ]},
                "nvme_smart_health_information_log":{"name":"private-id"}
            }),
        );
        assert_eq!(r.attributes[0].raw, "12");
        let output = serde_json::to_string(&r).unwrap();
        assert!(!output.contains("private-id"));
        assert!(!output.contains("raw device message"));
    }

    #[test]
    fn nvme_capacity_ignores_zero_and_does_not_add_namespaces() {
        let mut data = json!({
            "nvme_total_capacity": 0,
            "nvme_namespaces": [{"capacity": {"bytes": 1024}}]
        });
        assert_eq!(capacity(&data), Some(1024));
        data["nvme_namespaces"].as_array_mut().unwrap().push(json!({"capacity": {"bytes": 2048}}));
        assert_eq!(capacity(&data), None);
        data["nvme_total_capacity"] = json!(4096);
        assert_eq!(capacity(&data), Some(4096));
        data["user_capacity"] = json!({"bytes": 3072});
        assert_eq!(capacity(&data), Some(3072));
    }

    #[test]
    fn failing_nvme_still_has_measurements() {
        let r = parse(
            "/dev/nvme0",
            &json!({
                "smartctl": {"exit_status": 8},
                "model_name": "Example SSD  ",
                "serial_number": "private-serial",
                "device": {"protocol": "NVMe"},
                "smart_status": {"passed": false},
                "nvme_smart_health_information_log": {
                    "temperature": 39, "power_on_hours": 789, "power_cycles": 54, "percentage_used": 105,
                    "available_spare": 9, "available_spare_threshold": 10, "critical_warning": 1, "media_errors": 12
                }
            }),
        );
        assert_eq!(r.device, "/dev/nvme0");
        assert_eq!(r.model.as_deref(), Some("Example SSD"));
        assert_eq!(r.protocol.as_deref(), Some("NVMe"));
        assert_eq!(r.serial.as_deref(), Some("private-serial"));
        assert!(!serde_json::to_string(&r).unwrap().contains("private-serial"));
        assert_eq!(r.passed, Some(false));
        assert_eq!(r.problem, None);
        assert_eq!(r.temperature_c, Some(39));
        assert_eq!(r.power_on_hours, Some(789));
        assert_eq!(r.power_cycles, Some(54));
        assert_eq!(r.endurance_used_percent, Some(105));
        assert_eq!(r.spare_percent, Some(9));
        assert_eq!(r.spare_threshold_percent, Some(10));
        assert_eq!(r.critical_warning, Some(1));
        assert_eq!(r.media_errors, Some(12));
        assert_eq!(r.pending_sectors, None);
    }

    #[test]
    fn uses_common_fields_and_named_ata_raw_counters() {
        let r = parse(
            "/dev/sda",
            &json!({
                "smartctl": {"exit_status": 240}, "smart_status": {"passed": true},
                "temperature": {"current": -2}, "power_on_time": {"hours": 456}, "power_cycle_count": 12,
                "endurance_used": {"current_percent": 13},
                "spare_available": {"current_percent": 90, "threshold_percent": 2},
                "ata_smart_attributes": {"table": [
                    {"name": "Reallocated_Sector_Ct", "value": 99, "raw": {"value": 5}},
                    {"name": "Current_Pending_Sector", "raw": {"value": 0}},
                    {"name": "Offline_Uncorrectable", "raw": {"value": 7}},
                    {"name": "Power_On_Hours", "raw": {"value": 99999}}
                ]}
            }),
        );
        assert_eq!(r.problem, None);
        assert_eq!(r.passed, Some(true));
        assert_eq!(r.temperature_c, Some(-2));
        assert_eq!(r.power_on_hours, Some(456));
        assert_eq!(r.power_cycles, Some(12));
        assert_eq!(r.endurance_used_percent, Some(13));
        assert_eq!(r.spare_percent, Some(90));
        assert_eq!(r.spare_threshold_percent, Some(2));
        assert_eq!(r.reallocated_sectors, Some(5));
        assert_eq!(r.pending_sectors, Some(0));
        assert_eq!(r.offline_uncorrectable, Some(7));
        assert_eq!(r.media_errors, None);
    }

    #[test]
    fn does_not_guess_from_vendor_attributes_or_invalid_values() {
        let r = parse(
            "/dev/sdb",
            &json!({
                "smart_status": {"passed": true},
                "ata_smart_attributes": {"table": [
                    {"id": 5, "name": "Vendor_Specific", "raw": {"value": 1}},
                    {"name": "Current_Pending_Sector", "value": 100, "raw": {"string": "42"}},
                    {"name": "Offline_Uncorrectable", "raw": {"value": -1}},
                    {"name": "Wear_Leveling_Count", "value": 85, "raw": {"value": 45}},
                    {"name": "Power_On_Hours", "raw": {"value": 12}},
                    {"name": "Power_Cycle_Count", "raw": {"value": 3}}
                ]}
            }),
        );
        assert_eq!(r.reallocated_sectors, None);
        assert_eq!(r.pending_sectors, None);
        assert_eq!(r.offline_uncorrectable, None);
        assert_eq!(r.endurance_used_percent, None);
        assert_eq!(r.power_on_hours, Some(12));
        assert_eq!(r.power_cycles, Some(3));
    }

    #[test]
    fn nvme_warning_is_usable_without_an_overall_verdict() {
        let r = parse("/dev/nvme0", &json!({"nvme_smart_health_information_log": {"critical_warning": 0}}));
        assert_eq!(r.passed, None);
        assert_eq!(r.critical_warning, Some(0));
        assert_eq!(r.problem, None);
        let partial =
            parse("/dev/nvme0", &json!({"smartctl": {"exit_status": 4}, "smart_status": {"nvme": {"value": 2}}}));
        assert_eq!(partial.critical_warning, Some(2));
        assert_eq!(partial.problem.as_deref(), Some("incomplete SMART data"));
    }

    #[test]
    fn incomplete_reports_retain_health_results() {
        let r = parse("/dev/sda", &json!({"smartctl": {"exit_status": 12}, "temperature": {"current": 42}}));
        assert_eq!(r.passed, Some(false));
        assert_eq!(r.temperature_c, Some(42));
        assert_eq!(r.problem.as_deref(), Some("incomplete SMART data"));
        let empty = parse("/dev/sda", &json!({"smartctl": {"exit_status": 0}}));
        assert!(empty.problem.is_some());
        assert_eq!(empty.passed, None);
        assert_eq!(empty.temperature_c, None);
        assert_eq!(empty.power_on_hours, None);
    }

    #[test]
    fn access_errors_never_echo_messages() {
        for (msg, expected) in [
            ("open private-serial failed: Permission denied", "permission denied"),
            ("Device is in STANDBY mode, exit(2)", "drive in standby"),
            ("Unknown USB bridge [private-serial]", "SMART unsupported"),
            ("private-serial: other failure", "cannot open drive"),
        ] {
            let r = parse("/dev/sda", &json!({"smartctl": {"exit_status": 2, "messages": [{"string": msg}]}}));
            assert_eq!(r.problem.as_deref(), Some(expected));
            assert_eq!(r.passed, None);
        }
        let r = parse("/dev/sda", &json!({"smart_support": {"available": false}}));
        assert_eq!(r.problem.as_deref(), Some("SMART unsupported"));
    }
}
