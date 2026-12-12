use gemdota2_ui::{LayoutUnit as U, PhysicalPx, Rect, Viewport};

#[test]
fn pointer_and_box_share_the_same_1080_scale_and_safe_area() {
    let rect = Rect::px(10, 20, 300, 40);
    for scale in [1, 2, 4] {
        let vp = Viewport::new(1920 * scale + 48, 1080 * scale)
            .unwrap()
            .inset(24, 0, 24, 0)
            .unwrap();
        assert_eq!(vp.bounds(), Rect::px(0, 0, 1920, 1080));
        assert_eq!(
            vp.physical(rect).map(PhysicalPx::raw),
            [10 * scale + 24, 20 * scale, 300 * scale, 40 * scale].map(|p| p * 64)
        );
        assert!(rect.contains(vp.point(10 * scale + 24, 20 * scale)));
        assert!(!rect.contains(vp.point(310 * scale + 24, 20 * scale)));
        assert!(!rect.contains(vp.point(10 * scale + 24, 60 * scale)));
    }
    assert!(Viewport::new(0, 1080).is_none());
    assert!(
        Viewport::new(2560, 1080)
            .unwrap()
            .inset(0, 800, 0, 300)
            .is_none()
    );
    let wide = Viewport::new(2560, 1080).unwrap();
    assert_eq!(wide.bounds().size[0], U::px(2560));
    assert_eq!(
        wide.bounds().intersect(Rect::px(-5, 30, 6, 1200)),
        Rect::px(0, 30, 1, 1050)
    );
}
