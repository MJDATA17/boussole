//! La barre : état, clavier, souris, animations.
use crate::content::Content;
use crate::find::{self, Act, Habits, Row, FOLDER};
use crate::gfx::{rc, rgb, Font, Gfx};
use crate::pics::{self, Pic, Show, Want};
use crate::{hook, index::FileIndex, lock, sources, text};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering::SeqCst};
use std::sync::{mpsc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_RESULT: u32 = WM_APP + 3;
pub const WM_ICON: u32 = WM_APP + 4;
pub const WM_TRAY: u32 = WM_APP + 5;
pub const WM_DATA: u32 = WM_APP + 7;
pub const WM_PIC: u32 = WM_APP + 8;
pub const WM_FAIL: u32 = WM_APP + 10;

/// Charte MJ DATA : papier, encre, turquoise. Claire ou sombre selon le thème de Windows.
struct Pal { panel: u32, line: u32, rule: u32, pick: u32, well: u32, accent: u32, on: u32, mark: u32, ink: u32, soft: u32, dim: u32, warn: u32 }
static LIGHT: Pal = Pal { panel: 0xF6F4EF, line: 0xDCD8CF, rule: 0xE4E0D8, pick: 0xE8E4DB, well: 0xEAE6DE, accent: 0x03BFA6, on: 0x1E2124, mark: 0x017A6B, ink: 0x1E2124, soft: 0x4B5158, dim: 0x5B6166, warn: 0xA33A12 };
static DARK: Pal = Pal { panel: 0x1E2124, line: 0x3E444A, rule: 0x2F3439, pick: 0x343A3F, well: 0x131517, accent: 0x03BFA6, on: 0x1E2124, mark: 0x03BFA6, ink: 0xF6F4EF, soft: 0xBFC2C4, dim: 0x9DA3A8, warn: 0xF2A07B };
static NIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn c() -> &'static Pal { if NIGHT.load(SeqCst) { &DARK } else { &LIGHT } }
fn dark_mode() -> bool { windows_registry::CURRENT_USER.open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").and_then(|k| k.get_u32("AppsUseLightTheme")).is_ok_and(|v| v == 0) }
const HEAD: f32 = 71.; const FOOT: f32 = 37.; const ROW: f32 = 50.; const CARD: f32 = 330.;

/// Où va quoi, en unités indépendantes du zoom. Tout part de la place réellement disponible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout { pub x: f32, pub y: f32, pub w: f32, pub h: f32, pub px: f32, pub py: f32, pub pw: f32, pub cap: f32, pub side: bool, pub cols: usize, pub lines: usize, pub pill: f32 }
impl Layout {
    /// `ww` × `wh` : zone de travail de l'écran, hors barre des tâches.
    pub fn new(ww: f32, wh: f32) -> Self {
        let edge = 10f32.min(ww * 0.02);
        let side = ww >= 640. + CARD + 2. * edge;
        let extra = if side { CARD } else { 0. };
        let pw = (ww - 2. * edge - extra).min(760.);
        let left = if (ww - pw) / 2. + pw + extra <= ww - edge { (ww - pw) / 2. } else { (ww - pw - extra) / 2. };
        let top = (wh * 0.14).min((wh - 500.) * 0.5).max(8f32.min(wh * 0.02));
        let cap = (wh - top - HEAD - FOOT - 10.).clamp(ROW, 580.);
        let (ml, mr, mt) = (left.min(50.), (ww - left - pw - extra).clamp(0., 50.), top.min(30.));
        let cols = (((pw - 22.) / 92.) as usize).clamp(1, 8);
        let lines = (((cap - 50.) / 104.) as usize).clamp(1, 8usize.div_ceil(cols));
        Layout { x: left - ml, y: top - mt, w: ml + pw + extra + mr, h: (mt + HEAD + cap + FOOT + 44.).min(wh - top + mt), px: ml, py: mt, pw, cap, side, cols, lines, pill: (pw * 0.42).min(190.) }
    }
    fn cell(&self) -> f32 { (self.pw - 22.) / self.cols as f32 }
}

struct Ask { gen: u64, q: String, share: bool, only: Option<&'static str>, habits: Habits }
static ASK: (Mutex<Option<Ask>>, Condvar) = (Mutex::new(None), Condvar::new());
static GEN: AtomicU64 = AtomicU64::new(0);
static FOUND: Mutex<Option<(u64, Vec<Row>, f32)>> = Mutex::new(None);
static ICONS: Mutex<Vec<(String, Pic)>> = Mutex::new(Vec::new());
static PIC: Mutex<Option<(Want, Show)>> = Mutex::new(None);
static HWND_: AtomicIsize = AtomicIsize::new(0);

pub fn post(m: u32) { unsafe { let _ = PostMessageW(Some(HWND(HWND_.load(SeqCst) as _)), m, WPARAM(0), LPARAM(0)); } }

/// Valeur qui glisse vers sa cible.
struct An { v: f32, t: f32, k: f32 }
impl An {
    fn new(v: f32, k: f32) -> Self { An { v, t: v, k } }
    fn step(&mut self, dt: f32, calm: bool) -> bool {
        if self.v == self.t { return false; }
        self.v += (self.t - self.v) * (1. - (-dt * self.k).exp());
        if calm || (self.t - self.v).abs() < 0.002 * self.t.abs().max(1.) { self.v = self.t; }
        true
    }
}

pub struct Sets { pub pc: &'static FileIndex, pub sp: &'static FileIndex, pub texts: &'static Content }

pub struct Ui {
    pub hwnd: HWND, gfx: Gfx, scale: f32, l: Layout, force: Option<(f32, f32, f32)>, sets: &'static Sets, habits: Habits,
    text: Vec<char>, caret: usize, all: bool, high: u16,
    broken: u32, rows_for: (Vec<char>, bool), rows: Vec<Row>, fav: bool, ms: f32, sel: usize, share: bool, got: u64, enter: Option<bool>, error: String,
    shown: bool, opened: Instant, last: Instant, dirty: bool, mouse: (i32, i32), wheel: i32, calm: bool,
    show: An, height: An, glow: An, thumb: An, scroll: An, card: An,
    bmp: HashMap<String, ID2D1Bitmap1>, asked: HashSet<String>, icon_tx: mpsc::Sender<(String, String)>, tabs_tx: mpsc::Sender<()>,
    want: Option<(Want, Instant, bool)>, pic: Option<(Want, Option<ID2D1Bitmap1>, Row, Show)>, only: Option<&'static str>, pic_tx: mpsc::Sender<Want>,
}

/// Une panique dans un fil de fond est notée, et le fil continue.
fn safe(f: impl FnOnce()) { let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)); }

impl Ui {
    pub fn new(hwnd: HWND, sets: &'static Sets, habits: Habits) -> Result<Self> {
        HWND_.store(hwnd.0 as isize, SeqCst);
        std::thread::spawn(move || loop {
            let a = { let mut g = lock(&ASK.0); loop { if let Some(a) = g.take() { break a; } g = ASK.1.wait(g).unwrap_or_else(|e| e.into_inner()); } };
            safe(|| {
                let t = Instant::now();
                let r = find::find(&a.q, if a.share { sets.sp } else { sets.pc }, sets.texts, &sets.sp.roots, a.share, a.only, &a.habits, &|| GEN.load(SeqCst) != a.gen);
                if GEN.load(SeqCst) == a.gen { *lock(&FOUND) = Some((a.gen, r, t.elapsed().as_secs_f32() * 1000.)); post(WM_RESULT); }
            });
        });
        let (icon_tx, rx) = mpsc::channel::<(String, String)>();
        std::thread::spawn(move || {
            unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
            for (key, path) in rx { safe(|| if let Some(p) = pics::shell_image(&path, 64, SIIGBF_ICONONLY) { lock(&ICONS).push((key, p)); post(WM_ICON); }); }   // icône seule : ne télécharge rien
        });
        let (pic_tx, rx) = mpsc::channel::<Want>();
        std::thread::spawn(move || {
            sources::mta();
            let mut aide = crate::content::Reader::new("--apercu", 6);
            loop {
                // une minute sans aperçu : le processus d'aide s'en va
                let mut w = match rx.recv_timeout(Duration::from_secs(60)) { Ok(w) => w, Err(mpsc::RecvTimeoutError::Timeout) => { aide.stop(); match rx.recv() { Ok(w) => w, Err(_) => return } } Err(_) => return };
                while let Ok(n) = rx.try_recv() { w = n; }
                safe(|| { let p = pics::preview(&w, &mut aide); *lock(&PIC) = Some((w, p)); post(WM_PIC); });
            }
        });
        let (tabs_tx, rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            sources::mta(); let mut last: Option<Instant> = None;
            while rx.recv().is_ok() {
                while rx.try_recv().is_ok() {}
                safe(|| { sources::refresh(); post(WM_DATA); });
                // Firefox ne livre ses onglets qu'un instant après la première demande
                for _ in 0..4 { if sources::blind().is_none() { break; } std::thread::sleep(Duration::from_millis(700)); safe(|| { sources::refresh(); post(WM_DATA); }); }
                if last.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) { safe(pics::harvest); post(WM_ICON); last = Some(Instant::now()); }
            }
        });
        let now = Instant::now();
        Ok(Ui {
            hwnd, gfx: Gfx::new(hwnd)?, scale: 1., l: Layout::new(1920., 1040.), force: None, sets, habits, text: vec![], caret: 0, all: false, high: 0, broken: 0, rows_for: (vec![], false), rows: vec![], fav: true, ms: 0., sel: 0, share: false,
            got: 0, enter: None, error: String::new(), shown: false, opened: now, last: now, dirty: false, mouse: (0, 0), wheel: 0, calm: false,
            show: An::new(0., 17.), height: An::new(154., 22.), glow: An::new(0., 30.), thumb: An::new(0., 20.), scroll: An::new(0., 24.), card: An::new(0., 16.),
            bmp: HashMap::new(), asked: HashSet::new(), icon_tx, tabs_tx, want: None, pic: None, only: None, pic_tx,
        })
    }
    /// Pour les essais : fond uni, et écran imposé (largeur, hauteur, zoom).
    pub fn set_test(&mut self, night: bool, screen: Option<(f32, f32, f32)>) { NIGHT.store(night, SeqCst); self.gfx.bg = Some(rgb(0x6F8794, 1.)); self.force = screen; }
    pub fn shot(&self, f: &str) -> Result<()> { self.gfx.shot(f) }
    /// Affichage irréparable : mieux vaut repartir de zéro que garder la touche Windows pour rien.
    pub fn dead(&self) -> bool { self.broken > 5 }
    pub fn idle(&self) -> bool { !self.shown && self.show.v == 0. }
    pub fn refresh_tabs(&self) { let _ = self.tabs_tx.send(()); }

    pub fn toggle(&mut self) { if self.shown { self.hide() } else { self.open() } }
    pub fn open(&mut self) {
        unsafe {
            let mut p = POINT::default(); let _ = GetCursorPos(&mut p);
            let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() }; let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96, 96); let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let r = mi.rcWork; self.scale = dx.max(48) as f32 / 96.;
            let (mut ww, mut wh) = ((r.right - r.left).max(200) as f32 / self.scale, (r.bottom - r.top).max(200) as f32 / self.scale);
            if let Some((w, h, z)) = self.force { self.scale = z; ww = w / z; wh = h / z; }
            if self.gfx.bg.is_none() { NIGHT.store(dark_mode(), SeqCst); }
            self.l = Layout::new(ww, wh); let l = self.l; self.repair(|g, s| g.resize(s, l.w, l.h));
            let mut anim = BOOL(1); let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut anim as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)); self.calm = !anim.as_bool();
            self.shown = true; self.text.clear(); self.caret = 0; self.all = false; self.enter = None; self.error.clear(); self.mouse = (p.x, p.y); self.wheel = 0;
            self.opened = Instant::now(); self.last = self.opened; self.show.t = 1.; self.sel = 0; self.rows.clear(); self.drop_pic();
            self.query(); self.height.v = self.height.t * 0.7;
            self.frame();
            if self.gfx.bg.is_some() { return; }   // rendu d'essai : rien à l'écran, pas de focus pris
            let px = |v: f32| (v * self.scale) as i32;
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left + px(l.x), r.top + px(l.y), px(l.w), px(l.h), SWP_NOACTIVATE | SWP_SHOWWINDOW);
            hook::foreground(self.hwnd); let _ = SetFocus(Some(self.hwnd));
        }
        self.refresh_tabs();
    }
    pub fn hide(&mut self) { self.shown = false; self.show.t = 0.; }
    pub fn type_in(&mut self, s: &str) { self.insert(s); }
    fn drop_pic(&mut self) { self.want = None; self.card.t = 0.; if !self.shown || self.show.v < 0.05 { self.card.v = 0.; self.pic = None; } }

    fn repair(&mut self, f: impl Fn(&mut Gfx, f32) -> Result<()>) {
        if f(&mut self.gfx, self.scale).is_err() {   // carte graphique réinitialisée ou pilote mis à jour : on refait tout
            self.broken += 1; self.gfx.release();
            if let Ok(mut g) = Gfx::new(self.hwnd) { g.bg = self.gfx.bg; let _ = g.resize(self.scale, self.l.w, self.l.h); self.gfx = g; self.bmp.clear(); self.asked.clear(); self.pic = None; self.dirty = true; }
        } else { self.broken = 0; }
    }

    fn insert(&mut self, s: &str) {
        if self.all { self.text.clear(); self.caret = 0; self.all = false; }
        for c in s.chars().filter(|c| !c.is_control()) { if self.text.len() >= 200 { break; } self.text.insert(self.caret, c); self.caret += 1; }
        self.query();
    }
    fn query(&mut self) {
        let gen = GEN.fetch_add(1, SeqCst) + 1; self.dirty = true;
        if self.text != self.rows_for.0 { self.only = None; }
        let q: String = self.text.iter().collect();
        if text::tokens(&q).is_empty() { let mut r = find::favourites(&self.habits); r.truncate(self.l.cols * self.l.lines); self.got = gen; self.fill(r, true); return; }
        *lock(&ASK.0) = Some(Ask { gen, q, share: self.share, only: self.only, habits: self.habits.clone() });
        ASK.1.notify_one();
    }
    fn fill(&mut self, r: Vec<Row>, fav: bool) {
        // la sélection suit l'élément choisi si la liste est rafraîchie sous les yeux
        let old = self.rows.get(self.sel).filter(|_| self.sel > 0 && fav == self.fav).map(|r| (r.title.clone(), r.sub.clone()));
        self.sel = old.and_then(|o| r.iter().position(|x| (&x.title, &x.sub) == (&o.0, &o.1))).unwrap_or(0);
        self.rows = r; self.fav = fav; self.rows_for = (self.text.clone(), self.share);
        self.height.t = self.full_height().min(self.l.cap);
        self.aim(); if self.sel == 0 { self.glow.v = self.glow.t; self.scroll.v = 0.; }
        self.dirty = true;
    }
    fn full_height(&self) -> f32 {
        if self.rows.is_empty() { 64. } else if self.fav { 50. + 104. * self.rows.len().div_ceil(self.l.cols) as f32 } else { self.row_y(self.rows.len() - 1) + ROW + 8. }
    }
    fn row_y(&self, i: usize) -> f32 {
        let heads = (0..=i).filter(|&j| j == 0 || self.rows[j].kind != self.rows[j - 1].kind).count();
        6. + heads as f32 * 26. + i as f32 * ROW
    }
    /// Place le surligneur, fait défiler s'il le faut, et demande l'aperçu.
    fn aim(&mut self) {
        self.dirty = true;
        if self.rows.is_empty() || self.fav { self.glow.t = 0.; self.scroll.t = 0.; self.drop_pic(); return; }
        let y = self.row_y(self.sel); self.glow.t = y;
        let view = self.height.t; let max = (self.full_height() - view).max(0.);
        if y - 32. < self.scroll.t { self.scroll.t = y - 32.; } if y + ROW + 8. > self.scroll.t + view { self.scroll.t = y + ROW + 8. - view; }
        self.scroll.t = self.scroll.t.clamp(0., max);
        let w = self.rows[self.sel].want().filter(|_| self.l.side);
        match w { None => self.drop_pic(), Some(w) => if self.want.as_ref().map(|x| &x.0) != Some(&w) { if self.pic.as_ref().map(|p| &p.0) != Some(&w) { self.card.t = 0.; } self.want = Some((w, Instant::now(), false)); } }
    }
    fn pick(&mut self, i: usize) { if i != self.sel && i < self.rows.len() { self.sel = i; self.aim(); } }
    fn step(&mut self, d: isize) { let n = self.rows.len() as isize; if n > 0 { self.pick((self.sel as isize + d).rem_euclid(n) as usize); } }
    fn scope(&mut self, s: bool) { self.only = None; self.share = s; self.thumb.t = s as i32 as f32; self.query(); }

    /// `clicked` : on ouvre ce qui est sous la souris, même si une recherche plus récente est en cours.
    fn run(&mut self, reveal: bool, clicked: bool) {
        // même texte, liste seulement en cours de mise à jour : Entrée vaut pour ce qui est affiché
        if !clicked && self.got != GEN.load(SeqCst) && (&self.rows_for.0, self.rows_for.1) != (&self.text, self.share) { self.enter = Some(reveal); return; }   // tapé plus vite que la recherche
        let Some(r) = self.rows.get(self.sel).cloned() else { return };
        let front = |h: isize| unsafe { let h = HWND(h as _); if !IsWindow(Some(h)).as_bool() { return false; } if IsIconic(h).as_bool() { let _ = ShowWindowAsync(h, SW_RESTORE); } hook::foreground(h); true };
        let ok = match r.act {
            Act::App(id) => { *self.habits.uses.entry(id.clone()).or_default() += 1; self.habits.save(); shell("explorer.exe", &format!("shell:AppsFolder\\{id}")) }
            Act::More(k) => { self.only = Some(k); self.sel = 0; self.drop_pic(); self.query(); return; }
            Act::Setting(u) => shell(&format!("ms-settings:{u}"), ""),
            Act::File(f) if reveal => shell("explorer.exe", &format!("/select,\"{f}\"")),
            Act::File(f) => shell(&f, ""),
            Act::Win(h) => front(h),
            Act::Tab(t) => { let ok = front(t.hwnd); if ok { std::thread::spawn(move || { sources::mta(); sources::select(t); }); } ok }
        };
        if ok { self.hide() } else { self.error = "Impossible d’ouvrir : l’élément n’est plus là, ou Windows a refusé.".into(); self.refresh_tabs(); self.dirty = true; }
    }

    pub fn event(&mut self, m: u32, w: WPARAM, l: LPARAM) {
        let (x, y) = ((l.0 & 0xFFFF) as i16 as f32 / self.scale, (l.0 >> 16 & 0xFFFF) as i16 as f32 / self.scale);
        let g = self.l;
        match m {
            hook::WM_TOGGLE => { self.toggle(); hook::ack() }
            WM_FAIL => { if !self.shown { self.open(); } self.error = "Impossible d’ouvrir : l’élément n’est plus là, ou Windows a refusé.".into(); self.dirty = true; }
            WM_ACTIVATE if w.0 & 0xFFFF == 0 => if self.shown { self.hide() },
            WM_CLOSE | WM_DISPLAYCHANGE | WM_DPICHANGED => if self.shown && self.opened.elapsed().as_millis() > 300 { self.hide() },
            WM_RESULT => { let f = lock(&FOUND).take(); if let Some((g, r, ms)) = f { if g == GEN.load(SeqCst) { self.got = g; self.ms = ms; self.fill(r, false); if let Some(v) = self.enter.take() { self.run(v, false); } } } }
            WM_ICON => { for (k, p) in std::mem::take(&mut *lock(&ICONS)) { if let Ok(b) = self.gfx.bitmap(p.w, p.h, &p.px) { self.bmp.insert(k, b); } } self.bmp.retain(|k, _| !k.starts_with("fav:")); if self.bmp.len() > 400 { self.bmp.clear(); self.asked.clear(); } self.dirty = true; }
            WM_PIC => { let p = lock(&PIC).take(); if let Some((w, p)) = p { if self.want.as_ref().map(|x| &x.0) == Some(&w) {
                let mut p = p; let b = p.pic.take().and_then(|p| self.gfx.bitmap(p.w, p.h, &p.px).ok());
                // onglet ou fenêtre sans image : une carte avec son logo plutôt que rien
                match self.rows.get(self.sel).cloned() { Some(r) => { self.pic = Some((w, b, r, p)); self.card.t = 1.; } None => self.card.t = 0. }
                self.dirty = true;
            } } }
            WM_DATA => if self.shown { self.query() },
            WM_CHAR if self.shown => self.char(w.0 as u16),
            WM_KEYDOWN if self.shown => self.key(VIRTUAL_KEY(w.0 as u16)),
            WM_MOUSEWHEEL if self.shown => { self.wheel += (w.0 >> 16) as i16 as i32; while self.wheel.abs() >= 120 { let d = self.wheel.signum(); self.wheel -= d * 120; let n = self.sel as i32 - d * if self.only.is_some() { 3 } else { 1 }; self.pick(n.clamp(0, self.rows.len().max(1) as i32 - 1) as usize); } }
            WM_MOUSEMOVE => {
                let mut p = POINT::default(); unsafe { let _ = GetCursorPos(&mut p); }
                if (p.x, p.y) != self.mouse { self.mouse = (p.x, p.y); if let Some(i) = self.hit(x, y) { self.pick(i); } }
            }
            WM_LBUTTONUP => {
                let bx = self.pill_x();
                if (bx..bx + g.pill).contains(&x) && (g.py + 17. ..g.py + 53.).contains(&y) { self.scope(x > bx + g.pill / 2.) }
                else if let Some(i) = self.hit(x, y) { self.pick(i); self.run(false, true) }
                else if !(g.px..g.px + g.pw).contains(&x) || y < g.py || y > g.py + HEAD + FOOT + self.height.v { self.hide() }
            }
            WM_RBUTTONUP => if let (true, Some(i)) = (self.fav, self.hit(x, y)) {
                if let Act::App(id) = &self.rows[i].act { if !self.habits.pins.remove(id) { self.habits.pins.insert(id.clone()); } self.habits.save(); self.query(); }
            },
            _ => {}
        }
    }
    fn pill_x(&self) -> f32 { self.l.px + self.l.pw - self.l.pill - 17. }
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let (x, y) = (x - self.l.px, y - self.l.py - HEAD);
        if y < 0. || y >= self.height.v { return None; }
        if self.fav {
            if x < 11. || x >= self.l.pw - 11. || y < 38. { return None; }
            let i = ((y - 38.) / 104.) as usize * self.l.cols + ((x - 11.) / self.l.cell()) as usize;
            return Some(i).filter(|&i| i < self.rows.len());
        }
        let y = y + self.scroll.v;
        if !(10. ..self.l.pw - 10.).contains(&x) { return None; }
        let mut t = 6.;
        for i in 0..self.rows.len() { if i == 0 || self.rows[i].kind != self.rows[i - 1].kind { t += 26.; } if y < t { return None; } if y < t + ROW { return Some(i); } t += ROW; }
        None
    }
    fn char(&mut self, c: u16) {
        self.error.clear();
        match c {
            0xD800..=0xDBFF => self.high = c,
            0xDC00..=0xDFFF => { let s = String::from_utf16_lossy(&[self.high, c]); self.insert(&s) }
            1 => { self.all = !self.text.is_empty(); self.dirty = true }
            22 => { let s = paste(self.hwnd); self.insert(&s) }
            127 if self.all => self.insert(""),
            127 => { while self.caret > 0 && self.text[self.caret - 1] == ' ' { self.caret -= 1; self.text.remove(self.caret); } while self.caret > 0 && self.text[self.caret - 1] != ' ' { self.caret -= 1; self.text.remove(self.caret); } self.query() }
            8 if self.all => self.insert(""),
            8 if self.caret > 0 => { self.caret -= 1; self.text.remove(self.caret); self.query() }
            32.. => { let s = String::from_utf16_lossy(&[c]); self.insert(&s) }
            _ => {}
        }
    }
    fn key(&mut self, k: VIRTUAL_KEY) {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0; let line = if self.fav { self.l.cols as isize } else { 1 };
        match k {
            VK_ESCAPE if self.only.is_some() => { self.only = None; self.sel = 0; self.query() }
            VK_NEXT if !self.fav => self.pick((self.sel + 8).min(self.rows.len().saturating_sub(1))),
            VK_PRIOR if !self.fav => self.pick(self.sel.saturating_sub(8)),
            VK_ESCAPE => if self.text.is_empty() { self.hide() } else { self.all = true; self.insert("") },
            VK_TAB => self.scope(!self.share),
            VK_DOWN => if !self.fav || self.sel + self.l.cols < self.rows.len() { self.step(line) } else { self.step(1) },
            VK_UP => if !self.fav || self.sel >= self.l.cols { self.step(-line) } else { self.step(-1) },
            VK_RIGHT if self.fav => self.step(1), VK_LEFT if self.fav => self.step(-1),
            VK_RETURN => self.run(ctrl, false),
            VK_DELETE if self.all => self.insert(""),
            VK_DELETE if self.caret < self.text.len() => { self.text.remove(self.caret); self.query() }
            VK_LEFT => self.move_to(self.caret.saturating_sub(1)), VK_RIGHT => self.move_to(self.caret + 1),
            VK_HOME => self.move_to(0), VK_END => self.move_to(usize::MAX),
            _ => {}
        }
    }
    fn move_to(&mut self, c: usize) { self.caret = c.min(self.text.len()); self.all = false; self.dirty = true; }

    /// true tant qu'il reste quelque chose à animer
    pub fn tick(&mut self) -> bool {
        let dt = self.last.elapsed().as_secs_f32().min(1. / 30.); self.last = Instant::now(); let c = self.calm;
        let mut go = self.show.step(dt, c); for a in [&mut self.height, &mut self.glow, &mut self.thumb, &mut self.scroll, &mut self.card] { go |= a.step(dt, c); }
        let visible = self.shown || self.show.v > 0.;
        if !self.shown && self.show.v < 0.02 && self.show.v > 0. || (!self.shown && c && go) { self.show.v = 0.; self.drop_pic(); unsafe { let _ = ShowWindow(self.hwnd, SW_HIDE); } return false; }
        go |= self.shown && self.opened.elapsed().as_millis() < 700;
        // aperçu demandé après une courte pause, pour ne rien capturer pendant qu'on survole
        if let Some((w, at, sent)) = &mut self.want { if !*sent { if at.elapsed().as_millis() > 110 { *sent = true; let _ = self.pic_tx.send(w.clone()); } else { go |= self.shown; } } }
        if visible && (go || self.dirty) { self.frame(); return true; }
        self.dirty = false; false
    }
    /// Deux fois par seconde : curseur, et image de la fenêtre survolée remise à jour.
    pub fn blink(&mut self) {
        if !self.shown { return; } self.dirty = true;
        if let Some((w, _, true)) = &self.want { if w.live() && self.card.t == 1. { let _ = self.pic_tx.send(w.clone()); } }
    }

    fn icon(&mut self, path: &str, r: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F, a: f32) {
        let ext = path.rsplit('\\').next().and_then(|n| n.rsplit_once('.')).map(|e| e.1.to_lowercase()).unwrap_or_default();
        let key = if path.starts_with("shell:") || matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "") { path.to_string() } else { ext };
        if let Some(b) = self.bmp.get(&key) { self.gfx.image(b, r, a); }
        else if !path.is_empty() && self.asked.insert(key.clone()) { let _ = self.icon_tx.send((key, if path == FOLDER { r"C:\Windows\Web".into() } else { path.into() })); }
    }

    /// Logo du site avec le navigateur en pastille ; à défaut, l'icône du programme seule.
    fn logo(&mut self, r: &Row, q: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F, a: f32, under: u32) {
        if !r.fav.is_empty() && !self.bmp.contains_key(&r.fav) { if let Some(b) = pics::favicon(&r.fav).and_then(|p| self.gfx.bitmap(p.w, p.h, &p.px).ok()) { self.bmp.insert(r.fav.clone(), b); } }
        let Some(b) = self.bmp.get(&r.fav).filter(|_| !r.fav.is_empty()) else { return self.icon(&r.icon, q, a) };
        let w = q.right - q.left; let (f, d) = (w * 0.79, w * 0.54);
        self.gfx.image(b, rc(q.left, q.top + w * 0.06, f, f), a);
        let (x, y) = (q.right - d + w * 0.08, q.bottom - d + w * 0.08);
        self.gfx.round(rc(x - 2., y - 2., d + 4., d + 4.), d / 2. + 2., rgb(under, a));
        self.icon(&r.icon, rc(x, y, d, d), a);
    }

    fn frame(&mut self) {
        self.dirty = false; let l = self.l;
        let v = self.show.v; let (h, px, py, pw) = (self.height.v, l.px, l.py, l.pw); let ph = HEAD + h + FOOT;
        self.gfx.begin(v, 0.95 + 0.05 * v, -14. * (1. - v), px + pw / 2., py);
        self.shadow(px, py, pw, ph, 10.);
        self.gfx.round(rc(px, py, pw, ph), 10., rgb(c().line, 1.)); self.gfx.round(rc(px + 1., py + 1., pw - 2., ph - 2.), 9., rgb(c().panel, 1.));
        self.gfx.text("\u{E721}", Font::Icon, rc(px + 22., py, 30., 70.), rgb(c().mark, 1.));

        let s: String = self.text.iter().collect(); let before: String = self.text[..self.caret].iter().collect();
        let tx = px + 62.; let bx = self.pill_x(); let field = (bx - tx - 12.).max(40.);
        let cx = self.gfx.width(&before, Font::Big); let off = (cx - field + 6.).max(0.);
        let blink = self.opened.elapsed().as_millis() % 1060 < 530;
        let ghost = ["Onglet, programme, fichier…", "Rechercher…", ""].into_iter().find(|g| self.gfx.width(g, Font::Big) <= field).unwrap_or("");
        self.gfx.clip(rc(tx - 2., py, field + 4., 70.), || {
            if s.is_empty() { self.gfx.text(ghost, Font::Big, rc(tx, py, field, 68.), rgb(c().dim, 1.)); }
            if self.all { let w = self.gfx.width(&s, Font::Big); self.gfx.round(rc(tx - off, py + 20., w, 30.), 4., rgb(c().accent, 0.35)); }
            self.gfx.text(&s, Font::Big, rc(tx - off, py, 9000., 68.), rgb(c().ink, 1.));
            if blink { self.gfx.round(rc(tx + cx - off, py + 22., 1.6, 26.), 0.8, rgb(c().mark, 1.)); }
        });
        let (t, half) = (self.thumb.v, l.pill / 2.);
        self.gfx.round(rc(bx, py + 17., l.pill, 36.), 6., rgb(c().well, 1.)); self.gfx.round(rc(bx + 3. + half * t, py + 20., half - 6., 30.), 4., rgb(c().accent, 1.));
        for (i, n) in ["PC", "SharePoint"].iter().enumerate() { let on = (i == 1) == (t > 0.5); self.gfx.text(n, Font::Seg, rc(bx + half * i as f32 + 3., py + 17., half - 6., 35.), rgb(if on { c().on } else { c().soft }, 1.)); }
        self.gfx.round(rc(px + 1., py + 70., pw - 2., 1.), 0., rgb(c().rule, 1.));

        let top = py + HEAD; let rows = std::mem::take(&mut self.rows);
        unsafe { let _ = self.gfx.ctx.PushAxisAlignedClip(&rc(px, top, pw, h), windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE); }
        if rows.is_empty() {
            let m = if self.fav { if sources::apps().is_empty() { "Lecture de tes applications…".into() } else { "Écris ce que tu cherches.".into() } } else { let (a, b) = if self.share { ("SharePoint", "ce PC") } else { ("ce PC", "SharePoint") }; format!("Rien dans {a}. Tab pour chercher dans {b}.") };
            self.gfx.text(&m, Font::Title, rc(px + 24., top, pw - 48., 62.), rgb(c().soft, 1.));
        } else if self.fav {
            self.gfx.text("Ce que tu ouvres le plus", Font::Label, rc(px + 24., top + 12., pw - 48., 20.), rgb(c().dim, 1.));
            let age = self.opened.elapsed().as_secs_f32(); let cw = l.cell();
            for (i, r) in rows.iter().enumerate() {
                let p = if self.calm { 1. } else { ((age - 0.03 - i as f32 * 0.025) / 0.28).clamp(0., 1.) }; let e = 1. - (1. - p).powi(4);
                let (x, y) = (px + 11. + cw * (i % l.cols) as f32, top + 38. + 104. * (i / l.cols) as f32 + 14. * (1. - e));
                if i == self.sel { self.gfx.round(rc(x, y, cw, 104.), 6., rgb(c().pick, e)); }
                self.icon(&r.icon, rc(x + cw / 2. - 20., y + 14., 40., 40.), e);
                self.gfx.text(&r.title, Font::Center, rc(x + 4., y + 57., cw - 8., 34.), rgb(c().ink, e));
                if let Act::App(id) = &r.act { if self.habits.pins.contains(id) { self.gfx.round(rc(x + cw / 2. - 7., y + 96., 14., 3.), 1.5, rgb(c().accent, e)); } }
            }
        } else {
            let sc = self.scroll.v; let g = top + self.glow.v - sc;
            self.gfx.round(rc(px + 10., g, pw - 20., ROW), 6., rgb(c().pick, 1.)); self.gfx.round(rc(px + 10., g + 14., 3., 22.), 1.5, rgb(c().accent, 1.));
            let mut y = top + 6. - sc;
            for (i, r) in rows.iter().enumerate() {
                if i == 0 || rows[i - 1].kind != r.kind { self.gfx.text(r.kind, Font::Label, rc(px + 24., y + 5., pw - 48., 20.), rgb(c().dim, 1.)); y += 26.; }
                if y + ROW < top || y > top + h { y += ROW; continue; }
                if let Act::More(_) = r.act {
                    self.gfx.text("\u{E70D}", Font::Icon, rc(px + 28., y, 30., ROW), rgb(c().mark, 1.)); self.gfx.text(&r.title, Font::Title, rc(px + 68., y, pw - 92., ROW), rgb(c().mark, 1.)); y += ROW; continue;
                }
                self.logo(r, rc(px + 24., y + 11., 28., 28.), 1., if i == self.sel { c().pick } else { c().panel });
                self.gfx.text(&r.title, Font::Title, rc(px + 68., y + 5., pw - 92., 22.), rgb(c().ink, 1.));
                let sub = if matches!(r.act, Act::File(_)) { self.tail(&r.sub, pw - 94.) } else { r.sub.clone() };
                self.gfx.text(&sub, Font::Small, rc(px + 68., y + 26., pw - 92., 18.), rgb(c().dim, 1.));
                y += ROW;
            }
            let full = y - (top - sc) + 8.;
            if full > h + 2. && h > 40. { let bar = (h * h / full).max(24.); self.gfx.round(rc(px + pw - 7., top + (h - bar) * (sc / (full - h)).clamp(0., 1.), 3., bar), 1.5, rgb(c().line, 1.)); }
        }
        unsafe { let _ = self.gfx.ctx.PopAxisAlignedClip(); }
        self.rows = rows;
        self.footer(px, top + h, pw);
        if self.card.v > 0.01 { self.draw_card(px + pw + 14., py, CARD - 14.); }
        self.repair(|g, _| g.end());
    }

    /// Un chemin trop long garde son début (le disque) et surtout sa fin.
    fn tail(&self, p: &str, w: f32) -> String {
        if self.gfx.width(p, Font::Small) <= w { return p.into(); }
        let head: String = p.chars().take(3).collect(); let cuts: Vec<usize> = p.match_indices('\\').map(|x| x.0).skip(1).collect();
        cuts.iter().map(|&i| format!("{head}…{}", &p[i..])).find(|s| self.gfx.width(s, Font::Small) <= w).unwrap_or_else(|| p.rsplit('\\').next().unwrap_or(p).into())
    }

    fn shadow(&self, x: f32, y: f32, w: f32, h: f32, r: f32) { for i in 0..22 { let o = i as f32 * 1.7; self.gfx.round(rc(x - o, y - o + 9., w + 2. * o, h + 2. * o), r + o, rgb(0, 0.014)); } }

    fn footer(&self, px: f32, y: f32, pw: f32) {
        let ix = if self.share { self.sets.sp } else { self.sets.pc }; let n = ix.count();
        let mut num = n.to_string(); let mut i = num.len(); while i > 3 { i -= 3; num.insert(i, '\u{a0}'); }
        let stat = if n == 0 { if ix.roots.is_empty() { "Aucun SharePoint synchronisé".into() } else { "Indexation en cours…".into() } } else if self.fav { format!("{num} fichiers") } else if self.only.is_some() { if self.rows.len() >= find::ALL { format!("{} premiers résultats", find::ALL) } else { format!("{} résultats", self.rows.len()) } } else { format!("{num} fichiers en {:.0} ms", self.ms.max(1.)) };
        let w = self.gfx.width(&stat, Font::Tiny).min(pw - 48.); self.gfx.text(&stat, Font::Tiny, rc(px + pw - 24. - w, y, w + 2., 34.), rgb(c().dim, 1.));
        let room = pw - 48. - w - 20.;
        let blind = sources::blind().map(|b| format!("Onglets de {b} illisibles : recherche sur le titre des fenêtres"));
        let all: Vec<&str> = if !self.error.is_empty() { vec![&self.error, "Impossible d’ouvrir"] } else if let Some(b) = &blind { vec![b, "Onglets illisibles"] }
            else if self.fav { vec!["← → choisir     Entrée ouvrir     Clic droit épingler     Tab PC / SharePoint", "Entrée ouvrir     Clic droit épingler     Tab SharePoint", "Entrée ouvrir", ""] }
            else if self.only.is_some() { vec!["Entrée ouvrir     Échap revenir     Page suiv. défiler plus vite", "Entrée ouvrir     Échap revenir", "Échap revenir", ""] }
            else if !matches!(self.rows.get(self.sel).map(|r| &r.act), Some(Act::File(_))) { vec!["Entrée ouvrir     Tab PC / SharePoint", "Entrée ouvrir", ""] }
            else { vec!["Entrée ouvrir     Ctrl+Entrée voir le dossier     Tab PC / SharePoint", "Entrée ouvrir     Tab PC / SharePoint", "Entrée ouvrir", ""] };
        if let Some(t) = all.iter().find(|t| self.gfx.width(t, Font::Tiny) <= room) { self.gfx.text(t, Font::Tiny, rc(px + 24., y, room, 34.), rgb(if self.error.is_empty() { c().dim } else { c().warn }, 1.)); }
    }

    fn draw_card(&mut self, x: f32, y: f32, w: f32) {
        let Some((_, b, row, show)) = self.pic.clone() else { return }; let a = self.card.v; let x = x - 10. * (1. - a);
        let room = (self.l.h - y - 80.).clamp(40., 420.); let iw = w - 20.;
        let (mut dw, mut dh) = (iw, if show.text.is_empty() { 132f32.min(room) } else { (show.text.lines().map(|l| (self.gfx.width(l, Font::Text) / (iw - 24.)).ceil().max(1.)).sum::<f32>() * 16. + 24.).clamp(60f32.min(room), room.min(360.)) });
        if let Some(b) = &b { let z = unsafe { b.GetSize() }; let k = (iw / z.width.max(1.)).min(room / z.height.max(1.)).min(1.6); (dw, dh) = (z.width * k, z.height * k); }
        let note = if show.note.is_empty() { 0. } else { 16. }; let h = dh + 54. + note;
        self.gfx.round(rc(x, y, w, h), 10., rgb(c().line, a)); self.gfx.round(rc(x + 1., y + 1., w - 2., h - 2.), 9., rgb(c().panel, a));
        if let Some(b) = &b { self.gfx.card(b, rc(x + (w - dw) / 2., y + 10., dw, dh), 4., a); }
        else {
            self.gfx.round(rc(x + 10., y + 10., iw, dh), 4., rgb(c().well, a));
            if !show.text.is_empty() { self.gfx.text(&show.text, Font::Text, rc(x + 22., y + 22., iw - 24., ((dh - 24.) / 16.).floor() * 16.), rgb(c().soft, a)); }
            else if dh > 100. {
                self.logo(&row, rc(x + w / 2. - 24., y + 34., 48., 48.), a, c().well);
                let why = match row.act { Act::Tab(_) => "Aperçu visible après une première visite", Act::Win(_) => "Fenêtre réduite", _ => "Pas d’aperçu pour ce fichier" };
                self.gfx.text(why, Font::Center, rc(x + 20., y + 98., w - 40., 34.), rgb(c().dim, a));
            }
        }
        self.gfx.text(&row.title, Font::Small, rc(x + 14., y + dh + 14., w - 28., 30.), rgb(c().ink, a));
        if note > 0. { self.gfx.text(&show.note, Font::Tiny, rc(x + 14., y + dh + 36., w - 28., 22.), rgb(c().dim, a)); }
    }

    /// Pour les essais : appuie sur le premier « Voir plus » puis descend.
    pub fn open_more(&mut self) { if let Some(i) = self.rows.iter().position(|r| matches!(r.act, Act::More(_))) { self.pick(i); self.run(false, true); } }

    /// Temps moyen d'une image, sans attendre l'écran.
    pub fn bench(&mut self) -> f32 { let t = Instant::now(); for i in 0..120 { self.glow.v = (i % 9) as f32 * 40.; self.frame(); } t.elapsed().as_secs_f32() * 1000. / 120. }
}

/// Dans un fil à part : un disque réseau injoignable peut faire attendre Windows trente secondes.
fn shell(file: &str, args: &str) -> bool {
    let (file, args) = (HSTRING::from(file), HSTRING::from(args));
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        if ShellExecuteW(None, w!("open"), &file, &args, None, SW_SHOWNORMAL).0 as isize <= 32 { post(WM_FAIL); }
    });
    true
}
fn paste(h: HWND) -> String {
    unsafe {
        if OpenClipboard(Some(h)).is_err() { return String::new(); }
        let mut s = String::new();
        if let Ok(d) = GetClipboardData(13) {
            let g = HGLOBAL(d.0); let p = GlobalLock(g) as *const u16;
            if !p.is_null() { let max = (GlobalSize(g) / 2).min(400); let n = (0..max).take_while(|&i| *p.add(i) != 0).count(); s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n)); let _ = GlobalUnlock(g); }
        }
        let _ = CloseClipboard(); s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Du petit portable zoomé au mur 8K : rien ne sort de l'écran, tout garde une taille utile.
    #[test] fn tient_sur_tous_les_ecrans() {
        for (w, h) in [(1024, 600), (1280, 720), (1366, 768), (1920, 1080), (1920, 1200), (2560, 1440), (3440, 1440), (3840, 2160), (7680, 4320), (720, 1280), (1080, 1920), (800, 600), (2880, 1920)] {
            for z in [100, 125, 150, 175, 200, 225, 250, 300, 350] {
                let (ww, wh) = (w as f32 * 100. / z as f32, (h - 48 * z / 100) as f32 * 100. / z as f32);
                if ww < 300. || wh < 200. { continue; }   // Windows ne propose pas ces zooms-là
                let l = Layout::new(ww, wh); let c = format!("{w}x{h} à {z} % : {l:?}");
                assert!(l.x >= -0.01 && l.y >= -0.01 && l.x + l.w <= ww + 0.01 && l.y + l.h <= wh + 0.01, "déborde {c}");
                assert!(l.py + HEAD + l.cap + FOOT <= l.h + 0.01, "coupé en bas {c}");
                assert!(l.px + l.pw + if l.side { CARD } else { 0. } <= l.w + 0.01, "coupé à droite {c}");
                assert!(l.pw - 62. - l.pill - 29. >= 60., "champ trop étroit {c}"); assert!(l.cell() >= 80. && l.cols * l.lines >= 3, "tuiles {c}");
            }
        }
    }
}
