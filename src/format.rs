//! Numbers as the user reads them.

/// "1.5 MB".
pub fn file_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    let units = ["B", "kB", "MB", "GB", "TB"];
    let mut unit = 0;
    while size >= 999.5 && unit < units.len() - 1 {
        size /= 1000.0;
        unit += 1;
    }
    let decimals = usize::from(unit > 0 && size < 9.95);
    format!("{} {}", crate::lang::decimal(format!("{size:.decimals$}")), units[unit])
}

/// "0.45 s", "12.3 s", "3:05".
pub fn length(seconds: f64) -> String {
    let point = |s: String| format!("{} s", crate::lang::decimal(s));
    match seconds {
        s if s < 9.995 => point(format!("{s:.2}")),
        s if s < 59.95 => point(format!("{s:.1}")),
        s => {
            let s = s.round() as u64;
            format!("{}:{:02}", s / 60, s % 60)
        }
    }
}

/// The day of a time in seconds, here: "2026-12-25".
pub fn day(secs: i64) -> String {
    let time = gtk::glib::DateTime::from_unix_local(secs).and_then(|t| t.format("%Y-%m-%d"));
    time.map(Into::into).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_and_lengths() {
        assert_eq!(super::file_size(12), "12 B");
        assert_eq!(super::file_size(1_500_000), "1.5 MB");
        assert_eq!(super::file_size(27_000_000_000), "27 GB");
        assert_eq!(super::length(0.449), "0.45 s");
        assert_eq!(super::length(12.34), "12.3 s");
        assert_eq!(super::length(59.96), "1:00");
        assert_eq!(super::length(185.2), "3:05");
    }
}
