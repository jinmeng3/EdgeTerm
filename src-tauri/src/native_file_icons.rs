use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, TextureOptions, Ui};
use serde::Deserialize;

use crate::model::FileEntry;

// Rasterized from Material Icon Theme 5.38.1. Nearest sampling keeps the
// transparent tile borders from softening the vector edges at the 16-point size.
const ATLAS: &[u8] = include_bytes!("../icons/material-file-icons/atlas.png");
static INDEX: LazyLock<IconIndex> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../icons/material-file-icons/index.json"))
        .expect("valid Material icon index")
});
pub(crate) const LICENSE: &str = include_str!("../icons/material-file-icons/LICENSE");
const TILE: u32 = 32;

#[derive(Deserialize)]
struct IconIndex {
    file: u16,
    folder: u16,
    dark: IconMap,
    light: IconMap,
}

#[derive(Deserialize)]
struct IconMap {
    names: HashMap<String, u16>,
    extensions: HashMap<String, u16>,
    folders: HashMap<String, u16>,
}

impl IconMap {
    fn lookup(&self, name: &str, is_dir: bool) -> Option<u16> {
        if is_dir {
            return self.folders.get(name).copied();
        }
        self.names.get(name).copied().or_else(|| {
            name.match_indices('.').find_map(|(dot, _)| {
                self.extensions.get(&name[dot + 1..]).copied()
            })
        })
    }
}

impl IconIndex {
    fn resolve(&self, name: &str, is_dir: bool, light: bool) -> u16 {
        let name = if name.chars().any(char::is_uppercase) {
            Cow::Owned(name.to_lowercase())
        } else {
            Cow::Borrowed(name)
        };
        let light_icon = if light { self.light.lookup(&name, is_dir) } else { None };
        light_icon.or_else(|| self.dark.lookup(&name, is_dir))
            .unwrap_or(if is_dir { self.folder } else { self.file })
    }
}

pub(crate) fn draw(ui: &Ui, center: Pos2, entry: &FileEntry) {
    let id = egui::Id::unique("material-file-icons-atlas");
    let cached = ui.ctx().data(|data| data.get_temp::<TextureHandle>(id));
    let atlas = cached.unwrap_or_else(|| {
        let icon = eframe::icon_data::from_png_bytes(ATLAS).expect("valid Material icon atlas");
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize], &icon.rgba,
        );
        let texture = ui.ctx().load_texture("Material file icons", image, TextureOptions::NEAREST);
        ui.ctx().data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    });
    let dimensions = atlas.size_vec2();
    let columns = dimensions.x as u32 / TILE;
    let light = !ui.visuals().dark_mode;
    let slot = u32::from(INDEX.resolve(&entry.name, entry.is_dir, light));
    let tile = egui::vec2(TILE as f32 / dimensions.x, TILE as f32 / dimensions.y);
    let uv = Rect::from_min_size(
        egui::pos2((slot % columns) as f32 * tile.x, (slot / columns) as f32 * tile.y), tile,
    );
    let pixels_per_point = ui.ctx().pixels_per_point();
    let size = (16.0 * pixels_per_point).round();
    let min = ((center.to_vec2() * pixels_per_point - egui::Vec2::splat(size / 2.0)).round()
        / pixels_per_point).to_pos2();
    let rect = Rect::from_min_size(min, egui::Vec2::splat(size / pixels_per_point));
    ui.painter().image(atlas.id(), rect, uv, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_names_compound_extensions_and_light_overrides() {
        let index = &*INDEX;
        let resolve = |name| index.resolve(name, false, false);
        assert_eq!(resolve("Example.TS"), resolve("other.ts"));
        assert_ne!(resolve("Example.d.ts"), resolve("Example.ts"));
        assert_ne!(resolve("DOCKERFILE"), index.file);
        assert_ne!(resolve("SCONSTRUCT"), index.resolve("SConstruct", false, true));
        assert_eq!(resolve("plain-file"), index.file);
        assert_ne!(index.resolve("SRC", true, true), index.folder);
        assert_eq!(index.resolve("unknown-folder", true, true), index.folder);
    }
}
