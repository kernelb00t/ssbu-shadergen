//! shadergen — diagnostic build.
//!
//! Logs which UI layouts the game draws and the battle state, and lets a
//! command file on the SD card inject Player 1 inputs, so the menu flow can be
//! mapped before the automatic loop is written.

mod tables;

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use skyline::hooks::{getRegionAddress, Region};
use skyline::nn::hid::*;
use smash::app::{self, lua_bind::FighterManager};

const DIR: &str = "sd:/shadergen";
const LOG: &str = "sd:/shadergen/log.txt";
const DUMP: &str = "sd:/shadergen/dump.txt";
const CMD: &str = "sd:/shadergen/cmd.txt";

fn log(line: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(LOG) {
        let _ = writeln!(f, "[{}] {}", TICK.load(Ordering::Relaxed), line);
    }
}

// ---------------------------------------------------------------- inputs

#[derive(Clone, Copy, Default)]
struct Step {
    buttons: u64,
    lx: i32,
    ly: i32,
    ticks: u32,
}

static TICK: AtomicU64 = AtomicU64::new(0);
/// Which style function drives the tick (first one seen polling npad 0).
static TICK_SOURCE: AtomicUsize = AtomicUsize::new(usize::MAX);
static QUEUE: Mutex<VecDeque<Step>> = Mutex::new(VecDeque::new());
static CURRENT: Mutex<Step> = Mutex::new(Step { buttons: 0, lx: 0, ly: 0, ticks: 0 });
static CALLS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

fn button(name: &str) -> u64 {
    match name {
        "A" => 1 << 0,
        "B" => 1 << 1,
        "X" => 1 << 2,
        "Y" => 1 << 3,
        "LS" => 1 << 4,
        "RS" => 1 << 5,
        "L" => 1 << 6,
        "R" => 1 << 7,
        "ZL" => 1 << 8,
        "ZR" => 1 << 9,
        "PLUS" => 1 << 10,
        "MINUS" => 1 << 11,
        "LEFT" => 1 << 12,
        "UP" => 1 << 13,
        "RIGHT" => 1 << 14,
        "DOWN" => 1 << 15,
        _ => 0,
    }
}

/// Command file lines:
///   `press A+B 4 10`     hold A+B for 4 ticks, then release for 10
///   `stick 32767 0 30`   hold the left stick for 30 ticks
///   `wait 60`
fn read_commands() {
    let Ok(text) = fs::read_to_string(CMD) else { return };
    let _ = fs::remove_file(CMD);
    let mut queue = QUEUE.lock().unwrap();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| parts.get(i).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
        match parts.first().copied() {
            Some("press") => {
                let buttons = parts.get(1).map_or(0, |s| s.split('+').map(button).sum());
                queue.push_back(Step { buttons, ticks: num(2).max(1) as u32, ..Default::default() });
                queue.push_back(Step { ticks: num(3).max(1) as u32, ..Default::default() });
            }
            Some("stick") => queue.push_back(Step {
                lx: num(1),
                ly: num(2),
                ticks: num(3).max(1) as u32,
                ..Default::default()
            }),
            Some("dump") => {
                *DUMP_FILTER.lock().unwrap() = parts.get(1).unwrap_or(&"").to_string();
                DUMP_ALL.store(parts.get(2) == Some(&"all"), Ordering::Relaxed);
                let _ = fs::remove_file(DUMP);
                DUMP_FRAMES.store(2, Ordering::Relaxed);
            }
            Some("mem") => unsafe {
                let off = usize::from_str_radix(parts.get(1).unwrap_or(&"0"), 16).unwrap_or(0);
                let len = usize::from_str_radix(parts.get(2).unwrap_or(&"40"), 16).unwrap_or(0x40);
                let bytes = std::slice::from_raw_parts((main_base() + off) as *const u8, len);
                let mut out = String::new();
                for (i, chunk) in bytes.chunks(16).enumerate() {
                    let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
                    out.push_str(&format!("{:08x}  {}\n", off + i * 16, hex.join(" ")));
                }
                let _ = fs::write("sd:/shadergen/mem.txt", out);
            },
            Some("poke") => unsafe {
                let off = usize::from_str_radix(parts.get(1).unwrap_or(&"0"), 16).unwrap_or(0);
                let hex = parts.get(2).unwrap_or(&"");
                for i in 0..hex.len() / 2 {
                    if let Ok(b) = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16) {
                        *((main_base() + off + i) as *mut u8) = b;
                    }
                }
                log(&format!("poked {off:#x} {hex}"));
            },
            Some("sym") => unsafe {
                let name = format!("{}\0", parts.get(1).unwrap_or(&""));
                let mut addr = 0usize;
                skyline::nn::ro::LookupSymbol(&mut addr, name.as_ptr());
                log(&format!("sym {} = main+{:#x}", name.trim_end_matches('\0'), addr.wrapping_sub(main_base())));
            },
            Some("scankeys") => {
                std::thread::spawn(|| unsafe { scan_keys() });
            }
            Some("manual") => MANUAL.store(parts.get(1) != Some(&"off"), Ordering::Relaxed),
            Some("wait") => queue.push_back(Step { ticks: num(1).max(1) as u32, ..Default::default() }),
            _ => {}
        }
    }
    log(&format!("commands queued: {}", queue.len()));
}

fn tick() {
    let now = TICK.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let mut current = CURRENT.lock().unwrap();
        if current.ticks > 0 {
            current.ticks -= 1;
        }
        if current.ticks == 0 {
            *current = QUEUE.lock().unwrap().pop_front().unwrap_or_default();
        }
    }
    if DUMP_FRAMES.load(Ordering::Relaxed) > 0 {
        DUMP_FRAMES.fetch_sub(1, Ordering::Relaxed);
    }
    auto_step(now);
    if now % 20 == 0 {
        read_commands();
    }
    if now % 60 == 0 && DEBUG.load(Ordering::Relaxed) {
        report_state(now);
    }
}

unsafe fn on_state(source: usize, state: *mut NpadHandheldState, id: *const u32) {
    CALLS[source].fetch_add(1, Ordering::Relaxed);
    if *id != 0 {
        return;
    }
    let _ = TICK_SOURCE.compare_exchange(usize::MAX, source, Ordering::Relaxed, Ordering::Relaxed);
    if TICK_SOURCE.load(Ordering::Relaxed) == source {
        tick();
    }
    let mut current = *CURRENT.lock().unwrap();
    if current.buttons == 0 && current.lx == 0 && current.ly == 0 {
        current = *AUTO.lock().unwrap();
    }
    if current.buttons != 0 || current.lx != 0 || current.ly != 0 {
        (*state).Buttons |= current.buttons;
        (*state).LStickX = current.lx;
        (*state).LStickY = current.ly;
    }
}

macro_rules! hid_hooks {
    ($(($index:expr, $func:ident, $hook:ident, $ty:ty)),*) => {
        $(
            #[skyline::hook(replace = $func)]
            unsafe fn $hook(state: *mut $ty, id: *const u32) {
                original!()(state, id);
                // Every style's state starts with the same fields.
                on_state($index, state as *mut NpadHandheldState, id);
            }
        )*
    };
}

hid_hooks!(
    (0, GetNpadFullKeyState, hook_full_key, NpadHandheldState),
    (1, GetNpadHandheldState, hook_handheld, NpadHandheldState),
    (2, GetNpadJoyDualState, hook_joy_dual, NpadHandheldState),
    (3, GetNpadJoyLeftState, hook_joy_left, NpadHandheldState),
    (4, GetNpadJoyRightState, hook_joy_right, NpadHandheldState),
    (5, GetNpadGcState, hook_gc, NpadGcState)
);

fn main_base() -> usize {
    unsafe { getRegionAddress(Region::Text) as usize }
}

/// Scene change request (13.0.3: main+0x37266d0): x1 = scene name, x3 = parameter.
#[skyline::hook(offset = 0x37266d0, inline)]
unsafe fn hook_scene_change(ctx: &mut skyline::hooks::InlineCtx) {
    let name = ctx.registers[1].x() as usize;
    if name < 0x1000_0000 {
        return;
    }
    let text = skyline::from_c_str((name + 8) as *const u8);
    let lr = (ctx.registers[30].x() as usize).wrapping_sub(main_base());
    log(&format!("scene -> {text} (from main+{lr:#x})"));
    *SCENE.lock().unwrap() = text.clone();
    SCENE_SINCE.store(TICK.load(Ordering::Relaxed), Ordering::Relaxed);
    if text == "IngameCallSequenceScene" || text == "MeleeScene" {
        run_script(&format!("sd:/shadergen/on_{text}.txt"));
        if !MANUAL.load(Ordering::Relaxed) {
            if text == "IngameCallSequenceScene" {
                takeover_players();
            } else {
                takeover_stage();
            }
        }
    }
}

const SETTINGS: usize = 0x52C5180;
const PROGRESS: &str = "sd:/shadergen/progress.txt";
const CONFIG: &str = "sd:/shadergen/config.txt";

fn hash40(s: &str) -> u64 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in s.as_bytes() {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    (!crc) as u64 | (s.len() as u64) << 32
}

/// `key=value` lines; missing keys use the default.
fn config(key: &str, default: u64) -> u64 {
    fs::read_to_string(CONFIG)
        .ok()
        .and_then(|text| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(k, _)| k.trim() == key)
                .and_then(|(_, v)| v.trim().parse().ok())
        })
        .unwrap_or(default)
}

/// (next fighter, next stage, matches started), kept across restarts.
fn load_progress() -> (usize, usize, usize) {
    let text = fs::read_to_string(PROGRESS).unwrap_or_default();
    let mut numbers = text.split_whitespace().filter_map(|n| n.parse().ok());
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0), numbers.next().unwrap_or(0))
}

fn save_progress(progress: (usize, usize, usize)) {
    let _ = fs::write(PROGRESS, format!("{} {} {}\n", progress.0, progress.1, progress.2));
}

/// At the hand-over from character select: give each CPU slot the next
/// fighter of the list, whatever the save has unlocked.
/// The slots themselves are opened through the game's own buttons (see `auto_step`).
unsafe fn takeover_players() {
    let base = main_base() + SETTINGS;
    let record_a = |i: usize| base + 0x43620 + 0x1C8 * i;
    let record_b = |i: usize| base + 0x444C0 + 0x240 * i;
    let mut progress = load_progress();
    let mut names = Vec::new();
    // Optional sd:/shadergen/fighters.txt: the fighters to cycle through, one name per line.
    let custom = fs::read_to_string("sd:/shadergen/fighters.txt").unwrap_or_default();
    let mut roster: Vec<(&str, u16)> = custom
        .split_whitespace()
        .filter_map(|n| tables::FIGHTERS.iter().find(|(name, _)| *name == n).copied())
        .collect();
    if roster.is_empty() {
        roster = tables::FIGHTERS.to_vec();
    }
    for i in 0..8 {
        if *(record_a(i) as *const u32) != 1 {
            continue; // not a CPU slot
        }
        let (name, row) = roster[progress.0 % roster.len()];
        progress.0 += 1;
        let key = hash40(&format!("ui_chara_{name}")) | (row as u64) << 40 | 0xC1 << 56;
        for record in [record_a(i), record_b(i)] {
            *((record + 0x8) as *mut u64) = key;
            *((record + 0x10) as *mut u64) = key;
            *((record + 0x19) as *mut u8) = 9; // CPU level
        }
        names.push(name);
    }
    save_progress(progress);
    log(&format!("players: {}", names.join(", ")));
}

/// At the change to the match scene, before anything loads: the next stage
/// (and the next one again as the stage-morph target) and the time limit.
unsafe fn takeover_stage() {
    let base = main_base() + SETTINGS;
    let mut progress = load_progress();
    let mut names = Vec::new();
    let morph = *((base + 0x508) as *const u64) != 0;
    for slot in 0..if morph { 2 } else { 1 } {
        let (id, folder) = tables::STAGES[progress.1 % tables::STAGES.len()];
        progress.1 += 1;
        *((base + 0x450 + 0xB0 * slot) as *mut u32) = id;
        *((base + 0x458 + 0xB0 * slot) as *mut u64) = hash40(&format!("stage/{folder}/normal"));
        names.push(folder);
    }
    let minutes = config("time_minutes", 2);
    if minutes > 0 {
        *((base + 0x78) as *mut u32) = (minutes * 3600) as u32;
        if morph {
            // switch to the second stage halfway through
            *((base + 0x448) as *mut u32) = (minutes * 1800) as u32;
        }
    }
    progress.2 += 1;
    save_progress(progress);
    log(&format!("match {}: stage {}, {} min", progress.2, names.join(" + "), minutes));
}

/// Experiment script, offsets relative to the melee settings:
///   `poke <hexoff> <hexbytes>` / `copy <hexsrc> <hexdst> <hexlen>`
unsafe fn run_script(path: &str) {
    let Ok(text) = fs::read_to_string(path) else { return };
    let base = main_base() + SETTINGS;
    let hex = |s: Option<&&str>| usize::from_str_radix(s.unwrap_or(&"0"), 16).unwrap_or(0);
    let mut applied = 0;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.first().copied() {
            Some("poke") => {
                let bytes = parts.get(2).unwrap_or(&"");
                for i in 0..bytes.len() / 2 {
                    if let Ok(b) = u8::from_str_radix(&bytes[i * 2..i * 2 + 2], 16) {
                        *((base + hex(parts.get(1)) + i) as *mut u8) = b;
                    }
                }
                applied += 1;
            }
            Some("copy") => {
                std::ptr::copy(
                    (base + hex(parts.get(1))) as *const u8,
                    (base + hex(parts.get(2))) as *mut u8,
                    hex(parts.get(3)),
                );
                applied += 1;
            }
            _ => {}
        }
    }
    log(&format!("script {path}: {applied} lines applied"));
}

// ---------------------------------------------------------------- automation

static AUTO: Mutex<Step> = Mutex::new(Step { buttons: 0, lx: 0, ly: 0, ticks: 0 });
static SCENE: Mutex<String> = Mutex::new(String::new());
static SCENE_SINCE: AtomicU64 = AtomicU64::new(0);
static HAND_X: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static HAND_Y: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static CSS_READY: AtomicBool = AtomicBool::new(false);

/// What the character select shows, read from its layout each frame.
#[derive(Clone, Copy, Default)]
struct CssView {
    /// "add a player" button
    add: Option<(i64, i64)>,
    /// tab of the first slot that is open but set to "None"
    none: Option<(i64, i64)>,
    /// tab of Player 1's slot while it is still a human player
    p1: Option<(i64, i64)>,
    /// slots set to a player or a CPU
    filled: u32,
}
static CSS_VIEW: Mutex<CssView> = Mutex::new(CssView { add: None, none: None, p1: None, filled: 0 });
static CSS_SEEN: AtomicU64 = AtomicU64::new(0);
static NEXT_PRESS: AtomicU64 = AtomicU64::new(0);
static PRESS_END: AtomicU64 = AtomicU64::new(0);
static PRESS_BUTTONS: AtomicU64 = AtomicU64::new(0);
static CSS_TRIES: AtomicU64 = AtomicU64::new(0);
static MANUAL: AtomicBool = AtomicBool::new(false);
static DEBUG: AtomicBool = AtomicBool::new(false);
/// First instructions of the scene change function in 13.0.3.
const SCENE_CHANGE_CODE: [u8; 16] = [0xff, 0x83, 0x03, 0xd1, 0xf5, 0x5b, 0x00, 0xf9, 0xf4, 0x4f, 0x0c, 0xa9, 0xfd, 0x7b, 0x0d, 0xa9];

const A: u64 = 1 << 0;
const PLUS: u64 = 1 << 10;

/// Holds `buttons` for a few ticks, then waits `gap` ticks before the next press.
fn press(now: u64, buttons: u64, gap: u64) -> bool {
    if now < NEXT_PRESS.load(Ordering::Relaxed) {
        return false;
    }
    PRESS_BUTTONS.store(buttons, Ordering::Relaxed);
    PRESS_END.store(now + 6, Ordering::Relaxed);
    NEXT_PRESS.store(now + 6 + gap, Ordering::Relaxed);
    true
}

unsafe fn fighter_manager() -> *mut app::FighterManager {
    let mut addr = FIGHTER_MANAGER.load(Ordering::Relaxed);
    if addr == 0 {
        skyline::nn::ro::LookupSymbol(
            &mut addr,
            "_ZN3lib9SingletonIN3app14FighterManagerEE9instance_E\0".as_ptr(),
        );
        FIGHTER_MANAGER.store(addr, Ordering::Relaxed);
    }
    if addr == 0 {
        return std::ptr::null_mut();
    }
    *(addr as *const *mut app::FighterManager)
}

/// One step of the menu automation: decides Player 1's input for this tick.
fn auto_step(now: u64) {
    let mut input = Step::default();
    if MANUAL.load(Ordering::Relaxed) {
        *AUTO.lock().unwrap() = input;
        return;
    }
    let scene = SCENE.lock().unwrap().clone();
    let settled = now > SCENE_SINCE.load(Ordering::Relaxed) + 90;
    match scene.as_str() {
        "CharaSelectScene" => {
            let visible = now.saturating_sub(CSS_SEEN.load(Ordering::Relaxed)) < 5;
            if visible && settled {
                let view = *CSS_VIEW.lock().unwrap();
                let wanted = config("players", 8).clamp(2, 8) as u32;
                let (x, y) = (HAND_X.load(Ordering::Relaxed), HAND_Y.load(Ordering::Relaxed));
                // Moves the hand onto a point; true once it is there.
                let mut reach = |tx: i64, ty: i64, tolerance: i64| {
                    let (dx, dy) = (tx - x, ty - y);
                    let push = |d: i64| if d.abs() > 120 { 32767 } else { 14000 } * d.signum() as i32;
                    if dx.abs() > tolerance {
                        input.lx = push(dx);
                    }
                    if dy.abs() > tolerance {
                        input.ly = push(dy);
                    }
                    dx.abs() <= tolerance && dy.abs() <= tolerance
                };
                if now < NEXT_PRESS.load(Ordering::Relaxed) {
                    // let the screen react to the last press
                } else if let Some((tx, ty)) = view.none {
                    // an open slot set to "None": its tab switches it to CPU
                    if reach(tx, ty + 10, 20) {
                        press(now, A, 60);
                    }
                } else if let Some((tx, ty)) = view.p1 {
                    // Player 1's own slot: its tab switches it to CPU too
                    if reach(tx, ty + 10, 20) {
                        press(now, A, 60);
                    }
                } else if view.filled < wanted && view.add.is_some() {
                    let (tx, ty) = view.add.unwrap();
                    if reach(tx - 15, ty - 10, 20) {
                        press(now, A, 60);
                    }
                } else if CSS_READY.load(Ordering::Relaxed) {
                    CSS_TRIES.store(0, Ordering::Relaxed);
                    press(now, PLUS, 90);
                } else {
                    // Put the hand on any fighter tile, then pick it.
                    let tries = CSS_TRIES.load(Ordering::Relaxed);
                    if reach(-313 - 180 * (tries as i64 % 4), 130, 40) && press(now, A, 60) {
                        CSS_TRIES.store(tries + 1, Ordering::Relaxed);
                    }
                }
            }
        }
        "IngameCallSequenceScene" | "MeleeScene" => {
            let manager = unsafe { fighter_manager() };
            let result = !manager.is_null() && unsafe { FighterManager::is_result_mode(manager) };
            if result && settled {
                press(now, A, 30);
            }
        }
        _ => {
            if settled {
                press(now, A, 50);
            }
        }
    }
    if now < PRESS_END.load(Ordering::Relaxed) {
        input.buttons = PRESS_BUTTONS.load(Ordering::Relaxed);
    }
    *AUTO.lock().unwrap() = input;
}

unsafe fn pane_text(pane: *mut skyline::nn::ui2d::Pane) -> String {
    let tb = &*(pane as *const skyline::nn::ui2d::TextBox);
    let len = tb.text_len as usize;
    if tb.text_buf.is_null() || len == 0 || len > tb.text_buf_len as usize || len >= 512 {
        return String::new();
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(tb.text_buf as *const u16, len))
}

unsafe fn find_panes(
    pane: *mut skyline::nn::ui2d::Pane,
    depth: usize,
    hand: &mut *mut skyline::nn::ui2d::Pane,
    press: &mut *mut skyline::nn::ui2d::Pane,
    view: &mut CssView,
) {
    if pane.is_null() || depth > 40 {
        return;
    }
    let p = &*pane;
    if p.flags & 1 == 0 || p.global_alpha == 0 {
        return;
    }
    let name = pane_name(pane);
    let position = || {
        let m = std::slice::from_raw_parts(p.global_matrix.as_ptr() as *const f32, 12);
        (m[3] as i64, m[7] as i64)
    };
    if name == "set_hand_00" && hand.is_null() {
        *hand = pane;
    } else if name == "txt_press" && press.is_null() {
        *press = pane;
    } else if name == "set_btn_04" {
        view.add = Some(position());
    } else if name == "set_txt_00" {
        match pane_text(pane).as_str() {
            "None" if view.none.is_none() => view.none = Some(position()),
            "CPU" => view.filled += 1,
            "P1" => {
                view.filled += 1;
                view.p1 = Some(position());
            }
            _ => {}
        }
    }
    let head = &p.children_list as *const skyline::nn::ui2d::PaneNode as *mut skyline::nn::ui2d::PaneNode;
    let mut node = (*head).next;
    let mut guard = 0;
    while !node.is_null() && node != head && guard < 2000 {
        find_panes((node as *mut u8).sub(8) as *mut skyline::nn::ui2d::Pane, depth + 1, hand, press, view);
        node = (*node).next;
        guard += 1;
    }
}

// ---------------------------------------------------------------- memory scan

#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    addr: u64,
    size: u64,
    kind: u32,
    attr: u32,
    perm: u32,
    ipc_refs: u32,
    device_refs: u32,
    pad: u32,
}

unsafe fn query_memory(addr: u64) -> MemoryInfo {
    let mut info = MemoryInfo::default();
    let mut page: u32 = 0;
    core::arch::asm!(
        "svc 0x6",
        inout("x0") &mut info as *mut MemoryInfo => _,
        inout("x1") &mut page as *mut u32 => _,
        in("x2") addr,
        lateout("x3") _, lateout("x4") _, lateout("x5") _, lateout("x6") _, lateout("x7") _,
    );
    info
}

/// Finds every database key (hash40 + row index + 0xc1 tag) in writable memory
/// and writes the distinct ones to keys.txt.
unsafe fn scan_keys() {
    let mut found: std::collections::BTreeSet<u64> = std::collections::BTreeSet::new();
    let mut addr = 0u64;
    let mut scanned = 0u64;
    while addr < (1 << 39) {
        let info = query_memory(addr);
        if info.size == 0 {
            break;
        }
        // readable + writable, plain heap or code data
        if info.perm & 3 == 3 && info.attr == 0 && (info.kind & 0xff == 5 || info.kind & 0xff == 4) {
            let words = std::slice::from_raw_parts(info.addr as *const u64, (info.size / 8) as usize);
            for &w in words {
                let len = (w >> 32) & 0xff;
                if w >> 56 == 0xc1 && (9..=40).contains(&len) && (w >> 40) & 0xffff < 0x400 {
                    found.insert(w);
                }
            }
            scanned += info.size;
        }
        addr = info.addr + info.size;
    }
    let text: String = found.iter().map(|w| format!("{w:016x}\n")).collect();
    let _ = fs::write("sd:/shadergen/keys.txt", text);
    log(&format!("scan: {} MiB scanned, {} keys", scanned >> 20, found.len()));
}

// ---------------------------------------------------------------- state

static LAYOUTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAST_REPORT: Mutex<String> = Mutex::new(String::new());
static FIGHTER_MANAGER: AtomicUsize = AtomicUsize::new(0);

unsafe fn battle_state() -> String {
    let mut addr = FIGHTER_MANAGER.load(Ordering::Relaxed);
    if addr == 0 {
        skyline::nn::ro::LookupSymbol(
            &mut addr,
            "_ZN3lib9SingletonIN3app14FighterManagerEE9instance_E\0".as_ptr(),
        );
        FIGHTER_MANAGER.store(addr, Ordering::Relaxed);
    }
    if addr == 0 {
        return "fm=unresolved".into();
    }
    let manager = *(addr as *const *mut app::FighterManager);
    if manager.is_null() {
        return "fm=null".into();
    }
    format!(
        "entries={} ready_go={} result={}",
        FighterManager::entry_count(manager),
        FighterManager::is_ready_go(manager),
        FighterManager::is_result_mode(manager)
    )
}

fn report_state(now: u64) {
    let mut names = std::mem::take(&mut *LAYOUTS.lock().unwrap());
    names.sort();
    let report = format!("{} | {}", unsafe { battle_state() }, names.join(","));
    let mut last = LAST_REPORT.lock().unwrap();
    if *last != report {
        log(&report);
        *last = report;
    }
    if now % 3600 == 0 {
        let calls: Vec<u64> = CALLS.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        log(&format!("hid calls {:?} tick source {}", calls, TICK_SOURCE.load(Ordering::Relaxed)));
    }
}

// nn::ui2d::Layout::Draw, located by its first instructions (same needle as
// the Training Modpack) so it does not depend on the game version.
static NEEDLE_DRAW: &[u8] = &[
    0x08, 0x0c, 0x40, 0xf9, 0xc8, 0x03, 0x00, 0xb4, 0xff, 0x83, 0x01, 0xd1, 0xf5, 0x1b, 0x00, 0xf9,
    0xf4, 0x4f, 0x04, 0xa9, 0xfd, 0x7b, 0x05, 0xa9, 0xfd, 0x43, 0x01, 0x91, 0xf4, 0x03, 0x00, 0xaa,
];
static DRAW_OFFSET: AtomicUsize = AtomicUsize::new(0);
static DRAW_SEEN: AtomicBool = AtomicBool::new(false);

unsafe fn text() -> &'static [u8] {
    let start = getRegionAddress(Region::Text) as *const u8;
    let end = getRegionAddress(Region::Rodata) as *const u8;
    std::slice::from_raw_parts(start, end.offset_from(start) as usize)
}

#[skyline::hook(offset = DRAW_OFFSET.load(Ordering::Relaxed))]
unsafe fn hook_draw(layout: *mut skyline::nn::ui2d::Layout, draw_info: u64, cmd_buffer: u64) {
    if !DRAW_SEEN.swap(true, Ordering::Relaxed) {
        log("first layout draw");
    }
    let name = skyline::from_c_str((*layout).layout_name);
    if let Ok(mut names) = LAYOUTS.try_lock() {
        if names.len() < 400 && !names.contains(&name) {
            names.push(name.clone());
        }
    }
    if name == "chara_select_base" {
        let mut hand = std::ptr::null_mut();
        let mut press = std::ptr::null_mut();
        let mut view = CssView::default();
        find_panes((*layout).root_pane, 0, &mut hand, &mut press, &mut view);
        *CSS_VIEW.lock().unwrap() = view;
        if !hand.is_null() {
            let m = std::slice::from_raw_parts((*hand).global_matrix.as_ptr() as *const f32, 12);
            HAND_X.store(m[3] as i64, Ordering::Relaxed);
            HAND_Y.store(m[7] as i64, Ordering::Relaxed);
        }
        let ready = !press.is_null() && (*(press as *const skyline::nn::ui2d::TextBox)).text_len > 0;
        CSS_READY.store(ready, Ordering::Relaxed);
        CSS_SEEN.store(TICK.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    if DUMP_FRAMES.load(Ordering::Relaxed) == 1 {
        let filter = DUMP_FILTER.lock().unwrap().clone();
        if filter.is_empty() || filter == "*" || name_matches(layout, &filter) {
            let mut out = String::new();
            out.push_str(&format!("## {}\n", skyline::from_c_str((*layout).layout_name)));
            dump_pane((*layout).root_pane, 0, DUMP_ALL.load(Ordering::Relaxed), &mut out);
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(DUMP) {
                let _ = f.write_all(out.as_bytes());
            }
        }
    }
    original!()(layout, draw_info, cmd_buffer);
}

static DUMP_FRAMES: AtomicU64 = AtomicU64::new(0);
static DUMP_ALL: AtomicBool = AtomicBool::new(false);
static DUMP_FILTER: Mutex<String> = Mutex::new(String::new());

unsafe fn name_matches(layout: *mut skyline::nn::ui2d::Layout, filter: &str) -> bool {
    skyline::from_c_str((*layout).layout_name).contains(filter)
}

unsafe fn pane_name(pane: *const skyline::nn::ui2d::Pane) -> String {
    let bytes: Vec<u8> = (*pane).name.iter().map(|c| *c as u8).take_while(|c| *c != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Writes the visible panes of a layout: every text pane with its text, and
/// with `all` every pane with its position.
unsafe fn dump_pane(pane: *mut skyline::nn::ui2d::Pane, depth: usize, all: bool, out: &mut String) {
    if pane.is_null() || depth > 40 {
        return;
    }
    let p = &*pane;
    if p.flags & 1 == 0 || p.global_alpha == 0 {
        return;
    }
    let name = pane_name(pane);
    let matrix = std::slice::from_raw_parts(p.global_matrix.as_ptr() as *const f32, 12);
    let (x, y) = (matrix[3], matrix[7]);
    let mut text = String::new();
    if name.contains("txt") {
        let tb = &*(pane as *const skyline::nn::ui2d::TextBox);
        let len = tb.text_len as usize;
        if !tb.text_buf.is_null() && len > 0 && len <= tb.text_buf_len as usize && len < 512 {
            let units = std::slice::from_raw_parts(tb.text_buf as *const u16, len);
            text = String::from_utf16_lossy(units).replace('\n', "/");
        }
    }
    if all || !text.is_empty() {
        out.push_str(&format!(
            "{:indent$}{} ({:.0},{:.0}) {}x{} a{} {}\n",
            "", name, x, y, p.size_x as i32, p.size_y as i32, p.global_alpha, text,
            indent = depth
        ));
    }
    let head = &p.children_list as *const skyline::nn::ui2d::PaneNode as *mut skyline::nn::ui2d::PaneNode;
    let mut node = (*head).next;
    let mut guard = 0;
    while !node.is_null() && node != head && guard < 2000 {
        dump_pane((node as *mut u8).sub(8) as *mut skyline::nn::ui2d::Pane, depth + 1, all, out);
        node = (*node).next;
        guard += 1;
    }
}

/// Saves the game's code and read-only data to the SD card once, to check
/// hook sites offline. Written in chunks: one huge write aborts the emulator.
unsafe fn dump_code() {
    for (name, from, to) in [
        ("sd:/shadergen/text.bin", Region::Text, Region::Rodata),
        ("sd:/shadergen/rodata.bin", Region::Rodata, Region::Data),
    ] {
        if fs::metadata(name).map(|m| m.len() > 0).unwrap_or(false) {
            continue;
        }
        let start = getRegionAddress(from) as *const u8;
        let end = getRegionAddress(to) as *const u8;
        let image = std::slice::from_raw_parts(start, end.offset_from(start) as usize);
        let Ok(mut file) = fs::File::create(name) else { continue };
        let ok = image.chunks(1 << 20).all(|chunk| file.write_all(chunk).is_ok());
        log(&format!("dump {name}: {} bytes ok={ok}", image.len()));
    }
}

#[skyline::main(name = "shadergen")]
pub fn main() {
    let _ = fs::create_dir_all(DIR);
    let _ = fs::remove_file(LOG);
    MANUAL.store(fs::metadata("sd:/shadergen/manual").is_ok(), Ordering::Relaxed);
    DEBUG.store(fs::metadata("sd:/shadergen/debug").is_ok(), Ordering::Relaxed);
    log("shadergen loaded");

    skyline::install_hooks!(hook_full_key, hook_handheld, hook_joy_dual, hook_joy_left, hook_joy_right, hook_gc);
    unsafe {
        if text()[0x37266d0..].starts_with(&SCENE_CHANGE_CODE) {
            skyline::install_hooks!(hook_scene_change);
        } else {
            MANUAL.store(true, Ordering::Relaxed);
            log("this is not Super Smash Bros. Ultimate 13.0.3: automation disabled");
        }
    }

    unsafe {
        let haystack = text();
        log(&format!(
            "text {:#x} bytes, rodata-text {:#x}",
            haystack.len(),
            getRegionAddress(Region::Rodata) as usize - getRegionAddress(Region::Text) as usize
        ));
        match (memchr::memmem::find(haystack, NEEDLE_DRAW), memchr::memmem::rfind(haystack, NEEDLE_DRAW)) {
            (Some(first), Some(last)) if first == last => {
                DRAW_OFFSET.store(first, Ordering::Relaxed);
                skyline::install_hooks!(hook_draw);
                log(&format!("layout draw hooked at {first:#x}"));
            }
            other => log(&format!("layout draw not found uniquely: {other:?}")),
        }
        if DEBUG.load(Ordering::Relaxed) {
            std::thread::spawn(|| dump_code());
        }
    }
}
