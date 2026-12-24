//! Follow layout and stylesheet dependencies in source order. The host names
//! roots and decides which stylesheet images are needed before first paint.
use super::{Install, Plan, install::compiled, models::resource_file};
use crate::{Error, Result};
use gemdota2_assets::texture::{Class, Role};
use heatel::{
    Resource,
    panorama::{read_layout, read_style},
};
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
            if !install.contains(&path) {
                return Err(Error::MissingPanorama {
                    path,
                    origin: "stylesheet import".into(),
                });
            }
            self.source_panorama(&path)?;
            let css = read_style(&install.read(&path)?)?;
            queue.extend(css.imports.iter().map(|name| stylesheet(name)));
            if preload(&path) {
                for image in css.images {
                    let dims = (image.width > 0 && image.height > 0)
                        .then_some([u32::from(image.width), u32::from(image.height)]);
                    self.image_sized(&image.path, dims)?;
                }
            }
        }
        Ok(())
    }

    pub fn image(&mut self, path: &str) -> Result<()> {
        self.image_sized(path, None)
    }

    pub fn image_sized(&mut self, path: &str, svg_size: Option<[u32; 2]>) -> Result<()> {
        let _ = self.image_sized_ids(path, svg_size)?;
        Ok(())
    }

    pub fn image_sized_ids(
        &mut self,
        path: &str,
        svg_size: Option<[u32; 2]>,
    ) -> Result<Vec<gemdota2_assets::Id>> {
        let path = path
            .strip_prefix("s2r://")
            .or_else(|| path.strip_prefix("file://"))
            .unwrap_or(path);
        let name = path.strip_suffix("_c").unwrap_or(path);
        let mut ids = Vec::with_capacity(2);
        if name.ends_with(".vsvg") {
            ids.push(self.source_panorama(name)?.id());
            ids.push(
                self.texture_sized(name, Class::Interface, Role::Colour, svg_size)?
                    .id(),
            );
        } else if name.ends_with(".vmat") {
            ids.push(self.material(name, Class::Interface)?.id());
        } else {
            ids.push(
                self.texture_sized(path, Class::Interface, Role::Colour, svg_size)?
                    .id(),
            );
        }
        Ok(ids)
    }
}

/// A layout or a sheet without what only the tools of the game read, which is half of a sheet:
/// where each rule was in a source that nobody has (`SrMa`), and how it was compiled (`RED2`).
/// Any other file stays as it is.
pub(super) fn without_tool_data(file: Vec<u8>) -> Vec<u8> {
    let is_tool_data = |kind: &[u8; 4]| matches!(kind, b"SrMa" | b"RED2");
    let Ok(resource) = Resource::parse(&file) else {
        return file;
    };
    let blocks = resource.blocks();
    if !resource.trailing().is_empty() || !blocks.iter().any(|block| is_tool_data(&block.kind)) {
        return file;
    }
    let kept: Option<Vec<_>> = blocks
        .iter()
        .filter(|block| !is_tool_data(&block.kind))
        .map(|block| Some((block.kind, resource.bytes(block).ok()?)))
        .collect();
    let lean = kept.and_then(|kept| resource_file(resource.version(), &kept));
    lean.unwrap_or(file)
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
