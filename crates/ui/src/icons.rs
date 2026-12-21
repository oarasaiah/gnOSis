//! Embedded 68-icon StudyOS Phase 2 SVG set rasterized on demand via `resvg` into a bounded RGBA cache.

use ultrax_shared_study::BoundedByteCache;

pub const ALL_ICON_NAMES: &[&str] = &["audio", "back", "battery", "book", "bookmark", "bury", "captions", "card", "check", "clock", "close", "copy", "cut", "decks", "display", "down", "download", "empty", "eye", "file", "flag", "folder", "forward", "grid", "help", "hint", "home", "image", "invert", "keyboard", "lock", "mark", "menu", "moon", "motion", "pad", "paste", "pause", "plane", "play", "power", "pulse", "rename", "restart", "rewind", "right", "search", "settings", "signal_1", "signal_2", "signal_3", "speed", "stats", "storage", "subtitles", "sun", "switch", "sync", "tailscale", "trash", "type", "undo", "usb", "user", "volume", "wifi", "wifi_lock", "zoom"];

pub fn icon_svg(name: &str) -> Option<&'static str> {
    match name {
        "audio" => Some(include_str!("../../../assets/icons/audio.svg")),
        "back" => Some(include_str!("../../../assets/icons/back.svg")),
        "battery" => Some(include_str!("../../../assets/icons/battery.svg")),
        "book" => Some(include_str!("../../../assets/icons/book.svg")),
        "bookmark" => Some(include_str!("../../../assets/icons/bookmark.svg")),
        "bury" => Some(include_str!("../../../assets/icons/bury.svg")),
        "captions" => Some(include_str!("../../../assets/icons/captions.svg")),
        "card" => Some(include_str!("../../../assets/icons/card.svg")),
        "check" => Some(include_str!("../../../assets/icons/check.svg")),
        "clock" => Some(include_str!("../../../assets/icons/clock.svg")),
        "close" => Some(include_str!("../../../assets/icons/close.svg")),
        "copy" => Some(include_str!("../../../assets/icons/copy.svg")),
        "cut" => Some(include_str!("../../../assets/icons/cut.svg")),
        "decks" => Some(include_str!("../../../assets/icons/decks.svg")),
        "display" => Some(include_str!("../../../assets/icons/display.svg")),
        "down" => Some(include_str!("../../../assets/icons/down.svg")),
        "download" => Some(include_str!("../../../assets/icons/download.svg")),
        "empty" => Some(include_str!("../../../assets/icons/empty.svg")),
        "eye" => Some(include_str!("../../../assets/icons/eye.svg")),
        "file" => Some(include_str!("../../../assets/icons/file.svg")),
        "flag" => Some(include_str!("../../../assets/icons/flag.svg")),
        "folder" => Some(include_str!("../../../assets/icons/folder.svg")),
        "forward" => Some(include_str!("../../../assets/icons/forward.svg")),
        "grid" => Some(include_str!("../../../assets/icons/grid.svg")),
        "help" => Some(include_str!("../../../assets/icons/help.svg")),
        "hint" => Some(include_str!("../../../assets/icons/hint.svg")),
        "home" => Some(include_str!("../../../assets/icons/home.svg")),
        "image" => Some(include_str!("../../../assets/icons/image.svg")),
        "invert" => Some(include_str!("../../../assets/icons/invert.svg")),
        "keyboard" => Some(include_str!("../../../assets/icons/keyboard.svg")),
        "lock" => Some(include_str!("../../../assets/icons/lock.svg")),
        "mark" => Some(include_str!("../../../assets/icons/mark.svg")),
        "menu" => Some(include_str!("../../../assets/icons/menu.svg")),
        "moon" => Some(include_str!("../../../assets/icons/moon.svg")),
        "motion" => Some(include_str!("../../../assets/icons/motion.svg")),
        "pad" => Some(include_str!("../../../assets/icons/pad.svg")),
        "paste" => Some(include_str!("../../../assets/icons/paste.svg")),
        "pause" => Some(include_str!("../../../assets/icons/pause.svg")),
        "plane" => Some(include_str!("../../../assets/icons/plane.svg")),
        "play" => Some(include_str!("../../../assets/icons/play.svg")),
        "power" => Some(include_str!("../../../assets/icons/power.svg")),
        "pulse" => Some(include_str!("../../../assets/icons/pulse.svg")),
        "rename" => Some(include_str!("../../../assets/icons/rename.svg")),
        "restart" => Some(include_str!("../../../assets/icons/restart.svg")),
        "rewind" => Some(include_str!("../../../assets/icons/rewind.svg")),
        "right" => Some(include_str!("../../../assets/icons/right.svg")),
        "search" => Some(include_str!("../../../assets/icons/search.svg")),
        "settings" => Some(include_str!("../../../assets/icons/settings.svg")),
        "signal_1" => Some(include_str!("../../../assets/icons/signal_1.svg")),
        "signal_2" => Some(include_str!("../../../assets/icons/signal_2.svg")),
        "signal_3" => Some(include_str!("../../../assets/icons/signal_3.svg")),
        "speed" => Some(include_str!("../../../assets/icons/speed.svg")),
        "stats" => Some(include_str!("../../../assets/icons/stats.svg")),
        "storage" => Some(include_str!("../../../assets/icons/storage.svg")),
        "subtitles" => Some(include_str!("../../../assets/icons/subtitles.svg")),
        "sun" => Some(include_str!("../../../assets/icons/sun.svg")),
        "switch" => Some(include_str!("../../../assets/icons/switch.svg")),
        "sync" => Some(include_str!("../../../assets/icons/sync.svg")),
        "tailscale" => Some(include_str!("../../../assets/icons/tailscale.svg")),
        "trash" => Some(include_str!("../../../assets/icons/trash.svg")),
        "type" => Some(include_str!("../../../assets/icons/type.svg")),
        "undo" => Some(include_str!("../../../assets/icons/undo.svg")),
        "usb" => Some(include_str!("../../../assets/icons/usb.svg")),
        "user" => Some(include_str!("../../../assets/icons/user.svg")),
        "volume" => Some(include_str!("../../../assets/icons/volume.svg")),
        "wifi" => Some(include_str!("../../../assets/icons/wifi.svg")),
        "wifi_lock" => Some(include_str!("../../../assets/icons/wifi_lock.svg")),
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

impl IconCache {
    pub fn get_custom(&mut self, key: &str) -> Option<(u32, u32, Vec<u8>)> {
        self.cache.get(key).cloned()
    }

    pub fn insert_custom(&mut self, key: String, w: u32, h: u32, rgba: Vec<u8>) {
        let bytes = rgba.len();
        self.cache.insert(key, bytes, (w, h, rgba));
    }
}
