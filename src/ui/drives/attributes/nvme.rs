//! smartctl converts NVMe temperatures to Celsius and leaves other log units intact.
use super::super::size;
use crate::health::{Attribute, Reading};

pub(super) fn describe(reading: &Reading, a: &Attribute) -> Option<String> {
    let name = a.name.as_str();
    let raw = &a.raw;
    let number = raw.parse::<u64>().ok();
    let sensor = name.strip_prefix("temperature_sensor_").and_then(|s| s.parse::<u8>().ok());
    let temperature = |label: &str| match raw.parse::<i16>() {
        Ok(t) => format!("{label} is {t}°C."),
        Err(_) => format!("{label} in °C is unavailable."),
    };
    let total = |unit: &str, detail: &str| match raw.parse::<u128>() {
        Ok(0) => format!("No {unit}s {detail}."),
        Ok(n) => format!("{n} {unit}{} {detail} in total.", if n == 1 { "" } else { "s" }),
        Err(_) => format!("Counts {unit}s {detail}. Total unavailable."),
    };
    Some(match name {
        "nsid" if raw == "-1" => "This health log covers all namespaces.".into(),
        "nsid" if number.is_some() => format!("This health log covers namespace {raw}."),
        "nsid" => "Namespace identifier unavailable.".into(),
        "critical_warning" => warnings(number),
        "temperature" => temperature("The composite drive temperature"),
        _ if matches!(sensor, Some(1..=8)) => temperature("The reading at this sensor"),
        "percentage_used" => match number {
            Some(0..=99) => format!("The drive estimates it has used {raw}% of its rated endurance."),
            Some(100..=254) => {
                format!("Estimated endurance used is {raw}%. Reaching 100% alone does not imply failure.")
            }
            Some(255) => "Estimated endurance used is at least 255%. This is the maximum reported value.".into(),
            _ => "The estimated percentage of endurance used is unavailable.".into(),
        },
        "available_spare" => spare(number, reading.spare_threshold_percent),
        "available_spare_threshold" => match (reading.spare_percent, number) {
            (Some(n @ 0..=100), Some(limit @ 0..=100)) => {
                let state = if n < limit { "below" } else { "at or above" };
                format!("The drive warns when spare capacity drops below {limit}%. It is now {state} that limit.")
            }
            (current, limit) => spare(current, limit),
        },
        "data_units_read" => transferred("read", raw),
        "data_units_written" => transferred("written", raw),
        "host_reads" => total("host read or compare command", "completed"),
        "host_writes" => total("host write command", "completed"),
        "controller_busy_time" => total("minute", "with I/O requests outstanding"),
        "power_cycles" => total("power cycle", "recorded by the controller"),
        "power_on_hours" => total("hour", "of powered operation"),
        "unsafe_shutdowns" => total("shutdown", "without prior notification"),
        "media_errors" => total("unrecovered media or data integrity error", "detected"),
        "num_err_log_entries" => total("record", "added to the controller error log"),
        "warning_temp_time" => total("minute", "reported in the warning range below critical"),
        "critical_comp_time" => total("minute", "reported at or above the critical temperature"),
        _ => return None,
    })
}

fn spare(available: Option<u64>, threshold: Option<u64>) -> String {
    match (available.filter(|n| *n <= 100), threshold.filter(|n| *n <= 100)) {
        (Some(n), Some(limit)) => {
            let relation = super::relation(n, limit);
            format!("{n}% of spare capacity remains, {relation} the {limit}% warning threshold.")
        }
        (Some(n), None) => format!("{n}% of spare capacity remains. Warning threshold unavailable."),
        (None, Some(limit)) => {
            format!("Spare capacity triggers a warning below {limit}%. Current percentage unavailable.")
        }
        (None, None) => "Cannot compare spare capacity with its warning threshold.".into(),
    }
}

fn transferred(direction: &str, raw: &str) -> String {
    // NVMe counts thousands of 512-byte units, rounded up. Zero means unreported.
    match raw.parse::<u128>() {
        Ok(0) | Err(_) => format!("Total data {direction} by the host is unavailable."),
        Ok(n) => {
            let amount = u64::try_from(n).ok().and_then(|n| n.checked_mul(512_000));
            let units = amount.map_or_else(|| "Data".into(), |bytes| format!("About {}", size(bytes)));
            format!("{units} {direction} by the host. Raw counts 512,000-byte units rounded up.")
        }
    }
}

fn warnings(value: Option<u64>) -> String {
    let flags = match value {
        Some(0) => return "The controller reports no active critical warnings.".into(),
        Some(bits @ 1..=255) => bits,
        _ => return "The controller's critical warning flags are unavailable.".into(),
    };
    let mut active = vec![];
    for (bit, meaning) in [
        (1, "low spare capacity"),
        (2, "temperature outside limits"),
        (4, "degraded reliability"),
        (8, "read-only media"),
        (16, "volatile memory backup failure"),
        (32, "unreliable persistent memory region"),
    ] {
        if flags & bit != 0 {
            active.push(meaning.to_owned());
        }
    }
    if flags & !63 != 0 {
        active.push(format!("unknown bits {:#x}", flags & !63));
    }
    format!("Active critical warnings include {}.", active.join(", "))
}
