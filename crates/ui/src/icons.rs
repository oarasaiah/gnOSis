//! Embedded 42-icon StudyOS SVG set rasterized on demand via `resvg` into a bounded RGBA cache.

use ultrax_shared_study::BoundedByteCache;

pub const ALL_ICON_NAMES: &[&str] = &[
    "audio", "back", "battery", "book", "bury", "card", "check", "clock", "close", "decks",
    "display", "down", "download", "empty", "file", "flag", "forward", "help", "hint", "image",
    "mark", "menu", "moon", "motion", "pad", "pause", "plane", "play", "power", "pulse", "rewind",
    "right", "settings", "stats", "sun", "switch", "sync", "type", "undo", "volume", "wifi", "zoom",
];

pub fn icon_svg(name: &str) -> Option<&'static str> {
    match name {
        "audio" => Some(include_str!("../../../assets/icons/audio.svg")),
        "back" => Some(include_str!("../../../assets/icons/back.svg")),
        "battery" => Some(include_str!("../../../assets/icons/battery.svg")),
        "book" => Some(include_str!("../../../assets/icons/book.svg")),
        "bury" => Some(include_str!("../../../assets/icons/bury.svg")),
        "card" => Some(include_str!("../../../assets/icons/card.svg")),
        "check" => Some(include_str!("../../../assets/icons/check.svg")),
        "clock" => Some(include_str!("../../../assets/icons/clock.svg")),
        "close" => Some(include_str!("../../../assets/icons/close.svg")),
        "decks" => Some(include_str!("../../../assets/icons/decks.svg")),
        "display" => Some(include_str!("../../../assets/icons/display.svg")),
        "down" => Some(include_str!("../../../assets/icons/down.svg")),
        "download" => Some(include_str!("../../../assets/icons/download.svg")),
        "empty" => Some(include_str!("../../../assets/icons/empty.svg")),
        "file" => Some(include_str!("../../../assets/icons/file.svg")),
        "flag" => Some(include_str!("../../../assets/icons/flag.svg")),
        "forward" => Some(include_str!("../../../assets/icons/forward.svg")),
        "help" => Some(include_str!("../../../assets/icons/help.svg")),
        "hint" => Some(include_str!("../../../assets/icons/hint.svg")),
        "image" => Some(include_str!("../../../assets/icons/image.svg")),
        "mark" => Some(include_str!("../../../assets/icons/mark.svg")),
        "menu" => Some(include_str!("../../../assets/icons/menu.svg")),
        "moon" => Some(include_str!("../../../assets/icons/moon.svg")),
        "motion" => Some(include_str!("../../../assets/icons/motion.svg")),
        "pad" => Some(include_str!("../../../assets/icons/pad.svg")),
        "pause" => Some(include_str!("../../../assets/icons/pause.svg")),
        "plane" => Some(include_str!("../../../assets/icons/plane.svg")),
        "play" => Some(include_str!("../../../assets/icons/play.svg")),
        "power" => Some(include_str!("../../../assets/icons/power.svg")),
        "pulse" => Some(include_str!("../../../assets/icons/pulse.svg")),
        "rewind" => Some(include_str!("../../../assets/icons/rewind.svg")),
        "right" => Some(include_str!("../../../assets/icons/right.svg")),
        "settings" => Some(include_str!("../../../assets/icons/settings.svg")),
        "stats" => Some(include_str!("../../../assets/icons/stats.svg")),
        "sun" => Some(include_str!("../../../assets/icons/sun.svg")),
        "switch" => Some(include_str!("../../../assets/icons/switch.svg")),
        "sync" => Some(include_str!("../../../assets/icons/sync.svg")),
        "type" => Some(include_str!("../../../assets/icons/type.svg")),
        "undo" => Some(include_str!("../../../assets/icons/undo.svg")),
        "volume" => Some(include_str!("../../../assets/icons/volume.svg")),
        "wifi" => Some(include_str!("../../../assets/icons/wifi.svg")),
        "zoom" => Some(include_str!("../../../assets/icons/zoom.svg")),
        _ => None,
    }
}

pub struct IconCache {
    cache: BoundedByteCache<(u32, u32, Vec<u8>)>,
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            cache: BoundedByteCache::new(512 * 1024),
        }
    }

    pub fn get_or_rasterize(
        &mut self,
        name: &str,
        size: u32,
        tint: Option<[u8; 4]>,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let key = match tint {
            Some([r, g, b, a]) => format!("{name}@{size}#{r:02x}{g:02x}{b:02x}{a:02x}"),
            None => format!("{name}@{size}#raw"),
        };
        if let Some(hit) = self.cache.get(&key) {
            return Some(hit.clone());
        }
        let raw = icon_svg(name)?;
        let svg = match tint {
            Some([r, g, b, _]) => raw.replace("currentColor", &format!("#{r:02x}{g:02x}{b:02x}")),
            None => raw.to_string(),
        };
        let (w, h, rgba) = ultrax_render::rasterize_svg_bounded(&svg, size, size).ok()?;
        let bytes = rgba.len();
        self.cache.insert(key, bytes, (w, h, rgba.clone()));
        Some((w, h, rgba))
    }

    pub fn used_bytes(&self) -> usize {
        self.cache.used_bytes()
    }
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new()
    }
}
