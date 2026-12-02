use std::sync::{Arc, LazyLock, Mutex};

use eframe::egui::{Context, FontFamily, FontData, FontDefinitions};
use fontique::{Collection, CollectionOptions, GenericFamily, QueryFamily, QueryStatus, SourceCache};

use crate::native_preferences::NativePreferences;

struct SystemFonts {
    collection: Collection,
    sources: SourceCache,
    names: Vec<String>,
}

static SYSTEM_FONTS: LazyLock<Mutex<SystemFonts>> = LazyLock::new(|| {
    let mut collection = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    let mut names: Vec<_> = collection.family_names()
        .filter(|name| !name.starts_with('.'))
        .map(str::to_owned)
        .collect();
    names.sort_unstable_by_key(|name| name.to_lowercase());
    names.dedup();
    Mutex::new(SystemFonts { collection, sources: SourceCache::default(), names })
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
    catalog.insert(&mut fonts, "terminal", FontFamily::Monospace, 0,
        [settings.buffer_font_family.as_str()].into_iter().chain(mono.iter().copied()),
        Some(GenericFamily::Monospace));
    let default_cjk = if cfg!(windows) { "Microsoft YaHei" }
        else if cfg!(target_os = "macos") { "PingFang SC" }
        else { "Noto Sans CJK SC" };
    catalog.insert(&mut fonts, "terminal-cjk", FontFamily::Monospace, 1,
        [settings.buffer_cjk_font_family.as_str(), default_cjk], None);
    ctx.set_fonts(fonts);
}

impl SystemFonts {
    fn insert<'a>(&mut self, fonts: &mut FontDefinitions, key: &str, family: FontFamily,
        priority: usize, names: impl IntoIterator<Item = &'a str>, generic: Option<GenericFamily>)
    {
        let mut query = self.collection.query(&mut self.sources);
        query.set_families(names.into_iter().filter(|name| !name.trim().is_empty())
            .map(QueryFamily::Named).chain(generic.map(QueryFamily::Generic)));
        let mut data = None;
        query.matches_with(|font| {
            let (blob, _) = font.blob.clone().into_raw_parts();
            data = Some(FontData::from_blob(blob, font.index));
            QueryStatus::Stop
        });
        if let Some(data) = data {
            fonts.font_data.insert(key.into(), Arc::new(data));
            let stack = fonts.families.entry(family).or_default();
            stack.insert(priority.min(stack.len()), key.into());
        }
    }
}
