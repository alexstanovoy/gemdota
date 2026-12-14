//! Follow layout and stylesheet dependencies in source order. The host names
//! roots and decides which stylesheet images are needed before first paint.
use super::{Install, Plan, install::compiled};
use crate::{
    Error, Result,
    texture::{Class, Role},
};
use heatel::panorama::{read_layout, read_style};
use std::collections::BTreeSet;

impl Plan {
    /// `preload` is evaluated on the declaring compiled stylesheet path.
    /// Irrespective of this policy the stylesheet itself is always included.
    pub fn layouts<'a>(
        &mut self,
        install: &Install,
        roots: impl IntoIterator<Item = &'a str>,
        preload: impl Fn(&str) -> bool,
    ) -> Result<()> {
        let mut queue = BTreeSet::new();
        for name in roots {
            let path = compiled(name);
            self.source_panorama(&path)?;
            let layout = read_layout(&install.read(&path)?)?;
            for style in layout.styles {
                queue.insert(stylesheet(&style.path));
            }
            let mut panels = layout
                .root
                .iter()
                .chain(layout.snippets.iter().map(|s| &s.panel))
                .collect::<Vec<_>>();
            while let Some(panel) = panels.pop() {
                if let Some(raw) = panel.attr("src") {
                    let path = raw
                        .strip_prefix("s2r://")
                        .unwrap_or(raw)
                        .trim_end_matches("_c");
                    if path.ends_with(".vtex") || path.ends_with(".vsvg") {
                        self.image(path)?;
                        if path.ends_with(".vsvg") && install.contains(&compiled(path)) {
                            self.texture(path, Class::Interface, Role::Colour)?;
                        }
                    }
                }
                panels.extend(&panel.children);
            }
        }
        self.walk_stylesheets(install, queue, preload)
    }

    /// Schedule standalone compiled stylesheets and their transitive `@import` and image closures.
    pub fn stylesheets<'a>(
        &mut self,
        install: &Install,
        roots: impl IntoIterator<Item = &'a str>,
        preload: impl Fn(&str) -> bool,
    ) -> Result<()> {
        let queue: BTreeSet<String> = roots.into_iter().map(stylesheet).collect();
        self.walk_stylesheets(install, queue, preload)
    }

    fn walk_stylesheets(
        &mut self,
        install: &Install,
        mut queue: BTreeSet<String>,
        preload: impl Fn(&str) -> bool,
    ) -> Result<()> {
        let mut seen = BTreeSet::new();
        while let Some(path) = queue.pop_first() {
            if !seen.insert(path.clone()) {
                continue;
            }
            if seen.len() > 8192 {
                return Err(Error::Limit("stylesheet imports"));
            }
            self.source_panorama(&path)?;
            if !install.contains(&path) {
                continue;
            }
            let css = read_style(&install.read(&path)?)?;
            queue.extend(css.imports.iter().map(|name| stylesheet(name)));
            if preload(&path) {
                for image in css.images {
                    self.image(&image.path)?;
                    let clean = image
                        .path
                        .strip_prefix("s2r://")
                        .unwrap_or(&image.path)
                        .trim_end_matches("_c");
                    if clean.ends_with(".vsvg") && install.contains(&compiled(clean)) {
                        self.texture(clean, Class::Interface, Role::Colour)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn image(&mut self, path: &str) -> Result<()> {
        let path = path.strip_prefix("s2r://").unwrap_or(path);
        let name = path.strip_suffix("_c").unwrap_or(path);
        if name.ends_with(".vsvg") {
            self.source_panorama(name)?;
        } else if name.ends_with(".vmat") {
            self.material(name, Class::Interface)?;
        } else {
            self.texture(path, Class::Interface, Role::Colour)?;
        }
        Ok(())
    }
}

fn stylesheet(uri: &str) -> String {
    let path = uri
        .strip_prefix("s2r://")
        .or_else(|| uri.strip_prefix("file://"))
        .unwrap_or(uri)
        .replacen("{styles}/", "panorama/styles/", 1)
        .replacen("{resources}/", "panorama/", 1);
    if let Some(base) = path.strip_suffix(".css") {
        format!("{base}.vcss_c")
    } else {
        compiled(&path)
    }
}
