use gemdota2_engine::api::{GlyphAtlas, GlyphError};
use gemdota2_render::{Delta, Quad};
use gemdota2_testkit::{Expected, Install, expect};
use gemdota2_ui::{DocumentId, Fonts, Ui, Viewport};
use heatel::panorama::{Attribute, Layout, Panel};

fn label() -> Ui {
    let mut fonts = Fonts::default();
    let bytes = Install::open().read("vgui/fonts/arial.ttf").unwrap();
    fonts.add_opentype(bytes.into()).unwrap();
    let layout = Layout {
        root: Some(Panel {
            kind: "Label".into(),
            attributes: [("text", "IIX"), ("style", "font-size:32px;color:#ff0000;")]
                .into_iter()
                .map(|(name, value)| Attribute {
                    name: name.into(),
                    value: value.into(),
                })
                .collect(),
            ..Panel::default()
        }),
        ..Layout::default()
    };
    let mut ui = Ui::new(
        DocumentId::new(12).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| None,
    )
    .unwrap();
    ui.set_fonts(fonts.into());
    ui.flush();
    ui
}

#[test]
fn installed_glyphs_share_a_guttered_atlas_and_publish_tight_rows_before_quads() {
    let ui = label();
    let list = ui.draw_list();
    let mut atlas = GlyphAtlas::new(&list, [16, 32], 3).unwrap();
    let first = atlas.resolve(&list, 0).unwrap();
    let second = atlas.resolve(&list, 1).unwrap();
    expect(
        first.region,
        Expected::contract("repeated glyph shares coverage", second.region),
    );
    expect(
        first.corners,
        Expected::contract(
            "physical bounds with arial.ttf bearing",
            [[128, 320], [384, 320], [384, 1792], [128, 1792]],
        ),
    );
    expect(
        atlas.resolve(&list, 2).err(),
        Expected::contract("oversize glyph", Some(GlyphError::Full)),
    );
    expect(
        atlas.pending().len(),
        Expected::contract("failed allocation and repeated glyph add no writes", 1),
    );
    let Delta::Atlas {
        layer,
        origin,
        size,
        bytes,
    } = Delta::from(atlas.pending().next().unwrap())
    else {
        panic!("expected an atlas upload")
    };
    expect(
        (layer, origin, size, bytes.len()),
        Expected::contract(
            "one texel gutter, tight R8 payload",
            (3, [1, 1], [4, 23], 92),
        ),
    );
    expect(
        &bytes[..4],
        Expected::contract(
            "installed Arial capital I cap, declared as 32 px and drawn at 31",
            &[5, 48, 48, 40][..],
        ),
    );
    let quad = Quad::from(first);
    expect(
        (quad.mask, quad.layer, quad.corners, quad.clip),
        Expected::contract(
            "physical geometry preserved",
            (true, 3, first.corners, first.clip),
        ),
    );
    expect(
        quad.uv,
        Expected::contract(
            "normalized texel boundaries",
            [1. / 16., 1. / 32., 5. / 16., 24. / 32.],
        ),
    );
    expect(
        quad.tint,
        Expected::contract("straight red, linear render space", [1., 0., 0., 1.]),
    );
    let other = label().draw_list();
    expect(
        atlas.resolve(&other, 0).err(),
        Expected::contract(
            "a different mount cannot alias a font slot",
            Some(GlyphError::FontSet),
        ),
    );
    atlas.accepted();
    expect(
        atlas.pending().len(),
        Expected::contract("accepted atlas is idle", 0),
    );
    atlas.invalidate();
    expect(
        atlas.pending().len(),
        Expected::contract(
            "device loss republishes masks without changing placements",
            1,
        ),
    );
}
