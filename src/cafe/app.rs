//! Wii U entry point: platform start up, ROM selection, and the game launch the desktop `run`
//! performs.

use crate::{cafe::platform, device, retroachievements, ui, ui::SD_ROOT};
use std::path::{Path, PathBuf};

const ROM_EXTENSIONS: [&str; 8] = ["n64", "v64", "z64", "bin", "N64", "V64", "Z64", "BIN"];

pub fn main() {
    println!("[DEBUG-g64] main start");
    platform::init();
    println!("[DEBUG-g64] platform ready");
    let (close_tx, handle) = crate::create_runtime();
    println!("[DEBUG-g64] runtime ready");
    let _guard = handle.enter();

    if let Err(e) = run() {
        println!("gopher64: {e}");
    }

    let _ = close_tx.send(());
}

fn is_rom(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ROM_EXTENSIONS.contains(&e))
}

/// ROM named by `autoboot.txt` (first line), or the first ROM in `roms/`.
fn find_rom() -> Option<PathBuf> {
    let root = Path::new(SD_ROOT);
    if let Ok(text) = std::fs::read_to_string(root.join("autoboot.txt"))
        && let Some(line) = text.lines().next().map(str::trim)
        && !line.is_empty()
    {
        let path = Path::new(line);
        return Some(if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join("roms").join(path)
        });
    }
    let mut roms: Vec<PathBuf> = std::fs::read_dir(root.join("roms"))
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| is_rom(p))
        .collect();
    roms.sort();
    roms.into_iter().next()
}

fn run() -> std::io::Result<()> {
    println!("[DEBUG-g64] run start");
    let dirs = ui::get_dirs();
    std::fs::create_dir_all(&dirs.config_dir)?;
    std::fs::create_dir_all(&dirs.cache_dir)?;
    std::fs::create_dir_all(dirs.data_dir.join("saves"))?;
    std::fs::create_dir_all(dirs.data_dir.join("states"))?;
    std::fs::create_dir_all(Path::new(SD_ROOT).join("roms"))?;

    let Some(file_path) = find_rom() else {
        return Err(std::io::Error::other(format!(
            "no ROM found: put one in {SD_ROOT}/roms"
        )));
    };
    println!("[DEBUG-g64] dirs ok");
    println!("gopher64: loading {}", file_path.display());
    let Some(rom_contents) = device::get_rom_contents(&file_path) else {
        return Err(std::io::Error::other(format!(
            "could not read ROM file: {}",
            file_path.display()
        )));
    };

    let cheats = ui::config::Cheats::new()
        .cheats
        .get(&ui::storage::get_game_crc(&rom_contents))
        .cloned()
        .unwrap_or_default();

    println!("[DEBUG-g64] rom read: {} bytes", rom_contents.len());
    let mut device = device::Device::new(true);
    println!("[DEBUG-g64] device created");
    device.ui.video.fullscreen = true;

    let overclock = device.ui.config.emulation.overclock;
    let disable_expansion_pak = device.ui.config.emulation.disable_expansion_pak;
    device::run_game(
        &mut device,
        &rom_contents,
        ui::GameSettings {
            overclock,
            disable_expansion_pak,
            cheats,
            load_savestate_slot: None,
            rng_seed: None,
        },
        retroachievements::RAConfig::default(),
        None,
    );
    Ok(())
}
