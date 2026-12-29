//! A placement in a linear R8 atlas, in physical texels. The host clears
//! each new page to zero. A one-texel transparent border separates glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphRegion {
    page: [u16; 2],
    layer: u32,
    origin: [u16; 2],
    size: [u16; 2],
}

impl GlyphRegion {
    pub fn place(page: [u16; 2], layer: u32, origin: [u32; 2], size: [u32; 2]) -> Option<Self> {
        for i in 0..2 {
            if origin[i] == 0
                || size[i] == 0
                || origin[i].checked_add(size[i])? >= u32::from(page[i])
            {
                return None;
            }
        }
        Some(Self {
            page,
            layer,
            origin: origin.map(|v| v as u16),
            size: size.map(|v| v as u16),
        })
    }
    pub fn page(self) -> [u16; 2] {
        self.page
    }
    pub fn layer(self) -> u32 {
        self.layer
    }
    pub fn origin(self) -> [u32; 2] {
        self.origin.map(u32::from)
    }
    pub fn size(self) -> [u32; 2] {
        self.size.map(u32::from)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphQuad {
    pub region: GlyphRegion,
    pub corners: [[i32; 2]; 4],
    pub clip: [i32; 4],
    pub srgb: [u8; 4],
}

pub struct MaskWrite<'a> {
    pub region: GlyphRegion,
    pub bytes: &'a [u8],
}
