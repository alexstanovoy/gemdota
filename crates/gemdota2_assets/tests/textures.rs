#![cfg(all(feature = "cook", not(target_arch = "wasm32")))]

use gemdota2_assets::{
    Compression, Tier,
    cook::{Install, texture},
    texture::{Class, Format, Role},
};
use heatel::texture::VTex;

const COLOUR: &str = "materials/models/heroes/axe/axe_body_color_psd_dc021791.vtex_c";
const NORMAL: &str = "materials/models/heroes/axe/axe_body_normal_psd_2e7a70df.vtex_c";

#[test]
fn original_blocks_and_mips_survive_budgeted_uploads() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    let source = install.read(COLOUR).unwrap();
    let vtex = VTex::parse(&source).unwrap();
    let texture = texture(&source, Tier::Bc, Class::Hero, Role::Colour, 0).unwrap();
    assert_eq!(texture.format(), Format::Bc1);
    assert_eq!(texture.extent(), [512, 256]);
    assert_eq!(texture.levels().len(), 7);
    let mut upload = texture.upload();
    let mut actual = Vec::new();
    while !upload.done() {
        let mut budget = 1700;
        while let Some(chunk) = upload.take(&mut budget) {
            assert_eq!(chunk.bytes.len(), chunk.row_bytes * chunk.block_rows);
            actual.extend_from_slice(chunk.bytes);
        }
        assert!(budget < 1700);
    }
    let expected = (0..7)
        .flat_map(|i| vtex.mip(i).unwrap().data())
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    assert_eq!(texture.gpu_bytes(), expected.len());
    let ui = gemdota2_assets::cook::texture(&source, Tier::Bc, Class::Interface, Role::Colour, 4)
        .unwrap();
    assert_eq!(ui.extent(), [512, 256]);
}

#[test]
fn mobile_tiers_preserve_colour_alpha_and_normal_channels() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    let adapter = Compression {
        bc: false,
        astc: true,
        etc2: true,
    };
    assert_eq!(
        adapter.select(&[Tier::Bc, Tier::Astc, Tier::Etc2]).unwrap(),
        Tier::Astc
    );
    assert!(Compression::default().select(&[Tier::Etc2]).is_err());
    for (path, role) in [(COLOUR, Role::Colour), (NORMAL, Role::Normal)] {
        let source = install.read(path).unwrap();
        let bc = texture(&source, Tier::Bc, Class::Hero, role, 2).unwrap();
        assert_eq!(bc.extent(), [128, 64]);
        let mut reference = vec![0; 128 * 64];
        match role {
            Role::Colour => texture2ddecoder::decode_bc1a(&bc.levels()[0], 128, 64, &mut reference),
            _ => texture2ddecoder::decode_bc3(&bc.levels()[0], 128, 64, &mut reference),
        }
        .unwrap();
        for (tier, class, format) in [
            (Tier::Astc, Class::Hero, Format::Astc4),
            (Tier::Astc, Class::World, Format::Astc6),
            (Tier::Etc2, Class::Hero, Format::Etc2Rgba),
        ] {
            let mobile = texture(&source, tier, class, role, 2).unwrap();
            assert_eq!(mobile.format(), format);
            assert_eq!(mobile.packing(), bc.packing());
            assert_eq!(mobile.srgb(), bc.srgb());
            assert_eq!(mobile.levels().len(), 5);
            let [w, h] = mobile.storage().map(|x| x as usize);
            let mut packed = vec![0; w * h];
            let block = format.block() as usize;
            match tier {
                Tier::Astc => texture2ddecoder::decode_astc(
                    &mobile.levels()[0],
                    w,
                    h,
                    block,
                    block,
                    &mut packed,
                ),
                _ => texture2ddecoder::decode_etc2_rgba8(&mobile.levels()[0], w, h, &mut packed),
            }
            .unwrap();
            let mut errors = [0u64; 4];
            for (i, pixel) in reference.iter().enumerate() {
                let decoded = packed[(i / 128) * w + i % 128].to_le_bytes();
                for (c, component) in pixel.to_le_bytes().into_iter().enumerate() {
                    errors[c] += u64::from(decoded[c].abs_diff(component));
                }
            }
            // Lossy codecs. Check every original channel independently, including alpha.
            assert!(
                errors.iter().all(|e| *e <= 12 * 128 * 64),
                "{role:?} {format:?} {errors:?}"
            );
        }
    }
}
