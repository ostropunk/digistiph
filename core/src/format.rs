//! Turns sizes, lengths and dates into text for the user.

/// The size of a file, such as "1.5 MB".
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

/// The length of a sound, such as "0.45 s", "12.3 s" or "3:05" (minutes and seconds).
pub fn duration(seconds: f64) -> String {
    let with_unit = |number: String| format!("{} s", crate::lang::decimal(number));
    match seconds {
        unix_secs if unix_secs < 9.995 => with_unit(format!("{unix_secs:.2}")),
        secs if secs < 59.95 => with_unit(format!("{secs:.1}")),
        secs => {
            let whole_secs = secs.round() as u64;
            format!("{}:{:02}", whole_secs / 60, whole_secs % 60)
        }
    }
}

/// The date, in the computer's time zone, of a time in seconds since 1970: "2026-12-25".
pub fn day(secs: i64) -> String {
    let date = glib::DateTime::from_unix_local(secs).and_then(|time| time.format("%Y-%m-%d"));
    date.map(Into::into).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_and_lengths() {
        assert_eq!(super::file_size(12), "12 B");
        assert_eq!(super::file_size(1_500_000), "1.5 MB");
        assert_eq!(super::file_size(27_000_000_000), "27 GB");
        assert_eq!(super::duration(0.449), "0.45 s");
        assert_eq!(super::duration(12.34), "12.3 s");
        assert_eq!(super::duration(59.96), "1:00");
        assert_eq!(super::duration(185.2), "3:05");
    }
}
