//! Favicons et aperçus, à partir de l'image des fenêtres. Tout reste en mémoire vive, rien n'est écrit.
use crate::{content::{online_only, Reader}, lock, sources};
use std::collections::{HashMap, VecDeque};
use std::os::windows::fs::MetadataExt;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone)] pub struct Pic { pub w: u32, pub h: u32, pub px: Arc<Vec<u8>> }
static FAVS: LazyLock<Mutex<HashMap<String, Pic>>> = LazyLock::new(Default::default);
static SEEN: Mutex<VecDeque<(isize, String, Pic)>> = Mutex::new(VecDeque::new());
const KEEP: usize = 40;
pub const PW: u32 = 480;

pub fn fav_key(browser: &str, title: &str) -> String { format!("fav:{browser}|{title}") }
pub fn favicon(k: &str) -> Option<Pic> { lock(&FAVS).get(k).cloned() }

/// Image d'une fenêtre, même recouverte. None si réduite, figée, ou si elle interdit la capture.
fn grab(h: HWND) -> Option<Pic> {
    unsafe {
        let mut aff = 0; let _ = GetWindowDisplayAffinity(h, &mut aff);
        if aff != 0 || IsIconic(h).as_bool() || IsHungAppWindow(h).as_bool() || !IsWindow(Some(h)).as_bool() { return None; }
        let mut r = RECT::default(); GetWindowRect(h, &mut r).ok()?;
        let (w, hh) = (r.right - r.left, r.bottom - r.top);
        if !(50..=8000).contains(&w) || !(50..=8000).contains(&hh) { return None; }
        let bi = header(w, hh); let mut bits = std::ptr::null_mut();
        let dc = CreateCompatibleDC(None);
        let Ok(bmp) = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else { let _ = DeleteDC(dc); return None };
        let old = SelectObject(dc, bmp.into());
        let ok = PrintWindow(h, dc, PRINT_WINDOW_FLAGS(2)).as_bool(); let _ = GdiFlush();
        let px = if ok && !bits.is_null() { let mut v = std::slice::from_raw_parts(bits as *const u8, (w * hh * 4) as usize).to_vec(); v.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255); Some(v) } else { None };
        SelectObject(dc, old); let _ = DeleteObject(bmp.into()); let _ = DeleteDC(dc);
        let px = px?;
        let c = &px[..4]; if px.chunks_exact(4).step_by(97).all(|p| p == c) { return None; }   // image unie : capture ratée
        Some(Pic { w: w as u32, h: hh as u32, px: Arc::new(px) })
    }
}
fn header(w: i32, h: i32) -> BITMAPINFO { BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() } }

/// Réduction par moyenne, sans scintillement.
fn shrink(p: &Pic, tw: u32) -> Pic {
    if p.w <= tw { return p.clone(); }
    let th = (p.h * tw / p.w).max(1); let mut o = vec![0u8; (tw * th * 4) as usize];
    for y in 0..th { let (y0, y1) = (y * p.h / th, ((y + 1) * p.h / th).max(y * p.h / th + 1));
        for x in 0..tw { let (x0, x1) = (x * p.w / tw, ((x + 1) * p.w / tw).max(x * p.w / tw + 1));
            let (mut s, mut n) = ([0u32; 4], 0);
            for yy in y0..y1 { for xx in x0..x1 { let i = ((yy * p.w + xx) * 4) as usize; for k in 0..4 { s[k] += p.px[i + k] as u32; } n += 1; } }
            let i = ((y * tw + x) * 4) as usize; for k in 0..4 { o[i + k] = (s[k] / n) as u8; }
        } }
    Pic { w: tw, h: th, px: Arc::new(o) }
}

/// Le premier petit dessin au bord gauche de l'onglet. On le reconnaît à sa forme et non à sa position exacte,
/// qui change d'un navigateur et d'une version à l'autre.
fn favicon_in(p: &Pic, x0: i32, y0: i32, x1: i32, y1: i32, s: f32) -> Option<Pic> {
    let size = (16. * s).round() as i32; let mid = (y0 + y1) / 2;
    let (top, bot) = (mid - size / 2 - 2, mid + size / 2 + 2); let right = x1.min(x0 + (44. * s) as i32);
    if x0 < 0 || top < 0 || bot >= p.h as i32 || right >= p.w as i32 || right - x0 < size { return None; }
    let at = |x: i32, y: i32| { let i = ((y * p.w as i32 + x) * 4) as usize; [p.px[i], p.px[i + 1], p.px[i + 2]] };
    let far = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).map(|(a, b)| a.abs_diff(b) as u32).sum::<u32>() > 36;
    let mut n: HashMap<[u8; 3], u32> = HashMap::new();
    for y in top..bot { for x in x0..right { *n.entry(at(x, y)).or_default() += 1; } }
    let bg = *n.iter().max_by_key(|x| x.1)?.0;
    let ink = |x: i32| (top..bot).any(|y| far(at(x, y), bg));
    let first = x0 + (3. * s) as i32; let mut x = first;
    while x < right && ink(x) { x += 1; }   // bord arrondi de l'onglet affiché : ce n'est pas une icône
    if x - first > (18. * s) as i32 { return None; }
    while x < right {
        if !ink(x) { x += 1; continue; }
        let a = x; let mut gap = 0; let mut b = x;
        while x < right && gap <= (2. * s) as i32 && b - a < size + 3 { if ink(x) { b = x; gap = 0 } else { gap += 1 } x += 1; }
        let w = b - a + 1;
        if w >= size * 6 / 10 && w <= size + 3 {
            let cx = (a + b + 1) / 2 - size / 2; let mut o = Vec::with_capacity((size * size * 4) as usize);
            for yy in mid - size / 2..mid - size / 2 + size { for xx in cx..cx + size {
                if xx < 0 || xx >= p.w as i32 { return None; }
                let c = at(xx, yy); if far(c, bg) { o.extend([c[0], c[1], c[2], 255]) } else { o.extend([0; 4]) }
            } }
            return Some(Pic { w: size as u32, h: size as u32, px: Arc::new(o) });
        }
        if w > size + 3 { return None; }   // du texte : pas de favicon dans cet onglet
    }
    None
}

fn remember(h: isize, title: String, p: &Pic) {
    let small = shrink(p, PW); let mut s = lock(&SEEN);
    s.retain(|x| x.0 != h || x.1 != title); s.push_back((h, title, small)); while s.len() > KEEP { s.pop_front(); }
}

/// Après chaque lecture des onglets : favicons, et image de l'onglet affiché.
pub fn harvest() {
    let tabs = sources::tabs(); let wins = sources::wins();
    for w in wins.iter().filter(|w| sources::browser(&w.exe).is_some()) {
        let mine: Vec<_> = tabs.iter().filter(|t| t.hwnd == w.hwnd).collect();
        if mine.is_empty() { continue; }
        let h = HWND(w.hwnd as _); let Some(p) = grab(h) else { continue };
        let mut r = RECT::default(); if unsafe { GetWindowRect(h, &mut r) }.is_err() { continue; }
        let s = unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.;
        for t in &mine {
            // onglet affiché trop étroit : le navigateur y met une croix ou un haut-parleur à la place du logo
            let min = if t.noisy || sources::shows(&w.title, &t.title) { 104. } else { 1. };
            if ((t.rect.right - t.rect.left) as f32) < min * s { continue; }
            if let Some(f) = favicon_in(&p, t.rect.left - r.left, t.rect.top - r.top, t.rect.right - r.left, t.rect.bottom - r.top, s) {
                let mut m = lock(&FAVS); if m.len() > 600 { m.clear(); } m.insert(fav_key(t.browser, &t.title), f);
            }
        }
        remember(w.hwnd, w.title.clone(), &p);
    }
    let live: Vec<isize> = wins.iter().map(|w| w.hwnd).collect(); lock(&SEEN).retain(|x| live.contains(&x.0));
}

/// Garde une image de chaque onglet consulté, quand son titre ne bouge plus.
pub fn follow() {
    std::thread::spawn(|| {
        sources::mta(); let mut last = (0isize, String::new()); let mut done = (0isize, String::new(), Instant::now());
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let h = unsafe { GetForegroundWindow() }; if h.is_invalid() { continue; }
            let now = (h.0 as isize, sources::title_of(h));
            if now != last { last = now; continue; }
            if (done.0, &done.1) == (now.0, &now.1) && done.2.elapsed() < Duration::from_secs(60) { continue; }
            if sources::browser(&sources::exe_of(h)).is_none() { continue; }
            done = (now.0, now.1.clone(), Instant::now());
            if !sources::is_private(h, &now.1) { if let Some(p) = grab(h) { remember(now.0, now.1, &p); } }
        }
    });
}

#[derive(Clone, PartialEq)] pub enum Want { Win(isize), Tab(isize, String), File(String) }
impl Want { pub fn live(&self) -> bool { !matches!(self, Want::File(_)) } }

/// Ce que montre la carte : une image, sinon du texte, sinon seulement la note (poids, date).
#[derive(Clone, Default)] pub struct Show { pub pic: Option<Pic>, pub text: String, pub note: String }

pub fn preview(w: &Want, aide: &mut Reader) -> Show {
    let pic = match w {
        Want::Win(h) => {
            if sources::is_private(HWND(*h as _), &sources::title_of(HWND(*h as _))) { return Show::default(); }
            grab(HWND(*h as _)).map(|p| shrink(&p, PW)).or_else(|| lock(&SEEN).iter().rev().find(|x| x.0 == *h).map(|x| x.2.clone()))
        }
        Want::Tab(h, t) => {
            let now = sources::title_of(HWND(*h as _));
            if sources::shows(&now, t) { if let Some(p) = grab(HWND(*h as _)) { remember(*h, now, &p); } }
            lock(&SEEN).iter().rev().find(|x| x.0 == *h && sources::shows(&x.1, t)).map(|x| x.2.clone())
        }
        Want::File(p) => {
            let Ok(m) = std::fs::symlink_metadata(p) else { return Show { note: "Ce fichier n’est plus là".into(), ..Default::default() } };
            if online_only(m.file_attributes()) { return Show { note: format!("{} · en ligne, non téléchargé", about(&m)), ..Default::default() }; }
            return Show { note: about(&m), ..unpack(&aide.read(p)) };
        }
    };
    Show { pic, ..Default::default() }
}
fn about(m: &std::fs::Metadata) -> String {
    let d = crate::index::day_of(m) as i64 + 719_468; let era = d / 146_097; let e = d - era * 146_097;   // jours → date
    let y = (e - e / 1460 + e / 36_524 - e / 146_096) / 365; let k = e - (365 * y + y / 4 - y / 100); let mp = (5 * k + 2) / 153;
    let (day, mon) = (k - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 }); let year = y + era * 400 + (mon <= 2) as i64;
    let date = format!("{day} {} {year}", ["janv.", "févr.", "mars", "avril", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."][mon as usize - 1]);
    if m.is_dir() { return date; }
    let n = m.len() as f64; let size = match m.len() { 0..=1023 => format!("{} octets", m.len()), 1024..=1_048_575 => format!("{:.0} Ko", n / 1024.), 1_048_576..=1_073_741_823 => format!("{:.1} Mo", n / 1_048_576.), _ => format!("{:.1} Go", n / 1_073_741_824.) };
    format!("{} · {date}", size.replace('.', ","))
}

// ---------- Côté processus d'aide : un fichier piégé ou abîmé ne fait tomber que lui ----------

pub fn view_loop() { crate::content::answer(|p| pack(&look(p))) }
fn pack(s: &Show) -> Vec<u8> {
    match &s.pic { Some(p) => [&[1u8][..], &p.w.to_le_bytes(), &p.h.to_le_bytes(), &p.px].concat(), None => [&[2u8], s.text.as_bytes()].concat() }
}
fn unpack(b: &[u8]) -> Show {
    match b.first() {
        Some(1) if b.len() > 9 => { let n = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]); let (w, h) = (n(1), n(5)); if w as usize * h as usize * 4 != b.len() - 9 { return Show::default(); } Show { pic: Some(Pic { w, h, px: Arc::new(b[9..].to_vec()) }), ..Default::default() } }
        Some(2) => Show { text: String::from_utf8_lossy(&b[1..]).into(), ..Default::default() }, _ => Show::default(),
    }
}
fn look(p: &str) -> Show {
    const TEXT: [&str; 34] = ["txt", "md", "csv", "tsv", "json", "log", "ini", "cfg", "conf", "toml", "yml", "yaml", "xml", "html", "htm", "css", "js", "jsx", "ts", "tsx", "py", "rs", "ps1", "bat", "cmd", "sh", "sql", "c", "h", "cpp", "cs", "java", "php", "srt"];
    let text = |s: String| Show { text: tidy(&s), ..Default::default() };
    let Ok(m) = std::fs::metadata(p) else { return Show::default() };
    if m.is_dir() {
        let mut v: Vec<(bool, String)> = std::fs::read_dir(p).into_iter().flatten().flatten().take(3000).filter(|e| e.metadata().is_ok_and(|m| m.file_attributes() & 6 == 0)).map(|e| (!e.file_type().is_ok_and(|t| t.is_dir()), e.file_name().to_string_lossy().into_owned())).collect();
        v.sort_by_cached_key(|x| (x.0, x.1.to_lowercase())); let n = v.len();
        let mut s: String = v.iter().take(40).map(|(f, n)| if *f { format!("{n}\n") } else { format!("▸ {n}\n") }).collect();
        if n == 0 { s = "Dossier vide".into(); } return Show { text: s, ..Default::default() };
    }
    let ext = p.rsplit(['\\', '.']).next().unwrap_or("").to_lowercase();
    if TEXT.contains(&ext.as_str()) {
        use std::io::Read; let mut b = vec![]; if let Ok(f) = std::fs::File::open(p) { let _ = f.take(6000).read_to_end(&mut b); }
        if b.starts_with(&[0xFF, 0xFE]) { return text(String::from_utf16_lossy(&b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())); }
        return text(match std::str::from_utf8(&b) { Ok(s) => s.into(), Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&b[..e.valid_up_to()]).into(), _ => b.iter().map(|&c| c as char).collect() });
    }
    let office = matches!(ext.as_str(), "docx" | "docm" | "doc" | "xlsx" | "xlsm" | "xls" | "pptx" | "ppt" | "odt" | "ods" | "odp" | "rtf");
    // certains documents embarquent une vignette toute blanche : leur texte vaut mieux
    if let Some(p) = shell_image(p, PW as i32, SIIGBF_THUMBNAILONLY).filter(|p| !office || p.px.chunks(4).any(|c| c[..3] != p.px[..3])) { return Show { pic: Some(p), ..Default::default() }; }
    if ext == "pdf" { return Show { pic: std::thread::scope(|t| t.spawn(|| { sources::mta(); unsafe { pdf_page(p) }.ok() }).join().ok().flatten()), ..Default::default() }; }
    if office && m.len() < 60 << 20 { return text(crate::content::extract(p)); }
    Show::default()
}
/// Lignes vides et marques invisibles enlevées, et pas plus que ce que la carte peut montrer.
fn tidy(s: &str) -> String {
    let mut o = String::new();
    for l in s.lines() {
        let l: String = l.trim_end().chars().filter(|c| !c.is_control() || *c == '\t').map(|c| if c == '\t' { ' ' } else { c }).filter(|c| *c != '\u{feff}').take(300).collect();
        if l.trim().is_empty() { continue; } o.push_str(&l); o.push('\n'); if o.len() > 2400 { break; }
    }
    o
}

/// Attend un travail de Windows sans jamais rester coincé (un PDF abîmé ne prévient pas qu'il a échoué).
fn finish(st: impl Fn() -> windows::core::Result<windows::Foundation::AsyncStatus>) -> windows::core::Result<()> {
    let t = std::time::Instant::now();
    while st()? == windows::Foundation::AsyncStatus::Started { if t.elapsed().as_secs() >= 4 { return Err(windows::Win32::Foundation::E_FAIL.into()); } std::thread::sleep(Duration::from_millis(2)); }
    Ok(())
}

/// Première page d'un PDF, dessinée par Windows lui-même : aucun lecteur à installer.
unsafe fn pdf_page(p: &str) -> windows::core::Result<Pic> {
    use windows::{Data::Pdf::*, Storage::Streams::*, Win32::{Foundation::E_FAIL, Graphics::Imaging::*, System::{Com::*, WinRT::*}}};
    let st = SHCreateStreamOnFileEx(&HSTRING::from(p), 0x40, 0, false, None)?;
    let ras: IRandomAccessStream = CreateRandomAccessStreamOverStream(&st, BSOS_DEFAULT)?;
    let page = { let op = PdfDocument::LoadFromStreamAsync(&ras)?; finish(|| op.Status())?; op.GetResults()? }.GetPage(0)?;
    let opt = PdfPageRenderOptions::new()?; let z = page.Size()?; if z.Width < 1. || z.Height < 1. { return Err(E_FAIL.into()); }
    // jamais plus haut que deux fois la largeur : un plan en rouleau ne doit pas tout remplir
    let w = (PW as f32).min(PW as f32 * 2. * z.Width / z.Height).max(16.); opt.SetDestinationWidth(w as u32)?;
    let out = InMemoryRandomAccessStream::new()?; let op = page.RenderWithOptionsToStreamAsync(&out, &opt)?; finish(|| op.Status())?; op.GetResults()?;
    let s: IStream = CreateStreamOverRandomAccessStream(&out)?; s.Seek(0, STREAM_SEEK_SET, None)?;
    let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let fr = f.CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
    let c = f.CreateFormatConverter()?; c.Initialize(&fr, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0., WICBitmapPaletteTypeCustom)?;
    let (mut w, mut h) = (0, 0); c.GetSize(&mut w, &mut h)?; if w == 0 || h == 0 || w > 2000 || h > 4000 { return Err(E_FAIL.into()); }
    let mut px = vec![0u8; (w * h * 4) as usize]; c.CopyPixels(std::ptr::null(), w * 4, &mut px)?; Ok(Pic { w, h, px: Arc::new(px) })
}

pub fn shell_image(path: &str, size: i32, how: SIIGBF) -> Option<Pic> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let hb = f.GetImage(SIZE { cx: size, cy: size }, how).ok()?;
        let mut b = BITMAP::default(); GetObjectW(hb.into(), size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as _));
        let (w, h) = (b.bmWidth, b.bmHeight); if w <= 0 || h <= 0 { let _ = DeleteObject(hb.into()); return None; }
        let mut px = vec![0u8; (w * h * 4) as usize]; let mut bi = header(w, h);
        let dc = GetDC(None); let n = GetDIBits(dc, hb, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS); ReleaseDC(None, dc); let _ = DeleteObject(hb.into());
        if n == 0 { return None; }
        if px.chunks(4).all(|p| p[3] == 0) { px.chunks_mut(4).for_each(|p| p[3] = 255); }
        else { px.chunks_mut(4).for_each(|p| { let a = p[3]; for c in &mut p[..3] { *c = (*c).min(a); } }); }
        Some(Pic { w: w as u32, h: h as u32, px: Arc::new(px) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Faux onglet : fond uni, pastille de 16 px à `x`, puis du « texte » en traits fins.
    fn tab(s: i32, x: Option<i32>, text: i32) -> Pic {
        let (w, h) = (240 * s, 40 * s); let mut px = [30u8, 34, 40, 255].repeat((w * h) as usize);
        let mut dot = |x0: i32, y0: i32, ww: i32, hh: i32| for y in y0..y0 + hh { for x in x0..x0 + ww { let i = ((y * w + x) * 4) as usize; px[i..i + 3].copy_from_slice(&[200, 90, 20]); } };
        if let Some(x) = x { dot(x * s, 12 * s, 16 * s, 16 * s); }
        for k in 0..20 { dot((text + k * 5) * s, 14 * s, 2 * s, 10 * s); }
        Pic { w: w as u32, h: h as u32, px: Arc::new(px) }
    }
    #[test] fn favicon_a_toutes_les_places_et_zooms() {
        for s in 1..=3 { for x in [6, 8, 12, 16, 20] {
            let p = tab(s, Some(x), x + 24); let f = favicon_in(&p, 0, 0, 239 * s, 40 * s, s as f32).unwrap_or_else(|| panic!("zoom {s}, place {x}"));
            assert_eq!(f.w as i32, 16 * s); assert!(f.px.chunks(4).filter(|c| c[3] == 255).count() as i32 >= 15 * s * 15 * s);
        } }
    }
    #[test] fn pas_de_favicon_invente() { assert!(favicon_in(&tab(1, None, 10), 0, 0, 239, 40, 1.).is_none()); assert!(favicon_in(&tab(1, Some(8), 30), 230, 0, 260, 40, 1.).is_none()); }
    #[test] fn reduction() { let p = shrink(&tab(3, Some(8), 30), 480); assert_eq!((p.w, p.h, p.px.len()), (480, 80, 480 * 80 * 4)); }
    #[test] fn va_et_vient() {
        let p = Pic { w: 3, h: 2, px: Arc::new(vec![7; 24]) }; let s = unpack(&pack(&Show { pic: Some(p), ..Default::default() })).pic.unwrap(); assert_eq!((s.w, s.h, s.px.len()), (3, 2, 24));
        assert_eq!(unpack(&pack(&Show { text: "é".into(), ..Default::default() })).text, "é"); for b in [&[][..], &[1], &[1, 9, 0, 0, 0, 9, 0, 0, 0, 1], &[5, 5]] { assert!(unpack(b).pic.is_none()); }
    }
    #[test] fn dates() {
        let f = std::env::temp_dir().join(format!("boussole-test-date-{}", std::process::id())); std::fs::write(&f, "x").unwrap();
        let t = |s: u64| { std::fs::File::options().write(true).open(&f).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(s)).unwrap(); about(&std::fs::symlink_metadata(&f).unwrap()) };
        assert_eq!(t(1_709_208_000), "1 octets · 29 févr. 2024"); assert_eq!(t(1_798_545_600), "1 octets · 29 déc. 2026"); let _ = std::fs::remove_file(f);
    }
}
