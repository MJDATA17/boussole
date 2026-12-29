#![windows_subsystem = "windows"]
mod content; mod find; mod gfx; mod hook; mod index; mod office; mod pics; mod sources; mod text; mod ui;

use index::{FileIndex, Query};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use ui::Sets;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Un verrou qu'une panique ailleurs ne rend pas inutilisable.
pub fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }

// La procédure de fenêtre ne fait que ranger les messages : la boucle les traite ensuite, sans réentrance.
thread_local! { static QUEUE: RefCell<VecDeque<(u32, WPARAM, LPARAM)>> = const { RefCell::new(VecDeque::new()) }; }
const WAKE: u32 = WM_APP + 6;
const TRAY_BACK: u32 = WM_APP + 9;

extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    static BACK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    unsafe {
        if m == WAKE { return LRESULT(0); }
        // l'Explorateur a redémarré : l'icône près de l'horloge est à remettre
        let m = if m >= 0xC000 && m == *BACK.get_or_init(|| RegisterWindowMessageW(w!("TaskbarCreated"))) { TRAY_BACK } else { m };
        if matches!(m, WM_ACTIVATE | WM_CLOSE | WM_CHAR | WM_KEYDOWN | WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_LBUTTONUP | WM_RBUTTONUP | WM_TIMER | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_DEVICECHANGE) || (WM_APP..WM_APP + 32).contains(&m) {
            QUEUE.with_borrow_mut(|q| q.push_back((m, w, l)));
            let _ = PostMessageW(Some(h), WAKE, WPARAM(0), LPARAM(0));
            return LRESULT((m == WM_DEVICECHANGE) as isize);
        }
        DefWindowProcW(h, m, w, l)
    }
}

/// `reglages.txt` : texte=1, exclure=D:\Un dossier
struct Settings { file: PathBuf, texts: bool, skip: Vec<String> }
impl Settings {
    fn load(file: PathBuf) -> Self {
        let mut s = Settings { file, texts: false, skip: vec![] };
        for l in std::fs::read_to_string(&s.file).unwrap_or_default().lines() {
            match l.trim().split_once('=') { Some(("texte", v)) => s.texts = v.trim() == "1", Some(("exclure", v)) if !v.trim().is_empty() => s.skip.push(v.trim().into()), _ => {} }
        }
        s
    }
    fn save(&self) { let _ = std::fs::write(&self.file, format!("texte={}\n{}", self.texts as i32, self.skip.iter().map(|s| format!("exclure={s}\n")).collect::<String>())); }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    if a == ["--extraire"] { return content::extract_loop(); }
    if a == ["--apercu"] { return pics::view_loop(); }
    // un dossier « data » à côté du programme : version portable. Sinon, chez l'utilisateur, jamais dans un dossier partagé.
    let near = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default().join("data");
    let dir = if near.is_dir() { near } else { std::env::var_os("LOCALAPPDATA").map_or(near, |d| PathBuf::from(d).join("Boussole")) };
    let _ = std::fs::create_dir_all(&dir);
    let log = dir.join("erreurs.log"); let log2 = log.clone();
    std::panic::set_hook(Box::new(move |i| note(&log2, &i.to_string())));
    let set = Settings::load(dir.join("reglages.txt"));
    // essais : BOUSSOLE_ESSAI=dossier → seul ce dossier est lu ; BOUSSOLE_MUET → la touche Windows n'est pas prise
    let only = std::env::var("BOUSSOLE_ESSAI").ok().filter(|d| Path::new(d).is_dir());
    let sp_roots = if only.is_some() { vec![] } else { index::sharepoint_roots() };
    let skip: Vec<String> = sp_roots.iter().chain(&set.skip).cloned().collect();
    let texts: &'static content::Content = Box::leak(Box::new(content::Content::new(dir.join("texte-1.bin"))));
    texts.on.store(set.texts, Relaxed);
    let sets: &'static Sets = Box::leak(Box::new(Sets {
        pc: Box::leak(Box::new(FileIndex::new(only.map_or_else(index::fixed_drives, |d| vec![d]), skip, dir.join("pc.idx")))),
        sp: Box::leak(Box::new(FileIndex::new(sp_roots, set.skip.clone(), dir.join("sharepoint.idx")))), texts,
    }));
    match a[..] {
        ["--cherche", ref r @ ..] => return ask(sets, r),
        ["--diag-index", which, out, ref q @ ..] => return diag_index(if which == "sp" { sets.sp } else { sets.pc }, out, q),
        ["--diag-tabs", out, q] => return diag_tabs(out, q),
        _ => {}
    }
    let began = Instant::now();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(sets, find::Habits::load(dir.join("habitudes.txt")), set, &a)));
    let bad = match r { Ok(Ok(())) => return, Ok(Err(e)) => format!("arrêt : {e}"), Err(_) => "arrêt sur panique".into() };
    note(&log, &bad);
    // relance unique, sauf si ça casse dès le départ : pas de boucle
    if a.first() != Some(&"--ecran") && began.elapsed() > Duration::from_secs(60) { if let Ok(p) = std::env::current_exe() { let _ = std::process::Command::new(p).arg("--relance").spawn(); } }
}

fn note(f: &Path, s: &str) {
    if std::fs::metadata(f).is_ok_and(|m| m.len() > 200_000) { let _ = std::fs::remove_file(f); }
    use std::io::Write as _;
    if let Ok(mut o) = std::fs::OpenOptions::new().create(true).append(true).open(f) { let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs(); let _ = writeln!(o, "{t} {s}"); }
}

/// Notre programme a-t-il été installé après le démarrage de celui qui tourne ?
fn newer_than(h: HWND) -> bool {
    use windows::Win32::System::Threading::*;
    let ours = std::env::current_exe().and_then(std::fs::metadata).and_then(|m| m.created().and_then(|c| m.modified().map(|x| x.max(c)))).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64 / 100 + 116_444_736_000_000_000);
    unsafe {
        let mut pid = 0; GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut t = [FILETIME::default(); 4]; let [a, b, c, d] = &mut t; let ok = GetProcessTimes(p, a, b, c, d).is_ok(); let _ = CloseHandle(p);
        ok && ours > (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64
    }
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
fn autostart() -> bool { windows_registry::CURRENT_USER.open(RUN).and_then(|k| k.get_string("Boussole")).is_ok() }
fn set_autostart(on: bool) {
    let Ok(k) = windows_registry::CURRENT_USER.create(RUN) else { return };
    if on { if let Ok(p) = std::env::current_exe() { let _ = k.set_string("Boussole", format!("\"{}\"", p.display())); } } else { let _ = k.remove_value("Boussole"); }
}

fn run(sets: &'static Sets, habits: find::Habits, mut set: Settings, a: &[&str]) -> Result<()> {
    // --ecran image.bmp "mots" [largeur hauteur zoom%]
    let shot = if let ["--ecran", f, q, ref r @ ..] = *a { let n: Vec<f32> = r.iter().filter_map(|x| x.parse().ok()).collect(); Some((f, q, if let [w, h, z] = n[..] { Some((w, h, z / 100.)) } else { None })) } else { None };
    unsafe {
        let name = HSTRING::from(format!("Boussole-{}", std::env::var("BOUSSOLE_ESSAI").map_or("MJDATA".into(), |v| v.replace('\\', "/"))));
        let class = if std::env::var_os("BOUSSOLE_ESSAI").is_some() { name.clone() } else { HSTRING::from("Boussole") };   // les essais ne parlent jamais à la vraie
        if shot.is_none() {
            let newer = a.is_empty() && FindWindowW(&class, None).is_ok_and(|h| { let n = newer_than(h); if n { let _ = PostMessageW(Some(h), hook::WM_YIELD, WPARAM(0), LPARAM(0)); } n });
            let mut mine = false; let only_real = std::env::var_os("BOUSSOLE_ESSAI").is_none() && a.is_empty();
            for _ in 0..if newer || a == ["--relance"] { 20 } else { 1 } {
                let m = CreateMutexW(None, true, &name)?;
                if GetLastError() != ERROR_ALREADY_EXISTS { mine = true; break; }
                let _ = CloseHandle(m); std::thread::sleep(Duration::from_millis(250));
            }
            // déjà lancée : on ouvre celle qui tourne
            if !mine { if let Ok(h) = FindWindowW(&class, None) { if only_real { let _ = PostMessageW(Some(h), hook::WM_TOGGLE, WPARAM(0), LPARAM(0)); } } return Ok(()); }
            // si Windows doit fermer Boussole sur un plantage, il la relance
            let _ = windows::Win32::System::Recovery::RegisterApplicationRestart(w!("--relance"), windows::Win32::System::Recovery::RESTART_NO_PATCH | windows::Win32::System::Recovery::RESTART_NO_REBOOT);
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let inst = GetModuleHandleW(None)?;
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: PCWSTR(class.as_ptr()), hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP, &class, w!("Boussole"), WS_POPUP, 0, 0, 860, 740, None, None, Some(inst.into()), None)?;
        let mut ui = ui::Ui::new(h, sets, habits)?;
        // les applis installées entre-temps apparaissent sans relancer
        std::thread::spawn(|| { sources::mta(); loop { sources::load_apps(); ui::post(ui::WM_DATA); std::thread::sleep(Duration::from_secs(600)); } });
        ui.refresh_tabs();
        SetTimer(Some(h), 1, 530, None);
        if let Some((_, _, scr)) = shot { sets.pc.load(); sets.sp.load(); if set.texts { sets.texts.load_only(); } ui.set_test(std::env::var_os("BOUSSOLE_NUIT").is_some(), scr); SetTimer(Some(h), 2, 1200, None); if std::env::var_os("BOUSSOLE_PLUS").is_some() { SetTimer(Some(h), 6, 2000, None); } SetTimer(Some(h), 3, 3300, None); }
        else {
            sets.sp.serve(Duration::from_secs(2 * 3600), || ui::post(ui::WM_DATA));
            sets.pc.serve(Duration::from_secs(12 * 3600), || ui::post(ui::WM_DATA));
            sets.texts.serve([sets.pc, sets.sp]);
            pics::follow();
            if std::env::var_os("BOUSSOLE_MUET").is_none() { hook::start(h); }
        }
        let side = GetSystemMetrics(SM_CXSMICON);
        let icon = LoadImageW(Some(inst.into()), PCWSTR(1 as _), IMAGE_ICON, side, side, IMAGE_FLAGS(0)).map(|h| HICON(h.0)).or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
        let mut nid = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: h, uID: 1, uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP, uCallbackMessage: ui::WM_TRAY, hIcon: icon, ..Default::default() };
        for (d, s) in nid.szTip.iter_mut().zip("Boussole (touche Windows)".encode_utf16()) { *d = s; }
        if shot.is_none() { let _ = Shell_NotifyIconW(NIM_ADD, &nid); }

        SetTimer(Some(h), 4, 600_000, None);
        let (mut roots_due, born) = (false, Instant::now());
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT { let _ = Shell_NotifyIconW(NIM_DELETE, &nid); return Ok(()); }
                let _ = TranslateMessage(&msg); DispatchMessageW(&msg);
            }
            while let Some((m, w, l)) = QUEUE.with_borrow_mut(|q| q.pop_front()) {
                match (m, w.0) {
                    (WM_TIMER, 2) => { let _ = KillTimer(Some(h), 2); ui.open(); if let Some(s) = shot { let t = if s.1 == "@onglet" { sources::tabs().iter().find(|t| sources::browser(&t.exe).is_some() && sources::selected(t)).map(|t| t.title.clone()).unwrap_or_default() } else { s.1.to_string() }; ui.type_in(&t); } }
                    (WM_TIMER, 6) => { let _ = KillTimer(Some(h), 6); ui.open_more(); }
                    (WM_TIMER, 3) => { if let Some(s) = shot { ui.shot(s.0)?; if let Some(f) = std::env::var_os("BOUSSOLE_CHRONO") { let _ = std::fs::write(f, format!("{:.2} ms par image", ui.bench())); } } return Ok(()); }
                    (WM_TIMER, 4) => roots_due = true,
                    (WM_DEVICECHANGE, 0x8000 | 0x8004) => { SetTimer(Some(h), 5, 4000, None); }   // disque branché ou retiré
                    (WM_TIMER, 5) => { let _ = KillTimer(Some(h), 5); roots_due = true; }
                    (WM_TIMER, _) => ui.blink(),
                    (hook::WM_YIELD, _) => PostQuitMessage(0),
                    (TRAY_BACK, _) => if shot.is_none() { let _ = Shell_NotifyIconW(NIM_ADD, &nid); },
                    (ui::WM_TRAY, _) if l.0 as u32 == WM_LBUTTONUP => ui.open(),
                    (ui::WM_TRAY, _) if l.0 as u32 == WM_RBUTTONUP => {
                        let menu = CreatePopupMenu()?; let tick = |b: bool| if b { MF_STRING | MF_CHECKED } else { MF_STRING };
                        let t = if set.texts { format!("Chercher dans le texte des documents ({} lus)", sets.texts.count()) } else { "Chercher dans le texte des documents".into() };
                        AppendMenuW(menu, MF_STRING, 1, w!("Ouvrir la barre"))?; AppendMenuW(menu, MF_STRING, 2, w!("Réindexer les fichiers"))?; AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                        AppendMenuW(menu, tick(set.texts), 4, &HSTRING::from(t))?; AppendMenuW(menu, tick(autostart()), 5, w!("Démarrer avec Windows"))?; AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                        AppendMenuW(menu, MF_STRING, 3, w!("Quitter (rend la touche Windows)"))?;
                        let mut p = POINT::default(); let _ = GetCursorPos(&mut p); let _ = SetForegroundWindow(h);
                        let c = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, h, None).0; let _ = DestroyMenu(menu);
                        match c {
                            1 => ui.open(), 2 => { sets.sp.rescan_now(); sets.pc.rescan_now(); } 3 => PostQuitMessage(0),
                            // coupé = oublié : les mots déjà relevés sont effacés du disque
                            4 => { set.texts = !set.texts; set.save(); sets.texts.on.store(set.texts, Relaxed); if !set.texts { std::thread::spawn(|| sets.texts.forget()); } }
                            5 => set_autostart(!autostart()), _ => {}
                        }
                    }
                    (WM_ACTIVATE | WM_KEYDOWN | WM_MOUSEMOVE | WM_DISPLAYCHANGE, _) if shot.is_some() => {}
                    _ => ui.event(m, w, l),
                }
            }
            if ui.dead() { let _ = Shell_NotifyIconW(NIM_DELETE, &nid); return Err(Error::new(E_FAIL, "affichage irréparable")); }
            // disques et bibliothèques SharePoint ont changé : on repart avec la bonne liste, barre fermée, en une seconde
            if roots_due && ui.idle() && shot.is_none() {
                roots_due = false;
                if born.elapsed().as_secs() > 60 && std::env::var_os("BOUSSOLE_ESSAI").is_none_or(|v| !Path::new(&v).is_dir()) && (index::fixed_drives() != sets.pc.roots || index::sharepoint_roots() != sets.sp.roots) {
                    if let Ok(p) = std::env::current_exe() { if std::process::Command::new(p).arg("--relance").spawn().is_ok() { let _ = Shell_NotifyIconW(NIM_DELETE, &nid); return Ok(()); } }
                }
            }
            if !ui.tick() { let _ = WaitMessage(); }
        }
    }
}

/// Boussole.exe --cherche "facture pdf" [--sharepoint] [--max 30]  → JSON, pour les scripts.
fn ask(sets: &Sets, r: &[&str]) {
    let share = r.contains(&"--sharepoint"); let mut max = 20; let mut q = vec![]; let mut i = 0;
    while i < r.len() { match r[i] { "--sharepoint" => {} "--max" => { i += 1; max = r.get(i).and_then(|x| x.parse().ok()).unwrap_or(20).clamp(1, 500); } x => q.push(x) } i += 1; }
    let q = q.join(" "); let ix = if share { sets.sp } else { sets.pc };
    let ready = ix.load(); let texts = sets.texts.on.load(Relaxed); if texts { sets.texts.load_only(); }
    let want = Query::parse(&q); let mut names = ix.search(&want, max, &|| false); let mut used = "filtre";
    if names.is_empty() && want.filtered() { names = ix.search(&Query::plain(&q), max, &|| false); used = "mots seuls"; }
    let inside = sets.texts.search(&want, &sets.sp.roots, share, max);
    let esc = |s: &str| { let mut o = String::from("\""); for c in s.chars() { match c { '"' => o.push_str("\\\""), '\\' => o.push_str("\\\\"), c if (c as u32) < 32 => { let _ = write!(o, "\\u{:04x}", c as u32); } c => o.push(c) } } o.push('"'); o };
    let list = |v: &[index::Hit]| v.iter().map(|h| format!("{{\"chemin\":{},\"dossier\":{}}}", esc(&h.full()), h.is_dir)).collect::<Vec<_>>().join(",");
    let scope = format!("Noms de fichiers et dossiers {}. {} racines lisibles sur {}, {} entrées, à jour à quelques secondes près si Boussole tourne, sinon à son dernier passage. {}. « Rien trouvé » ne veut donc pas dire « n'existe pas ».",
        if share { "des bibliothèques SharePoint synchronisées sur ce PC uniquement" } else { "des disques de ce PC, hors SharePoint, dossiers système et applications" }, ready, ix.roots.len(), ix.count(),
        if texts { format!("Texte de {} documents locaux aussi", sets.texts.count()) } else { "Le texte des documents n'est PAS cherché (option coupée)".into() });
    use std::io::Write as _;
    let _ = writeln!(std::io::stdout(), "{{\"demande\":{},\"portee\":{},\"mode\":\"{used}\",\"noms\":[{}],\"texte\":[{}]}}", esc(&q), esc(&scope), list(&names), list(&inside));
}

// Essais : des chiffres seulement, jamais de noms de fichiers.
fn diag_index(ix: &'static FileIndex, out: &str, qs: &[&str]) {
    let mut o = String::new(); let t = Instant::now(); let c = ix.load();
    let _ = writeln!(o, "cache {c}/{} racines, {} entrées, {} ms", ix.roots.len(), ix.count(), t.elapsed().as_millis());
    if c < ix.roots.len() { let l = std::sync::Mutex::new(String::new()); let t = Instant::now(); ix.scan(&|r, n| { let _ = writeln!(lock(&l), "  {r} : {n} en {:.1} s", t.elapsed().as_secs_f32()); }); o += &lock(&l); }
    for q in qs { for max in [10, find::ALL] {
        let tok = Query::parse(q); let mut ms: Vec<f32> = vec![]; let mut n = 0;
        for _ in 0..15 { let t = Instant::now(); n = ix.search(&tok, max, &|| false).len(); ms.push(t.elapsed().as_secs_f32() * 1000.); }
        ms.sort_by(f32::total_cmp); let _ = writeln!(o, "  « {q} » : {n} résultats, médiane {:.1} ms, pire {:.1} ms", ms[7], ms[14]);
    } }
    let _ = std::fs::write(out, o);
}
fn diag_tabs(out: &str, q: &str) {
    unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
    sources::mta(); let mut o = String::new();
    sources::load_apps(); let _ = writeln!(o, "applis {}", sources::apps().len());
    for _ in 0..3 { let t = Instant::now(); sources::refresh(); let _ = write!(o, "onglets {} en {} ms (navigateurs prêts à {} ms) ; ", sources::tabs().len(), t.elapsed().as_millis(), sources::FIRST_MS.load(Relaxed)); }
    let t = Instant::now(); pics::harvest(); let ms = t.elapsed().as_millis();
    let mut by: std::collections::BTreeMap<&str, (u32, u32)> = Default::default();
    for t in sources::tabs().iter() { let e = by.entry(t.browser).or_default(); e.0 += 1; e.1 += pics::favicon(&pics::fav_key(t.browser, &t.title)).is_some() as u32; }
    let _ = writeln!(o, "\nillisible : {:?} ; favicons (onglets, trouvées) {by:?} en {ms} ms", sources::blind());
    let (mut seen, mut ok, mut worst) = (0, 0, 0);
    for t in sources::tabs().iter().filter(|t| sources::selected(t)) { unsafe { seen += 1; let c = Instant::now(); if pics::preview(&pics::Want::Tab(t.hwnd, t.title.clone()), &mut content::Reader::new("--apercu", 6)).pic.is_some_and(|p| p.px.chunks(4).any(|c| c[..3] != p.px[..3])) { ok += 1; } else { let h = HWND(t.hwnd as _); let _ = writeln!(o, "  sans aperçu : {} (réduite {}, titre reconnu {})", t.browser, IsIconic(h).as_bool(), sources::shows(&sources::title_of(h), &t.title)); let sig = |s: &str| s.chars().map(|c| if c.is_alphanumeric() { 'x' } else { c }).collect::<String>().escape_unicode().to_string().replace("\\u{78}", "x").replace("\\u{20}", "_"); let _ = writeln!(o, "    fenêtre {}\n    onglet  {}", sig(&sources::title_of(h)), sig(&t.title)); } worst = worst.max(c.elapsed().as_millis()); } }
    let _ = writeln!(o, "aperçus d'onglets affichés : {ok}/{seen}, pire {worst} ms");
    let tok = text::tokens(q);
    if !tok.is_empty() { for t in sources::tabs().iter().filter(|t| text::score(&text::norm(&t.title), &tok) > 0) {
        let was = sources::selected(t); let ok = sources::select(t.clone()); std::thread::sleep(Duration::from_millis(400));
        let _ = writeln!(o, "« {} » dans {} : affiché avant {was}, sélection {ok}, affiché après {}", t.title, t.browser, sources::selected(t));
    } }
    let _ = std::fs::write(out, o);
}
