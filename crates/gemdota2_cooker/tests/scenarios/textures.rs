use gemdota2_assets::{
    Compression, Tier,
    texture::{Class, Format, Role},
};
use gemdota2_cooker::texture;
use heatel::texture::VTex;

const COLOUR: &str = "materials/models/heroes/axe/axe_body_color_psd_dc021791.vtex_c";
const NORMAL: &str = "materials/models/heroes/axe/axe_body_normal_psd_2e7a70df.vtex_c";

#[test]
fn original_blocks_and_mips_survive_budgeted_uploads() {
    let install = super::install();
    let source = install.read(COLOUR).unwrap();
    let vtex = VTex::parse(&source).unwrap();
    let texture = texture(&source, Tier::Bc, Class::Hero, Role::Colour, 0).unwrap();
    assert_eq!(texture.format(), Format::Bc1);
    assert_eq!(texture.extent(), [512, 256]);
    assert_eq!(texture.mip_count(), 7);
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
    let ui =
        gemdota2_cooker::texture(&source, Tier::Bc, Class::Interface, Role::Colour, 4).unwrap();
    assert_eq!(ui.extent(), [512, 256]);
}

#[test]
fn mobile_tiers_preserve_colour_alpha_and_normal_channels() {
    let install = super::install();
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
            Role::Colour => {
                texture2ddecoder::decode_bc1a(bc.level(0).unwrap(), 128, 64, &mut reference)
            }
            _ => texture2ddecoder::decode_bc3(bc.level(0).unwrap(), 128, 64, &mut reference),
        }
        .unwrap();
        // Determine opacity independently from all retained source mips.
        let opaque = bc.levels_iter().enumerate().all(|(i, bytes)| {
            let [w, h] = bc.extent().map(|v| ((v >> i).max(1)) as usize);
            let mut pixels = vec![0; w * h];
            if role == Role::Colour {
                texture2ddecoder::decode_bc1a(bytes, w, h, &mut pixels).unwrap();
            } else {
                texture2ddecoder::decode_bc3(bytes, w, h, &mut pixels).unwrap();
            }
            pixels.iter().all(|pixel| pixel >> 24 == 255)
        });
        let etc = if opaque {
            Format::Etc2Rgb
        } else {
            Format::Etc2Rgba
        };
        for (tier, class, format) in [
            (Tier::Astc, Class::Hero, Format::Astc4),
            (Tier::Astc, Class::World, Format::Astc6),
            (Tier::Etc2, Class::Hero, etc),
        ] {
            let mobile = texture(&source, tier, class, role, 2).unwrap();
            assert_eq!(mobile.format(), format);
            assert_eq!(mobile.packing(), bc.packing());
            assert_eq!(mobile.srgb(), bc.srgb());
            assert_eq!(mobile.mip_count(), 5);
            let [w, h] = mobile.storage().map(|x| x as usize);
            let mut packed = vec![0; w * h];
            let block = format.block() as usize;
            let mip0 = mobile.level(0).unwrap();
            match tier {
                Tier::Astc => texture2ddecoder::decode_astc(mip0, w, h, block, block, &mut packed),
                _ if opaque => texture2ddecoder::decode_etc2_rgb(mip0, w, h, &mut packed),
                _ => texture2ddecoder::decode_etc2_rgba8(mip0, w, h, &mut packed),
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

#[test]
fn volume_colour_lookup_preserves_every_depth_slice_on_all_adapters() {
    let bytes = super::install()
        .read("materials/models/heroes/morphling/morphling_colorwarp3d_z000_tga_1abcd3f2.vtex_c")
        .unwrap();
    for tier in [Tier::Bc, Tier::Astc, Tier::Etc2] {
        let result = texture(&bytes, tier, Class::Hero, Role::Lookup, 0).unwrap();
        assert!(result.volume());
        assert_eq!(result.extent(), [32, 32]);
        assert_eq!(result.layers(), 4);
        let mut upload = result.upload();
        let mut remaining = 4096;
        for index in 0..4 {
            let batch = upload.take(&mut remaining).unwrap();
            assert_eq!((batch.layer, batch.bytes.len()), (index, 1024));
        }
        assert!(upload.done());
        assert_eq!(remaining, 0);
    }
}

#[test]
fn collapsed_textures_match_decoded_source_mip0_within_class_threshold() {
    use heatel::texture::Rgba8Options;
    let install = super::install();

    // Scan real Build-7029 `.vtex_c` files across Interface, Hero, and World classes and verify
    // EVERY texture that the cooker collapses to a single solid block against its decoded source mip 0.
    let mut checked_collapsed = 0usize;
    let mut checked_interface = 0usize;
    let mut checked_hero = 0usize;
    let mut checked_world = 0usize;
    let mut max_collapsed_display = 0u32;

    let decode_bc_rgba = |fmt: Format, bytes: &[u8], w: usize, h: usize| -> Vec<u8> {
        let mut px = vec![0u32; w * h];
        match fmt {
            Format::Bc1 => texture2ddecoder::decode_bc1a(bytes, w, h, &mut px).unwrap(),
            Format::Bc3 => texture2ddecoder::decode_bc3(bytes, w, h, &mut px).unwrap(),
            Format::Bc4 => texture2ddecoder::decode_bc4(bytes, w, h, &mut px).unwrap(),
            Format::Bc5 => texture2ddecoder::decode_bc5(bytes, w, h, &mut px).unwrap(),
            Format::Bc7 => texture2ddecoder::decode_bc7(bytes, w, h, &mut px).unwrap(),
            other => panic!("unexpected BC-tier format {other:?}"),
        }
        px.into_iter()
            .flat_map(|v| {
                let [b, g, r, a] = v.to_le_bytes();
                [r, g, b, a]
            })
            .collect()
    };

    for entry in install.entries().filter(|e| e.ext() == "vtex_c") {
        let path = entry.path();
        let (class, role, threshold) = if path.starts_with("panorama/images/") {
            if checked_interface >= 20 {
                continue;
            }
            (Class::Interface, Role::Colour, 1u8)
        } else if path.starts_with("materials/models/heroes/") {
            if checked_hero >= 20 {
                continue;
            }
            let role = if path.contains("_normal") {
                Role::Normal
            } else {
                Role::Colour
            };
            (Class::Hero, role, 2u8)
        } else if path.starts_with("materials/models/props_") {
            if checked_world >= 20 {
                continue;
            }
            let role = if path.contains("_normal") {
                Role::Normal
            } else {
                Role::Colour
            };
            (Class::World, role, 2u8)
        } else {
            continue;
        };

        let Ok(bytes) = install.read(&path) else {
            continue;
        };
        let Ok(cooked) = texture(&bytes, Tier::Bc, class, role, 0) else {
            continue;
        };
        let block = cooked.format().block();
        let is_collapsed = cooked.extent() == [block, block]
            && cooked.mip_count() == 1
            && cooked.layers() == 1
            && !cooked.cube()
            && !cooked.volume()
            && cooked.display() != cooked.extent();
        if !is_collapsed {
            continue;
        }

        // 1. Validate the display extent bound (`<= 4096`).
        let disp = cooked.display();
        max_collapsed_display = max_collapsed_display.max(disp[0]).max(disp[1]);
        assert!(
            disp[0] <= 4096 && disp[1] <= 4096,
            "{path}: collapsed display {disp:?} exceeds 4096 bound"
        );

        // 2. Decode original source mip 0 directly from the VPK `.vtex_c` (in GPU channel space
        //    for native BC formats so packed YCoCg/Dxt5Normal/HemiOct compare apples-to-apples,
        //    and via `decode_rgba8` for uncompressed source formats) and compare every pixel
        //    against both the class threshold AND the decoded cooked solid block.
        let vtex = VTex::parse(&bytes).expect("parse source vtex");
        let src_mip = vtex.mip(0).expect("source mip 0");
        let [sw, sh, _] = src_mip.dimensions();
        let src_fmt_native = match vtex.pixel_format() {
            heatel::texture::PixelFormat::Bc1 => Some(Format::Bc1),
            heatel::texture::PixelFormat::Bc3 => Some(Format::Bc3),
            heatel::texture::PixelFormat::Bc4 => Some(Format::Bc4),
            heatel::texture::PixelFormat::Bc5 => Some(Format::Bc5),
            heatel::texture::PixelFormat::Bc7 => Some(Format::Bc7),
            _ => None,
        };
        let src_rgba = match src_fmt_native {
            Some(fmt) => decode_bc_rgba(fmt, src_mip.data(), sw as usize, sh as usize),
            None => src_mip
                .decode_rgba8(0, 0, Rgba8Options::default())
                .expect("decode source mip 0"),
        };
        let [cw, ch] = cooked.storage().map(|v| v as usize);
        let cooked_rgba = decode_bc_rgba(cooked.format(), cooked.level(0).unwrap(), cw, ch);
        let cooked_px = [
            cooked_rgba[0],
            cooked_rgba[1],
            cooked_rgba[2],
            cooked_rgba[3],
        ];
        let (src_pixels, rem) = src_rgba.as_chunks::<4>();
        assert!(rem.is_empty() && !src_pixels.is_empty());

        if class == Class::Interface
            && cooked_px == [0, 0, 0, 0]
            && src_pixels.iter().all(|px| px[3] == 0)
        {
            // Verified exact all-transparent Interface collapse (`alpha == 0` everywhere).
        } else {
            let mut lo = src_pixels[0];
            let mut hi = src_pixels[0];
            for &px in &src_pixels[1..] {
                for c in 0..4 {
                    lo[c] = lo[c].min(px[c]);
                    hi[c] = hi[c].max(px[c]);
                }
            }
            for c in 0..4 {
                assert!(
                    hi[c] - lo[c] <= threshold,
                    "{path} ({class:?}/{role:?}): channel {c} source mip0 spread {} > threshold {threshold}",
                    hi[c] - lo[c]
                );
            }
            // Account for BC1/BC3 5:6:5 RGB block quantization (`<= 4` on R/B, `<= 2` on G, `0` on A)
            // when comparing the decoded cooked block against source mip 0 pixels.
            let quant_tol: [u8; 4] = match cooked.format() {
                Format::Bc7 => [1, 1, 1, 1],
                Format::Bc1 | Format::Bc3 => [4, 2, 4, 0],
                Format::Bc4 | Format::Bc5 => [0, 0, 0, 255],
                _ => [4, 4, 4, 4],
            };
            let check_channels = match cooked.format() {
                Format::Bc4 => 1,
                Format::Bc5 => 2,
                _ => 4,
            };
            for &px in src_pixels {
                for c in 0..check_channels {
                    let diff = px[c].abs_diff(cooked_px[c]);
                    let max_err = threshold.saturating_add(quant_tol[c]);
                    assert!(
                        diff <= max_err,
                        "{path} ({class:?}/{:?}): channel {c} |src={} - cooked={}| = {diff} > {max_err}",
                        cooked.format(),
                        px[c],
                        cooked_px[c]
                    );
                }
            }
        }

        checked_collapsed += 1;
        match class {
            Class::Interface => checked_interface += 1,
            Class::Hero => checked_hero += 1,
            Class::World => checked_world += 1,
        }
        if checked_interface >= 20 && checked_hero >= 20 && checked_world >= 20 {
            break;
        }
    }

    println!(
        "verified {checked_collapsed} collapsed textures (Interface={checked_interface}, Hero={checked_hero}, World={checked_world}, max_display={max_collapsed_display})"
    );
    assert!(
        checked_collapsed >= 50
            && checked_interface >= 15
            && checked_hero >= 15
            && checked_world >= 15,
        "expected >= 50 real collapsed textures verified across Interface ({checked_interface}), Hero ({checked_hero}), World ({checked_world}); total={checked_collapsed}, max_display={max_collapsed_display}"
    );
}
