use super::{Drive, Status};

impl Drive {
    pub(super) fn assess(&mut self) {
        let r = &self.reading;
        let warnings = r.critical_warning.unwrap_or_default();
        let spare_low = r.spare_percent.zip(r.spare_threshold_percent).is_some_and(|(n, min)| n < min);
        let critical = r.passed == Some(false) || r.prefail_warning || warnings != 0 || spare_low;
        let advice = &mut self.advice;
        if critical {
            let reason = if r.passed == Some(false) { "SMART health check failed." } else { "Drive warning." };
            advice.push(format!("{reason} Back up important files now. Check the drive before relying on it again."));
        }
        if r.prefail_warning {
            advice.push(
                "A pre-failure SMART attribute has reached its threshold. Check the manufacturer's diagnostics.".into(),
            );
        }
        if warnings & 1 != 0 || spare_low {
            advice.push("Available spare capacity is below the drive's threshold. Plan a replacement.".into());
        }
        if warnings & 2 != 0 || r.temperature_alarm == Some(true) {
            advice.push("Temperature is outside the drive's limits. Check cooling and ambient temperature.".into());
        }
        if warnings & 4 != 0 {
            advice.push("The controller reports degraded reliability. Plan a replacement.".into());
        }
        if warnings & 8 != 0 {
            advice.push("The drive has switched to read-only mode. Arrange a replacement.".into());
        }
        if warnings & 16 != 0 {
            advice.push("The controller reports a failure of its volatile memory backup. Seek service.".into());
        }
        if warnings & !31 != 0 {
            advice.push(format!("NVMe critical warning {warnings:#x}. Check the manufacturer's diagnostics."));
        }
        if r.endurance_used_percent.is_some_and(|n| n >= 100) {
            advice.push("Estimated write endurance has been reached. Review backups and plan a replacement.".into());
        }
        let old = self.previous.as_ref();
        for (name, current, previous, action) in [
            (
                "Media errors",
                r.media_errors,
                old.and_then(|s| s.media_errors),
                "Verify backups and monitor for new errors.",
            ),
            (
                "Pending sectors",
                r.pending_sectors,
                old.and_then(|s| s.pending_sectors),
                "Back up now. Some sectors may be unreadable.",
            ),
            (
                "Reallocated sectors",
                r.reallocated_sectors,
                old.and_then(|s| s.reallocated_sectors),
                "Verify backups and check whether the count keeps rising.",
            ),
            (
                "Offline uncorrectable sectors",
                r.offline_uncorrectable,
                old.and_then(|s| s.offline_uncorrectable),
                "Back up now and check the drive for unreadable data.",
            ),
        ] {
            if let Some(n) = current.filter(|&n| n > 0) {
                let message = match previous {
                    Some(was) if n > was => format!("{name} increased from {was} to {n} since the previous check."),
                    _ => format!("{name} reported ({n})."),
                };
                advice.push(format!("{message} {action}"));
            }
        }
        self.status = if critical {
            Status::Critical
        } else if !advice.is_empty() {
            Status::Attention
        } else if r.problem.is_none() && (r.passed == Some(true) || r.critical_warning == Some(0)) {
            Status::Passed
        } else {
            Status::Unavailable
        };
        if let Some((link, max)) = self.pcie_link.as_ref().zip(self.pcie_max.as_ref())
            && link != max
        {
            advice.push("PCIe link differs from the device maximum. If performance is low, recheck under load and verify the slot's limits.".into());
        }
    }
}
