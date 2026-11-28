//! Compose duration strings (`1h2m3s500ms`).

/// Parses a Go-style duration into nanoseconds.
pub(crate) fn parse_ns(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    let mut rest = text;
    let mut total: f64 = 0.0;
    while !rest.is_empty() {
        let number_end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let value: f64 = rest[..number_end].parse().ok()?;
        rest = &rest[number_end..];
        let unit_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let scale = match &rest[..unit_end] {
            "ns" => 1.0,
            "us" | "µs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            _ => return None,
        };
        total += value * scale;
        rest = &rest[unit_end..];
    }
    // Saturates at i64::MAX; a health-check interval never approaches it.
    Some(total as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compose_durations() {
        assert_eq!(parse_ns("5s"), Some(5_000_000_000));
        assert_eq!(parse_ns("1m30s"), Some(90_000_000_000));
        assert_eq!(parse_ns("500ms"), Some(500_000_000));
        assert_eq!(parse_ns("1.5s"), Some(1_500_000_000));
        for bad in ["", "5", "s", "5d"] {
            assert_eq!(parse_ns(bad), None, "{bad:?}");
        }
    }
}
