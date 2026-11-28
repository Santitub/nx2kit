//! `nx2-gui`: asset browser and mod workshop for Nintendo Switch 2 dumps.

mod app;
mod jobs;
mod preview;
mod tree;
mod util;
mod viewer;
#[path = "../../nx2-cli/src/zsdic.rs"]
mod zsdic;

const USAGE: &str =
    "usage: nx2-gui [ROM.nup] [--mod DIR] [--open ROMFS_PATH] [--section extract|mod]";

fn main() -> eframe::Result {
    let mut start = app::Start::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--mod" => start.mod_dir = args.next().map(Into::into),
            "--open" => start.open = args.next(),
            "--section" => start.modding = args.next().is_some_and(|s| s.starts_with("mod")),
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}\n{USAGE}");
                std::process::exit(2);
            }
            _ => start.rom = Some(a),
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("nx2kit · Switch 2 assets & mods (beta)")
            .with_app_id("nx2-gui")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "nx2-gui",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc, start)))),
    )
}
