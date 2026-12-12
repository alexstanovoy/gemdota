//! One fixed-size linear coverage page per font set. A glyph is rasterized
//! once. Retain its bytes for a failed submission or a device reset.
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use gemdota2_gpu_types::glyph::{GlyphQuad, GlyphRegion, MaskWrite};
use gemdota2_ui::{
    Fonts, GlyphMask, RasterKey, Ratio,
    draw::{DrawList, Source},
};

#[derive(Debug, PartialEq, Eq)]
pub enum GlyphError {
    FontSet,
    NotGlyph,
    UnsupportedStyle,
    InvalidOutline,
    Full,
}

pub struct GlyphAtlas {
    fonts: Arc<Fonts>,
    page: [u16; 2],
    layer: u32,
    cursor: [u32; 2],
    next_row: u32,
    entries: BTreeMap<RasterKey, GlyphRegion>,
    masks: Vec<(GlyphRegion, GlyphMask)>,
    committed: usize,
}

impl GlyphAtlas {
    pub fn new(list: &DrawList, page: [u16; 2], layer: u32) -> Result<Self, GlyphError> {
        if page.iter().any(|&extent| extent < 3) {
            return Err(GlyphError::Full);
        }
        Ok(Self {
            fonts: list.font_set().clone(),
            page,
            layer,
            cursor: [1, 1],
            next_row: 1,
            entries: BTreeMap::new(),
            masks: Vec::new(),
            committed: 0,
        })
    }

    /// Resolve a glyph in original draw order. The caller still owns the
    /// enclosing clip stack and non-text ops of the retained display list.
    pub fn resolve(&mut self, list: &DrawList, index: u32) -> Result<GlyphQuad, GlyphError> {
        if !Arc::ptr_eq(&self.fonts, list.font_set()) {
            return Err(GlyphError::FontSet);
        }
        let q = list
            .quads()
            .get(index as usize)
            .ok_or(GlyphError::NotGlyph)?;
        let Source::Glyph { key, .. } = q.source else {
            return Err(GlyphError::NotGlyph);
        };
        if [q.brightness, q.saturation, q.contrast] != [Ratio::ONE; 3]
            || q.radius != 0
            || q.progress.is_some()
        {
            return Err(GlyphError::UnsupportedStyle);
        }
        let region = match self.entries.get(&key) {
            Some(placed) => *placed,
            None => self.insert(key)?,
        };
        Ok(GlyphQuad {
            region,
            corners: q.corners,
            clip: q.clip,
            srgb: q.tint,
        })
    }

    fn insert(&mut self, key: RasterKey) -> Result<GlyphRegion, GlyphError> {
        let mask = self
            .fonts
            .rasterize(key)
            .map_err(|_| GlyphError::InvalidOutline)?;
        let place = |origin| GlyphRegion::place(self.page, self.layer, origin, mask.size);
        let region = place(self.cursor)
            .or_else(|| place([1, self.next_row]))
            .ok_or(GlyphError::Full)?;
        let [x, y] = region.origin();
        self.cursor = [x + mask.size[0] + 2, y];
        self.next_row = self.next_row.max(y + mask.size[1] + 2);
        self.entries.insert(key, region);
        self.masks.push((region, mask));
        Ok(region)
    }

    pub fn pending(&self) -> impl ExactSizeIterator<Item = MaskWrite<'_>> {
        self.masks[self.committed..]
            .iter()
            .map(|(region, mask)| MaskWrite {
                region: *region,
                bytes: &mask.alpha,
            })
    }

    pub fn accepted(&mut self) {
        self.committed = self.masks.len();
    }
    pub fn invalidate(&mut self) {
        self.committed = 0;
    }
}
