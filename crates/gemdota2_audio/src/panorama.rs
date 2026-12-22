//! Only collect literal bindings at cook time. The UI owns style transitions. It does not raise
//! what an action of a layout names, now, on a condition or after a while.
#[cfg(feature = "cook")]
use crate::Bindings;
use crate::{HookId, Hooks, Trigger};
#[cfg(feature = "cook")]
use heatel::panorama::{Layout, Stylesheet};

fn literal(value: &str) -> Option<&str> {
    let value = value.trim().trim_matches(['\'', '"']);
    (!value.is_empty()
        && value.len() <= 1024
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
    .then_some(value)
}

#[cfg(feature = "cook")]
impl Bindings {
    pub fn layout(&mut self, doc: &Layout) {
        let mut panels: Vec<_> = doc
            .root
            .iter()
            .chain(doc.snippets.iter().map(|s| &s.panel))
            .collect();
        while let Some(panel) = panels.pop() {
            panels.extend(&panel.children);
            for attr in &panel.attributes {
                if attr.name.starts_with("on") {
                    for suffix in attr.value.split("PlaySoundEffect").skip(1) {
                        if let Some(value) = suffix
                            .trim_start()
                            .strip_prefix('(')
                            .and_then(|s| s.split_once(')'))
                            .and_then(|(value, _)| literal(value))
                        {
                            self.panorama(value);
                        }
                    }
                } else if matches!(
                    attr.name.as_str(),
                    "sound" | "sound-out" | "toast_appear_sound"
                ) && let Some(value) = literal(&attr.value)
                {
                    self.panorama(value);
                }
            }
        }
    }

    pub fn stylesheet(&mut self, style: &Stylesheet) {
        for decl in style.rules.iter().flat_map(|rule| &rule.declarations) {
            if matches!(decl.property.as_str(), "sound" | "sound-out")
                && let Some(value) = literal(&decl.value)
            {
                self.panorama(value);
            }
        }
    }
}
impl Hooks {
    /// Called when the Panorama binder emits the resolved event name.
    pub fn panel_sound(&self, value: &str) -> Option<HookId> {
        self.lookup(Trigger::Panorama, literal(value)?)
    }
}
