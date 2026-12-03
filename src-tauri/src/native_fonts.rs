use std::sync::{Arc, LazyLock, Mutex};

use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};
use fontique::{Collection, CollectionOptions, FamilyId, GenericFamily, QueryFamily, QueryStatus, SourceCache};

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
            data = Some((font.family.0, FontData::from_blob(blob, font.index)));
            QueryStatus::Stop
        });
        let (id, data) = data?;
        fonts.font_data.insert(key.into(), Arc::new(data));
        let stack = fonts.families.entry(family).or_default();
        stack.insert(priority.min(stack.len()), key.into());
        Some(id)
    }
}
