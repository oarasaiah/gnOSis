#![allow(dead_code)]
//! Phase 2 YouTube module UI (`Home`, `Subscriptions`, `Search`, `Downloads`, `Account`)
//! with offline `/data/study/Videos` library scanner and `rustypipe` + `yt-dlp` + `mpv` integration readiness.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubeTab {
    Home,
    Subscriptions,
    Search,
    Downloads,
    Account,
}

impl YouTubeTab {
    pub const ALL: [YouTubeTab; 5] = [
        YouTubeTab::Home,
        YouTubeTab::Subscriptions,
        YouTubeTab::Search,
        YouTubeTab::Downloads,
        YouTubeTab::Account,
    ];

    pub fn label(self) -> &'static str {
        match self {
            YouTubeTab::Home => "Home",
            YouTubeTab::Subscriptions => "Subs",
            YouTubeTab::Search => "Search",
            YouTubeTab::Downloads => "Downloads",
            YouTubeTab::Account => "Account",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone)]
pub struct LocalVideoEntry {
    pub title: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

pub struct YouTubeState {
    pub videos_dir: PathBuf,
    pub tab: YouTubeTab,
    pub selected_idx: usize,
    pub search_query: String,
    pub downloads: Vec<LocalVideoEntry>,
}

impl YouTubeState {
    pub fn new(videos_dir: PathBuf) -> Self {
        let mut st = Self {
            videos_dir,
            tab: YouTubeTab::Downloads,
            selected_idx: 0,
            search_query: String::new(),
            downloads: Vec::new(),
        };
        st.refresh_downloads();
        st
    }

    pub fn refresh_downloads(&mut self) {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.videos_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if matches!(ext.as_str(), "mp4" | "mkv" | "webm" | "m4a" | "opus" | "mp3") {
                        let title = p
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Video")
                            .to_string();
                        let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                        out.push(LocalVideoEntry {
                            title,
                            path: p,
                            size_bytes,
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        self.downloads = out;
        if self.downloads.is_empty() {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.downloads.len() - 1);
        }
    }
}
