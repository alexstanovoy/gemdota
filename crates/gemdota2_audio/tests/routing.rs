mod support;
use gemdota2_audio::Routing;
use support::Install;

#[test]
#[ignore = "requires the original build 6997 archives"]
fn path_order_priorities_and_pause_mix_follow_soundmixers() {
    let install = Install::open();
    let routing = Routing::read(
        &install.read("scripts/soundmixers.txt").unwrap(),
        Some(&install.read("sounds/graphs/__main__.vmix_c").unwrap()),
    )
    .unwrap();
    assert_eq!(
        (
            routing.group_count(),
            routing.mix_count(),
            routing.layer_count()
        ),
        (26, 4, 13)
    );
    let id = |name| routing.group(name).unwrap();
    for (name, priority) in [
        ("Announcer", 60),
        ("Ultimates", 60),
        ("Music", 45),
        ("VO", 50),
        ("UI", 50),
        ("Weapons", 50),
        ("Creeps", 40),
    ] {
        assert_eq!(routing.priority(id(name)), priority);
    }
    assert_eq!(
        routing.route(
            "USEPATHMATCH",
            "sounds/weapons/creep/shared/",
            "",
            80_000_000
        ),
        Some(id("Creeps"))
    );
    let paused = routing.mix("Paused_Mix").unwrap();
    assert_eq!(routing.gain_millionths(paused, id("Weapons")), 0);
    assert_eq!(routing.gain_millionths(paused, id("UI")), 400_000);
}
