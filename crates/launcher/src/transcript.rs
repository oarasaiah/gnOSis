#![allow(dead_code)]
//! Synchronized lecture transcript parser (Canvas/Kaltura JSON, SRT, WebVTT, timestamped TXT)
//! with integer-ms cues, binary-search lookup, and unified playback speed list (§14, AV1).

/// Ordered playback speed list shared by Media and YouTube (§14, AV1).
/// One step above 1.0x is guaranteed to be 1.25x.
pub const PLAYBACK_SPEEDS: [f32; 9] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

pub fn step_speed(current: f32, delta: isize) -> f32 {
    let idx = PLAYBACK_SPEEDS
        .iter()
        .position(|&s| (s - current).abs() < 0.01)
        .unwrap_or(2);
    let next = (idx as isize + delta).clamp(0, (PLAYBACK_SPEEDS.len() - 1) as isize) as usize;
    PLAYBACK_SPEEDS[next]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptIndex {
    pub cues: Vec<TranscriptCue>,
}

impl TranscriptIndex {
    /// Binary-searches the active cue at `pos_ms` (§14).
    pub fn active_cue_at(&self, pos_ms: u64) -> Option<usize> {
        if self.cues.is_empty() {
            return None;
        }
        let idx = self.cues.partition_point(|c| c.start_ms <= pos_ms);
        if idx == 0 {
            return None;
        }
        let cand = idx - 1;
        let c = &self.cues[cand];
        if pos_ms <= c.end_ms || c.end_ms <= c.start_ms {
            Some(cand)
        } else {
            None
        }
    }

    pub fn parse_srt_or_vtt(raw: &str) -> Self {
        let mut cues = Vec::new();
        let mut lines = raw.lines().peekable();
        while let Some(line) = lines.next() {
            let t = line.trim();
            if t.contains("-->") {
                if let Some((a, b)) = t.split_once("-->") {
                    let start = parse_ts_ms(a.trim());
                    let end = parse_ts_ms(b.trim().split_whitespace().next().unwrap_or(""));
                    let mut text_lines = Vec::new();
                    while let Some(&nxt) = lines.peek() {
                        if nxt.trim().is_empty() {
                            lines.next();
                            break;
                        }
                        text_lines.push(lines.next().unwrap().trim());
                    }
                    if let (Some(s), Some(e)) = (start, end) {
                        if e >= s && !text_lines.is_empty() {
                            cues.push(TranscriptCue {
                                start_ms: s,
                                end_ms: e,
                                speaker: None,
                                text: text_lines.join(" "),
                            });
                        }
                    }
                }
            }
        }
        cues.sort_by_key(|c| c.start_ms);
        Self { cues }
    }

    /// Parses Canvas/Kaltura JSON transcript arrays (`[{"start":1.5,"end":4.2,"text":"..."}]` or `start_ms`/`end_ms`).
    pub fn parse_json(raw: &str) -> Result<Self, String> {
        let val: serde_json::Value =
            serde_json::from_str(raw).map_err(|e| format!("parse transcript JSON: {e}"))?;
        let arr = val
            .as_array()
            .or_else(|| val.get("cues").and_then(|v| v.as_array()))
            .or_else(|| val.get("segments").and_then(|v| v.as_array()))
            .ok_or_else(|| "Unsupported transcript JSON structure".to_string())?;
        let mut cues = Vec::new();
        for item in arr {
            let start_ms = item
                .get("start_ms")
                .and_then(|v| v.as_u64())
                .or_else(|| item.get("start").and_then(|v| v.as_f64()).filter(|&f| f >= 0.0).map(|f| (f * 1000.0) as u64));
            let end_ms = item
                .get("end_ms")
                .and_then(|v| v.as_u64())
                .or_else(|| item.get("end").and_then(|v| v.as_f64()).filter(|&f| f >= 0.0).map(|f| (f * 1000.0) as u64));
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let speaker = item.get("speaker").and_then(|v| v.as_str()).map(str::to_string);
            if let (Some(s), Some(e)) = (start_ms, end_ms) {
                if e >= s && !text.is_empty() {
                    cues.push(TranscriptCue {
                        start_ms: s,
                        end_ms: e,
                        speaker,
                        text,
                    });
                }
            }
        }
        cues.sort_by_key(|c| c.start_ms);
        Ok(Self { cues })
    }
}

fn parse_ts_ms(ts: &str) -> Option<u64> {
    let clean = ts.replace(',', ".");
    let parts: Vec<&str> = clean.split(':').collect();
    let (h, m, s_part) = match parts.len() {
        3 => (parts[0].parse::<u64>().ok()?, parts[1].parse::<u64>().ok()?, parts[2]),
        2 => (0, parts[0].parse::<u64>().ok()?, parts[1]),
        _ => return None,
    };
    let (sec, ms) = if let Some((s, frac)) = s_part.split_once('.') {
        let f_padded = format!("{:0<3}", &frac[..frac.len().min(3)]);
        (s.parse::<u64>().ok()?, f_padded.parse::<u64>().ok()?)
    } else {
        (s_part.parse::<u64>().ok()?, 0)
    };
    Some(((h * 3600 + m * 60 + sec) * 1000) + ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn av1_speed_step_and_transcript_parsers_work() {
        assert!((step_speed(1.0, 1) - 1.25).abs() < 0.001);
        assert!((step_speed(1.0, -1) - 0.75).abs() < 0.001);
        assert!((step_speed(3.0, 1) - 3.0).abs() < 0.001);

        let srt = "1\n00:00:01,500 --> 00:00:04,000\nAction potentials depolarize.\n\n2\n00:00:05,000 --> 00:00:08,500\nSodium channels open.\n";
        let idx = TranscriptIndex::parse_srt_or_vtt(srt);
        assert_eq!(idx.cues.len(), 2);
        assert_eq!(idx.active_cue_at(2000), Some(0));
        assert_eq!(idx.active_cue_at(4500), None);
        assert_eq!(idx.active_cue_at(6000), Some(1));

        let js = r#"{"segments":[{"start":1.0,"end":3.5,"speaker":"Dr. A","text":"Mitosis phases."}]}"#;
        let jidx = TranscriptIndex::parse_json(js).unwrap();
        assert_eq!(jidx.cues.len(), 1);
        assert_eq!(jidx.cues[0].speaker.as_deref(), Some("Dr. A"));
        assert_eq!(jidx.active_cue_at(2000), Some(0));
    }
}
