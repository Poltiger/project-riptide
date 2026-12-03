//! The F1 settings menu. F1 shows and hides it while our window has the
//! focus; Up/Down pick a setting, Left/Right change it, Enter runs the line
//! picked (save, save and restart, reset, close), Esc closes. While it is
//! shown the title sees no keyboard (`crate::SETTINGS_MENU_OPEN`, read by the
//! input module); a pad still works.
//!
//! The settings are read once at start, so a change is saved to the file
//! `VICTORY_MENU_FILE` names (`scripts\play-foxhound.ps1` sets it to
//! `victory-settings.txt` in the repository's folder and applies it at every
//! start) and takes effect at the next start; "SAVE AND RESTART" starts the
//! launcher again (`VICTORY_MENU_PLAY`, with `VICTORY_MENU_ARGS`) and ends
//! this run. The `VICTORY_MENU_...` settings are the launcher's own choices
//! (DLSS mode, frame generation, frame rate, console, picture size), which it
//! turns into the layer's switches; the others are the switches themselves.
//!
//! After the settings come the keys of the keyboard's stand-in pad
//! (`crate::keybinds`): Enter on one waits for the next key pressed and
//! makes it that control's key at once (Esc gives up), Left/Right put the
//! default back. Those are saved as `VICTORY_KEY_...` with the rest.
//!
//! In every build, as the stats panel is. Drawn as
//! that panel is: white text on a black box, copied onto the swap chain's
//! buffer, in the middle of the picture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_DOWN, VK_ESCAPE, VK_F1, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::font::{colours, glyph};
use crate::keybinds::{self, BINDS};
use super::{Host, HostList, transition};

const GLYPH: (u32, u32) = (5, 7);
const CELL: (u32, u32) = (6, 11);
const COLUMNS: u32 = 60;
/// Lines of the box: a title, a help line, a blank, the settings shown, a
/// blank and a note.
const ROWS: usize = 20;
const LINES: u32 = ROWS as u32 + 6;
const RIM: u32 = 4;
const UPLOADS: usize = 4;

/// A setting: the variable, its name in the menu, the values it takes
/// (`""`: not set, the build's own default), and whether a change applies at once.
struct Item {
    var: &'static str,
    label: &'static str,
    values: &'static [(&'static str, &'static str)],
    live: bool,
}

const ON_UNSET: &[(&str, &str)] = &[("1", "ON"), ("", "OFF")];
const UNSET_ON: &[(&str, &str)] = &[("", "OFF"), ("1", "ON")];
const STAGES: &[(&str, &str)] = &[("2", "2"), ("1", "1"), ("0", "0 OFF")];

/// The first value of each is what the launcher starts with.
#[rustfmt::skip]
/// Where each section of the menu begins (a place in the lines: items, then the keys, then the actions).
const SECTIONS: &[(usize, &str)] = &[(0, "PICTURE"), (9, "FRAME GENERATION"), (13, "LIGHT"), (20, "SCREEN AND INPUT"), (24, "ADVANCED (PERFORMANCE)"), (ITEMS.len(), "KEYS"), (ITEMS.len() + BINDS.len(), "MENU")];

const ITEMS: &[Item] = &[
    // Picture
    Item { var: "VICTORY_MENU_DLSS", label: "DLSS", values: &[("quality", "QUALITY"), ("balanced", "BALANCED"), ("performance", "PERFORMANCE"), ("ultraperformance", "ULTRA PERFORMANCE"), ("dlaa", "DLAA (NATIVE)"), ("off", "OFF")], live: false },
    Item { var: "VICTORY_DLSS_PRESET", label: "DLSS MODEL", values: &[("", "DEFAULT"), ("k", "K"), ("j", "J"), ("m", "M"), ("l", "L")], live: false },
    // Project Riptide: the largest texture levels left out (less video memory, a little softer up close).
    Item { var: "RIPTIDE_TEXTURE_DROP", label: "TEXTURE SIZE", values: &[("", "FULL"), ("1", "ONE LEVEL LESS"), ("2", "TWO LEVELS LESS")], live: false },
    Item { var: "VICTORY_MENU_CONSOLE", label: "CONSOLE", values: &[("series-x", "SERIES X"), ("series-s", "SERIES S (FASTER)")], live: false },
    Item { var: "VICTORY_MENU_RES", label: "SERIES X PICTURE", values: &[("1440", "2560X1440"), ("1080to1440", "1080P TO 1440P"), ("4k", "3840X2160"), ("wide", "5120X1440 (32:9)"), ("ultrawide", "3440X1440 (21:9)")], live: false },
    // the wide picture's runner defaults this to 16x9, and an empty saved value means unset, so the launcher drops the
    // key and the runner's default stands (16x9 is what the runner exports, so it shows the same); 0 is read by compose::ui_aspect as no letterbox.
    Item { var: "VICTORY_UI_LETTERBOX", label: "INTERFACE ON A WIDE PICTURE", values: &[("", "16:9 IN THE MIDDLE"), ("0", "STRETCHED"), ("16x9", "16:9 IN THE MIDDLE")], live: false },
    Item { var: "VICTORY_FULLSCREEN", label: "FULLSCREEN (NO BORDER)", values: UNSET_ON, live: false },
    // Both HDR items apply at the next start: the title is asked about HDR once at start and the swap chain's
    // format is fixed then. The paper white is the level the interface, intro videos and F1/F3 text sit at.
    Item { var: "VICTORY_HDR", label: "HDR10 (WINDOWS HDR ON)", values: UNSET_ON, live: false },
    Item { var: "VICTORY_HDR_WHITE", label: "HDR PAPER WHITE (NITS)", values: &[("", "203"), ("120", "120"), ("160", "160"), ("250", "250"), ("300", "300")], live: false },
    // Frame generation
    // Project Riptide: our own frame generation (`crate::framegen`), on any card, at once.
    Item { var: "RIPTIDE_FRAMEGEN", label: "RIPTIDE FRAME GEN", values: &[("", "OFF"), ("2", "2X"), ("3", "3X"), ("4", "4X")], live: true },
    Item { var: "VICTORY_MENU_FRAMEGEN", label: "FRAME GENERATION", values: &[("0", "OFF"), ("2", "2X"), ("3", "3X"), ("4", "4X"), ("5", "5X"), ("6", "6X (MOST)")], live: false },
    Item { var: "VICTORY_MENU_FPS", label: "FRAME RATE CAP", values: &[("1000", "NONE"), ("120", "120"), ("60", "60"), ("30", "30 (THE GAME)")], live: false },
    // Reflex by itself (`streamline::reflex`): its sleep and the frame's own markers. Needs DLSS or frame
    // generation on, which load Streamline.
    Item { var: "VICTORY_REFLEX", label: "REFLEX (UNTESTED)", values: &[("", "OFF"), ("on", "ON"), ("boost", "ON + BOOST")], live: false },
    // Light
    Item { var: "VICTORY_AMBIENT", label: "LIGHT ESTIMATE", values: &[("0.8", "0.8"), ("1", "1"), ("0.5", "0.5"), ("", "OFF")], live: false },
    Item { var: "VICTORY_AMBIENT_SPECULAR", label: "REFLECTION ESTIMATE", values: ON_UNSET, live: false },
    Item { var: "VICTORY_AMBIENT_AIR", label: "FOG CAP", values: &[("1.5", "1.5"), ("1", "1"), ("2", "2"), ("", "NONE")], live: false },
    Item { var: "VICTORY_WATER_LIGHT", label: "WATER LIGHT", values: &[("", "OFF (NO DARK BLOCKS)"), ("1", "ON (GREEN, DARK BLOCKS)")], live: false },
    // DLSS Ray Reconstruction (`streamline`, `VICTORY_DLSS_RR`): its plugin loads and reports beside DLSS; it does not draw yet
    // (the title's guide buffers are not identified), so Super Resolution still does the upscaling. Needs DLSS on.
    Item { var: "VICTORY_DLSS_RR", label: "RAY RECONSTRUCTION (LOADS ONLY)", values: UNSET_ON, live: false },
    Item { var: "VICTORY_BVH_BUILDER", label: "RAY TRACING (SLOW, BROKEN)", values: UNSET_ON, live: false },
    // The same builder, with the title's calls of it through `victory_hle::modules::bvh_builder`.
    Item { var: "VICTORY_RT_NATIVE", label: "RAY TRACING NATIVE (UNTESTED)", values: UNSET_ON, live: false },
    // Screen and input
    Item { var: "VICTORY_FPS_LINE", label: "FPS AT THE TOP", values: &[("1", "ON"), ("0", "OFF")], live: true },
    Item { var: "VICTORY_PANEL", label: "STATS PANEL (F3)", values: &[("0", "OFF"), ("1", "ON")], live: true },
    Item { var: "VICTORY_MOUSE_CAPTURE", label: "MOUSE CAPTURE", values: UNSET_ON, live: false },
    Item { var: "VICTORY_IME_ENGLISH", label: "ENGLISH KEYBOARD", values: UNSET_ON, live: false },
    // Advanced (performance)
    Item { var: "VICTORY_LEAVE_OUT", label: "HEAT HAZE AND DECAL DEFRAG", values: &[("02384a60fda6f2d0,731a39171b568298", "LEFT OUT"), ("", "RUN (SLOWER, SMEARS)")], live: false },
    Item { var: "VICTORY_EARLY_DEPTH", label: "EARLY DEPTH TEST", values: ON_UNSET, live: false },
    Item { var: "VICTORY_WC_NO_BACK", label: "SKIP BIG COPY-BACKS", values: ON_UNSET, live: false },
    Item { var: "VICTORY_SOFT_VIEWS", label: "SOFT VIEWS (NO CUT FREEZES)", values: &[("copies", "ON"), ("", "OFF")], live: false },
    Item { var: "VICTORY_TEXTURE_NO_WAIT", label: "TEXTURE NO WAIT", values: ON_UNSET, live: false },
    Item { var: "VICTORY_RELAY", label: "RELAY (SPEED, TRIANGLES)", values: STAGES, live: false },
    Item { var: "VICTORY_CARD_STEPS", label: "CARD STEPS", values: STAGES, live: false },
    Item { var: "VICTORY_INDIRECT_BATCH", label: "INDIRECT BATCH", values: STAGES, live: false },
    Item { var: "VICTORY_CARD_BUFFERS_MIN_KB", label: "CARD COMPARES FROM (KB)", values: &[("64", "64"), ("1024", "1024")], live: false },
    Item { var: "VICTORY_PORT_CONSTANTS", label: "CONSTANTS HEAP IN PLACE", values: UNSET_ON, live: false },
];
/// The lines after the settings.
const ACTIONS: [&str; 4] = ["SAVE AND RESTART NOW", "SAVE FOR NEXT START", "RESET ALL TO PLAY DEFAULTS", "CLOSE"];

fn get(var: &str) -> String {
    std::env::var(var).unwrap_or_default()
}

/// Whether a change of `item` shows at once. Frame generation does when this run started with
/// it ready (the launcher asks for that whenever Streamline is there).
fn live(item: &Item) -> bool {
    item.live || (item.var == "VICTORY_MENU_FRAMEGEN" && crate::streamline::framegen_live())
}

/// Whether the frame-rate line is shown at the top while the menu is closed
/// (`VICTORY_FPS_LINE=0`: not; the menu changes it).
fn fps_line_on() -> &'static AtomicBool {
    static ON: OnceLock<AtomicBool> = OnceLock::new();
    ON.get_or_init(|| AtomicBool::new(std::env::var_os("VICTORY_FPS_LINE").is_none_or(|v| v != "0")))
}

/// That line: the frames rendered a second and, while frame generation shows more, those shown.
/// It also carries the loading lines (`crate::loading`).
fn fps_line() -> Option<String> {
    if !fps_line_on().load(Ordering::Relaxed) {
        return None;
    }
    // The stats panel has that corner (F3), and says the same.
    if super::panel::shown().load(Ordering::Relaxed) {
        return None;
    }
    let fps = f64::from(super::METER_FPS_TENTHS.load(Ordering::Relaxed)) / 10.0;
    if fps <= 0.0 {
        return None;
    }
    // Project Riptide's own frame generation, when on, before Streamline's.
    let ours = crate::framegen::multiplier();
    let mut line = match if ours >= 2 { ours } else { crate::streamline::shown_per_frame() } {
        1 => format!("FPS: {fps:.1}"),
        per => format!("FPS: {fps:.1}  FG: {:.1}", fps * f64::from(per)),
    };
    // a second line under it while host pipelines are still being made:
    // draws that need one are dropped until it is, so a dark or patchy
    // picture with this count up is the cache warming, not a fault (run 10:
    // 600 queued at world entry after a translator change, a black screen
    // for about a minute).
    let making = crate::pipeline::making();
    if making > 0 {
        line.push_str(&format!("\nSHADERS: {making}"));
    }
    // then what the title is loading or streaming, one line each and only
    // while its number is not zero (taken once a second by the meter, so this
    // is four atomic loads): directstorage rate and queue, textures waiting
    // for upload, uploads in flight. they are part of this line, so
    // VICTORY_FPS_LINE=0 and the stats panel hide them with it.
    line.push_str(&crate::loading::lines());
    Some(line)
}

/// The index of `value` among the item's values (an unknown value: shown as
/// itself, at the end).
fn index_of(item: &Item, value: &str) -> Option<usize> {
    item.values.iter().position(|(v, _)| *v == value)
}

/// The menu waits for a key to give a control of the stand-in pad: the key
/// thread then also reports every key pressed, as `CAPTURED | vk`.
static CAPTURE: AtomicBool = AtomicBool::new(false);
/// Marks a key in the pressed list as one seen while [`CAPTURE`] was set.
const CAPTURED: u16 = 0x100;

/// Keys pressed, gathered on a thread of their own every 10 ms: a frame
/// lasts 50 ms and more, and a short press would fall between two frames.
fn keys() -> &'static Mutex<Vec<u16>> {
    static KEYS: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let _ = std::thread::Builder::new().name("settings menu keys".into()).spawn(|| {
            const WATCHED: [u16; 8] = [VK_F1, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_ESCAPE, VK_BACK];
            let mut was = [false; WATCHED.len()];
            // while capturing, every key the input module reports; the
            // first scan only takes the keys' state, so that the Enter that
            // started the capture is not taken as the new key
            let mut all_was = [false; 256];
            let mut scanning = false;
            loop {
                std::thread::sleep(Duration::from_millis(10));
                let mut process = 0;
                // SAFETY: plain queries; room for the answer.
                unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
                let ours = process == std::process::id();
                for (i, &vk) in WATCHED.iter().enumerate() {
                    // SAFETY: a plain query.
                    let down = ours && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                    if down && !was[i] {
                        keys().lock().unwrap_or_else(|e| e.into_inner()).push(vk);
                    }
                    was[i] = down;
                }
                // about 240 queries every 10 ms, only while the menu waits for a key
                if ours && CAPTURE.load(Ordering::Relaxed) {
                    for vk in (0x08..=0xFE_u8).filter(|&vk| keybinds::usable(vk) || vk == 0x1B) {
                        // SAFETY: a plain query.
                        let down = unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                        if scanning && down && !all_was[usize::from(vk)] {
                            keys().lock().unwrap_or_else(|e| e.into_inner()).push(CAPTURED | u16::from(vk));
                        }
                        all_was[usize::from(vk)] = down;
                    }
                    scanning = true;
                } else {
                    scanning = false;
                }
            }
        });
        Mutex::new(Vec::new())
    })
}

/// The box's size in pixels.
const fn size(scale: u32) -> (u32, u32) {
    ((COLUMNS * CELL.0 + 2 * RIM) * scale, (LINES * CELL.1 + 2 * RIM) * scale)
}

fn lit(lines: &[String], x: u32, y: u32) -> bool {
    let (Some(x), Some(y)) = (x.checked_sub(RIM), y.checked_sub(RIM)) else {
        return false;
    };
    if x % CELL.0 >= GLYPH.0 || y % CELL.1 >= GLYPH.1 || x / CELL.0 >= COLUMNS {
        return false;
    }
    let Some(&c) = lines.get((y / CELL.1) as usize).and_then(|l| l.as_bytes().get((x / CELL.0) as usize)) else {
        return false;
    };
    (glyph(c.to_ascii_uppercase())[(y % CELL.1) as usize] >> (GLYPH.0 - 1 - x % CELL.0)) & 1 != 0
}

fn painted(lines: &[String], scale: u32, colours: [&[u8]; 2], pitch: usize) -> Vec<u8> {
    let (width, height) = size(scale);
    let bytes = colours[0].len();
    let mut out = vec![0; pitch * height as usize];
    for y in 0..height / scale {
        let top = pitch * (y * scale) as usize;
        for x in 0..width / scale {
            let colour = colours[usize::from(lit(lines, x, y))];
            for i in 0..scale {
                let at = top + (x * scale + i) as usize * bytes;
                out[at..at + bytes].copy_from_slice(colour);
            }
        }
        for i in 1..scale as usize {
            out.copy_within(top..top + pitch, top + i * pitch);
        }
    }
    out
}

/// Project Riptide's look for the open menu, a trainer's: a banner with the name twice the size and a line
/// under it, a bar from pink to orange with the place in the list, the lines on a dark panel with each value
/// at the right (green on, red off, cyan otherwise, changed marks yellow), the picked line white with dark
/// text, and a line at the foot. The lines' roles by their place: [`BANNER`] lines of banner (the name on the
/// first, drawn over the first two), the bar, `ROWS` lines, the foot. Colours are sRGB, put into the swap
/// chain's format by [`encoded`]; on a format with no form here (HDR10's PQ) the plain two colours stay.
mod look {
    pub const BANNER_TOP: [u8; 3] = [74, 20, 80];
    pub const BANNER_FOOT: [u8; 3] = [24, 10, 34];
    pub const BAR_LEFT: [u8; 3] = [255, 45, 135];
    pub const BAR_RIGHT: [u8; 3] = [255, 163, 77];
    pub const BAR_TEXT: [u8; 3] = [26, 10, 20];
    pub const PANEL: [u8; 3] = [18, 16, 24];
    pub const SECTION: [u8; 3] = [28, 22, 38];
    pub const PICKED: [u8; 3] = [245, 245, 248];
    pub const PICKED_TEXT: [u8; 3] = [18, 16, 24];
    pub const FOOT: [u8; 3] = [12, 11, 16];
    pub const TEXT: [u8; 3] = [232, 232, 240];
    pub const MUTED: [u8; 3] = [150, 146, 166];
    pub const ON: [u8; 3] = [61, 220, 132];
    pub const OFF: [u8; 3] = [255, 92, 92];
    pub const VALUE: [u8; 3] = [64, 210, 230];
    pub const MARK: [u8; 3] = [255, 204, 0];
}

/// Lines of the banner at the top of the open menu (the name over the first two, a line under it).
const BANNER: usize = 3;

/// One pixel of colour `rgb` (sRGB) in `format`, as the swap chain holds it; `None` where the menu keeps its plain
/// two colours (HDR10 output, a format of no form here).
fn encoded(format: DXGI_FORMAT, rgb: [u8; 3]) -> Option<Vec<u8>> {
    let [r, g, b] = rgb;
    Some(match format {
        DXGI_FORMAT_R8G8B8A8_UNORM => vec![r, g, b, 0xFF],
        DXGI_FORMAT_B8G8R8A8_UNORM => vec![b, g, r, 0xFF],
        DXGI_FORMAT_R10G10B10A2_UNORM if !crate::hdr::active() => {
            let ten = |c: u8| u32::from(c) * 1023 / 255;
            (ten(r) | ten(g) << 10 | ten(b) << 20 | 3 << 30).to_le_bytes().to_vec()
        }
        // scRGB: linear light, 1.0 is the desktop's white.
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            let linear = |c: u8| {
                let v = f32::from(c) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            [linear(r), linear(g), linear(b), 1.0].iter().flat_map(|&v| half(v).to_le_bytes()).collect()
        }
        _ => return None,
    })
}

/// `v` (0 to 1) as an IEEE half.
fn half(v: f32) -> u16 {
    if v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    if exp <= 0 {
        return 0;
    }
    let mant = (bits >> 13) & 0x3FF;
    ((exp as u32) << 10 | mant) as u16
}

/// `a` to `b` by `t` (0 to 1).
fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t.clamp(0.0, 1.0)).round() as u8)
}

/// Whether pixel (`x`, `y`) of the banner's name is lit: `name` twice the size, centred, over the first two lines.
fn big(name: &str, x: u32, y: u32, width: u32) -> bool {
    let (cw, ch) = (CELL.0 * 2, CELL.1 * 2);
    let left = width.saturating_sub(name.len() as u32 * cw) / 2;
    let (Some(lx), Some(ly)) = (x.checked_sub(left), y.checked_sub(RIM)) else {
        return false;
    };
    if ly >= ch {
        return false;
    }
    let (gx, gy) = ((lx % cw) / 2, (ly % ch) / 2);
    let Some(&c) = name.as_bytes().get((lx / cw) as usize) else {
        return false;
    };
    gx < GLYPH.0 && gy < GLYPH.1 && (glyph(c.to_ascii_uppercase())[gy as usize] >> (GLYPH.0 - 1 - gx)) & 1 != 0
}

/// The colour of a lit pixel of character `at` of an item's line, by what the line says there.
fn ink(line: &str, at: usize, picked: bool) -> [u8; 3] {
    let open = line.rfind('<');
    let close = open.and_then(|o| line[o..].find('>').map(|c| o + c));
    match (open, close) {
        (Some(o), Some(c)) if at >= o && at <= c => {
            let value = line[o + 1..c].trim();
            if picked {
                look::PICKED_TEXT
            } else if value.contains("OFF") || value == "NONE" {
                look::OFF
            } else if value == "ON" || value.starts_with("ON ") {
                look::ON
            } else {
                look::VALUE
            }
        }
        (_, Some(c)) if at > c => {
            if line[c..].contains('*') { look::MARK } else if picked { look::PICKED_TEXT } else { look::MUTED }
        }
        _ if picked => look::PICKED_TEXT,
        _ => look::TEXT,
    }
}

/// The open menu in Project Riptide's look (see [`look`]), `picked` the line drawn white; `None` where the format
/// has no form for it.
fn styled(lines: &[String], scale: u32, format: DXGI_FORMAT, pitch: usize, picked: usize) -> Option<Vec<u8>> {
    let mut cache: Vec<([u8; 3], Vec<u8>)> = Vec::new();
    let mut px = |rgb: [u8; 3]| -> Option<Vec<u8>> {
        if let Some((_, b)) = cache.iter().find(|(c, _)| *c == rgb) {
            return Some(b.clone());
        }
        let b = encoded(format, rgb)?;
        cache.push((rgb, b.clone()));
        Some(b)
    };
    let (width, height) = size(scale);
    let (w, h) = (width / scale, height / scale);
    let bytes = px(look::PANEL)?.len();
    let banner_end = RIM + BANNER as u32 * CELL.1;
    let foot = LINES as usize - 1;
    let mut out = vec![0; pitch * height as usize];
    for y in 0..h {
        let top = pitch * (y * scale) as usize;
        let row = y.checked_sub(RIM).map(|v| (v / CELL.1) as usize);
        let line = row.and_then(|r| lines.get(r)).map_or("", String::as_str);
        for x in 0..w {
            let at = (x.saturating_sub(RIM) / CELL.0) as usize;
            let rgb = if y < banner_end {
                // the banner: the name, the line under it, on a dark purple going darker
                if big(lines.first().map_or("", String::as_str), x, y, w) {
                    look::TEXT
                } else if row == Some(BANNER - 1) && lit(lines, x, y) {
                    look::BAR_RIGHT
                } else {
                    mix(look::BANNER_TOP, look::BANNER_FOOT, y as f32 / banner_end as f32)
                }
            } else if row == Some(BANNER) {
                // the bar: pink to orange, dark text
                if lit(lines, x, y) { look::BAR_TEXT } else { mix(look::BAR_LEFT, look::BAR_RIGHT, x as f32 / w as f32) }
            } else if row == Some(foot) || y >= h - RIM {
                if lit(lines, x, y) { ink(line, at, false).min(look::MUTED) } else { look::FOOT }
            } else {
                let picked = row == Some(picked);
                if lit(lines, x, y) {
                    ink(line, at, picked)
                } else if picked {
                    look::PICKED
                } else {
                    look::PANEL
                }
            };
            let colour = px(rgb)?;
            for i in 0..scale {
                let at = top + (x * scale + i) as usize * bytes;
                out[at..at + bytes].copy_from_slice(&colour);
            }
        }
        for i in 1..scale as usize {
            out.copy_within(top..top + pitch, top + i * pitch);
        }
    }
    Some(out)
}

/// An entry of the open menu: on the home page a section to open (a place in `SECTIONS`) or an action's line, on a
/// section's page one of its lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Open(usize),
    Line(usize),
}

/// The sections that open as pages (the last of `SECTIONS`, the actions, stays on the home page).
const PAGES: usize = SECTIONS.len() - 1;

/// The lines of section `k`.
fn section_rows(k: usize) -> std::ops::Range<usize> {
    SECTIONS[k].0..SECTIONS.get(k + 1).map_or(TOTAL, |s| s.0)
}

/// A section's name as shown.
fn section_name(k: usize) -> String {
    nice(SECTIONS[k].1)
}

/// What a section holds, for the foot of the home page.
fn section_hint(k: usize) -> &'static str {
    match SECTIONS[k].1 {
        "PICTURE" => "DLSS, texture size, the console profile, the output size and HDR.",
        "FRAME GENERATION" => "Our own frame generation, NVIDIA's, the frame rate cap and Reflex.",
        "LIGHT" => "Bounced light, reflections, fog, the water's light and ray tracing.",
        "SCREEN AND INPUT" => "The frame rate counter, the stats panel, the mouse and the keyboard.",
        "KEYS" => "The keyboard key for each button of the controller.",
        _ => "Performance switches for testing: leave them as they are unless you know why.",
    }
}

/// What an item does, in a sentence, for the menu's foot.
fn hint(var: &str) -> &'static str {
    match var {
        "RIPTIDE_FRAMEGEN" => "Project Riptide's own frame generation: frames made between the game's, on any card.",
        "VICTORY_MENU_FRAMEGEN" => "NVIDIA DLSS Frame Generation (RTX 20 and 30 through the dlssg mod). Needs DLSS on.",
        "VICTORY_MENU_FPS" => "The most frames a second that are drawn. None: as many as the PC can.",
        "VICTORY_REFLEX" => "NVIDIA Reflex: less delay between your input and the picture. Untested.",
        "VICTORY_MENU_DLSS" => "DLSS draws the scene smaller and sharpens it up. Performance is the fastest.",
        "VICTORY_DLSS_PRESET" => "Which DLSS model is used. Default lets the driver choose.",
        "RIPTIDE_TEXTURE_DROP" => "Leaves out the largest texture level: less video memory, a little softer up close.",
        "VICTORY_MENU_CONSOLE" => "The console the game believes it runs on. Series S is lighter on the card.",
        "VICTORY_MENU_RES" => "The output size on the Series X profile.",
        "VICTORY_UI_LETTERBOX" => "Where the interface sits on an ultrawide picture.",
        "VICTORY_FULLSCREEN" => "The game's window without a border, filling the screen.",
        "VICTORY_HDR" => "HDR10 output. Turn HDR on in Windows first.",
        "VICTORY_HDR_WHITE" => "How bright the interface and videos are in HDR.",
        "VICTORY_AMBIENT" => "Estimate of bounced light (there is no ray tracing): lifts dark rooms and shadows.",
        "VICTORY_AMBIENT_SPECULAR" => "Estimate of reflections: floors less shiny, but it can leave white patches.",
        "VICTORY_AMBIENT_AIR" => "Caps the light in the air (fog, haze). None: as the game has it.",
        "VICTORY_WATER_LIGHT" => "The light under the water's surface. On: greener water, but dark blocks.",
        "VICTORY_DLSS_RR" => "DLSS Ray Reconstruction: it loads, but it does not draw yet.",
        "VICTORY_BVH_BUILDER" | "VICTORY_RT_NATIVE" => "Experimental ray tracing: slow and broken.",
        "VICTORY_FPS_LINE" => "The frame rate in the top left corner.",
        "VICTORY_PANEL" => "The detailed statistics panel (F3 shows it too).",
        "VICTORY_MOUSE_CAPTURE" => "Gives the mouse to the game as a mouse (the camera mouse is set in the launcher).",
        "VICTORY_IME_ENGLISH" => "An English keyboard layout while the game is in front.",
        _ => "A performance switch for testing. Leave it as it is unless you know why.",
    }
}

/// Capitals made readable: sentence case, with the acronyms and button names kept.
fn nice(text: &str) -> String {
    const KEEP: &[&str] = &[
        "DLSS", "DLAA", "HDR", "HDR10", "FPS", "F1", "F3", "F6", "RTX", "KB", "VRAM", "UI", "A", "B", "X", "Y", "S",
        "LB", "RB", "LT", "RT", "OK", "ESC", "PQ", "K", "J", "M", "L", "II",
    ];
    let mut out = String::with_capacity(text.len());
    for (n, word) in text.split(' ').enumerate() {
        if n > 0 {
            out.push(' ');
        }
        let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if KEEP.contains(&bare) {
            out.push_str(word);
        } else {
            out.push_str(&word.to_ascii_lowercase());
        }
    }
    let mut chars = out.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => out,
    }
}

/// The open menu drawn with the system's font (Segoe UI, smoothed) by GDI into a picture of the box's size, in
/// Project Riptide's look; `None` where the format has no form for it or GDI fails (the plain picture is used).
fn drawn(menu: &Menu, scale: u32, format: DXGI_FORMAT, pitch: usize) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::*;
    use windows::core::w;
    encoded(format, [0, 0, 0])?;
    let (width, height) = size(scale);
    let (w, h) = (width as i32, height as i32);
    let line = (CELL.1 * scale) as i32;
    let rim = (RIM * scale) as i32;
    let banner_end = rim + BANNER as i32 * line;
    let bar = (banner_end, banner_end + line);
    let rows_top = bar.1;
    let foot_top = rows_top + ROWS as i32 * line;
    let first = menu.first();
    let shown: Vec<Entry> = menu.visible().into_iter().skip(first).take(ROWS).collect();
    let picked = Some(menu.picked() - first);
    // SAFETY: a memory DC and a top-down 32-bit DIB of the box's size, written by us and by GDI on this thread,
    // read after GdiFlush, and every GDI object deleted before return.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old = SelectObject(dc, dib.into());
        let px = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (w * h) as usize);
        let bgr = |c: [u8; 3]| u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
        // the backgrounds
        for y in 0..h {
            for x in 0..w {
                let c = if y < banner_end {
                    mix(look::BANNER_TOP, look::BANNER_FOOT, y as f32 / banner_end as f32)
                } else if y < bar.1 {
                    mix(look::BAR_LEFT, look::BAR_RIGHT, x as f32 / w as f32)
                } else if y >= foot_top {
                    look::FOOT
                } else {
                    let r = ((y - rows_top) / line) as usize;
                    if Some(r) == picked { look::PICKED } else if r % 2 == 1 && r < shown.len() { look::SECTION } else { look::PANEL }
                };
                px[(y * w + x) as usize] = bgr(c);
            }
        }
        // the picked line's accent stripe
        if let Some(r) = picked {
            let top = rows_top + r as i32 * line;
            for y in top..top + line {
                for x in 0..(3 * scale as i32) {
                    px[(y * w + x) as usize] = bgr(look::BAR_LEFT);
                }
            }
        }
        let font = |size: i32, weight: i32| {
            CreateFontW(-size, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"))
        };
        let title = font(line * 2 - line / 3, 600);
        let small = font(line * 2 / 3, 600);
        let text = font(line * 3 / 4, 400);
        let bold = font(line * 3 / 4, 600);
        SetBkMode(dc, TRANSPARENT);
        let put = |dc: HDC, f: HFONT, colour: [u8; 3], s: &str, mut r: RECT, how: DRAW_TEXT_FORMAT| {
            SelectObject(dc, f.into());
            SetTextColor(dc, COLORREF(u32::from(colour[0]) | u32::from(colour[1]) << 8 | u32::from(colour[2]) << 16));
            let mut wide: Vec<u16> = s.encode_utf16().collect();
            DrawTextW(dc, &mut wide, &mut r, how | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        };
        let pad = 4 * scale as i32;
        // banner: the name, the line under it
        put(dc, title, look::TEXT, "PROJECT RIPTIDE", RECT { left: 0, top: rim, right: w, bottom: rim + 2 * line }, DT_CENTER);
        put(dc, small, look::BAR_RIGHT, "G R A P H I C S   T R A I N E R", RECT { left: 0, top: rim + 2 * line, right: w, bottom: banner_end }, DT_CENTER);
        // the bar: where the picked line is, and its place
        let (name, place) = menu.bar();
        let name = if menu.page.is_some() { format!("\u{2039}  {}", nice(&name)) } else { nice(&name) };
        put(dc, bold, look::BAR_TEXT, &name, RECT { left: pad * 2, top: bar.0, right: w / 2, bottom: bar.1 }, DT_LEFT);
        put(dc, bold, look::BAR_TEXT, &place, RECT { left: w / 2, top: bar.0, right: w - pad * 2, bottom: bar.1 }, DT_RIGHT);
        // the lines
        for (r, entry) in shown.iter().enumerate() {
            let top = rows_top + r as i32 * line;
            let row_rect = |l: i32, rr: i32| RECT { left: l, top, right: rr, bottom: top + line };
            match *entry {
                Entry::Open(k) => {
                    let me = Some(r) == picked;
                    put(dc, if me { bold } else { text }, if me { look::PICKED_TEXT } else { look::TEXT }, &section_name(k), row_rect(pad * 3, w * 3 / 5), DT_LEFT);
                    let count = format!("{}   \u{203A}", section_rows(k).len());
                    put(dc, bold, if me { look::PICKED_TEXT } else { look::MUTED }, &count, row_rect(w / 2, w - pad * 3), DT_RIGHT);
                }
                Entry::Line(row) => {
                    let me = Some(r) == picked;
                    let (label, value, changed) = menu.row_text(row);
                    let ink_label = if me { look::PICKED_TEXT } else { look::TEXT };
                    put(dc, if me { bold } else { text }, ink_label, &nice(&label), row_rect(pad * 3, w * 3 / 5), DT_LEFT);
                    if value.is_empty() {
                        put(dc, bold, if me { look::PICKED_TEXT } else { look::MUTED }, "\u{203A}", row_rect(w / 2, w - pad * 3), DT_RIGHT);
                    } else {
                        let up = value.to_ascii_uppercase();
                        let colour = if me {
                            look::PICKED_TEXT
                        } else if up.contains("OFF") || up == "NONE" {
                            look::OFF
                        } else if up == "ON" || up.starts_with("ON ") {
                            look::ON
                        } else {
                            look::VALUE
                        };
                        let shown = format!("\u{2039}  {}  \u{203A}", nice(&value));
                        put(dc, bold, colour, &shown, row_rect(w * 2 / 5, w - pad * 3 - if changed { pad * 3 } else { 0 }), DT_RIGHT);
                        if changed {
                            put(dc, bold, look::MARK, "\u{2022}", row_rect(w - pad * 3, w - pad), DT_LEFT);
                        }
                    }
                }
            }
        }
        // the foot: what the picked line does, and the keys
        put(dc, text, look::TEXT, &menu.help(), RECT { left: pad * 3, top: foot_top, right: w - pad * 3, bottom: foot_top + line }, DT_LEFT);
        let keys = if menu.page.is_some() { "\u{2191}\u{2193} pick     \u{2190}\u{2192} change     Esc  back     F1  close" } else { "\u{2191}\u{2193} pick     Enter  open     Esc / F1  close" };
        put(dc, small, look::MUTED, keys, RECT { left: pad * 3, top: foot_top + line, right: w - pad * 3, bottom: h - rim }, DT_LEFT);
        let _ = GdiFlush();
        // into the swap chain's format
        let bytes = encoded(format, [0, 0, 0])?.len();
        let mut out = vec![0u8; pitch * height as usize];
        let mut last: Option<(u32, Vec<u8>)> = None;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let p = px[y * w as usize + x] & 0x00FF_FFFF;
                let colour = match &last {
                    Some((q, c)) if *q == p => c.clone(),
                    _ => {
                        let c = encoded(format, [(p >> 16) as u8, (p >> 8) as u8, p as u8])?;
                        last = Some((p, c.clone()));
                        c
                    }
                };
                let at = y * pitch + x * bytes;
                out[at..at + bytes].copy_from_slice(&colour);
            }
        }
        SelectObject(dc, old);
        for f in [title, small, text, bold] {
            let _ = DeleteObject(f.into());
        }
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);
        Some(out)
    }
}

struct Buffers {
    format: DXGI_FORMAT,
    scale: u32,
    pitch: u32,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    turn: usize,
    fresh: bool,
    /// The card's buffer was copied into before (it is in the copy-source state;
    /// at first it is in the common state, promoted by the first copy).
    used: bool,
}

// SAFETY: free-threaded resources, and memory only written under the presenter's lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32) -> Option<Buffers> {
        let (width, height) = size(scale);
        let pitch = (width * colours(format)?[0].len() as u32).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(height);
        let uploads = (0..UPLOADS).map(|_| host.upload_buffer(bytes)).collect::<Option<Vec<_>>>()?;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
                .ok()?;
        }
        Some(Buffers { format, scale, pitch, uploads, card: card?, turn: 0, fresh: false, used: false })
    }

    /// `menu`: the open menu (drawn with the system's font where it can be, else in the bitmap look, else plain),
    /// with its picked line; `None`: the corner line.
    fn write(&mut self, lines: &[String], menu: Option<(&Menu, usize)>) {
        let Some(colours) = colours(self.format) else { return };
        let picture = menu
            .and_then(|(m, picked)| {
                drawn(m, self.scale, self.format, self.pitch as usize).or_else(|| styled(lines, self.scale, self.format, self.pitch as usize, picked))
            })
            .unwrap_or_else(|| painted(lines, self.scale, colours, self.pitch as usize));
        self.turn = (self.turn + 1) % UPLOADS;
        // SAFETY: a mapped upload buffer of the picture's size, which the card read frames ago.
        unsafe { std::ptr::copy_nonoverlapping(picture.as_ptr(), self.uploads[self.turn].1, picture.len()) };
        self.fresh = true;
    }
}

/// The menu of a presenter.
pub(super) struct Menu {
    /// The values chosen, by item (as at start until changed).
    values: Vec<String>,
    /// The values at start.
    started: Vec<String>,
    /// The line picked: an item, or an action after them.
    at: usize,
    note: String,
    changed: bool,
    /// What the buffer holds: the frame-rate line, or (none) the menu's lines.
    painted: Option<String>,
    buffers: Option<Buffers>,
    failed: bool,
    /// The control (a place in `BINDS`) waiting for its new key.
    capturing: Option<usize>,
    /// The section open (a place in `SECTIONS`), or the home page with the sections and the actions.
    page: Option<usize>,
    /// The picked entry of the home page.
    home: usize,
}

/// Lines of the menu: the settings, the keys, then the actions.
const TOTAL: usize = ITEMS.len() + BINDS.len() + ACTIONS.len();

/// The control of a line, if it is one of the keys' lines.
fn bind_at(row: usize) -> Option<usize> {
    row.checked_sub(ITEMS.len()).filter(|&j| j < BINDS.len())
}

/// The key a saved value stands for: the default when it is empty or not a usable key.
fn bound_key(j: usize, value: &str) -> u8 {
    keybinds::parse(value).unwrap_or(BINDS[j].default)
}

impl Menu {
    pub(super) fn new() -> Menu {
        // Start the key thread now: F1 must be seen while the menu is closed.
        let _ = keys();
        // `VICTORY_MENU_OPEN=1`: shown from the start (to look at it in a run nobody presses keys in).
        if std::env::var_os("VICTORY_MENU_OPEN").is_some_and(|v| v == "1") {
            crate::SETTINGS_MENU_OPEN.store(true, Ordering::Relaxed);
        }
        let values: Vec<String> = ITEMS.iter().map(|i| i.var).chain(BINDS.iter().map(|b| b.var)).map(get).collect();
        Menu { started: values.clone(), values, at: 0, note: String::new(), changed: true, painted: None, buffers: None, failed: false, capturing: None, page: None, home: 0 }
    }

    fn open() -> bool {
        crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
    }

    /// The entries of the page shown: the sections and the actions, or a section's lines.
    fn visible(&self) -> Vec<Entry> {
        match self.page {
            Some(k) => section_rows(k).map(Entry::Line).collect(),
            None => (0..PAGES).map(Entry::Open).chain(section_rows(PAGES).map(Entry::Line)).collect(),
        }
    }

    /// The picked entry's place in [`Menu::visible`].
    fn picked(&self) -> usize {
        match self.page {
            Some(k) => self.at - section_rows(k).start,
            None => self.home,
        }
    }

    /// The first entry shown: the list scrolls with the picked one.
    fn first(&self) -> usize {
        self.picked().saturating_sub(ROWS / 2).min(self.visible().len().saturating_sub(ROWS))
    }

    /// The picked line's place among the lines (see [`styled`]).
    fn picked_line(&self) -> usize {
        BANNER + 1 + self.picked() - self.first()
    }

    /// The bar's title and the place in the page.
    fn bar(&self) -> (String, String) {
        let name = self.page.map_or("HOME".to_owned(), |k| SECTIONS[k].1.to_owned());
        (name, format!("{} / {}", self.picked() + 1, self.visible().len()))
    }

    /// Line `row`'s label and value as shown (the value empty for an action).
    fn row_text(&self, row: usize) -> (String, String, bool) {
        if let Some(item) = ITEMS.get(row) {
            let value = &self.values[row];
            let shown = index_of(item, value).map_or(value.to_ascii_uppercase(), |i| item.values[i].1.to_owned());
            (item.label.to_owned(), shown, *value != self.started[row])
        } else if let Some(j) = bind_at(row) {
            let shown = if self.capturing == Some(j) { "PRESS A KEY".to_owned() } else { keybinds::name(bound_key(j, &self.values[row])) };
            (BINDS[j].label.trim_start_matches("KEY: ").to_owned(), shown, self.values[row] != self.started[row])
        } else {
            (ACTIONS[row - ITEMS.len() - BINDS.len()].to_owned(), String::new(), false)
        }
    }

    /// What the picked line does, for the foot.
    fn help(&self) -> String {
        if !self.note.is_empty() {
            return self.note.clone();
        }
        if self.page.is_none() && self.home < PAGES {
            return format!("{} Enter opens it.", section_hint(self.home));
        }
        let row = self.at;
        
        if let Some(item) = ITEMS.get(row) {
            let when = if live(item) { "Changes at once." } else { "Applies at the next start." };
            format!("{} {when}", hint(item.var))
        } else if bind_at(row).is_some() {
            "The key for this controller button: Enter, then press the new key. Changes at once.".to_owned()
        } else {
            match row - ITEMS.len() - BINDS.len() {
                0 => "Saves the settings and starts the game again with them now.",
                1 => "Saves the settings for the next time the game starts.",
                2 => "Puts every setting back to what Project Riptide plays with.",
                _ => "Closes this menu (F1 or Esc do too).",
            }
            .to_owned()
        }
    }

    fn lines(&self) -> Vec<String> {
        let width = COLUMNS as usize;
        let centred = |t: &str| format!("{:^width$}", t);
        let (name, place) = self.bar();
        let mut out = vec![
            // drawn twice the size over the first two lines (`big`)
            "PROJECT RIPTIDE".to_owned(),
            String::new(),
            centred("GRAPHICS TRAINER"),
            format!(" {name}{:>w$} ", place, w = width.saturating_sub(3 + name.len())),
        ];
        let all = self.visible();
        let first = self.first();
        for entry in all.iter().skip(first).take(ROWS) {
            let line = match *entry {
                Entry::Open(k) => {
                    let count = format!("{} >", section_rows(k).len());
                    format!(" {}{}{count} ", SECTIONS[k].1, " ".repeat(width.saturating_sub(3 + SECTIONS[k].1.len() + count.len())))
                }
                Entry::Line(row) => {
                    let (label, shown, changed) = self.row_text(row);
                    let right = if shown.is_empty() { ">".to_owned() } else { format!("< {shown} >{}", if changed { " *" } else { "" }) };
                    let gap = width.saturating_sub(2 + label.len() + right.len()).max(1);
                    format!(" {label}{}{right} ", " ".repeat(gap))
                }
            };
            out.push(line.chars().take(width).collect());
        }
        while out.len() < BANNER + 1 + ROWS {
            out.push(String::new());
        }
        let help: String = self.help().to_ascii_uppercase().chars().filter(|c| c.is_ascii_alphanumeric() || " .,:()/-+*=<>".contains(*c)).collect();
        out.push(format!(" {help}").chars().take(width).collect());
        out.push(if self.page.is_some() { " UP/DOWN PICK  LEFT/RIGHT CHANGE  ESC BACK  F1 CLOSES" } else { " UP/DOWN PICK  ENTER OPENS  ESC OR F1 CLOSES" }.to_owned());
        out
    }

    /// Changes item `i` by `step` (+1 / -1) through its values.
    fn change(&mut self, i: usize, step: isize) {
        let item = &ITEMS[i];
        let n = item.values.len() as isize;
        let now = index_of(item, &self.values[i]).map_or(-1, |x| x as isize);
        let next = if now < 0 { if step > 0 { 0 } else { n - 1 } } else { (now + step).rem_euclid(n) };
        self.values[i] = item.values[next as usize].0.to_owned();
        if live(item) {
            self.apply_live(i);
        }
        self.note.clear();
    }

    /// Gives control `j` the key `vk` (or its default, for `None`), at once,
    /// and says which other control has the same key if one does.
    fn bind(&mut self, j: usize, vk: Option<u8>) {
        let row = ITEMS.len() + j;
        self.values[row] = vk.filter(|&vk| vk != BINDS[j].default).map(keybinds::value).unwrap_or_default();
        let vk = bound_key(j, &self.values[row]);
        keybinds::set(j, vk);
        // the same key on two controls presses both; allowed, but said
        let other = (0..BINDS.len()).find(|&k| k != j && keybinds::key(k) == vk);
        self.note = match other {
            Some(k) => format!("{} IS ALSO {}", keybinds::name(vk), BINDS[k].label.trim_start_matches("KEY: ")),
            None => format!("{} IS NOW {}", BINDS[j].label.trim_start_matches("KEY: "), keybinds::name(vk)),
        };
    }

    /// A key pressed while the menu waited for one for control `j`.
    fn captured(&mut self, j: usize, vk: u8) {
        self.stop_capture();
        if vk == 0x1B {
            self.note = "KEY NOT CHANGED".to_owned();
        } else if keybinds::usable(vk) {
            self.bind(j, Some(vk));
        } else {
            self.note = "THAT KEY CANNOT BE USED".to_owned();
        }
    }

    /// Stops waiting for a key.
    fn stop_capture(&mut self) {
        self.capturing = None;
        CAPTURE.store(false, Ordering::Relaxed);
    }

    /// A setting the build reads at each use: changed in this run's environment at once.
    fn apply_live(&self, i: usize) {
        let (var, value) = (ITEMS[i].var, &self.values[i]);
        // SAFETY: the variables changed here are read by this build with
        // std::env::var at each use; Windows' environment block is locked by
        // the process heap's routines, and std holds its own lock.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(var);
            } else {
                std::env::set_var(var, value);
            }
        }
        match var {
            // Off (0) or the frames shown for each one rendered, from the next present on.
            "VICTORY_MENU_FRAMEGEN" => crate::streamline::set_framegen(value.parse().unwrap_or(0)),
            "RIPTIDE_FRAMEGEN" => crate::framegen::set_multiplier(value.parse().unwrap_or(0)),
            "VICTORY_FPS_LINE" => fps_line_on().store(value != "0", Ordering::Relaxed),
            "VICTORY_PANEL" => super::panel::shown().store(value == "1", Ordering::Relaxed),
            _ => {}
        }
    }

    /// Writes the changed values over those in the settings file.
    fn save(&mut self) -> bool {
        let Some(path) = std::env::var_os("VICTORY_MENU_FILE") else {
            self.note = "NO SETTINGS FILE: START WITH VICTORY PLAY".to_owned();
            return false;
        };
        let mut kept: Vec<(String, String)> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())))
            .filter(|(k, _)| k.starts_with("VICTORY_") || k.starts_with("RIPTIDE_"))
            .collect();
        // the settings, then the keys, by the same places as `values`
        let vars = ITEMS.iter().map(|i| i.var).chain(BINDS.iter().map(|b| b.var));
        for (i, var) in vars.enumerate() {
            if self.values[i] == self.started[i] {
                continue;
            }
            kept.retain(|(k, _)| k != var);
            kept.push((var.to_owned(), self.values[i].clone()));
        }
        let mut text = String::from("# Saved by the F1 menu; applied over the play settings at every start (an empty value: unset).\r\n");
        for (k, v) in &kept {
            text.push_str(&format!("{k}={v}\r\n"));
        }
        match std::fs::write(&path, text) {
            Ok(()) => {
                tracing::info!(path = %std::path::Path::new(&path).display(), "settings menu: saved");
                self.started = self.values.clone();
                self.note = "SAVED. APPLIES AT THE NEXT START".to_owned();
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: not saved");
                self.note = "COULD NOT SAVE THE SETTINGS FILE".to_owned();
                false
            }
        }
    }

    /// Starts the launcher again in a new console, a few seconds on, and ends this run.
    fn restart(&mut self) {
        use std::os::windows::process::CommandExt;
        let Some(play) = std::env::var_os("VICTORY_MENU_PLAY") else {
            self.note = "SAVED. START THE LAUNCHER AGAIN YOURSELF".to_owned();
            return;
        };
        let play = play.to_string_lossy().replace('\'', "''");
        let args = get("VICTORY_MENU_ARGS");
        let command = format!("Start-Sleep 3; & '{play}' {args}");
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        match std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &command])
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
        {
            Ok(_) => {
                tracing::info!(command, "settings menu: restarting");
                // Ended at once: std::process::exit runs the DLLs' unloading, which with
                // Streamline loaded did not come back (a windowless leftover process).
                // SAFETY: this process, with nothing of its own left to save.
                unsafe {
                    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
                    TerminateProcess(GetCurrentProcess(), 0);
                }
                std::process::exit(0);
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: restart failed");
                self.note = "SAVED, BUT THE RESTART FAILED".to_owned();
            }
        }
    }

    /// Removes the settings file: the launcher's own settings at the next start.
    fn reset(&mut self) {
        if let Some(path) = std::env::var_os("VICTORY_MENU_FILE") {
            let _ = std::fs::remove_file(path);
        }
        self.note = "RESET. PLAY DEFAULTS AT THE NEXT START".to_owned();
    }

    /// A frame was presented: the keys pressed since the last one.
    pub(super) fn frame(&mut self) {
        let pressed = std::mem::take(&mut *keys().lock().unwrap_or_else(|e| e.into_inner()));
        if pressed.is_empty() {
            return;
        }
        let total = TOTAL;
        for vk in pressed {
            let open = Self::open();
            // waiting for a key: only the keys the capture saw count, and F1
            if let Some(j) = self.capturing {
                if vk & CAPTURED != 0 {
                    self.captured(j, (vk & 0xFF) as u8);
                    self.changed = true;
                    continue;
                }
                if vk != VK_F1 {
                    continue;
                }
                self.stop_capture();
            }
            // (one seen by a capture that has just ended)
            if vk & CAPTURED != 0 {
                continue;
            }
            // Esc or Backspace on a section's page: back to the home page
            if open && (vk == VK_ESCAPE || vk == VK_BACK) && self.page.is_some() {
                self.home = self.page.take().unwrap_or(0);
                self.note.clear();
                self.changed = true;
                continue;
            }
            if vk == VK_F1 || (open && vk == VK_ESCAPE) {
                crate::SETTINGS_MENU_OPEN.store(!open && vk == VK_F1, Ordering::Relaxed);
                self.note.clear();
                self.changed = true;
                continue;
            }
            if !open {
                continue;
            }
            let _ = total;
            // the home page: pick a section and open it, or an action
            if self.page.is_none() {
                let n = PAGES + section_rows(PAGES).len();
                match vk {
                    VK_UP => self.home = (self.home + n - 1) % n,
                    VK_DOWN => self.home = (self.home + 1) % n,
                    VK_RETURN | VK_RIGHT if self.home < PAGES => {
                        self.page = Some(self.home);
                        self.at = section_rows(self.home).start;
                    }
                    _ => {}
                }
                if self.home >= PAGES {
                    self.at = section_rows(PAGES).start + self.home - PAGES;
                }
                if vk != VK_RETURN || self.page.is_some() || self.home < PAGES {
                    self.changed = true;
                    continue;
                }
            }
            let rows = self.page.map_or(section_rows(PAGES), section_rows);
            match vk {
                VK_UP => self.at = rows.start + (self.at - rows.start + rows.len() - 1) % rows.len(),
                VK_DOWN => self.at = rows.start + (self.at - rows.start + 1) % rows.len(),
                VK_LEFT if self.at < ITEMS.len() => self.change(self.at, -1),
                VK_RIGHT if self.at < ITEMS.len() => self.change(self.at, 1),
                VK_RETURN if self.at < ITEMS.len() => self.change(self.at, 1),
                VK_LEFT | VK_RIGHT if bind_at(self.at).is_some() => self.bind(self.at - ITEMS.len(), None),
                VK_RETURN if bind_at(self.at).is_some() => {
                    self.capturing = bind_at(self.at);
                    CAPTURE.store(true, Ordering::Relaxed);
                    self.note = "PRESS THE NEW KEY. ESC KEEPS THE OLD ONE".to_owned();
                }
                VK_RETURN => match self.at - ITEMS.len() - BINDS.len() {
                    0 => {
                        if self.save() {
                            self.restart();
                        }
                    }
                    1 => {
                        self.save();
                    }
                    2 => self.reset(),
                    _ => crate::SETTINGS_MENU_OPEN.store(false, Ordering::Relaxed),
                },
                _ => {}
            }
            self.changed = true;
        }
    }

    /// Records the copy of the box onto `back` (in the copy-destination state).
    pub(super) fn draw(&mut self, host: &Host, list: &HostList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT) {
        if self.failed {
            return;
        }
        // Closed: the frame-rate line in the top left corner, if it is wanted and there is a rate.
        let open = Self::open();
        let line = if open { None } else { fps_line() };
        if !open && line.is_none() {
            return;
        }
        // Our own copies are not part of a recorded frame (the recorder is in diagnostics builds).
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let scale = (height / 540).max(1);
        if self.buffers.as_ref().is_none_or(|b| (b.format, b.scale) != (format, scale)) {
            std::mem::forget(self.buffers.take());
            self.buffers = Buffers::new(host, format, scale);
            self.failed = self.buffers.is_none();
            self.changed = true;
        }
        if self.painted != line {
            self.painted = line.clone();
            self.changed = true;
        }
        // (the corner line may hold a second line, split at its newline)
        let lines = if self.changed {
            Some(line.as_ref().map_or_else(|| self.lines(), |l| l.split('\n').map(String::from).collect()))
        } else {
            None
        };
        let picked = self.picked_line();
        let Some(mut buffers) = self.buffers.take() else { return };
        if let Some(lines) = lines {
            self.changed = false;
            buffers.write(&lines, line.is_none().then_some((&*self, picked)));
        }
        let buffers = self.buffers.insert(buffers);
        // The whole box in the middle, or of it the first line's part in the corner.
        let (w, h) = match &line {
            Some(l) => {
                // as wide as its longest line, as tall as its lines
                let widest = l.split('\n').map(str::len).max().unwrap_or(0) as u32;
                let rows = l.split('\n').count() as u32;
                ((widest * CELL.0 + 2 * RIM) * scale, (rows * CELL.1 + 2 * RIM) * scale)
            }
            None => size(scale),
        };
        let (w, h) = (w.min(width), h.min(height));
        let (x, y) = if line.is_some() { (0, 0) } else { ((width - w) / 2, (height - h) / 2) };
        let list = &list.list;
        // SAFETY: an open list and live resources; the box lies within both.
        unsafe {
            if std::mem::take(&mut buffers.fresh) {
                if std::mem::replace(&mut buffers.used, true) {
                    list.ResourceBarrier(&[transition(&buffers.card, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
                }
                list.CopyResource(&buffers.card, &buffers.uploads[buffers.turn].0);
                list.ResourceBarrier(&[transition(&buffers.card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffers.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: size(scale).0, Height: size(scale).1, Depth: 1, RowPitch: buffers.pitch },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
            list.CopyTextureRegion(&to, x, y, 0, &from, Some(&part));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybinds::control as bind;

    #[test]
    fn the_styled_menu_has_its_banner_bar_rows_and_foot() {
        let menu = Menu::new();
        let lines = menu.lines();
        assert_eq!(lines.len(), LINES as usize);
        let scale = 2;
        let (width, height) = size(scale);
        let pitch = (width as usize * 4).next_multiple_of(256);
        let picture = styled(&lines, scale, DXGI_FORMAT_R8G8B8A8_UNORM, pitch, menu.picked_line()).expect("an 8-bit form");
        assert_eq!(picture.len(), pitch * height as usize);
        let at = |x: u32, y: u32| {
            let i = pitch * (y * scale) as usize + (x * scale) as usize * 4;
            [picture[i], picture[i + 1], picture[i + 2]]
        };
        let line_y = |l: u32| RIM + l * CELL.1 + CELL.1 - 1;
        // the bar's two ends, the picked line (the first item) white, the next one dark, the foot
        assert_eq!(at(1, line_y(BANNER as u32)), look::BAR_LEFT);
        assert_eq!(at(width / scale - 1, line_y(BANNER as u32)), mix(look::BAR_LEFT, look::BAR_RIGHT, (width / scale - 1) as f32 / (width / scale) as f32));
        let picked = menu.picked_line() as u32;
        assert_eq!(at(width / scale - 2, line_y(picked)), look::PICKED);
        assert_eq!(at(width / scale - 2, line_y(picked + 1)), look::PANEL);
        assert_eq!(at(width / scale - 2, line_y(LINES - 1)), look::FOOT);
        // the name is drawn: some of the banner is the text's colour
        let banner = (0..width / scale).flat_map(|x| (0..RIM + 2 * CELL.1).map(move |y| (x, y)));
        assert!(banner.into_iter().any(|(x, y)| at(x, y) == look::TEXT));
    }

    #[test]
    fn the_system_font_menu_draws_its_box() {
        let menu = Menu::new();
        let scale = 2;
        let (width, height) = size(scale);
        let pitch = (width as usize * 4).next_multiple_of(256);
        let picture = drawn(&menu, scale, DXGI_FORMAT_R8G8B8A8_UNORM, pitch).expect("GDI draws");
        assert_eq!(picture.len(), pitch * height as usize);
        let at = |x: u32, y: u32| {
            let i = pitch * y as usize + x as usize * 4;
            [picture[i], picture[i + 1], picture[i + 2]]
        };
        let line = CELL.1 * scale;
        let rim = RIM * scale;
        // the bar's left end, the picked line's far right (no text there), a section title's row
        assert_eq!(at(0, rim + BANNER as u32 * line + 1), look::BAR_LEFT);
        let picked = (menu.picked_line() - BANNER - 1) as u32;
        let rows_top = rim + (BANNER as u32 + 1) * line;
        assert_eq!(at(width - 2, rows_top + picked * line + 1), look::PICKED);
        assert_eq!(at(width - 2, rows_top + line + 1), look::SECTION);
        // text was drawn: the name in the banner has the text's colour somewhere
        assert!((0..width).any(|x| (rim..rim + 2 * line).any(|y| at(x, y) == look::TEXT)));
        assert_eq!(nice("FRAME GENERATION (DLSS)"), "Frame generation (DLSS)");
        assert_eq!(nice("SERIES X"), "Series X");
    }

    #[test]
    fn sections_open_as_pages_and_back() {
        let mut menu = Menu::new();
        assert_eq!(menu.visible().len(), PAGES + ACTIONS.len());
        assert_eq!(menu.visible()[0], Entry::Open(0));
        menu.page = Some(1);
        menu.at = section_rows(1).start;
        assert!(menu.visible().iter().all(|e| matches!(e, Entry::Line(r) if section_rows(1).contains(r))));
        assert_eq!(menu.picked(), 0);
        assert_eq!(menu.bar().0, SECTIONS[1].1);
        // every item and key is on exactly one page, and the actions on the home page
        let mut seen = vec![0; TOTAL];
        for k in 0..=PAGES {
            for r in section_rows(k) {
                seen[r] += 1;
            }
        }
        assert!(seen.iter().all(|&n| n == 1));
    }

    #[test]
    fn values_are_coloured_by_what_they_say() {
        assert_eq!(ink(" LABEL   < ON > ", 11, false), look::ON);
        assert_eq!(ink(" LABEL   < OFF > ", 11, false), look::OFF);
        assert_eq!(ink(" LABEL   < 2X > ", 11, false), look::VALUE);
        assert_eq!(ink(" LABEL   < 2X > *", 16, false), look::MARK);
        assert_eq!(ink(" LABEL   < ON > ", 2, true), look::PICKED_TEXT);
        assert_eq!(half(1.0), 0x3C00);
        assert_eq!(encoded(DXGI_FORMAT_B8G8R8A8_UNORM, [1, 2, 3]), Some(vec![3, 2, 1, 0xFF]));
    }

    #[test]
    fn every_line_fits_and_every_character_has_a_picture() {
        let mut menu = Menu { values: vec![String::new(); ITEMS.len() + BINDS.len()], started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, failed: false, capturing: None, page: None, home: 0 };
        menu.started = menu.values.clone();
        for at in 0..TOTAL {
            menu.at = at;
            // a key's line both as it is and while it waits for a key
            menu.capturing = bind_at(at);
            for line in menu.lines() {
                assert!(line.len() <= COLUMNS as usize, "{line}");
                for c in line.bytes() {
                    assert_ne!(glyph(c.to_ascii_uppercase()), glyph(b'#'), "{line}: {}", c as char);
                }
            }
        }
    }

    #[test]
    fn loading_lines_have_a_picture_for_every_character() {
        // constructed numbers, all four lines shown
        let text = crate::loading::render([1234, 5, 6, 7]);
        for c in text.bytes().filter(|&c| c != b'\n') {
            assert_ne!(glyph(c.to_ascii_uppercase()), glyph(b'#'), "{}", c as char);
        }
        let longest = text.split('\n').map(|l| l.chars().count()).max().unwrap_or(0);
        assert!(longest <= COLUMNS as usize, "{text}");
    }

    #[test]
    fn values_cycle_both_ways() {
        let mut menu = Menu { values: ITEMS.iter().map(|i| i.values[0].0.to_owned()).chain(BINDS.iter().map(|_| String::new())).collect(), started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, failed: false, capturing: None, page: None, home: 0 };
        menu.started = menu.values.clone();
        let n = ITEMS[0].values.len();
        for _ in 0..n {
            menu.change(0, 1);
        }
        assert_eq!(menu.values[0], ITEMS[0].values[0].0);
        menu.change(0, -1);
        assert_eq!(menu.values[0], ITEMS[0].values[n - 1].0);
    }

    #[test]
    fn every_key_name_and_note_has_a_picture() {
        let mut menu = Menu { values: vec![String::new(); ITEMS.len() + BINDS.len()], started: Vec::new(), at: 0, note: String::new(), changed: false, painted: None, buffers: None, failed: false, capturing: None, page: None, home: 0 };
        menu.started = menu.values.clone();
        // each usable key on the longest label, and the note it leaves
        for vk in (0..=0xFF_u8).filter(|&vk| keybinds::usable(vk)) {
            menu.values[ITEMS.len() + bind::RIGHT_STICK_RIGHT] = keybinds::value(vk);
            menu.at = ITEMS.len() + bind::RIGHT_STICK_RIGHT;
            menu.note = format!("{} IS ALSO {}", keybinds::name(vk), "RIGHT STICK RIGHT");
            for line in menu.lines() {
                assert!(line.len() <= COLUMNS as usize, "{line}");
                for c in line.bytes() {
                    assert_ne!(glyph(c.to_ascii_uppercase()), glyph(b'#'), "{line}: {}", c as char);
                }
            }
        }
    }

    #[test]
    fn a_saved_key_reads_back_and_the_default_saves_as_unset() {
        assert_eq!(bound_key(bind::A, ""), BINDS[bind::A].default);
        assert_eq!(bound_key(bind::A, &keybinds::value(b'P')), b'P');
        assert_eq!(bound_key(bind::A, "nonsense"), BINDS[bind::A].default);
    }
}
