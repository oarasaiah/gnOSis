//! Localhost-only (127.0.0.1) interactive browser preview + IRL ~4.0" physical-size scaler
//! + HWiNFO/Task-Manager-style live process telemetry HUD & CSV/JSON logger.
//! Zero extra crate dependencies; drives the exact same unified `StudyApp`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;

use ultrax_anki_adapter::{StudyClock, StudyGrade, SystemStudyClock};

use crate::app::{sample_all_threads_ctxt_switches, Activity, AppAction, StudyApp};

const DASHBOARD_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<title>R36 Ultra X Study OS — Interactive Preview &amp; HWiNFO Telemetry</title>
<style>
  * { box-sizing: border-box; font-family: system-ui, -apple-system, sans-serif; }
  body { margin: 0; background: #0e1218; color: #e6edf5; display: flex; flex-wrap: wrap; min-height: 100vh; }
  .left { flex: 1 1 560px; padding: 18px; display: flex; flex-direction: column; align-items: center; gap: 12px; }
  .right { width: 410px; max-width: 100%; background: #141a24; border-left: 1px solid #263142; padding: 16px; display: flex; flex-direction: column; gap: 10px; }
  .toolbar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; background: #161d29; padding: 8px 12px; border-radius: 8px; border: 1px solid #283447; font-size: 13px; }
  .bezel { background: #07090d; padding: 10px; border-radius: 14px; border: 2px solid #2c384d; box-shadow: 0 12px 32px rgba(0,0,0,0.6); }
  #fb { display: block; image-rendering: auto; border-radius: 4px; background: #12161c; }
  .controls { display: flex; flex-wrap: wrap; gap: 6px; justify-content: center; max-width: 680px; }
  button { background: #1f2a3a; color: #e6edf5; border: 1px solid #354660; border-radius: 6px; padding: 7px 11px; cursor: pointer; font-size: 13px; }
  button:hover { background: #2a3950; }
  button.primary { background: #26598f; border-color: #4b8dd4; }
  button.again { background: #6b2424; border-color: #b54545; }
  button.hard { background: #6b4b1f; border-color: #c28836; }
  button.good { background: #1f5e39; border-color: #3db36e; }
  button.easy { background: #1e4b6b; border-color: #3d92cc; }
  .metric-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .card { background: #1a2230; border: 1px solid #29364a; border-radius: 8px; padding: 8px 10px; }
  .label { font-size: 11px; color: #8da2bd; text-transform: uppercase; letter-spacing: 0.4px; }
  .val { font-size: 16px; font-weight: 600; margin-top: 2px; font-variant-numeric: tabular-nums; }
  svg.spark { width: 100%; height: 48px; background: #10151e; border-radius: 4px; }
  select, input[type=number] { background: #10151e; color: #e6edf5; border: 1px solid #34445c; border-radius: 4px; padding: 3px 6px; font-size: 12px; }
  .note { font-size: 11px; color: #8fa3bc; line-height: 1.4; }
</style>
</head>
<body>
<div class="left">
  <div class="toolbar">
    <strong>R36 Ultra X Viewport (1024×768, 4.5" 4:3)</strong>
    <label>Mode:
      <select id="sizeMode" onchange="applySize()">
        <option value="irl" selected>IRL Physical Size (~3.60" × 2.70")</option>
        <option value="pixel">1:1 Native Pixels (1024×768)</option>
        <option value="fit">Fit Window</option>
      </select>
    </label>
    <label>Your Display Diagonal (in):
      <input id="diagIn" type="number" step="0.1" min="10" max="55" value="14.0" style="width:62px" onchange="applySize()"/>
    </label>
    <span id="dispInfo" style="color:#8da2bd"></span>
  </div>
  <div class="bezel"><img id="fb" src="/api/frame.png" alt="R36 Ultra X Framebuffer"/></div>
  <div class="controls">
    <button class="primary" onclick="act('reveal')">Reveal (Space)</button>
    <button class="again" onclick="act('grade_1')">L2 Again (1)</button>
    <button class="hard" onclick="act('grade_2')">L1 Hard (2)</button>
    <button class="good" onclick="act('grade_3')">R1 Good (3)</button>
    <button class="easy" onclick="act('grade_4')">R2 Easy (4)</button>
    <button onclick="act('undo')">Undo (U)</button>
    <button onclick="act('hint')">Hint (H)</button>
    <button onclick="act('zoom')">Zoom (Z)</button>
    <button onclick="act('scroll_up')">Scroll ↑ (K)</button>
    <button onclick="act('scroll_down')">Scroll ↓ (J)</button>
    <button onclick="act('flag')">Flag (F)</button>
    <button onclick="act('suspend')">Suspend (S)</button>
    <button onclick="act('bury')">Bury (B)</button>
    <button onclick="act('next_deck')">Next Deck (D)</button>
    <button onclick="act('view_home')">Home</button>
    <button onclick="act('view_decks')">Decks</button>
    <button onclick="act('view_review')">Review</button>
    <button onclick="act('view_stats')">Stats</button>
    <button onclick="act('view_settings')">Settings</button>
    <button onclick="act('view_power')">Diagnostics</button>
    <button onclick="act('toggle_actions')">Actions (Y)</button>
    <button onclick="act('toggle_switcher')">Switcher (Tab)</button>
    <button onclick="act('toggle_controls')">Quick Controls (Q)</button>
    <button onclick="act('toggle_theme')">Theme (T)</button>
    <button onclick="act('cycle_scale')">Text Size</button>
    <button onclick="act('nav_up')">↑</button>
    <button onclick="act('nav_down')">↓</button>
    <button onclick="act('nav_left')">←</button>
    <button onclick="act('nav_right')">→</button>
    <button onclick="act('confirm')">A / Enter</button>
    <button onclick="act('back')">B / Esc</button>
  </div>
  <div class="note">Keyboard shortcuts active: Space/Enter=Reveal, 1-4=Again/Hard/Good/Easy, U=Undo, H=Hint, Z=Zoom, J/K=Scroll, F=Flag, S=Suspend, B=Bury. This browser UI is strictly a thin localhost viewer over the real Rust <code>StudyApp</code> + Anki 26.11 <code>rslib</code> process.</div>
</div>
<div class="right">
  <div style="display:flex;justify-content:space-between;align-items:center;">
    <strong>Native Process Telemetry (HWiNFO)</strong>
    <div>
      <button id="recBtn" onclick="toggleRec()">● Record</button>
      <button onclick="downloadCsv()">CSV</button>
      <button onclick="downloadJson()">JSON</button>
    </div>
  </div>
  <div class="metric-grid">
    <div class="card"><div class="label">App PSS / RSS</div><div class="val" id="mPss">--</div></div>
    <div class="card"><div class="label">Peak VmHWM</div><div class="val" id="mHwm">--</div></div>
    <div class="card"><div class="label">Last / p95 Latency</div><div class="val" id="mLat">--</div></div>
    <div class="card"><div class="label">Threads / Ctxt Sw</div><div class="val" id="mThr">--</div></div>
    <div class="card"><div class="label">SQLite DB + WAL</div><div class="val" id="mDb">--</div></div>
    <div class="card"><div class="label">SwashCache Est</div><div class="val" id="mSwash">--</div></div>
    <div class="card"><div class="label">Active Card / Revlogs</div><div class="val" id="mCard">--</div></div>
    <div class="card"><div class="label">Logged Samples</div><div class="val" id="mLog">0</div></div>
  </div>
  <div class="card">
    <div class="label">App PSS Memory (MiB)</div>
    <svg class="spark" id="sparkMem" viewBox="0 0 360 48"></svg>
  </div>
  <div class="card">
    <div class="label">Action + Render Latency (ms)</div>
    <svg class="spark" id="sparkLat" viewBox="0 0 360 48"></svg>
  </div>
  <div class="note" id="lastMsg">Ready.</div>
</div>
<script>
const memHist = [], latHist = [], logs = [];
let recording = true;

function applySize() {
  const mode = document.getElementById('sizeMode').value;
  const img = document.getElementById('fb');
  const dpr = window.devicePixelRatio || 1;
  const sw = screen.width * dpr, sh = screen.height * dpr;
  const diag = parseFloat(document.getElementById('diagIn').value) || 14.0;
  const realPpi = Math.hypot(sw, sh) / diag;
  document.getElementById('dispInfo').textContent = `${screen.width}×${screen.height} @${dpr.toFixed(2)}x (~${Math.round(realPpi)} PPI)`;
  if (mode === 'irl') {
    const cssW = Math.round((3.60 * realPpi) / dpr);
    const cssH = Math.round((2.70 * realPpi) / dpr);
    img.style.width = cssW + 'px';
    img.style.height = cssH + 'px';
  } else if (mode === 'pixel') {
    img.style.width = '1024px';
    img.style.height = '768px';
  } else {
    img.style.width = '100%';
    img.style.height = 'auto';
  }
}

function drawSpark(id, arr, color) {
  const svg = document.getElementById(id);
  if (arr.length < 2) { svg.innerHTML = ''; return; }
  const max = Math.max(...arr, 1);
  const pts = arr.map((v, i) => `${(i / (arr.length - 1)) * 360},${44 - (v / max) * 40}`).join(' ');
  svg.innerHTML = `<polyline fill="none" stroke="${color}" stroke-width="2" points="${pts}"/>`;
}

async function pollTelemetry() {
  try {
    const r = await fetch('/api/telemetry');
    const t = await r.json();
    const pssM = (t.pss_kib / 1024).toFixed(2), rssM = (t.rss_kib / 1024).toFixed(2);
    const hwmM = (t.vm_hwm_kib / 1024).toFixed(2);
    const latMs = (t.last_action_us / 1000).toFixed(2), p95Ms = (t.p95_us / 1000).toFixed(2);
    document.getElementById('mPss').textContent = `${pssM} / ${rssM} MiB`;
    document.getElementById('mHwm').textContent = `${hwmM} MiB`;
    document.getElementById('mLat').textContent = `${latMs} / ${p95Ms} ms`;
    document.getElementById('mThr').textContent = `${t.threads}T / ${t.all_threads_vol_ctxt}`;
    document.getElementById('mDb').textContent = `${Math.round((t.db_bytes + t.wal_bytes)/1024)} KiB`;
    document.getElementById('mSwash').textContent = `${Math.round(t.swash_est_bytes/1024)} KiB`;
    document.getElementById('mCard').textContent = `#${t.active_card_id ?? '-'} (${t.revlogs})`;
    memHist.push(t.pss_kib / 1024); if (memHist.length > 60) memHist.shift();
    latHist.push(t.last_action_us / 1000); if (latHist.length > 60) latHist.shift();
    drawSpark('sparkMem', memHist, '#4cc9f0');
    drawSpark('sparkLat', latHist, '#78eb9a');
    if (recording) {
      logs.push({ ts: new Date().toISOString(), ...t });
      document.getElementById('mLog').textContent = String(logs.length);
    }
  } catch (e) {}
}

async function act(name) {
  const r = await fetch('/api/action?a=' + encodeURIComponent(name), { method: 'POST' });
  const j = await r.json();
  document.getElementById('fb').src = '/api/frame.png?t=' + Date.now();
  document.getElementById('lastMsg').textContent = `${j.ok ? 'OK' : 'ERR'}: ${j.message} (${(j.latency_us/1000).toFixed(2)} ms)`;
  pollTelemetry();
}

function toggleRec() {
  recording = !recording;
  document.getElementById('recBtn').textContent = recording ? '● Record' : '○ Paused';
}
function downloadFile(name, text, mime) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([text], { type: mime }));
  a.download = name; a.click();
}
function downloadJson() { downloadFile('ultrax_telemetry.json', JSON.stringify(logs, null, 2), 'application/json'); }
function downloadCsv() {
  if (!logs.length) return;
  const cols = Object.keys(logs[0]);
  const csv = [cols.join(','), ...logs.map(r => cols.map(c => JSON.stringify(r[c] ?? '')).join(','))].join('\n');
  downloadFile('ultrax_telemetry.csv', csv, 'text/csv');
}

window.addEventListener('keydown', (e) => {
  if (e.target.tagName === 'INPUT' || e.target.tagName === 'SELECT') return;
  const map = { ' ': 'reveal', 'Enter': 'reveal', '1': 'grade_1', '2': 'grade_2', '3': 'grade_3', '4': 'grade_4',
    'u': 'undo', 'h': 'hint', 'z': 'zoom', 'j': 'scroll_down', 'k': 'scroll_up', 'f': 'flag', 's': 'suspend', 'b': 'bury' };
  const a = map[e.key] || map[e.key.toLowerCase()];
  if (a) { e.preventDefault(); act(a); }
});
applySize();
pollTelemetry();
setInterval(pollTelemetry, 1000);
</script>
</body>
</html>
"#;

pub fn run_web_preview(port: u16, col_dir: &Path, seed_demo: bool) -> Result<(), String> {
    if seed_demo {
        let _guard = ultrax_storage::SafeDisposableDir::open_or_create_marked(col_dir)?;
        let clock = SystemStudyClock::new();
        let mut backend = ultrax_anki_adapter::StudyBackend::open(
            &col_dir.join("collection.anki2"),
            &col_dir.join("clock.ckpt"),
            clock.mono_secs(),
        )?;
        let _ = backend.seed_compat_corpus_deck(&col_dir.join("collection.media"))?;
        backend.close(clock.mono_secs())?;
    }

    let mut app = StudyApp::open(col_dir, Box::new(SystemStudyClock::new()))?;
    let _ = app.handle_action(AppAction::SwitchActivity(crate::app::Activity::Home));
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr).map_err(|e| format!("bind {addr}: {e}"))?;
    println!("WEB_PREVIEW_LISTENING=http://{addr}/");

    for stream in listener.incoming().flatten() {
        let mut stream = stream;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
        let mut buf = [0u8; 4096];
        let n = match stream.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => continue,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let first_line = req.lines().next().unwrap_or("");
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let path = parts.next().unwrap_or("/");

        if method == "GET" && (path == "/" || path.starts_with("/?")) {
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                DASHBOARD_HTML.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(DASHBOARD_HTML.as_bytes());
        } else if method == "GET" && path.starts_with("/api/frame.png") {
            match app.fb.export_png() {
                Ok(png) => {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&png);
                }
                Err(e) => {
                    let body = format!("{{\"error\":\"{e}\"}}");
                    let _ = stream.write_all(format!("HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
                }
            }
        } else if method == "GET" && path.starts_with("/api/telemetry") {
            let m = ultrax_telemetry::sample_proc_metrics();
            let (threads, vol, nonvol) = sample_all_threads_ctxt_switches();
            let (db_b, wal_b) = app.backend.db_and_wal_bytes();
            let (p50, p95, p99) = app.latency_percentiles_us();
            let revlogs = app.backend.study_stats().map(|s| s.total_revlogs).unwrap_or(0);
            let cid = app.current_card.as_ref().map(|c| c.card_id.0.to_string()).unwrap_or_else(|| "null".into());
            let body = format!(
                "{{\"pss_kib\":{},\"rss_kib\":{},\"vm_hwm_kib\":{},\"threads\":{},\"all_threads_vol_ctxt\":{},\"all_threads_nonvol_ctxt\":{},\"last_action_us\":{},\"p50_us\":{},\"p95_us\":{},\"p99_us\":{},\"db_bytes\":{},\"wal_bytes\":{},\"swash_est_bytes\":{},\"active_card_id\":{},\"revlogs\":{}}}",
                m.pss_kib, m.rss_kib, m.vm_hwm_kib, threads, vol, nonvol, app.last_action_us, p50, p95, p99, db_b, wal_b, app.tt.estimated_swash_bytes(), cid, revlogs
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        } else if method == "POST" && path.starts_with("/api/action") {
            let act_name = path.split("a=").nth(1).unwrap_or("").split('&').next().unwrap_or("");
            let action = match act_name {
                "reveal" => Some(AppAction::Reveal),
                "grade_1" => Some(AppAction::Grade(StudyGrade::Again)),
                "grade_2" => Some(AppAction::Grade(StudyGrade::Hard)),
                "grade_3" => Some(AppAction::Grade(StudyGrade::Good)),
                "grade_4" => Some(AppAction::Grade(StudyGrade::Easy)),
                "undo" => Some(AppAction::Undo),
                "flag" => Some(AppAction::Flag(1)),
                "suspend" => Some(AppAction::Suspend),
                "bury" => Some(AppAction::Bury),
                "scroll_up" => Some(AppAction::ScrollUp),
                "scroll_down" => Some(AppAction::ScrollDown),
                "zoom" => Some(AppAction::ToggleZoom),
                "hint" => Some(AppAction::ToggleHints),
                "next_deck" => Some(AppAction::NextDeck),
                "view_home" => Some(AppAction::SwitchActivity(Activity::Home)),
                "view_review" => Some(AppAction::SwitchActivity(Activity::AnkiReview)),
                "view_decks" => Some(AppAction::SwitchActivity(Activity::DeckSelect)),
                "view_stats" => Some(AppAction::SwitchActivity(Activity::Stats)),
                "view_power" => Some(AppAction::SwitchActivity(Activity::PowerHud)),
                "view_settings" => Some(AppAction::SwitchActivity(Activity::Settings)),
                "toggle_actions" => Some(AppAction::ToggleActions),
                "toggle_switcher" => Some(AppAction::ToggleSwitcher),
                "toggle_controls" => Some(AppAction::ToggleQuickControls),
                "toggle_theme" => Some(AppAction::ToggleTheme),
                "cycle_scale" => Some(AppAction::CycleTextScale),
                "nav_up" => Some(AppAction::NavUp),
                "nav_down" => Some(AppAction::NavDown),
                "nav_left" => Some(AppAction::NavLeft),
                "nav_right" => Some(AppAction::NavRight),
                "confirm" => Some(AppAction::Confirm),
                "back" => Some(AppAction::Back),
                "pan_left" => Some(AppAction::PanLeft),
                "pan_right" => Some(AppAction::PanRight),
                _ => None,
            };
            let body = if let Some(a) = action {
                let out = app.handle_action(a);
                format!(
                    "{{\"ok\":{},\"message\":\"{}\",\"latency_us\":{},\"revealed\":{},\"active_card_id\":{}}}",
                    out.ok,
                    out.message.replace('"', "'"),
                    out.latency_us,
                    out.revealed,
                    out.active_card_id.map(|id| id.to_string()).unwrap_or_else(|| "null".into())
                )
            } else {
                "{\"ok\":false,\"message\":\"unknown action\",\"latency_us\":0,\"revealed\":false}".into()
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        } else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    }
    Ok(())
}
