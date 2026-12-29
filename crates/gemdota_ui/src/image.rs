use crate::{Error, LayoutUnit as U, PanelId, Ratio, Ui, cascade::Cascade};
use std::{num::NonZeroU32, sync::Arc};

/// Canonicalize a Panorama image URI (`s2r://`, `file://`, `{images}/...png`, `_c`)
/// into the `.vtex` / `.vsvg` key format stored in `.vcss_c` headers and host tables.
pub(crate) fn normalize_image_key(raw: &str) -> String {
    let path = raw
        .trim()
        .strip_prefix("s2r://")
        .or_else(|| raw.trim().strip_prefix("file://"))
        .unwrap_or(raw.trim());
    let path =
        path.replacen("{images}/", "panorama/images/", 1)
            .replacen("{resources}/", "panorama/", 1);
    let stem = path.strip_suffix("_c").unwrap_or(&path);
    match stem.rsplit_once('.') {
        Some((base, ext @ ("png" | "psd" | "tga" | "jpg"))) => format!("{base}_{ext}.vtex"),
        _ => stem.to_owned(),
    }
}

/// How an `<Image>` or portrait/icon panel fits its image inside the content box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageScaling {
    #[default]
    Stretch,
    Contain,
    Cover,
    FitX,
    FitY,
    None,
}

impl ImageScaling {
    pub fn parse(attr: Option<&str>, panel_kind: &str) -> Self {
        if let Some(raw) = attr {
            return match raw.trim().to_ascii_lowercase().as_str() {
                "stretch" => Self::Stretch,
                "stretch-to-fit-preserve-aspect" | "contain" => Self::Contain,
                "stretch-to-cover-preserve-aspect" | "cover" => Self::Cover,
                "stretch-to-fit-x-preserve-aspect" => Self::FitX,
                "stretch-to-fit-y-preserve-aspect" => Self::FitY,
                "none" => Self::None,
                _ => Self::Stretch,
            };
        }
        // Native Dota portrait/hero/ability/item image widgets preserve aspect via cover by default.
        if matches!(
            panel_kind,
            "DOTAPortrait" | "DOTAHeroImage" | "DOTAAbilityImage" | "DOTAItemImage"
        ) {
            Self::Cover
        } else {
            Self::Stretch
        }
    }
}

/// Texture handle scoped by the host to the mounted pack and epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureId(NonZeroU32);

impl TextureId {
    pub fn new(id: u32) -> Option<Self> {
        NonZeroU32::new(id).map(Self)
    }
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageSource {
    /// Original resource name from the XML, for pack resolution only.
    Stock(Arc<str>),
    Texture(TextureId),
    /// A picture that the host makes as the game runs, by its name.
    Live(Arc<str>),
}

/// Image metadata supplied by the asset service. Use display dimensions,
/// independent of resident mip level or texture tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    source: ImageSource,
    natural: Option<[u16; 2]>,
    uv_q16: Option<[u32; 4]>,
}

impl Image {
    pub fn loaded(id: TextureId, display: [u16; 2]) -> Option<Self> {
        (!display.contains(&0)).then_some(Self {
            source: ImageSource::Texture(id),
            natural: Some(display),
            uv_q16: None,
        })
    }

    /// Sub-rectangle of a resident sprite sheet texture (`uv_q16 = [u0, v0, u1, v1]` in `0..=65536`).
    pub fn loaded_region(id: TextureId, display: [u16; 2], uv_q16: [u32; 4]) -> Option<Self> {
        (!display.contains(&0) && uv_q16[2] > uv_q16[0] && uv_q16[3] > uv_q16[1]).then_some(Self {
            source: ImageSource::Texture(id),
            natural: Some(display),
            uv_q16: Some(uv_q16),
        })
    }

    /// A part of a picture that the host makes as the game runs.
    pub fn live(name: &str, display: [u16; 2], uv_q16: [u32; 4]) -> Option<Self> {
        let first = TextureId(NonZeroU32::MIN);
        let part = Self::loaded_region(first, display, uv_q16)?;
        Some(Self {
            source: ImageSource::Live(name.into()),
            ..part
        })
    }

    pub fn source(&self) -> &ImageSource {
        &self.source
    }
    pub fn dimensions(&self) -> Option<[u16; 2]> {
        self.natural
    }
    pub fn uv_q16(&self) -> Option<[u32; 4]> {
        self.uv_q16
    }

    /// Crop the right edge of the image's UV sub-rectangle proportionally to `ratio` (`0..=1`)
    /// so horizontal progress bars reveal a sprite sheet region left-to-right without squashing.
    #[must_use]
    pub fn with_cropped_width(&self, ratio: Ratio) -> Option<Self> {
        let clamped = ratio.raw().clamp(0, 65536);
        if clamped <= 0 {
            return None;
        }
        let base = self.uv_q16.unwrap_or([0, 0, 65536, 65536]);
        let span = i64::from(base[2]) - i64::from(base[0]);
        let right = (i64::from(base[0]) + (span * i64::from(clamped) + 32768) / 65536)
            .clamp(i64::from(base[0]) + 1, i64::from(base[2])) as u32;
        Some(Self {
            source: self.source.clone(),
            natural: self.natural,
            uv_q16: Some([base[0], base[1], right, base[3]]),
        })
    }

    pub(crate) fn stock_with_size(
        css: &Cascade,
        src: Option<&str>,
        explicit: Option<[u16; 2]>,
    ) -> Option<Self> {
        let path = src.filter(|p| !p.is_empty())?;
        let key = normalize_image_key(path);
        let natural = explicit.or_else(|| css.images.get(&key).copied());
        Some(Self {
            source: ImageSource::Stock(path.into()),
            natural,
            uv_q16: None,
        })
    }

    pub(crate) fn size(&self, scale: [Ratio; 2]) -> Option<[U; 2]> {
        let raw = self.natural?;
        let size = std::array::from_fn(|a| scale[a].apply(U::px(i32::from(raw[a]))));
        (size[0] > U::ZERO && size[1] > U::ZERO).then_some(size)
    }
}

impl Ui {
    /// Register display dimensions of a pack texture so CSS `background-size: contain/cover`
    /// and `<Image scaling="...">` preserve exact aspect ratios even when not listed in `.vcss_c`.
    pub fn register_image_size(&mut self, path: &str, display: [u16; 2]) {
        let _ = self.register_image_sizes([(path, display)]);
    }

    /// Batch-register display dimensions of pack textures. Returns `true` if any stored size changed,
    /// invalidating cached draw lists and re-measuring any stock `<Image>` panels without explicit sizes.
    pub fn register_image_sizes<I, P>(&mut self, entries: I) -> bool
    where
        I: IntoIterator<Item = (P, [u16; 2])>,
        P: AsRef<str>,
    {
        let mut changed: std::collections::BTreeMap<String, [u16; 2]> =
            std::collections::BTreeMap::new();
        for (path, display) in entries {
            if display[0] == 0 || display[1] == 0 {
                continue;
            }
            let key = normalize_image_key(path.as_ref());
            if self.css.images.insert(key.clone(), display) != Some(display) {
                changed.insert(key, display);
            }
        }
        if changed.is_empty() {
            return false;
        }
        self.order_revision = self.order_revision.wrapping_add(1);
        let mut layout_changed = false;
        for i in 0..self.rows.len() {
            let new_size = self.rows[i].image.as_ref().and_then(|img| {
                let ImageSource::Stock(p) = img.source() else {
                    return None;
                };
                let display = *changed.get(&normalize_image_key(p))?;
                (img.dimensions() != Some(display)).then_some(display)
            });
            let Some(display) = new_size else {
                continue;
            };
            let explicit = parse_xml_texture_size(
                self.rows[i].attr("texturewidth"),
                self.rows[i].attr("textureheight"),
            );
            if explicit.is_none() {
                if let Some(img) = &mut self.rows[i].image {
                    img.natural = Some(display);
                }
                self.invalidate(i, true);
                layout_changed = true;
            }
        }
        if layout_changed {
            self.flush();
        }
        true
    }

    pub fn image_dimensions(&self, path: &str) -> Option<[u16; 2]> {
        let key = normalize_image_key(path);
        self.css.images.get(&key).copied()
    }

    /// All stock image paths declared across mounted stylesheets (including
    /// backgrounds, opacity masks, inline styles, and hidden tooltips) and XML `src` attributes.
    pub fn stock_image_paths(&self) -> Vec<String> {
        let mut out = std::collections::BTreeSet::new();
        for key in self.css.images.keys() {
            out.insert(key.clone());
        }
        self.css.block_image_paths(&mut out);
        for node in &self.nodes {
            node.inline.image_paths(&mut out);
        }
        for row in &self.rows {
            if let Some(src) = row.attr("src").filter(|s| !s.is_empty()) {
                out.insert(normalize_image_key(src));
            }
            if let Some(ImageSource::Stock(path)) = row.image.as_ref().map(Image::source)
                && !path.is_empty()
            {
                out.insert(normalize_image_key(path));
            }
            if let Some(mask) = &row.style.opacity_mask {
                out.insert(normalize_image_key(&mask.path));
            }
            if let Some(bg) = row
                .style
                .property("background-image")
                .and_then(crate::draw::url)
                .filter(|s| !s.is_empty())
            {
                out.insert(normalize_image_key(bg));
            }
            for run in &row.runs {
                if let Some(img) = run.image.as_deref().filter(|s| !s.is_empty()) {
                    out.insert(normalize_image_key(img));
                }
            }
        }
        out.into_iter().collect()
    }

    /// Restore the XML image with None. Only a change of intrinsic dimensions
    /// can change a fit parent or the placement of siblings.
    pub fn bind_image(&mut self, id: PanelId, image: Option<Image>) -> Result<(), Error> {
        let i = self.check(id)?;
        let row = &mut self.rows[i];
        let explicit = parse_xml_texture_size(row.attr("texturewidth"), row.attr("textureheight"));
        let new = image.or_else(|| Image::stock_with_size(&self.css, row.attr("src"), explicit));
        if row.image == new {
            return Ok(());
        }
        let remeasure = row.image.as_ref().and_then(Image::dimensions)
            != new.as_ref().and_then(Image::dimensions);
        row.image = new;
        self.pending.push(id);
        if remeasure {
            self.invalidate(i, true);
        }
        Ok(())
    }

    /// Bind a hero image to a `DOTAHeroImage` (or hero portrait container),
    /// honoring its XML `heroimagestyle` attribute (`"portrait"`, `"icon"`, or
    /// stock default `"landscape"`).
    pub fn bind_hero_image(
        &mut self,
        id: PanelId,
        hero_key: Option<&str>,
        fallback: Option<Image>,
    ) -> Result<(), Error> {
        let i = self.check(id)?;
        let style = self.rows[i]
            .attr("heroimagestyle")
            .unwrap_or("landscape")
            .trim()
            .to_ascii_lowercase();
        let key = hero_key
            .map(crate::dialog::strip_noun_suffix)
            .filter(|k| !k.is_empty());
        let image = match (style.as_str(), key, fallback) {
            ("portrait", _, Some(img)) => Some(img),
            ("portrait", Some(k), None) => Image::stock_with_size(
                &self.css,
                Some(&format!("panorama/images/heroes/selection/{k}_png.vtex")),
                None,
            ),
            ("icon", Some(k), _) => Image::stock_with_size(
                &self.css,
                Some(&format!("panorama/images/heroes/icons/{k}_png.vtex")),
                None,
            ),
            (_, Some(k), _) => Image::stock_with_size(
                &self.css,
                Some(&format!("panorama/images/heroes/{k}_png.vtex")),
                None,
            ),
            (_, None, img) => img,
        };
        self.bind_image(id, image)
    }

    /// Update the `unit` target attribute on a `<DOTAScenePanel>` and mark it dirty for draw-list refresh.
    pub fn set_scene_unit(&mut self, id: PanelId, unit: Option<&str>) -> Result<(), Error> {
        let scene = self.check(id)?;
        if let Some(unit) = unit {
            self.stand_on_turntable(scene, unit);
        }
        self.set_drawn_attribute(id, "unit", unit)
    }

    /// Have a `<DOTAHeroMovie>` play the film of a hero, or nothing. The key of the hero's name does.
    pub fn set_film_hero(&mut self, id: PanelId, hero_key: Option<&str>) -> Result<(), Error> {
        let hero = hero_key.map(crate::dialog::strip_noun_suffix);
        self.set_drawn_attribute(id, "heroname", hero)
    }

    /// Sets an attribute that only what is drawn in the panel depends on.
    pub(crate) fn set_drawn_attribute(
        &mut self,
        id: PanelId,
        name: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        let i = self.check(id)?;
        let attributes = &mut self.rows[i].attributes;
        let known = attributes
            .iter()
            .position(|attribute| attribute.name.eq_ignore_ascii_case(name));
        match (known, value.filter(|value| !value.is_empty())) {
            (None, None) => return Ok(()),
            (Some(at), Some(value)) if attributes[at].value == value => return Ok(()),
            (Some(at), Some(value)) => attributes[at].value = value.to_owned(),
            (Some(at), None) => {
                attributes.remove(at);
            }
            (None, Some(value)) => attributes.push(heatel::panorama::Attribute {
                name: name.into(),
                value: value.to_owned(),
            }),
        }
        self.pending.push(id);
        Ok(())
    }
}

pub(crate) fn parse_xml_texture_size(w: Option<&str>, h: Option<&str>) -> Option<[u16; 2]> {
    let parse_dim = |s: &str| {
        s.trim()
            .strip_suffix("px")
            .unwrap_or(s.trim())
            .parse::<u16>()
            .ok()
            .filter(|&v| v > 0)
    };
    match (w.and_then(parse_dim), h.and_then(parse_dim)) {
        (Some(w), Some(h)) => Some([w, h]),
        (Some(w), None) => Some([w, w]),
        (None, Some(h)) => Some([h, h]),
        (None, None) => None,
    }
}
