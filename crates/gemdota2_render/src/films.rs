//! The pictures of films in the overlay slots reserved for them.
use crate::Error;
use gemdota2_draw::{FilmPicture, ResidencyKey};
use gemdota2_video::MAX_SIDE;
use wgpu::{Device, Queue, Texture, TextureFormat, TextureUsages, TextureView};

/// One slot. The texture stays while pictures of the same size follow each other.
#[derive(Default)]
pub(crate) struct FilmSlot {
    shown: Option<(Texture, ResidencyKey)>,
}

/// What a slot needs after a picture was put in it.
pub(crate) enum Change {
    None,
    /// The overlay samples this from now on. The slot holds so many bytes more.
    View(TextureView, i64),
    /// The overlay samples nothing from now on. The slot holds so many bytes more.
    Empty(i64),
}

impl FilmSlot {
    pub fn show(
        &mut self,
        device: &Device,
        queue: &Queue,
        picture: Option<&FilmPicture>,
    ) -> Result<Change, Error> {
        let Some(picture) = picture else {
            let released = self.bytes();
            return Ok(match self.shown.take() {
                Some(_) => Change::Empty(-released),
                None => Change::None,
            });
        };
        let [width, height] = picture.size;
        let [across, down] = picture.size.map(|side| side as usize);
        let is_sound = (1..=MAX_SIDE).contains(&across)
            && (1..=MAX_SIDE).contains(&down)
            && picture.pixels.len() == across * down * 4;
        if !is_sound {
            return Err(Error::Invalid("film picture"));
        }
        let held = self.bytes();
        let known = self.shown.take();
        let is_same = |(_, key): &(Texture, ResidencyKey)| *key == picture.key;
        if let Some(shown) = known.as_ref().filter(|shown| is_same(shown)) {
            self.shown = Some(shown.clone());
            return Ok(Change::None);
        }
        let fits = |(texture, _): &(Texture, ResidencyKey)| {
            [texture.width(), texture.height()] == picture.size
        };
        let kept = known.filter(fits).map(|(texture, _)| texture);
        let is_new = kept.is_none();
        let texture = kept.unwrap_or_else(|| texture(device, picture.size));
        queue.write_texture(
            texture.as_image_copy(),
            &picture.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            texture.size(),
        );
        let change = if is_new {
            let view = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
            Change::View(view, i64::from(width * height * 4) - held)
        } else {
            Change::None
        };
        self.shown = Some((texture, picture.key));
        Ok(change)
    }

    fn bytes(&self) -> i64 {
        let texture = self.shown.as_ref().map(|(texture, _)| texture);
        texture.map_or(0, |texture| {
            i64::from(texture.width() * texture.height() * 4)
        })
    }
}

fn texture(device: &Device, [width, height]: [u32; 2]) -> Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("film"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    })
}
