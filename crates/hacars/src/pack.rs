//! Where the sounds and pictures come from: in a release, one pack file next to the program
//! (on macOS, in the app's `Resources`). While developing, the loose files in the source tree.
//!
//! The pack is a ZIP, made by `packaging/pack.py` from the files in `packaging/assets.txt`.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use bevy::asset::io::memory::{Dir, MemoryAssetReader};
use bevy::asset::io::{AssetSourceBuilder, AssetSourceId};
use bevy::prelude::*;

const PACK: &str = "hacars.pak";

/// Makes the pack the source of all assets, if there is one. It has to come before
/// `DefaultPlugins`. A pack that can't be read is no reason not to play.
pub fn open(app: &mut App) {
    let Some(path) = pack_places().into_iter().flatten().find(|p| p.is_file()) else { return };
    match read(&path) {
        Ok(root) => {
            let source = AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: root.clone() }));
            app.register_asset_source(AssetSourceId::Default, source);
        }
        Err(e) => eprintln!("{}: {e}. There will be no sound and no pictures.", path.display()),
    }
}

/// The folder with the loose files: next to the program, or in the source tree.
pub fn assets_dir() -> String {
    let dir = beside_program("assets").filter(|d| d.is_dir());
    let dir = dir.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("assets"));
    dir.to_string_lossy().into_owned()
}

/// In a macOS app, only programs may be next to the program, or it can't be signed.
fn pack_places() -> [Option<PathBuf>; 2] {
    let resources = cfg!(target_os = "macos").then(|| beside_program("../Resources")).flatten();
    [beside_program(PACK), resources.map(|r| r.join(PACK))]
}

fn beside_program(name: &str) -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(name))
}

/// Reads all of it into memory. It's small, and most of it is needed there anyway.
fn read(path: &Path) -> Result<Dir, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut pack = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let root = Dir::default();
    for i in 0..pack.len() {
        let mut entry = pack.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.enclosed_name().ok_or("a file name in it leads outside")?;
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|e| format!("{}: {e}", name.display()))?;
        root.insert_asset(&name, data);
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const LIST: &str = include_str!("../../../packaging/assets.txt");

    /// What the list leaves out is missing from every release, and only there.
    #[test]
    fn the_list_has_every_file_the_game_loads() {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let listed: Vec<&str> = LIST.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
        for file in &listed {
            assert!(assets.join(file).is_file(), "{file} is listed, but there's no such file");
        }
        for file in crate::audio::files().chain(crate::ui::pictures()) {
            assert!(listed.contains(&file), "{file} isn't in packaging/assets.txt");
        }
    }

    #[test]
    fn a_pack_is_read() {
        let path = std::env::temp_dir().join(format!("hacars-pack-{}.pak", std::process::id()));
        let mut pack = zip::ZipWriter::new(File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        pack.start_file("sounds/a.wav", stored).unwrap();
        pack.write_all(b"beep").unwrap();
        pack.finish().unwrap();
        let root = read(&path);
        std::fs::write(&path, b"not a pack").unwrap();
        let broken = read(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(root.unwrap().get_asset(Path::new("sounds/a.wav")).unwrap().value(), b"beep");
        assert!(broken.is_err());
    }
}
