use std::sync::{Arc, LazyLock, Mutex};

use eframe::egui::epaint::text::{FontTweak, HintingTarget, SmoothHinting};
use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};
use fontique::{Collection, CollectionOptions, FamilyId, GenericFamily, QueryFamily, QueryStatus, SourceCache};
use skrifa::{instance::{LocationRef, Size}, FontRef, MetadataProvider};

use crate::native_preferences::NativePreferences;

struct SystemFonts {
    collection: Collection,
    sources: SourceCache,
    names: Vec<String>,
    symbols: Option<Vec<(FamilyId, Arc<FontData>)>>,
}

static SYSTEM_FONTS: LazyLock<Mutex<SystemFonts>> = LazyLock::new(|| {
    let mut collection = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    let mut names: Vec<_> = collection.family_names()
        .filter(|name| !name.starts_with('.'))
        .map(str::to_owned)
        .collect();
    names.sort_unstable_by_key(|name| name.to_lowercase());
    names.dedup();
    Mutex::new(SystemFonts { collection, sources: SourceCache::default(), names, symbols: None })
});

pub(crate) fn with_names<R>(pick: impl FnOnce(&[String]) -> R) -> R {
    pick(&SYSTEM_FONTS.lock().unwrap().names)
}

pub(crate) fn apply(ctx: &Context, settings: &NativePreferences) {
    let mut fonts = FontDefinitions::default();
    let mut catalog = SYSTEM_FONTS.lock().unwrap();
    let ui = if cfg!(windows) { &["Segoe UI", "Microsoft YaHei"][..] }
        else if cfg!(target_os = "macos") { &["Helvetica Neue", "PingFang SC"][..] }
        else { &[][..] };
    let mono = if cfg!(windows) { &["Consolas", "Courier New"][..] }
        else if cfg!(target_os = "macos") { &["Menlo", "Monaco", "Courier New"][..] }
        else { &["Droid Sans Mono"][..] };
    catalog.insert(&mut fonts, "panel", FontFamily::Proportional, 0,
        [settings.panel_font_family.as_str()].into_iter().chain(ui.iter().copied()),
        Some(GenericFamily::SystemUi));
    let primary = catalog.insert(&mut fonts, "terminal", FontFamily::Monospace, 0,
        [settings.buffer_font_family.as_str()].into_iter().chain(mono.iter().copied()),
        Some(GenericFamily::Monospace));
    let default_cjk = if cfg!(windows) { "Microsoft YaHei" }
        else if cfg!(target_os = "macos") { "PingFang SC" }
        else { "Noto Sans CJK SC" };
    let cjk = catalog.insert(&mut fonts, "terminal-cjk", FontFamily::Monospace, 1,
        [settings.buffer_cjk_font_family.as_str(), default_cjk], None);
    let stack = fonts.families.entry(FontFamily::Monospace).or_default();
    for (index, (id, data)) in catalog.symbol_fallbacks().iter().enumerate() {
        if Some(*id) != primary && Some(*id) != cjk {
            let key = format!("terminal-symbols-{index}");
            fonts.font_data.insert(key.clone(), Arc::clone(data));
            stack.push(key);
        }
    }
    ctx.set_fonts(fonts);
}

impl SystemFonts {
    fn terminal_y_offset(font: &FontData, sample: char) -> Option<f32> {
        let face = FontRef::from_index(font.bytes(), font.index).ok()?;
        let location = LocationRef::default();
        let metrics = face.metrics(Size::unscaled(), location);
        let glyph = face.charmap().map(sample)?;
        let bounds = face.glyph_metrics(Size::unscaled(), location).bounds(glyph)?;
        // egui centers the font's line box. Center the representative ink inside that box.
        let ink_center = metrics.ascent - (bounds.y_min + bounds.y_max) / 2.0;
        let line_center = (metrics.ascent - metrics.descent + metrics.leading) / 2.0;
        Some((line_center - ink_center) / f32::from(metrics.units_per_em))
    }

    fn symbol_fallbacks(&mut self) -> &[(FamilyId, Arc<FontData>)] {
        const LIMIT: usize = 2;
        let collection = &mut self.collection;
        self.symbols.get_or_insert_with(|| {
            let mut sources = SourceCache::default();
            let fallback_rank = |name: &str| match (name.starts_with("Symbols Nerd Font"), name.ends_with(" Mono")) {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => 3,
            };
            (0..4).flat_map(|rank| self.names.iter().filter(move |name| fallback_rank(name) == rank))
                .filter_map(|name| {
                    let family = collection.family_by_name(name)?;
                    let default_index = family.default_font_index();
                    let faces = family.default_font().into_iter().chain(family.fonts().iter()
                        .enumerate().filter_map(|(index, face)| (index != default_index).then_some(face)));
                    for face in faces {
                        let Some(data) = face.load(Some(&mut sources)) else { continue; };
                        let Some(charmap) = face.charmap_index().charmap(data.as_ref()) else { continue; };
                        // Together these identify Nerd Fonts, including custom-named patched faces.
                        if ['\u{e0a0}', '\u{f015}'].into_iter().all(|ch| charmap.map(ch).is_some_and(|id| id != 0)) {
                            let (blob, _) = data.into_raw_parts();
                            return Some((family.id(), Arc::new(FontData::from_blob(blob, face.index()))));
                        }
                    }
                    None
                }).take(LIMIT).collect()
        })
    }

    fn insert<'a>(&mut self, fonts: &mut FontDefinitions, key: &str, family: FontFamily,
        priority: usize, names: impl IntoIterator<Item = &'a str>, generic: Option<GenericFamily>) -> Option<FamilyId>
    {
        let mut query = self.collection.query(&mut self.sources);
        query.set_families(names.into_iter().filter(|name| !name.trim().is_empty())
            .map(QueryFamily::Named).chain(generic.map(QueryFamily::Generic)));
        let mut data = None;
        query.matches_with(|font| {
            let (blob, _) = font.blob.clone().into_raw_parts();
            let font_data = FontData::from_blob(blob, font.index);
            let y_offset_factor = match key {
                "terminal" => Self::terminal_y_offset(&font_data, 'H').unwrap_or_default(),
                "terminal-cjk" => Self::terminal_y_offset(&font_data, '中').unwrap_or_default(),
                _ => 0.0,
            };
            let terminal = matches!(key, "terminal" | "terminal-cjk");
            let font_data = font_data.tweak(FontTweak {
                hinting_target: HintingTarget::Smooth(SmoothHinting {
                    light: terminal,
                    symmetric_rendering: false,
                    preserve_linear_metrics: terminal,
                }),
                y_offset_factor,
                ..FontTweak::default()
            });
            data = Some((font.family.0, font_data));
            QueryStatus::Stop
        });
        let (id, data) = data?;
        fonts.font_data.insert(key.into(), Arc::new(data));
        let stack = fonts.families.entry(family).or_default();
        stack.insert(priority.min(stack.len()), key.into());
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{epaint::{Fonts, TextOptions}, Color32, FontId};

    #[test]
    fn lcd_glyphs_keep_the_same_metrics_and_have_independent_color_coverage() {
        let rasterize = |family: FontFamily, lcd_subpixel| {
            let mut definitions = FontDefinitions::default();
            let name = &definitions.families[&family][0];
            Arc::make_mut(definitions.font_data.get_mut(name).unwrap()).lcd_subpixel = lcd_subpixel;
            let mut fonts = Fonts::new(TextOptions::default(), definitions);
            let galley = fonts.with_pixels_per_point(1.0).layout_no_wrap(
                "MM".into(), FontId::new(20.0, family), Color32::WHITE,
            );
            let image = fonts.texture_atlas().image();
            let uv = &galley.rows[0].glyphs[0].uv_rect;
            let edges = (uv.min[1]..uv.max[1]).any(|y| {
                (uv.min[0]..uv.max[0]).any(|x| {
                    let pixel = image[(usize::from(x), usize::from(y))];
                    pixel.r() != pixel.b()
                })
            });
            (galley.size(), edges)
        };
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let (gray_size, gray_edges) = rasterize(family.clone(), false);
            let (rgb_size, rgb_edges) = rasterize(family, true);
            assert_eq!(gray_size, rgb_size);
            assert!(!gray_edges && rgb_edges);
        }
    }
}
