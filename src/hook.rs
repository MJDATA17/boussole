//! Touche Windows seule -> Boussole. Touche Windows + autre chose -> Windows, comme d'habitude.
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const MARK: usize = 0x0B0055;
static TARGET: AtomicIsize = AtomicIsize::new(0);
static DOWN: AtomicBool = AtomicBool::new(false);
static ALONE: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU32 = AtomicU32::new(0);
/// Heure du dernier appui transmis à la barre et pas encore traité (0 : aucun).
static SENT: AtomicU32 = AtomicU32::new(0);
pub fn ack() { SENT.store(0, Relaxed); }

/// Barre bloquée, ou bureau à distance au premier plan : la touche reste à qui elle appartient.
fn hands_off(now: u32) -> bool {
    let s = SENT.load(Relaxed); if s != 0 && now.wrapping_sub(s) > 700 { return true; }
    let exe = crate::sources::exe_of(unsafe { GetForegroundWindow() }).to_lowercase(); let f = exe.rsplit('\\').next().unwrap_or("");
    ["mstsc", "msrdc", "vmconnect", "vmware", "virtualboxvm", "anydesk", "teamviewer", "rustdesk", "parsec", "wfica32", "cdviewer", "moonlight"].iter().any(|n| f.starts_with(n))
}
pub const WM_TOGGLE: u32 = WM_APP + 2;
/// Une version plus récente demande la place.
pub const WM_YIELD: u32 = WM_APP + 11;

pub fn start(h: HWND) {
    TARGET.store(h.0 as isize, Relaxed);
    std::thread::spawn(|| unsafe {
        let m = GetModuleHandleW(None).unwrap_or_default();
        let set = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(m.into()), 0).ok();
        let mut on = set();
        // Windows retire parfois l'écoute sans prévenir (veille, PC saturé) : on la repose toutes les 20 s
        SetTimer(None, 0, 20_000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            // après Win+L le relâchement n'arrive jamais : on se fie à l'état réel du clavier
            if msg.message == WM_TIMER && DOWN.load(Relaxed) && [VK_LWIN, VK_RWIN].iter().all(|v| GetAsyncKeyState(v.0 as i32) >= 0) { DOWN.store(false, Relaxed); }
            if msg.message == WM_TIMER && !DOWN.load(Relaxed) { if let Some(new) = set() { if let Some(old) = on.replace(new) { let _ = UnhookWindowsHookEx(old); } } }
        }
    });
}

fn key(vk: u16, up: bool) -> INPUT {
    let mut f = KEYBD_EVENT_FLAGS(0);
    if up { f |= KEYEVENTF_KEYUP; }
    if vk == VK_LWIN.0 || vk == VK_RWIN.0 { f |= KEYEVENTF_EXTENDEDKEY; }
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } }
}
fn post(m: u32) { unsafe { let _ = PostMessageW(Some(HWND(TARGET.load(Relaxed) as _)), m, WPARAM(0), LPARAM(0)); } }

extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        if code >= 0 && k.dwExtraInfo != MARK {
            let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let win = k.vkCode == VK_LWIN.0 as u32 || k.vkCode == VK_RWIN.0 as u32;
            if win && down {
                // après Win+L le relâchement n'arrive jamais : au bout d'une seconde on repart de zéro
                if !DOWN.swap(true, Relaxed) || k.time.wrapping_sub(LAST.load(Relaxed)) > 1100 {
                    let alone = ![VK_SHIFT, VK_CONTROL, VK_MENU].iter().any(|v| GetAsyncKeyState(v.0 as i32) < 0);
                    ALONE.store(alone, Relaxed);
                }
                LAST.store(k.time, Relaxed);
            } else if win {
                if DOWN.swap(false, Relaxed) && ALONE.load(Relaxed) && !hands_off(k.time) {
                    if SENT.load(Relaxed) == 0 { SENT.store(k.time.max(1), Relaxed); }
                    // une touche fantôme avant le relâchement empêche le menu Démarrer de s'ouvrir
                    SendInput(&[key(0xE8, false), key(0xE8, true), key(k.vkCode as u16, true)], size_of::<INPUT>() as i32);
                    post(WM_TOGGLE);
                    return LRESULT(1);
                }
            } else if down { ALONE.store(false, Relaxed); }
        }
        CallNextHookEx(None, code, w, l)
    }
}

/// Un mouvement de souris nul donne à notre processus le droit de passer au premier plan.
pub fn foreground(h: HWND) {
    unsafe {
        SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(h);
    }
}
