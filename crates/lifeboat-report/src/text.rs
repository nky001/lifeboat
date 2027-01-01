//! Escaping.

/// Removes control characters (including ANSI escapes), which could rewrite a
/// terminal or make XML invalid. Newlines and tabs are kept.
pub(crate) fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .filter(|c| !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .filter(|c| !matches!(*c, '\u{fffe}' | '\u{ffff}'))
        .collect()
}

/// Makes untrusted text safe to print: control and text-direction characters are
/// removed, line breaks kept. Use it for anything that may quote a container.
pub fn printable(value: &str) -> String {
    clean(value)
}

/// A single line.
pub(crate) fn one_line(value: &str) -> String {
    clean(value).replace(['\n', '\t'], " ")
}

/// Escapes text for HTML and XML element and attribute positions.
pub(crate) fn escape(value: &str) -> String {
    let cleaned = clean(value);
    let mut out = String::with_capacity(cleaned.len());
    for c in cleaned.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// A duration for a person: whole seconds, and minutes beyond the first.
pub(crate) fn duration(ms: u64) -> String {
    let seconds = ms.saturating_add(500) / 1000;
    match (seconds / 60, seconds % 60) {
        (0, 0) => "under 1 s".into(),
        (0, s) => format!("{s} s"),
        (m, s) => format!("{m} min {s} s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_markup_and_strips_terminal_and_bidi_controls() {
        assert_eq!(escape("<a b=\"'&\">"), "&lt;a b=&quot;&#39;&amp;&quot;&gt;");
        assert_eq!(clean("ok\u{1b}[2J\u{7}\u{202e}x\n"), "ok[2Jx\n");
    }
}
