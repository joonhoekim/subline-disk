//! ATA IDs and raw encodings vary by model. Match the names from smartctl's drive database.
use crate::health::Attribute;

pub(super) fn describe(a: &Attribute) -> String {
    let mut text = measurement(&a.name, &a.raw);
    // smartctl compares the normalized value with the threshold, never the raw field.
    match (a.value, a.threshold) {
        (_, Some(0)) => text.push_str(" No active threshold."),
        (Some(value @ 1..=254), Some(limit @ 1..=254)) => {
            let sign = match value.cmp(&limit) {
                std::cmp::Ordering::Less => "<",
                std::cmp::Ordering::Equal => "=",
                std::cmp::Ordering::Greater => ">",
            };
            text.push_str(&format!(" Normalized {value} {sign} {limit}."));
            if value > limit && a.worst.is_some_and(|worst| (1..=limit).contains(&worst)) {
                text.push_str(" The worst value reached the threshold.");
            }
        }
        (Some(_), None) => text.push_str(" No threshold reported."),
        (_, Some(_)) => text.push_str(" Cannot compare the normalized value."),
        _ => {}
    }
    text
}

fn measurement(name: &str, raw: &str) -> String {
    let missing = raw.is_empty() || raw == "—";
    let count = |unit: &str, detail: &str| match raw.parse::<u64>() {
        Ok(0) => format!("No {unit}s {detail}."),
        Ok(n) => format!("{n} {unit}{} {detail}.", if n == 1 { "" } else { "s" }),
        Err(_) if missing => format!("Counts {unit}s {detail}. Count unavailable."),
        Err(_) => format!("Counts {unit}s {detail}. Raw format varies by model."),
    };
    let label = match name {
        "Reallocated_Sector_Ct" | "Reallocated_Sector_Count" => return count("sector", "remapped"),
        "Reallocated_Event_Count" | "Reallocation_Event_Count" => return count("attempt", "to remap sectors"),
        "Current_Pending_Sector" | "Current_Pending_Sector_Count" => {
            return count("sector", "awaiting remap");
        }
        "Offline_Uncorrectable" | "Offline_Uncorrectable_Sector_Ct" => {
            return count("uncorrectable sector", "found during offline checks");
        }
        "Reported_Uncorrect" | "Reported_Uncorrectable_Errors" => {
            return count("uncorrectable error", "reported to the host");
        }
        "UDMA_CRC_Error_Count" | "Interface_CRC_Error_Count" => {
            return count("checksum error", "detected on the drive link");
        }
        "Power_On_Hours" => return count("hour", "of powered operation"),
        "Power_Cycle_Count" => return count("power cycle", "recorded"),
        "Start_Stop_Count" => return count("spindle start/stop cycle", "recorded"),
        "Load_Cycle_Count" => return count("head load/unload cycle", "recorded"),
        "Spin_Retry_Count" => return count("extra attempt", "to spin up"),
        "Power-Off_Retract_Count" => return count("head retraction", "at power-off"),
        "Unexpected_Power_Loss_Ct" | "Unexpect_Power_Loss_Ct" | "Unexpected_Power_Loss_Count" => {
            return count("unexpected power loss event", "recorded");
        }
        "Used_Rsvd_Blk_Cnt_Tot" => return count("reserve block", "used"),
        "Unused_Rsvd_Blk_Cnt_Tot" => return count("reserve block", "still available"),
        "Program_Fail_Cnt_Total" | "Program_Fail_Count_Chip" => return count("flash programming failure", "recorded"),
        "Erase_Fail_Count_Total" | "Erase_Fail_Count_Chip" => return count("flash erase failure", "recorded"),
        "Temperature_Celsius" | "Airflow_Temperature_Cel" | "Airflow_Temperature_Celsius" => {
            let sensor = if name.starts_with("Airflow") { "Airflow" } else { "Drive" };
            if let Ok(t) = raw.split(" (").next().unwrap_or_default().parse::<i8>() {
                return format!("{sensor} temperature is {t}°C.");
            }
            return if missing {
                format!("{sensor} temperature in °C is unavailable.")
            } else {
                format!("{sensor} temperature in °C. Raw may include other readings.")
            };
        }
        "Raw_Read_Error_Rate" | "Read_Soft_Error_Rate" => "Read error rate. Raw may combine several counters.",
        "Seek_Error_Rate" => "Head positioning errors. Raw may combine several counters.",
        "Hardware_ECC_Recovered" => "Errors corrected by hardware. Raw encoding varies by model.",
        "Command_Timeout" => "Commands that timed out. Raw may combine several counters.",
        "End-to-End_Error" => "Data integrity errors inside the drive. Raw encoding varies by model.",
        "Spin_Up_Time" => "Time for the spindle to reach operating speed. Units vary by model.",
        "Wear_Leveling_Count" | "Media_Wearout_Indicator" => "Flash wear. The manufacturer defines the scale.",
        "SSD_Life_Left" | "Percent_Lifetime_Remain" => {
            "Estimated remaining endurance. The manufacturer defines the scale."
        }
        "Total_LBAs_Written" | "Host_Writes" => "Cumulative host writes. Bytes per raw unit vary by model.",
        "Total_LBAs_Read" | "Host_Reads" => "Cumulative host reads. Bytes per raw unit vary by model.",
        _ => "Raw units unknown.",
    };
    if missing { format!("{label} Raw value unavailable.") } else { label.into() }
}
