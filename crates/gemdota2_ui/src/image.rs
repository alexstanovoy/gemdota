use crate::{Error, LayoutUnit as U, PanelId, Ratio, Ui, cascade::Cascade};
use std::{num::NonZeroU32, sync::Arc};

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
}

/// Image metadata supplied by the asset service. Use display dimensions,
/// independent of resident mip level or texture tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    source: ImageSource,
    natural: Option<[u16; 2]>,
}

impl Image {
    pub fn loaded(id: TextureId, display: [u16; 2]) -> Option<Self> {
        (!display.contains(&0)).then_some(Self {
            source: ImageSource::Texture(id),
            natural: Some(display),
        })
    }

    pub fn source(&self) -> &ImageSource {
        &self.source
    }
    pub fn dimensions(&self) -> Option<[u16; 2]> {
        self.natural
    }

    pub(crate) fn stock(css: &Cascade, src: Option<&str>) -> Option<Self> {
        let path = src.filter(|p| !p.is_empty())?;
        let key = path.strip_prefix("s2r://").unwrap_or(path);
        let natural = css
            .images
            .get(key.strip_suffix("_c").unwrap_or(key))
            .copied();
        Some(Self {
            source: ImageSource::Stock(path.into()),
            natural,
        })
    }

    pub(crate) fn size(&self, scale: [Ratio; 2]) -> Option<[U; 2]> {
        let raw = self.natural?;
        let size = std::array::from_fn(|a| scale[a].apply(U::px(i32::from(raw[a]))));
        (size[0] > U::ZERO && size[1] > U::ZERO).then_some(size)
    }
}

impl Ui {
    /// Restore the XML image with None. Only a change of intrinsic dimensions
    /// can change a fit parent or the placement of siblings.
    pub fn bind_image(&mut self, id: PanelId, image: Option<Image>) -> Result<(), Error> {
        let i = self.check(id)?;
        let row = &mut self.rows[i];
        let new = image.or_else(|| Image::stock(&self.css, row.attr("src")));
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
}
