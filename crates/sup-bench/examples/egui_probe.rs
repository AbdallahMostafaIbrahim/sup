use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId};

fn main() {
    let ctx = Context::default();
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        let mut fonts = FontDefinitions::default();
        fonts
            .font_data
            .insert("Segoe".into(), FontData::from_owned(bytes).into());
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .unwrap()
            .insert(0, "Segoe".into());
        ctx.set_fonts(fonts);
    }
    let _ = ctx.run_ui(Default::default(), |ui| {
        for line in [sup_core::demo::MIXED, "كتاب"] {
            let galley = ui.fonts_mut(|f| {
                f.layout_no_wrap(line.into(), FontId::proportional(16.), Color32::WHITE)
            });
            for g in &galley.rows[0].glyphs {
                print!("{}@{:.0} ", g.chr, g.pos.x);
            }
            println!();
        }
    });
}
