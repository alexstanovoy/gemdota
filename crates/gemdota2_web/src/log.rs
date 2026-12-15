use std::{fmt, sync::Once};
use tracing::{
    Event, Level, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id, Record},
};

struct WebConsoleSubscriber;

struct FieldFormatter {
    message: String,
    fields: String,
}

impl FieldFormatter {
    fn new() -> Self {
        Self {
            message: String::new(),
            fields: String::new(),
        }
    }

    fn finish(self, target: &str) -> String {
        match (self.message.is_empty(), self.fields.is_empty()) {
            (false, true) => format!("[{target}] {}", self.message),
            (true, false) => format!("[{target}] {}", self.fields),
            (false, false) => format!("[{target}] {} ({})", self.message, self.fields),
            (true, true) => format!("[{target}]"),
        }
    }
}

impl Visit for FieldFormatter {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message.push_str(&format!("{value:?}"));
        } else {
            if !self.fields.is_empty() {
                self.fields.push_str(", ");
            }
            self.fields.push_str(&format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            if !self.fields.is_empty() {
                self.fields.push_str(", ");
            }
            self.fields.push_str(&format!("{}={value}", field.name()));
        }
    }
}

impl Subscriber for WebConsoleSubscriber {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= Level::INFO
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let meta = event.metadata();
        if !self.enabled(meta) {
            return;
        }
        let mut fmt = FieldFormatter::new();
        event.record(&mut fmt);
        let line = wasm_bindgen::JsValue::from_str(&fmt.finish(meta.target()));
        match *meta.level() {
            Level::ERROR => web_sys::console::error_1(&line),
            Level::WARN => web_sys::console::warn_1(&line),
            Level::INFO => web_sys::console::log_1(&line),
            Level::DEBUG | Level::TRACE => {}
        }
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

pub(crate) fn init() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if let Err(err) = tracing::subscriber::set_global_default(WebConsoleSubscriber) {
            web_sys::console::warn_1(&wasm_bindgen::JsValue::from_str(&format!(
                "tracing subscriber already installed: {err}"
            )));
        }
    });
}
