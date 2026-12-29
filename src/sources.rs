//! Applications, fenêtres ouvertes et onglets des navigateurs.
use crate::{lock, text};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use windows::core::{Interface, BOOL, HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct AppItem { pub name: String, pub norm: Vec<u8>, pub id: String, pub runs: i32, pub last: u64 }
#[derive(Clone)] pub struct WinItem { pub title: String, pub exe: String, pub hwnd: isize }
pub struct TabItem { pub title: String, pub browser: &'static str, pub exe: String, pub hwnd: isize, pub rect: RECT, pub noisy: bool, el: IUIAutomationElement }
// Les objets UI Automation sont utilisés uniquement depuis des fils en appartement multithread.
unsafe impl Send for TabItem {}
unsafe impl Sync for TabItem {}

type Shared<T> = LazyLock<RwLock<Arc<Vec<T>>>>;
static APPS: Shared<AppItem> = LazyLock::new(Default::default);
static WINS: Shared<WinItem> = LazyLock::new(Default::default);
static TABS: Shared<Arc<TabItem>> = LazyLock::new(Default::default);
pub static FIRST_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static ONE: Mutex<()> = Mutex::new(());
/// Navigateur ouvert dont on ne sait plus lire les onglets : la barre le dit au lieu de se taire.
static BLIND: Mutex<Option<&'static str>> = Mutex::new(None);

fn get<T>(s: &Shared<T>) -> Arc<Vec<T>> { s.read().unwrap_or_else(|e| e.into_inner()).clone() }
fn set<T>(s: &Shared<T>, v: Vec<T>) { *s.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(v); }
pub fn apps() -> Arc<Vec<AppItem>> { get(&APPS) }
pub fn wins() -> Arc<Vec<WinItem>> { get(&WINS) }
pub fn tabs() -> Arc<Vec<Arc<TabItem>>> { get(&TABS) }
pub fn blind() -> Option<&'static str> { *lock(&BLIND) }

pub fn mta() { unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); } }

fn stem(exe: &str) -> &str { let f = exe.rsplit('\\').next().unwrap_or(""); f.rsplit_once('.').map_or(f, |x| x.0) }
pub fn browser(exe: &str) -> Option<&'static str> {
    Some(match stem(exe).to_lowercase().as_str() { "chrome" => "Chrome", "firefox" => "Firefox", "msedge" => "Edge", "brave" => "Brave", "opera" => "Opera", "vivaldi" => "Vivaldi", _ => return None })
}
/// Programmes à onglets qui ne sont pas des navigateurs.
fn tabbed(exe: &str) -> Option<&'static str> {
    browser(exe).or(match stem(exe).to_lowercase().as_str() { "explorer" => Some("Explorateur"), "notepad" => Some("Bloc-notes"), "windowsterminal" => Some("Terminal"), _ => None })
}
pub fn pretty(exe: &str) -> String {
    if let Some(b) = browser(exe) { return b.into(); }
    match stem(exe) {
        "" => "Programme".into(),
        s if s.eq_ignore_ascii_case("explorer") => "Explorateur".into(),
        s if s.eq_ignore_ascii_case("ApplicationFrameHost") => "Application Windows".into(),
        s => { let mut c = s.chars(); c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default() }
    }
}

/// Le menu Démarrer, plus le compteur d'ouvertures que Windows tient déjà.
pub fn load_apps() {
    let mut runs = HashMap::new();
    if let Ok(k) = windows_registry::CURRENT_USER.open(r"Software\Microsoft\Windows\CurrentVersion\Explorer\UserAssist\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\Count") {
        for (name, v) in k.values().into_iter().flatten() {
            if v.len() < 8 { continue; }
            let id: String = name.chars().map(|c| match c { 'a'..='z' => ((c as u8 - b'a' + 13) % 26 + b'a') as char, 'A'..='Z' => ((c as u8 - b'A' + 13) % 26 + b'A') as char, _ => c }).collect();
            // Windows 11 compte surtout le temps au premier plan : on mélange lancements, passages et minutes
            let at = |i: usize| v.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let last = (at(64) as u64) << 32 | at(60) as u64;
            let score = (at(4).min(9999) * 2 + at(8).min(9999) + (at(12) / 300_000).min(9999)) as i32;
            runs.insert(id.to_lowercase(), (score.max((last > 0) as i32), last));
        }
    }
    let mut out = vec![];
    unsafe {
        let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from("shell:AppsFolder"), None) else { return };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return };
        loop {
            let mut it = [None];
            if en.Next(&mut it, None).is_err() { break; }
            let Some(it) = it[0].take() else { break };
            let get = |k| it.GetDisplayName(k).ok().map(|p| { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); s });
            let (Some(name), Some(id)) = (get(SIGDN_NORMALDISPLAY), get(SIGDN_PARENTRELATIVEPARSING)) else { continue };
            let (norm, low) = (text::norm(&name), id.to_lowercase());
            if low.starts_with("http") || [".txt", ".chm", ".url", ".html", ".pdf"].iter().any(|e| low.ends_with(e)) { continue; }
            if ["uninstall", "desinstall"].iter().any(|w| memchr::memmem::find(&norm, w.as_bytes()).is_some()) { continue; }
            let (runs, last) = runs.get(&low).copied().unwrap_or((0, 0));
            out.push(AppItem { runs, last, name, norm, id });
        }
    }
    set(&APPS, out);
}

pub fn title_of(h: HWND) -> String { let mut b = [0u16; 512]; let n = unsafe { GetWindowTextW(h, &mut b) } as usize; spaces(&String::from_utf16_lossy(&b[..n])) }

pub fn exe_of(h: HWND) -> String {
    unsafe {
        let mut pid = 0; GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut b = [0u16; 1024]; let mut n = 1024;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_FORMAT(0), PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        if r.is_ok() { String::from_utf16_lossy(&b[..n as usize]) } else { String::new() }
    }
}

fn windows_now() -> Vec<WinItem> {
    extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let out = &mut *(l.0 as *mut Vec<WinItem>);
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if !IsWindowVisible(h).as_bool() || ex & WS_EX_TOOLWINDOW.0 != 0 || (owned && ex & WS_EX_APPWINDOW.0 == 0) { return true.into(); }
            let mut cloak = 0u32; let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloak as *mut _ as _, 4);
            if cloak & 5 != 0 { return true.into(); }   // 2 = autre bureau virtuel : on garde
            let title = title_of(h);
            let mut pid = 0; GetWindowThreadProcessId(h, Some(&mut pid));
            if !title.is_empty() && title != "Program Manager" && pid != GetCurrentProcessId() { out.push(WinItem { title, hwnd: h.0 as isize, exe: exe_of(h) }); }
        }
        true.into()
    }
    let mut v: Vec<WinItem> = vec![];
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize)); }
    v
}

/// Lit la barre d'onglets par l'accessibilité Windows : aucune extension à installer.
pub fn refresh() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let t0 = std::time::Instant::now(); let mut wins = windows_now(); let mut tabs = vec![]; let mut blind = None;
    let reader = uia(); if reader.is_err() { wins.retain(|w| browser(&w.exe).is_none()); }
    if let Ok(uia) = reader {
        // navigation privée : ni onglets, ni titre, ni image
        wins.retain(|w| browser(&w.exe).is_none() || !private(&uia, HWND(w.hwnd as _), &w.title));
        // les navigateurs d'abord, publiés tout de suite ; l'Explorateur et les autres, plus lents, ensuite
        let (first, second): (Vec<_>, Vec<_>) = wins.iter().filter(|w| tabbed(&w.exe).is_some()).partition(|w| browser(&w.exe).is_some());
        for (n, w) in first.iter().chain(&second).enumerate() {
            let Some(b) = tabbed(&w.exe) else { continue };
            if n == first.len() { FIRST_MS.store(t0.elapsed().as_millis() as u32, std::sync::atomic::Ordering::Relaxed); let old = self::tabs(); let mut now = tabs.clone(); now.extend(old.iter().filter(|t| browser(&t.exe).is_none()).cloned()); set(&WINS, wins.clone()); set(&TABS, now); }
            let before = tabs.len();
            unsafe { if !IsHungAppWindow(HWND(w.hwnd as _)).as_bool() { let _ = walk(&uia, w, b, &mut tabs); } }
            // les applis installées depuis un navigateur n'ont pas d'onglets : c'est normal
            if tabs.len() == before && browser(&w.exe).is_some() && w.title.ends_with(b) { blind = Some(b); }
        }
    }
    *lock(&BLIND) = blind; set(&WINS, wins); set(&TABS, tabs);
}

fn uia() -> windows::core::Result<IUIAutomation> { unsafe {
    let u: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
    // un navigateur figé ne doit pas nous figer
    if let Ok(u2) = u.cast::<IUIAutomation2>() { let _ = u2.SetConnectionTimeout(1500); let _ = u2.SetTransactionTimeout(1500); }
    Ok(u)
} }
fn private(uia: &IUIAutomation, h: HWND, title: &str) -> bool {
    // sans réponse du navigateur, on ne sait pas : traité comme privé pour cette fois
    let Ok(name) = (unsafe { uia.ElementFromHandle(h).and_then(|e| e.CurrentName()) }) else { return true }; let name = String::from_utf16_lossy(&name);
    // le marqueur est dans la fin du titre, ajoutée par le navigateur, pas dans le titre de la page
    [title, &name].iter().any(|t| {
        let k: Vec<char> = t.to_lowercase().chars().collect(); let end: String = k[k.len().saturating_sub(60)..].iter().collect();
        ["inprivate", "(incognito)", "navigation privée", "private browsing", "(private)"].iter().any(|m| end.contains(m))
    })
}
pub fn is_private(h: HWND, title: &str) -> bool { uia().map_or(true, |u| private(&u, h, title)) }

unsafe fn walk(uia: &IUIAutomation, w: &WinItem, b: &'static str, out: &mut Vec<Arc<TabItem>>) -> windows::core::Result<()> {
    let all = uia.CreateTrueCondition()?;
    let cr = uia.CreateCacheRequest()?;
    for p in [UIA_NamePropertyId, UIA_ControlTypePropertyId, UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId] { cr.AddProperty(p)?; }
    let mut q = VecDeque::from([(uia.ElementFromHandle(HWND(w.hwnd as _))?, 0)]);
    let mut seen = 0; let t0 = std::time::Instant::now();
    while let Some((e, depth)) = q.pop_front() {
        if seen > 3000 || t0.elapsed().as_secs() >= 3 { break; }
        let Ok(kids) = e.FindAllBuildCache(TreeScope_Children, &all, &cr) else { continue };
        for i in 0..kids.Length().unwrap_or(0) {
            seen += 1;
            let Ok(k) = kids.GetElement(i) else { continue };
            let t = k.CachedControlType().unwrap_or_default();
            if t == UIA_TabItemControlTypeId {
                let raw = String::from_utf16_lossy(&k.CachedName().unwrap_or_default()); let title = clean(&raw); let noisy = raw.trim().len() != title.len();
                let rect = if k.CachedIsOffscreen().is_ok_and(|o| o.as_bool()) { RECT::default() } else { k.CachedBoundingRectangle().unwrap_or_default() };
                if !title.is_empty() { out.push(Arc::new(TabItem { title, browser: b, exe: w.exe.clone(), hwnd: w.hwnd, rect, noisy, el: k })); }
            } else if depth < 16 && ![UIA_DocumentControlTypeId, UIA_ButtonControlTypeId, UIA_EditControlTypeId, UIA_TextControlTypeId, UIA_ImageControlTypeId, UIA_ListControlTypeId, UIA_TreeControlTypeId].contains(&t) {
                q.push_back((k, depth + 1));   // jamais dans la page web elle-même
            }
        }
    }
    Ok(())
}

/// Espaces insécables ramenées à des espaces, marques invisibles enlevées.
fn spaces(s: &str) -> String { s.chars().filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')).map(|c| if matches!(c, '\u{a0}' | '\u{202f}') { ' ' } else { c }).collect() }
/// Les navigateurs ajoutent l'état de l'onglet à son nom : on l'enlève.
fn clean(s: &str) -> String {
    let s = &spaces(s);
    const NOTES: [&str; 15] = ["Utilisation de la mémoire", "Mémoire utilisée", "Memory usage", "Lecture audio", "Lecture du son", "Audio playing", "Audio coupé", "Son coupé", "Audio muted", "Audio désactivé", "Onglet inactif", "Inactive tab", "Faire partie du groupe", "Fait partie du groupe", "Part of"];
    let cut = [" - ", " – ", " — "].iter().flat_map(|d| s.match_indices(d)).filter(|(i, d)| NOTES.iter().any(|n| s[i + d.len()..].starts_with(n))).map(|x| x.0).min();
    s[..cut.unwrap_or(s.len())].trim().into()
}
/// Le titre de fenêtre est-il celui de cet onglet ? « Page 1 » n'est pas « Page 10 ».
pub fn shows(window: &str, tab: &str) -> bool {
    !tab.is_empty() && window.strip_prefix(tab).is_some_and(|r| r.is_empty() || [" - ", " – ", " — ", " et ", " and "].iter().any(|d| r.starts_with(d)))
}

pub fn select(t: Arc<TabItem>) -> bool {
    let mut t = t;
    for _ in 0..2 {
        unsafe {
            if t.el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).and_then(|p| p.Select()).is_ok() { return true; }
            if t.el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).and_then(|p| p.Invoke()).is_ok() { return true; }
        }
        refresh();   // l'onglet a bougé : on le retrouve par son titre
        let now = tabs();
        match now.iter().find(|x| x.hwnd == t.hwnd && x.title == t.title).or_else(|| now.iter().find(|x| x.title == t.title)) { Some(x) => t = x.clone(), None => return false }
    }
    false
}
/// Pour les essais : l'onglet est-il celui qui est affiché ?
pub fn selected(t: &TabItem) -> bool {
    unsafe { t.el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).and_then(|p| p.CurrentIsSelected()).is_ok_and(|b| b.as_bool()) }
}

/// Réglages de Windows, sous les mots que les gens tapent.
pub const SETTINGS: [(&str, &str, &str); 34] = [
    ("Imprimantes et scanners", "imprimer impression scanner", "printers"), ("Wi-Fi", "wifi internet reseau connexion", "network-wifi"), ("Réseau et Internet", "connexion ethernet", "network-status"),
    ("Bluetooth et appareils", "casque souris clavier", "bluetooth"), ("Son", "volume haut-parleur micro audio", "sound"), ("Écran", "affichage resolution luminosite zoom", "display"),
    ("Éclairage nocturne", "lumiere bleue", "nightlight"), ("Notifications", "alertes", "notifications"), ("Ne pas déranger", "concentration", "quiethours"), ("Alimentation et batterie", "veille economie energie", "powersleep"),
    ("Stockage", "espace disque nettoyer", "storagesense"), ("Applications installées", "desinstaller programme", "appsfeatures"), ("Applications par défaut", "navigateur ouvrir avec", "defaultapps"), ("Applications au démarrage", "lancement automatique", "startupapps"),
    ("Fond d’écran", "arriere-plan bureau", "personalization-background"), ("Couleurs", "mode sombre clair theme", "colors"), ("Écran de verrouillage", "", "lockscreen"), ("Barre des tâches", "", "taskbar"),
    ("Windows Update", "mise a jour", "windowsupdate"), ("Date et heure", "horloge fuseau", "dateandtime"), ("Langue et région", "francais", "regionlanguage"), ("Clavier et saisie", "frappe correction", "typing"),
    ("Souris", "pointeur vitesse", "mousetouchpad"), ("Pavé tactile", "touchpad", "devices-touchpad"), ("Webcam et confidentialité", "camera", "privacy-webcam"), ("Micro et confidentialité", "microphone", "privacy-microphone"),
    ("Options de connexion", "mot de passe pin empreinte", "signinoptions"), ("Comptes de messagerie", "email mail", "emailandaccounts"), ("VPN", "", "network-vpn"), ("Mode avion", "", "network-airplanemode"),
    ("Partage de connexion", "point d'acces mobile", "network-mobilehotspot"), ("Presse-papiers", "copier coller historique", "clipboard"), ("Taille du texte", "accessibilite agrandir", "easeofaccess-display"), ("Informations système", "version nom du pc", "about"),
];

#[cfg(test)]
mod tests {
    #[test] fn titres() {
        for (a, b) in [("Impôts – Lecture audio", "Impôts"), ("Impôts\u{a0}–\u{a0}Lecture audio", "Impôts"), ("A - B - Utilisation de la mémoire - 134 Mo", "A - B"), ("A – B", "A – B")] { assert_eq!(super::clean(a), b); }
        assert_eq!(super::clean("X – Audio coupé – Fait partie du groupe Travail"), "X");
        assert!(super::shows("Page 1 - Google Chrome", "Page 1") && !super::shows("Page 10 - Google Chrome", "Page 1") && super::shows("Page 1 et 3 pages de plus - Personnel", "Page 1"));
    }
}
