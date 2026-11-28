//! Terminal output. Results go to stdout; progress and diagnostics to stderr.

use std::io::{IsTerminal, Write};

use lifeboat_core::lifecycle::RunState;
use lifeboat_engine::Progress;
use lifeboat_report::Style;

use crate::args::{ColorChoice, Global};

/// Output settings.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ui {
    pub(crate) json: bool,
    pub(crate) quiet: bool,
    pub(crate) style: Style,
}

impl Ui {
    pub(crate) fn new(global: &Global) -> Self {
        // https://no-color.org
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let color = match global.color {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => !no_color && std::io::stdout().is_terminal(),
        };
        Self {
            json: global.json,
            quiet: global.quiet,
            style: if color { Style::Color } else { Style::Plain },
        }
    }

    /// Writes result text to stdout. A closed pipe (`| head`) is not an error.
    pub(crate) fn out(&self, text: &str) {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        if !text.ends_with('\n') {
            let _ = stdout.write_all(b"\n");
        }
    }

    /// A progress or status line on stderr.
    pub(crate) fn note(&self, text: &str) {
        if !self.quiet {
            let _ = writeln!(std::io::stderr(), "{text}");
        }
    }

    /// A message that is shown even in quiet mode.
    pub(crate) fn warn(&self, text: &str) {
        let _ = writeln!(std::io::stderr(), "{text}");
    }

    pub(crate) fn json_value(&self, value: &impl serde::Serialize) -> Result<(), String> {
        let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
        self.out(&text);
        Ok(())
    }

    /// Asks the user to pick one of `options`. Returns `None` when there is no
    /// one to ask or the answer is not a listed number.
    pub(crate) fn choose(&self, question: &str, options: &[String]) -> Option<usize> {
        if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
            return None;
        }
        let mut stderr = std::io::stderr();
        let _ = writeln!(stderr, "{question}");
        for (index, option) in options.iter().enumerate() {
            let _ = writeln!(stderr, "  {}) {option}", index + 1);
        }
        let _ = write!(stderr, "number: ");
        let _ = stderr.flush();
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).ok()?;
        pick(&answer, options.len())
    }

    /// Asks a yes/no question. Returns `None` when there is no one to ask.
    pub(crate) fn confirm(&self, question: &str) -> Option<bool> {
        if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
            return None;
        }
        let mut stderr = std::io::stderr();
        let _ = write!(stderr, "{question} [y/N] ");
        let _ = stderr.flush();
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).ok()?;
        Some(matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "y" | "yes"
        ))
    }
}

/// Converts a one-based answer into an index.
fn pick(answer: &str, count: usize) -> Option<usize> {
    let number: usize = answer.trim().parse().ok()?;
    (1..=count).contains(&number).then(|| number - 1)
}

/// Plain line-by-line progress: readable in terminals, CI logs and screen
/// readers alike.
#[derive(Debug)]
pub(crate) struct LineProgress {
    pub(crate) ui: Ui,
}

impl Progress for LineProgress {
    fn state(&self, state: RunState) {
        self.ui.note(&format!("==> {}", state.as_str()));
    }

    fn step(&self, message: &str) {
        // Service names come from the deployment; keep them on one line.
        let clean: String = message.chars().filter(|c| !c.is_control()).collect();
        self.ui.note(&format!("    {clean}"));
    }
}

#[cfg(test)]
mod tests {
    use super::pick;

    #[test]
    fn only_listed_numbers_are_accepted() {
        assert_eq!(pick(" 2\n", 3), Some(1));
        for bad in ["0", "4", "-1", "", "two"] {
            assert_eq!(pick(bad, 3), None, "{bad:?}");
        }
    }
}
