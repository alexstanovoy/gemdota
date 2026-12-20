//! Client-wide, strictly append-only overlay texture page registry shared across
//! Match HUD, Menu/Selection screens, and host-supplied pages.
//!
//! Slot layout:
//! - `0`: mutable glyph atlas (`OverlayPageId::ATLAS`)
//! - `1..OVERLAY_STATIC_PAGE_BASE`: reserved dynamic offscreen slots (B1 blur / `<DOTAScenePanel>`)
//! - `OVERLAY_STATIC_PAGE_BASE..`: append-only pack textures and owned pages (never renumbered)
use gemdota2_assets::{AssetState, Assets, Link, Pack, Texture, texture::Packing};
use gemdota2_draw::{
    OVERLAY_DYNAMIC_SLOT_COUNT, OVERLAY_STATIC_PAGE_BASE, OverlayPageId, OwnedPage, ResidencyKey,
};
use gemdota2_engine::api::PaintRegion;
use std::collections::BTreeMap;

/// Content source backing one slot in `OverlayPageRegistry`.
#[derive(Clone, Debug)]
pub enum OverlayPageSource {
    /// Slot `0`: mutable R8 glyph atlas.
    GlyphAtlas,
    /// Slots `1..OVERLAY_STATIC_PAGE_BASE`: reserved dynamic offscreen target slot.
    Dynamic(u32),
    /// Content-addressed cooked pack 2D texture.
    Pack(Link<Texture>),
    /// Host- or menu-supplied owned 2D image page.
    Owned(OwnedPage),
}

/// Client-wide append-only overlay page table with content-addressed per-page digest keys.
pub struct OverlayPageRegistry {
    generation: u64,
    entries: Vec<OverlayPageSource>,
    keys: Vec<ResidencyKey>,
    pack_index: BTreeMap<Link<Texture>, (OverlayPageId, bool)>,
}

impl Default for OverlayPageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayPageRegistry {
    #[must_use]
    pub fn new() -> Self {
        let mut entries = Vec::with_capacity(OVERLAY_STATIC_PAGE_BASE as usize);
        let mut keys = Vec::with_capacity(OVERLAY_STATIC_PAGE_BASE as usize);
        entries.push(OverlayPageSource::GlyphAtlas);
        keys.push(ResidencyKey::from_bytes(b"overlay.glyph_atlas"));
        for slot in 1..=OVERLAY_DYNAMIC_SLOT_COUNT {
            entries.push(OverlayPageSource::Dynamic(slot));
            keys.push(ResidencyKey::from_tagged(
                b"overlay.dynamic.",
                &slot.to_le_bytes(),
            ));
        }
        Self {
            generation: 0,
            entries,
            keys,
            pack_index: BTreeMap::new(),
        }
    }

    pub fn reset(&mut self) {
        let next_gen = self.generation.wrapping_add(1);
        *self = Self::new();
        self.generation = next_gen;
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn entries(&self) -> &[OverlayPageSource] {
        &self.entries
    }

    #[must_use]
    pub fn keys(&self) -> &[ResidencyKey] {
        &self.keys
    }

    /// Intern a resident 2D pack texture into the append-only registry without renumbering
    /// any previously assigned page. Returns `None` if the texture is unavailable or non-2D.
    pub fn register_pack_texture(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        link: Link<Texture>,
    ) -> Option<PaintRegion> {
        if let Some(&(page, ycocg)) = self.pack_index.get(&link) {
            return Some(PaintRegion::full(page.get(), 0, ycocg));
        }
        let key = pack.key(link)?;
        let AssetState::Ready(tex) = assets.get(key) else {
            return None;
        };
        if tex.cube() || tex.volume() {
            return None;
        }
        let page = OverlayPageId::new(self.entries.len() as u32);
        let ycocg = matches!(tex.packing(), Packing::YCoCg);
        self.entries.push(OverlayPageSource::Pack(link));
        self.keys.push(ResidencyKey::from_link(link));
        self.pack_index.insert(link, (page, ycocg));
        Some(PaintRegion::full(page.get(), 0, ycocg))
    }

    /// Append a host- or menu-supplied owned page and return its permanent `OverlayPageId`.
    pub fn register_owned_page(&mut self, page: OwnedPage) -> OverlayPageId {
        let id = OverlayPageId::new(self.entries.len() as u32);
        let key = hash_owned_page(&page);
        self.entries.push(OverlayPageSource::Owned(page));
        self.keys.push(key);
        id
    }
}

fn hash_owned_page(page: &OwnedPage) -> ResidencyKey {
    let mut h = blake3::Hasher::new();
    h.update(b"overlay.owned.");
    h.update(&page.size[0].to_le_bytes());
    h.update(&page.size[1].to_le_bytes());
    h.update(&page.display[0].to_le_bytes());
    h.update(&page.display[1].to_le_bytes());
    h.update(&page.layers.to_le_bytes());
    h.update(&page.mips.to_le_bytes());
    h.update(&[page.format as u8]);
    h.update(&(page.data.len() as u64).to_le_bytes());
    h.update(&page.data);
    ResidencyKey(*h.finalize().as_bytes())
}
