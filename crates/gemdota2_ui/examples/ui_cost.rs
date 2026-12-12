//! The external driver times batches after mount and VPK release. All timestamps
//! here are explicit inputs, independent of machine time.
#[path = "../tests/common/mod.rs"]
mod common;

use gemdota2_ui::{Fonts, LayoutUnit as U, UiTime, Work};
use std::{
    hint::black_box,
    io::{self, BufRead},
    path::PathBuf,
    sync::Arc,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut ui = common::ability_bar();
    let mut fonts = Fonts::default();
    let dir =
        PathBuf::from(std::env::var_os("DOTA_DIR").ok_or("set DOTA_DIR")?).join("panorama/fonts");
    for (family, file) in [
        ("Radiance", "radiance-regular.otf"),
        ("RadianceM", "radiancem-regular.otf"),
    ] {
        fonts.add(family, 400, false, std::fs::read(dir.join(file))?.into())?;
    }
    ui.set_fonts(Arc::new(fonts));
    let slot = ui.resolve(ui.root(), "Ability0")?;
    let cooldown = ui.class("in_cooldown")?;
    let timer = ui.integer_var(slot, "cooldown_timer")?;
    ui.set_class(slot, &cooldown, true)?;
    ui.set_integer(&timer, 9)?;
    ui.flush();
    let point = [U::px(30), U::px(110)];
    println!(
        "{} {} {}",
        std::process::id(),
        ui.panels().len(),
        ui.panels().iter().filter(|p| p.geometry.visible).count()
    );
    let mut tick = 0;
    for line in io::stdin().lock().lines() {
        let line = line?;
        let count = match line.as_str() {
            "idle" => 50000,
            "hit" => 4096,
            "number" => 128,
            "class" => 32,
            _ => return Err("unknown cost case".into()),
        };
        let mut work = Work::default();
        for i in 0..count {
            tick += 4167;
            match line.as_str() {
                "hit" => {
                    black_box(ui.hit_test(black_box(point)));
                    continue;
                }
                "number" => ui.set_integer(&timer, 8 + (i & 1))?,
                "class" => ui.set_class(slot, &cooldown, i & 1 == 1)?,
                _ => (),
            }
            work = black_box(ui.present(UiTime::from_micros(black_box(tick)))?);
        }
        println!("{count} {work:?}");
    }
    Ok(())
}
