//! A per-thread record of the `tracing` events tests assert on: every warning, every error and
//! every audit line, with its fields as text.

use std::cell::RefCell;
use std::sync::Once;

/// The audit target the bus writes one line to per audited invocation.
pub const AUDIT: &str = "capabilities::audit";

#[derive(Debug, Clone)]
pub struct Line {
    pub level: tracing::Level,
    pub target: String,
    /// Every field as `name=value `, a string value in quotes.
    pub text: String,
    /// The string-valued fields, unquoted.
    strings: Vec<(&'static str, String)>,
}

impl Line {
    /// The value of a string field, such as an audit line's `result`.
    pub fn str_field(&self, name: &str) -> Option<&str> {
        self.strings
            .iter()
            .find(|(field, _)| *field == name)
            .map(|(_, value)| value.as_str())
    }
}

thread_local! {
    static LINES: RefCell<Vec<Line>> = const { RefCell::new(Vec::new()) };
}

/// The global subscriber. A scoped one (`set_default`) misses events whenever another test
/// thread registers the callsite first, because `tracing` then caches it as disabled.
pub struct Log;

impl Log {
    /// Install the recorder once and return the lines this thread has written so far.
    pub fn all() -> Vec<Line> {
        static INSTALL: Once = Once::new();
        INSTALL.call_once(|| tracing::subscriber::set_global_default(Log).unwrap());
        LINES.with(|lines| lines.borrow().clone())
    }

    /// The error-level lines this thread has written so far.
    pub fn errors() -> Vec<Line> {
        Self::all()
            .into_iter()
            .filter(|line| line.level == tracing::Level::ERROR)
            .collect()
    }

    /// The warn-level lines this thread has written so far.
    pub fn warnings() -> Vec<Line> {
        Self::all()
            .into_iter()
            .filter(|line| line.level == tracing::Level::WARN)
            .collect()
    }

    /// The audit lines this thread has written so far.
    pub fn audits() -> Vec<Line> {
        Self::all()
            .into_iter()
            .filter(|line| line.target == AUDIT)
            .collect()
    }

    /// The `result` of each audit line this thread has written so far.
    pub fn audit_results() -> Vec<String> {
        Self::audits()
            .iter()
            .map(|line| line.str_field("result").unwrap_or_default().to_string())
            .collect()
    }
}

#[derive(Default)]
struct Fields {
    text: String,
    strings: Vec<(&'static str, String)>,
}

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.strings.push((field.name(), value.to_string()));
        self.record_debug(field, &value);
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.text
            .push_str(&format!("{}={:?} ", field.name(), value));
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let metadata = event.metadata();
        if *metadata.level() <= tracing::Level::WARN || metadata.target() == AUDIT {
            let mut fields = Fields::default();
            event.record(&mut fields);
            LINES.with(|lines| {
                lines.borrow_mut().push(Line {
                    level: *metadata.level(),
                    target: metadata.target().to_string(),
                    text: fields.text,
                    strings: fields.strings,
                })
            });
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}
