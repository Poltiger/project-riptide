//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first constrains it (its
//! constrained-change routines run), then suspends it (its suspend routines
//! run, and it has a second to save) and then ends the process. Closing the
//! title's window does the same here; a new launch then starts `victory`
//! again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR, w};

use crate::{HleModule, hle_export};

/// A suspend routine (`quiesced`) or a constrained-change routine
/// (`constrained`): both take a flag and the title's context.
type Routine = extern "system" fn(flag: u8, context: *mut c_void);

/// Registration id, routine and context.
type Registration = (usize, Routine, usize);

/// Each suspend routine.
static ROUTINES: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

/// Each constrained-change routine.
static CONSTRAINED: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

fn routines() -> MutexGuard<'static, Vec<Registration>> {
    ROUTINES.lock().unwrap_or_else(|e| e.into_inner())
}

fn constrained() -> MutexGuard<'static, Vec<Registration>> {
    CONSTRAINED.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

const ERROR_INVALID_PARAMETER: u32 = 87;

/// Adds `routine` to `list` and writes its registration id.
fn register(
    mut list: MutexGuard<'static, Vec<Registration>>,
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    let Some(routine) = routine else {
        return ERROR_INVALID_PARAMETER;
    };
    if registration.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    list.push((id, routine, context as usize));
    // SAFETY: checked non-null; the title passes room for its registration.
    unsafe { registration.write(id) };
    0
}

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(routines(), routine, context, registration)
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    routines().retain(|&(id, ..)| id != registration);
}

/// The host's own version never calls the routine (a desktop app is never
/// constrained), so a title waiting for it would never suspend.
pub extern "system" fn RegisterAppConstrainedChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(constrained(), routine, context, registration)
}

pub extern "system" fn UnregisterAppConstrainedChangeNotification(registration: usize) {
    constrained().retain(|&(id, ..)| id != registration);
}

/// The window procedure a title window had before ours.
const TITLE_PROC: PCWSTR = w!("victory.wndproc");

/// Fullscreen, the English keyboard and the mouse capture are asked for
/// (`=1`, or the F1 menu): left unset, the window and input stay as before.
pub(super) fn enabled(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

fn fullscreen(hwnd: HWND) {
    if !enabled("VICTORY_FULLSCREEN") {
        return;
    }
    // SAFETY: this thread owns the newly created top-level window.
    unsafe {
        let (width, height) = std::env::var("VICTORY_FULLSCREEN_RES")
            .ok().as_deref().and_then(parse_window_limit)
            .unwrap_or_else(|| (wm::GetSystemMetrics(wm::SM_CXSCREEN), wm::GetSystemMetrics(wm::SM_CYSCREEN)));
        let style = wm::GetWindowLongW(hwnd, wm::GWL_STYLE) as u32;
        let ex = wm::GetWindowLongW(hwnd, wm::GWL_EXSTYLE) as u32;
        wm::SetWindowLongW(hwnd, wm::GWL_STYLE, ((style & !wm::WS_OVERLAPPEDWINDOW) | wm::WS_POPUP) as i32);
        wm::SetWindowLongW(hwnd, wm::GWL_EXSTYLE, (ex & !(wm::WS_EX_CLIENTEDGE | wm::WS_EX_WINDOWEDGE | wm::WS_EX_DLGMODALFRAME | wm::WS_EX_STATICEDGE)) as i32);
        wm::SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, width, height,
            wm::SWP_FRAMECHANGED | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE);
    }
}

fn english_input() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse as kb;
    if !enabled("VICTORY_IME_ENGLISH") {
        return;
    }
    // SAFETY: enumerate loaded layouts; activate only on the window's thread.
    unsafe {
        static ENGLISH: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let layout = *ENGLISH.get_or_init(|| {
            let mut layouts = vec![std::ptr::null_mut(); kb::GetKeyboardLayoutList(0, std::ptr::null_mut()).max(0) as usize];
            let count = kb::GetKeyboardLayoutList(layouts.len() as i32, layouts.as_mut_ptr()).max(0) as usize;
            let found = layouts.iter().take(count).find(|&&h| h as usize & 0xffff_ffff == 0x0409_0409).copied();
            if found.is_none() { tracing::warn!("en-US keyboard layout unavailable; keeping current input language"); }
            found.unwrap_or(std::ptr::null_mut()) as usize
        });
        if layout != 0 { kb::ActivateKeyboardLayout(layout as kb::HKL, 0); }
    }
}

#[derive(Default)]
struct MouseCapture {
    window: usize,
    center: (i32, i32),
    reference: Option<(i32, i32)>,
    hidden: i32,
}
static MOUSE_CAPTURE: std::sync::LazyLock<Mutex<MouseCapture>> =
    std::sync::LazyLock::new(|| Mutex::new(MouseCapture::default()));

fn capture_mouse(hwnd: HWND, active: bool) {
    if !enabled("VICTORY_MOUSE_CAPTURE") { return; }
    let mut state = MOUSE_CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: runs on the window thread; local geometry, balanced cursor count.
    unsafe {
        if active && !wm::GetParent(hwnd).is_null() { return; }
        let active = active && wm::GetForegroundWindow() == hwnd && wm::IsIconic(hwnd) == 0;
        if !active {
            if state.window == hwnd as usize {
                wm::ClipCursor(std::ptr::null());
                for _ in 0..state.hidden { wm::ShowCursor(1); }
                *state = MouseCapture::default();
            }
            return;
        }
        if state.window != 0 && state.window != hwnd as usize { return; }
        let (mut area, mut origin) = (RECT::default(), POINT::default());
        if wm::GetClientRect(hwnd, &mut area) == 0 || ClientToScreen(hwnd, &mut origin) == 0
            || area.right <= 0 || area.bottom <= 0 { return; }
        let center = (origin.x + area.right / 2, origin.y + area.bottom / 2);
        area.left += origin.x; area.right += origin.x;
        area.top += origin.y; area.bottom += origin.y;
        if wm::ClipCursor(&area) == 0 { return; }
        if state.window == 0 {
            state.hidden = 1 + (wm::ShowCursor(0) + 1).max(0);
            for _ in 1..state.hidden { wm::ShowCursor(0); }
        }
        if state.center != center { state.reference = None; }
        state.window = hwnd as usize;
        state.center = center;
    }
}

/// The click that took the mouse for the camera, until its button is let go: not the title's.
static CLICK_SWALLOWED: AtomicBool = AtomicBool::new(false);

/// Whether the click that took the mouse is still held (the title does not get it).
pub(super) fn click_swallowed() -> bool {
    CLICK_SWALLOWED.load(Ordering::Relaxed)
}

/// The mouse look's sensitivity now: `RIPTIDE_MOUSE_SENS` (1 if unset) until - or + change it.
pub(super) fn mouse_sens() -> f32 {
    let now = victory_gpu::MOUSE_SENS_HUNDREDTHS.load(Ordering::Relaxed);
    if now != 0 {
        return now as f32 / 100.0;
    }
    let sens = std::env::var("RIPTIDE_MOUSE_SENS")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(1.0, |v| v.clamp(0.05, 20.0));
    victory_gpu::MOUSE_SENS_HUNDREDTHS.store((sens * 100.0).round() as u32, Ordering::Relaxed);
    sens
}

/// Whether the key `vk` went down since the last time this asked about it (one answer per press).
fn pressed(vk: u8) -> bool {
    static HELD: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
    // SAFETY: a plain query.
    let down = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(i32::from(vk)) } < 0;
    let was = HELD[vk as usize].swap(down, Ordering::Relaxed);
    down && !was
}

/// Project Riptide's mouse look: the mouse's movement since the last call while a window of this
/// process is in front (the picture is in the layer's own window, not the title's, so the title
/// window's capture never runs). The cursor goes back to the window's middle each time and is
/// kept inside it; let go when another program is in front. `None` then.
pub(super) fn look_delta() -> Option<(i64, i64)> {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    let let_go = || {
        if ACTIVE.swap(false, Ordering::Relaxed) {
            // SAFETY: a plain call.
            unsafe { wm::ClipCursor(std::ptr::null()) };
        }
        None
    };
    // SAFETY: plain queries and cursor calls; out structures of their sizes.
    unsafe {
        let front = wm::GetForegroundWindow();
        if front.is_null() || wm::IsIconic(front) != 0 {
            return let_go();
        }
        let mut pid = 0u32;
        wm::GetWindowThreadProcessId(front, &mut pid);
        if pid != GetCurrentProcessId() {
            return let_go();
        }
        let (mut area, mut origin) = (RECT::default(), POINT::default());
        if wm::GetClientRect(front, &mut area) == 0 || ClientToScreen(front, &mut origin) == 0 || area.right <= 0 || area.bottom <= 0 {
            return let_go();
        }
        let center = (origin.x + area.right / 2, origin.y + area.bottom / 2);
        let mut point = POINT::default();
        if wm::GetCursorPos(&mut point) == 0 {
            return let_go();
        }
        let screen = RECT { left: origin.x, top: origin.y, right: origin.x + area.right, bottom: origin.y + area.bottom };
        // The keys, each once per press while a window of ours is in front: Esc lets the mouse go (the title
        // gets the key too: its pause menu), F6 lets it go or takes it, - and + (either row) change the
        // sensitivity by 0.8 and 1.25. A click in the window takes the mouse for the camera; that click is
        // not the title's.
        let paused = &victory_gpu::MOUSE_LOOK_PAUSED;
        if pressed(0x1B) && !paused.swap(true, Ordering::Relaxed) {
            tracing::info!("mouse look: let go (Esc)");
        }
        if pressed(0x75) {
            let now = !paused.load(Ordering::Relaxed);
            paused.store(now, Ordering::Relaxed);
            tracing::info!(paused = now, "mouse look (F6)");
        }
        let (minus, plus) = (pressed(0xBD) | pressed(0x6D), pressed(0xBB) | pressed(0x6B));
        if minus || plus {
            let sens = mouse_sens() * if plus { 1.25 } else { 0.8 };
            victory_gpu::MOUSE_SENS_HUNDREDTHS.store((sens.clamp(0.05, 20.0) * 100.0).round() as u32, Ordering::Relaxed);
            tracing::info!(sensitivity = mouse_sens(), "mouse look sensitivity");
        }
        let inside = point.x >= screen.left && point.x < screen.right && point.y >= screen.top && point.y < screen.bottom;
        if paused.load(Ordering::Relaxed) {
            if inside && pressed(0x01) {
                paused.store(false, Ordering::Relaxed);
                CLICK_SWALLOWED.store(true, Ordering::Relaxed);
                tracing::info!("mouse look: taken (a click in the window)");
            } else {
                return let_go();
            }
        }
        if CLICK_SWALLOWED.load(Ordering::Relaxed) && windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x01) >= 0 {
            CLICK_SWALLOWED.store(false, Ordering::Relaxed);
        }
        wm::ClipCursor(&screen);
        wm::SetCursorPos(center.0, center.1);
        // The first look after coming to the front only centres the cursor.
        if !ACTIVE.swap(true, Ordering::Relaxed) {
            return Some((0, 0));
        }
        Some((i64::from(point.x - center.0), i64::from(point.y - center.1)))
    }
}

pub(super) fn captured_mouse_delta() -> Option<(i64, i64)> {
    if !enabled("VICTORY_MOUSE_CAPTURE") { return None; }
    let mut state = MOUSE_CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: sampling and warping serialize with capture/focus messages.
    unsafe {
        if state.window == 0 || wm::GetForegroundWindow() as usize != state.window { return None; }
        let mut point = POINT::default();
        if wm::GetCursorPos(&mut point) == 0 { state.reference = None; return None; }
        let point = (point.x, point.y);
        let warp = std::env::var_os("VICTORY_MOUSE_WARP").is_some_and(|v| v == "1");
        let warped = (warp && wm::SetCursorPos(state.center.0, state.center.1) != 0)
            .then_some(state.center);
        Some(mouse_motion(&mut state.reference, point, warped))
    }
}

fn mouse_motion(reference: &mut Option<(i32, i32)>, point: (i32, i32), warped: Option<(i32, i32)>) -> (i64, i64) {
    let delta = reference.map_or((0, 0), |(x, y)|
        (i64::from(point.0) - i64::from(x), i64::from(point.1) - i64::from(y)));
    *reference = Some(warped.unwrap_or(point));
    delta
}

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // Project Riptide: the title's top-level window is named "Project Riptide".
    let name = if parent.is_null() { w!("Project Riptide") } else { name };
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    hwnd
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    // Project Riptide: the title's top-level window is named "Project Riptide".
    let name = if parent.is_null() { windows_sys::core::s!("Project Riptide") } else { name };
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    hwnd
}

/// A console title sizes its window to its render target (
/// the title: 3840x2160 on a Series X), which can exceed the host's screen.
/// A top-level window larger than the work area is shrunk to fit, keeping
/// its proportions, and centred; what it shows is scaled to it (the swap
/// chain stretches). `VICTORY_WINDOW_MAX=WIDTHxHEIGHT` applies a smaller
/// limit without changing the title's render targets.
fn fit(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let mut area = RECT::default();
    // SAFETY: `area` receives the primary monitor's work area.
    let known =
        unsafe { wm::SystemParametersInfoW(wm::SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let limit = window_limit();
    let fitted = fit_with_limit(&area, width, height, limit);
    if !parent.is_null() || known == 0 || fitted == (width, height) {
        return (x, y, width, height);
    }
    tracing::info!(width, height, to = ?fitted, ?limit, "title window fitted to the screen");
    let (w, h) = fitted;
    let left = area.left + (area.right - area.left - w) / 2;
    let top = area.top + (area.bottom - area.top - h) / 2;
    (left, top, w, h)
}

fn parse_window_limit(value: &str) -> Option<(i32, i32)> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    let (width, height) = (width.trim().parse().ok()?, height.trim().parse().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn window_limit() -> Option<(i32, i32)> {
    static LIMIT: std::sync::OnceLock<Option<(i32, i32)>> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        let value = std::env::var_os("VICTORY_WINDOW_MAX")?;
        let parsed = value.to_str().and_then(parse_window_limit);
        if parsed.is_none() {
            tracing::warn!(
                ?value,
                "ignoring invalid VICTORY_WINDOW_MAX; expected positive WIDTHxHEIGHT"
            );
        }
        parsed
    })
}

fn fit_with_limit(
    area: &RECT,
    width: i32,
    height: i32,
    limit: Option<(i32, i32)>,
) -> (i32, i32) {
    let Some((max_width, max_height)) = limit else {
        return fit_into(area, width, height);
    };
    let bounded = RECT {
        left: 0,
        top: 0,
        right: (area.right - area.left).min(max_width),
        bottom: (area.bottom - area.top).min(max_height),
    };
    fit_into(&bounded, width, height)
}

/// `width` x `height` scaled down to fit `area`, or unchanged if it fits
/// (or is `CW_USEDEFAULT`).
fn fit_into(area: &RECT, width: i32, height: i32) -> (i32, i32) {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 || aw <= 0 || ah <= 0 || (width <= aw && height <= ah) {
        return (width, height);
    }
    let scale = f64::min(
        f64::from(aw) / f64::from(width),
        f64::from(ah) / f64::from(height),
    );
    (
        (f64::from(width) * scale) as i32,
        (f64::from(height) * scale) as i32,
    )
}

/// Puts our procedure in front of the title's.
fn hook(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    keep_awake();
    // SAFETY: a window this thread just created. The title's procedure is
    // stored before ours can run.
    unsafe {
        let title = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        wm::SetPropW(hwnd, TITLE_PROC, title as *mut c_void);
        wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, window_proc as *const () as isize);
        if wm::GetParent(hwnd).is_null() {
            fullscreen(hwnd);
            english_input();
            capture_mouse(hwnd, true);
        }
    }
}

/// The console does not sleep while a title runs; Windows does, and a
/// gamepad alone does not reset its idle timer (the keyboard and mouse do),
/// so a pad-only session slept mid-game. Keep the system and the display
/// awake on the title's own thread, which lives as long as the title does;
/// the process's end clears it (`VICTORY_KEEP_AWAKE=0`: as before).
fn keep_awake() {
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_KEEP_AWAKE").is_none_or(|v| v != "0")) {
        return;
    }
    // SAFETY: a plain power request on the calling thread.
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
}

/// `VICTORY_DISPLAY` (the launcher's "Display"): `fullscreen`, a window
/// without a frame that fills its monitor; `borderless`, without a frame at
/// the picture's size (smaller where the monitor is), centred; anything else,
/// the window as the title made it. Applied to the title's first top-level
/// window it brings to the front (the first it makes is not that one: run
/// soak1 kept its title bar), 3 s after that and again at 10 s: the title
/// gives it its size in its first seconds. (The launcher did this from its own process before,
/// changing another program's window: one of the things antivirus programs
/// count against an unsigned program.)
#[allow(dead_code)] // kept for builds and tests that use it
fn display_later(hwnd: HWND) {
    static FIRST: AtomicBool = AtomicBool::new(true);
    let Ok(mode) = std::env::var("VICTORY_DISPLAY") else { return };
    if !matches!(mode.as_str(), "fullscreen" | "borderless") || !FIRST.swap(false, Ordering::Relaxed) {
        return;
    }
    let at = hwnd as usize;
    let _ = std::thread::Builder::new().name("victory-display".into()).spawn(move || {
        for (wait, front) in [(3, true), (7, false)] {
            std::thread::sleep(Duration::from_secs(wait));
            // SAFETY: plain calls on the title's window; one that is gone
            // is left alone.
            unsafe { apply_display(at as HWND, mode == "fullscreen", front) };
        }
    });
}

#[allow(dead_code)] // kept for builds and tests that use it
unsafe fn apply_display(hwnd: HWND, fill: bool, front: bool) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    // SAFETY: (the caller's) a window handle, checked first; out
    // structures of the sizes the calls take.
    unsafe {
        if wm::IsWindow(hwnd) == 0 {
            return;
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
            return;
        }
        let m = info.rcMonitor;
        let (aw, ah) = (m.right - m.left, m.bottom - m.top);
        let (w, h) = if fill {
            (aw, ah)
        } else {
            let mut c: RECT = std::mem::zeroed();
            wm::GetClientRect(hwnd, &mut c);
            let (cw, ch) = (f64::from(c.right.max(320)), f64::from(c.bottom.max(180)));
            let fit = (f64::from(aw) / cw).min(f64::from(ah) / ch).min(1.0);
            ((cw * fit) as i32, (ch * fit) as i32)
        };
        wm::SetWindowLongPtrW(hwnd, wm::GWL_STYLE, (wm::WS_POPUP | wm::WS_VISIBLE | wm::WS_CLIPSIBLINGS) as isize);
        wm::SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            m.left + (aw - w) / 2,
            m.top + (ah - h) / 2,
            w,
            h,
            wm::SWP_FRAMECHANGED | wm::SWP_SHOWWINDOW,
        );
        if front {
            wm::SetForegroundWindow(hwnd);
        }
    }
}

/// `VICTORY_LAUNCHER_KEYS=1` (set by the launcher): F1 and F2 pressed in the
/// title's window are told on standard output (`victory-key F1`), where the
/// launcher reads them, and the launcher may come to the front (its menu).
/// The launcher used to read the keyboard itself, from outside the game: a
/// keylogger's pattern to antivirus programs.
#[allow(dead_code)] // kept for builds and tests that use it
fn tell_launcher(wparam: WPARAM, lparam: LPARAM) -> bool {
    use std::io::Write;
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let key = match wparam {
        0x70 => "F1",
        0x71 => "F2",
        _ => return false,
    };
    // Held keys repeat: only the first press.
    if lparam & (1 << 30) != 0 || !*ON.get_or_init(|| std::env::var_os("VICTORY_LAUNCHER_KEYS").is_some_and(|v| v == "1")) {
        return false;
    }
    // SAFETY: plain calls: any process may take the front until the next
    // input (the launcher's menu), the cursor is let go.
    unsafe {
        wm::AllowSetForegroundWindow(wm::ASFW_ANY);
        wm::ClipCursor(std::ptr::null());
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "victory-key {key}");
    let _ = out.flush();
    true
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == wm::WM_SETFOCUS {
        english_input();
    }
    match message {
        wm::WM_KILLFOCUS | wm::WM_NCDESTROY => capture_mouse(hwnd, false),
        wm::WM_ACTIVATE => capture_mouse(hwnd, wparam & 0xffff != wm::WA_INACTIVE as usize),
        wm::WM_SETFOCUS | wm::WM_MOVE | wm::WM_SIZE => capture_mouse(hwnd, true),
        _ => {}
    }
    // A user close (close button, Alt+F4, window or taskbar menu); a
    // console title never sees one, nor a WM_CLOSE from it.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize {
        end_title("window closed", Box::new(|| {}));
        return 0;
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // SAFETY: the procedure `hook` stored, called the way the system would.
    unsafe {
        let title = wm::GetPropW(hwnd, TITLE_PROC);
        if message == wm::WM_NCDESTROY {
            wm::RemovePropW(hwnd, TITLE_PROC);
        }
        let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
        wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
    }
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    static ENDING: AtomicBool = AtomicBool::new(false);
    if ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let constrain = constrained().clone();
    let suspend = routines().clone();
    tracing::info!(
        constrained = constrain.len(),
        routines = suspend.len(),
        "{why}: suspending the title"
    );
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |how: &str| {
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("{how}; ending the title");
        if let Some(then) = then.take() {
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        constrain_then_suspend(&constrain, &suspend);
        finish("title suspended");
    });
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_DEADLINE);
        late("title did not finish suspending in time");
    });
    // Project Riptide: the process ends however the above goes (a `then` or the
    // pipeline cache's save that never returns left it running, unseen).
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        tracing::warn!("the title had not ended 10 s after it was asked to: ending the process");
        // SAFETY: ends this process.
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    });
}

/// Runs the constrained-change routines (constrained), then the suspend
/// routines (quiesced), as the console does when it suspends a title.
/// The game's suspend routine waits for a state that only its
/// constrained routine brings about; called alone it never returns.
fn constrain_then_suspend(constrain: &[Registration], suspend: &[Registration]) {
    for &(_, routine, context) in constrain.iter().chain(suspend) {
        routine(1, context as *mut c_void);
    }
}

/// Set in the environment of a relaunched `victory`: an inherited handle
/// of the process it replaces.
const RELAUNCHED_FROM: &str = "VICTORY_RELAUNCHED_FROM";

/// Starts `victory` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        if duplicated {
            command.env(RELAUNCHED_FROM, (me as usize).to_string());
        }
        command.spawn()
    });
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunched"),
        Err(e) => tracing::warn!(%e, "relaunch failed; the title just ends"),
    }
}

/// In a relaunched `victory`: waits (30 s at most) for the process it
/// replaces to be gone, so the two never share the title's files.
pub fn wait_for_previous() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(handle) = std::env::var(RELAUNCHED_FROM)
        .ok()
        .and_then(|h| h.parse::<usize>().ok())
    else {
        return;
    };
    // SAFETY: removing our own variable before any other thread reads it.
    unsafe { std::env::remove_var(RELAUNCHED_FROM) };
    let handle = handle as HANDLE;
    // SAFETY: the inherited process handle the previous process gave us.
    unsafe {
        WaitForSingleObject(handle, 30_000);
        CloseHandle(handle);
    }
}

fn end() {
    // Compiled host pipelines kept for the next run.
    #[cfg(windows)]
    victory_gpu::pipeline::save_pipeline_cache();
    // SAFETY: ends this process, as the console ends a suspended title.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(RegisterAppConstrainedChangeNotification),
            hle_export!(UnregisterAppConstrainedChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_reference_handles_focus_reset_and_warp() {
        if !enabled("VICTORY_MOUSE_CAPTURE") { assert_eq!(captured_mouse_delta(), None); }
        let mut reference = None;
        assert_eq!(mouse_motion(&mut reference, (480, 390), None), (0, 0));
        assert_eq!(mouse_motion(&mut reference, (500, 400), None), (20, 10));
        reference = None; // Refocus never reports motion from another application.
        assert_eq!(mouse_motion(&mut reference, (500, 400), Some((960, 540))), (0, 0));
        assert_eq!(mouse_motion(&mut reference, (970, 535), Some((960, 540))), (10, -5));
        assert_eq!(mouse_motion(&mut reference, (960, 540), None), (0, 0));
        assert_eq!(reference, Some((960, 540))); // Failed/disabled warp uses the sample.
    }

    extern "system" fn noop(_: u8, _: *mut c_void) {}

    #[test]
    fn registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        UnregisterAppStateChangeNotification(a);
        let left: Vec<_> = routines().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    #[test]
    fn constrained_registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(None, std::ptr::null_mut(), &mut a),
            ERROR_INVALID_PARAMETER
        );
        UnregisterAppConstrainedChangeNotification(a);
        let left: Vec<_> = constrained().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    /// What `recording_routine` saw: (context, flag) per call, in order.
    static CALLS: Mutex<Vec<(usize, u8)>> = Mutex::new(Vec::new());

    extern "system" fn recording_routine(flag: u8, context: *mut c_void) {
        CALLS.lock().unwrap().push((context as usize, flag));
    }

    #[test]
    fn constrained_routines_run_before_suspend_routines() {
        let r: Routine = recording_routine;
        constrain_then_suspend(&[(1, r, 10), (2, r, 11)], &[(3, r, 20), (4, r, 21)]);
        assert_eq!(*CALLS.lock().unwrap(), [(10, 1), (11, 1), (20, 1), (21, 1)]);
    }

    #[test]
    fn oversized_windows_shrink_to_the_screen() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(fit_into(&area, 3840, 2160), (1848, 1040));
        assert_eq!(fit_into(&area, 1280, 720), (1280, 720));
        assert_eq!(
            fit_into(&area, wm::CW_USEDEFAULT, 0),
            (wm::CW_USEDEFAULT, 0)
        );
    }

    #[test]
    fn configured_window_limit_fits_4k_into_1080p() {
        let area = RECT {
            left: 100,
            top: 50,
            right: 2660,
            bottom: 1490,
        };
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((1920, 1080))), (1920, 1080));
        assert_eq!(fit_with_limit(&area, 640, 480, Some((1920, 1080))), (640, 480));
        assert_eq!(fit_with_limit(&area, 3840, 2160, None), (2560, 1440));
    }

    #[test]
    fn configured_window_limit_still_respects_the_work_area() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((2560, 1440))), (1848, 1040));
        assert_eq!(
            fit_with_limit(&area, wm::CW_USEDEFAULT, 0, Some((1920, 1080))),
            (wm::CW_USEDEFAULT, 0)
        );
    }

    #[test]
    fn configured_window_limit_preserves_non_widescreen_proportions() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        assert_eq!(fit_with_limit(&area, 1600, 1200, Some((1920, 1080))), (1440, 1080));
    }

    #[test]
    fn window_limit_requires_two_positive_dimensions() {
        assert_eq!(parse_window_limit("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_window_limit(" 1920 X 1080 "), Some((1920, 1080)));
        for bad in [
            "",
            "1920",
            "0x1080",
            "1920x0",
            "-1x1080",
            "1920x-1",
            "1920x1080x2",
            "2147483648x1080",
        ] {
            assert_eq!(parse_window_limit(bad), None, "{bad}");
        }
    }

    #[test]
    fn hooked_windows_still_reach_the_title_procedure() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("before"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        let mut text = [0u16; 16];
        // SAFETY: our window; the buffer holds 16 characters.
        unsafe {
            assert_eq!(wm::GetWindowLongW(hwnd, wm::GWL_STYLE) as u32 & wm::WS_POPUP != 0, enabled("VICTORY_FULLSCREEN"));
            wm::SetWindowTextW(hwnd, w!("after"));
            let n = wm::GetWindowTextW(hwnd, text.as_mut_ptr(), 16);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "after");
            assert!(!wm::GetPropW(hwnd, TITLE_PROC).is_null());
            wm::DestroyWindow(hwnd);
        }
    }

    thread_local! {
        /// The system commands `recording` received, low four bits cleared.
        static COMMANDS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Stands in for a title's procedure: notes system commands and acts
    /// on none of them (no menu loop, no minimising).
    extern "system" fn recording(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == wm::WM_SYSCOMMAND {
            COMMANDS.with(|c| c.borrow_mut().push(wparam & 0xFFF0));
            return 0;
        }
        // SAFETY: the system's default procedure, called as the system would.
        unsafe { wm::DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    #[test]
    fn the_keyboard_menu_never_reaches_the_title() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("menu"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        // SAFETY: our window, owned by this thread, so each message is
        // handled before SendMessageW returns. `recording` stands in for the
        // title's procedure and the original is put back before the window
        // is destroyed.
        unsafe {
            let title = wm::GetPropW(hwnd, TITLE_PROC);
            wm::SetPropW(hwnd, TITLE_PROC, recording as *const () as *mut c_void);
            let command = |c: u32, key: u8| {
                wm::SendMessageW(hwnd, wm::WM_SYSCOMMAND, c as usize, LPARAM::from(key))
            };
            command(wm::SC_KEYMENU, 0); // Alt or F10
            command(wm::SC_KEYMENU, b' '); // Alt+Space
            command(wm::SC_KEYMENU | 1, 0); // the low bits are the system's
            command(wm::SC_MINIMIZE, 0);
            wm::SetPropW(hwnd, TITLE_PROC, title);
            wm::DestroyWindow(hwnd);
        }
        let seen = COMMANDS.with(|c| c.borrow().clone());
        assert_eq!(seen, [wm::SC_MINIMIZE as usize]);
    }
}
