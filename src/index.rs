//! Index des NOMS de fichiers. Rien n'est ouvert ni téléchargé.
//! En mémoire : de quoi chercher. Les noms complets restent dans un fichier mappé, relu seulement pour l'affichage.
use crate::text;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::ops::Deref;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{mpsc, Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Threading::*;

use crate::lock;

const FOLDER: u32 = 1 << 31;
const VERSION: u64 = 4;
const MAX_FRESH: usize = 40_000;
const QUIET: Duration = Duration::from_secs(600);

/// Octets en mémoire, ou fichier mappé que Windows peut décharger quand il manque de place.
pub enum Blob { Mem(Vec<u8>), Map(MEMORY_MAPPED_VIEW_ADDRESS, usize) }
unsafe impl Send for Blob {}
unsafe impl Sync for Blob {}
impl Default for Blob { fn default() -> Self { Blob::Mem(vec![]) } }
impl Deref for Blob {
    type Target = [u8];
    fn deref(&self) -> &[u8] { match self { Blob::Mem(v) => v, Blob::Map(p, n) => unsafe { std::slice::from_raw_parts(p.Value as *const u8, *n) } } }
}
impl Drop for Blob { fn drop(&mut self) { if let Blob::Map(p, _) = self { unsafe { let _ = UnmapViewOfFile(*p); } } } }
impl Blob {
    pub fn map(f: &fs::File) -> io::Result<Blob> {
        let n = f.metadata()?.len() as usize;
        if n == 0 { return Err(io::ErrorKind::InvalidData.into()); }
        unsafe {
            let m = CreateFileMappingW(HANDLE(f.as_raw_handle()), None, PAGE_READONLY, 0, 0, PCWSTR::null())?;
            let p = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
            let _ = CloseHandle(m);
            if p.Value.is_null() { return Err(io::Error::last_os_error()); }
            Ok(Blob::Map(p, n))
        }
    }
}

/// `blob` = noms en UTF-16 à partir de `names`, chemins des dossiers en UTF-8 à partir de `dirs`.
#[derive(Default)]
struct Data { norm: Vec<u8>, off: Vec<u32>, dir: Vec<u32>, day: Vec<u16>, dir_off: Vec<u32>, blob: Blob, names: usize, dirs: usize }
impl Data {
    fn name(&self, i: usize) -> String {
        let (a, b) = (self.names + self.off[i] as usize * 2, self.names + self.off[i + 1] as usize * 2);
        String::from_utf16_lossy(&self.blob[a..b].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
    }
    fn folder(&self, i: usize) -> &str {
        let d = (self.dir[i] & !FOLDER) as usize;
        std::str::from_utf8(&self.blob[self.dirs + self.dir_off[d] as usize..self.dirs + self.dir_off[d + 1] as usize]).unwrap_or("")
    }
}

#[derive(Clone)]
pub struct Hit { pub name: String, pub dir: String, pub is_dir: bool, pub score: i32 }
impl Hit { pub fn full(&self) -> String { join(&self.dir, &self.name) } }
fn join(d: &str, n: &str) -> String { format!("{}\\{n}", d.trim_end_matches('\\')) }
fn split(p: &str) -> Option<(&str, &str)> { p.rsplit_once('\\') }

struct Fresh { norm: Vec<u8>, at: Instant, is_dir: bool, day: u16 }

pub struct FileIndex {
    pub roots: Vec<String>, skip: Vec<String>, cache: PathBuf,
    // un segment par racine : un disque lent ne retarde pas les autres
    data: Vec<RwLock<Arc<Data>>>, busy: Vec<Mutex<()>>, due: Mutex<Vec<Option<Instant>>>,
    fresh: Mutex<HashMap<String, Fresh>>, flood: Mutex<Vec<Option<Instant>>>,
    /// Monte à chaque relecture terminée ; `news` à chaque arrivée.
    known: Vec<AtomicBool>, pub turn: AtomicUsize, pub news: AtomicUsize,
}

/// Décalage horaire en secondes : « hier » doit être celui de la personne, pas celui de Greenwich.
static SHIFT: LazyLock<i64> = LazyLock::new(|| unsafe {
    let (l, u) = (GetLocalTime(), GetSystemTime());
    let s = |t: &windows::Win32::Foundation::SYSTEMTIME| t.wHour as i64 * 3600 + t.wMinute as i64 * 60;
    let d = (l.wDay as i64 - u.wDay as i64).signum() * if (l.wDay as i64 - u.wDay as i64).abs() > 1 { -1 } else { 1 };
    d * 86400 + s(&l) - s(&u)
});
fn day(secs: i64) -> u16 { ((secs + *SHIFT) / 86400).clamp(0, 65535) as u16 }
pub fn today() -> u16 { day(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64) }
pub fn day_of(m: &fs::Metadata) -> u16 { m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| day(d.as_secs() as i64)) }
pub fn lower(s: &str) -> String { s.to_lowercase() }

fn ignored(at_root: bool, name: &str) -> bool {
    if name.starts_with(['.', '$']) { return true; }
    let n = lower(name);
    matches!(n.as_str(), "node_modules" | "__pycache__" | "appdata" | "site-packages" | "venv" | "system volume information")
        || (at_root && matches!(n.as_str(), "windows" | "windows.old" | "program files" | "program files (x86)" | "program files (arm)" | "programdata" | "recovery" | "perflogs"))
}

// ---------- La demande : mots, type de fichier, date ----------

pub type Exts = &'static [&'static str];
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Query { pub tok: Vec<Vec<u8>>, pub exts: Option<Exts>, pub dirs: bool, pub days: Option<(u16, u16)> }

fn kind(w: &[u8]) -> Option<(Exts, bool)> {
    Some(match w {
        b"pdf" => (&["pdf"], false),
        b"word" | b"docx" => (&["docx", "doc", "odt", "rtf"], false),
        b"excel" | b"xlsx" | b"tableur" => (&["xlsx", "xlsm", "xls", "ods", "csv"], false),
        b"powerpoint" | b"pptx" => (&["pptx", "ppt", "odp"], false),
        b"photo" | b"photos" | b"image" | b"images" => (&["jpg", "jpeg", "png", "heic", "webp", "gif", "bmp", "tif", "tiff"], false),
        b"video" | b"videos" => (&["mp4", "mov", "mkv", "avi", "webm", "m4v"], false),
        b"musique" | b"audio" => (&["mp3", "wav", "flac", "m4a", "ogg"], false),
        b"zip" | b"archive" => (&["zip", "rar", "7z"], false),
        b"dossier" | b"dossiers" => (&[], true),
        _ => return None,
    })
}
fn period(w: &[u8], now: u16) -> Option<(u16, u16)> {
    Some(match w { b"aujourd'hui" | b"aujourdhui" => (now, now), b"hier" => (now.saturating_sub(1), now.saturating_sub(1)), b"semaine" => (now.saturating_sub(7), now), b"mois" => (now.saturating_sub(31), now), _ => return None })
}

impl Query {
    pub fn plain(s: &str) -> Self { Query { tok: text::tokens(s), ..Default::default() } }
    /// « facture pdf hier » : un mot, un type, une date. Un type tout seul reste un mot ordinaire.
    pub fn parse(s: &str) -> Self {
        let (all, now) = (text::tokens(s), today());
        let mut q = Query::default();
        for w in &all {
            if let Some(p) = period(w, now) { q.days = Some(p); continue; }
            match kind(w) { Some((e, d)) if all.len() > 1 && q.exts.is_none() && !q.dirs => { if d { q.dirs = true } else { q.exts = Some(e) } } _ => q.tok.push(w.clone()) }
        }
        q
    }
    pub fn filtered(&self) -> bool { self.exts.is_some() || self.dirs || self.days.is_some() }
    fn accepts(&self, name: &[u8], is_dir: bool, day: u16) -> bool {
        if self.dirs && !is_dir { return false; }
        if self.days.is_some_and(|(_, b)| day > b) { return false; }   // la date de l'index peut être en retard : le vrai tri se fait sur le fichier
        self.exts.is_none_or(|e| !is_dir && name.iter().rposition(|&c| c == b'.').is_some_and(|p| e.iter().any(|x| x.as_bytes() == &name[p + 1..])))
    }
}

fn rate(name: &[u8], dir: impl Fn() -> Vec<u8>, is_dir: bool, day: u16, today: u16, q: &Query) -> i32 {
    if q.filtered() && !q.accepts(name, is_dir, day) { return 0; }
    let mut s = if q.tok.is_empty() { 60 } else { text::score(name, &q.tok) };
    if s == 0 {
        if q.tok.len() < 2 { return 0; }
        let mut whole = name.to_vec(); whole.push(b' '); whole.extend(dir());
        s = text::score(&whole, &q.tok) / 2;
        if s == 0 { return 0; }
    }
    s = s * 10 - (name.len() as i32 * 2).min(200);
    if is_dir { s += 60 } else if let Some(p) = name.iter().rposition(|&c| c == b'.') {
        const GOOD: [&[u8]; 18] = [b"pdf", b"docx", b"doc", b"xlsx", b"xls", b"pptx", b"odt", b"ods", b"csv", b"txt", b"md", b"jpg", b"jpeg", b"png", b"mp4", b"zip", b"msg", b"eml"];
        if GOOD.contains(&&name[p + 1..]) { s += 90 }
    }
    (s + match today.saturating_sub(day) { 0..=1 => 140, 2..=6 => 120, 7..=30 => 90, 31..=179 => 60, 180..=729 => 25, _ => 0 }).max(1)
}

struct Part { names: Vec<u16>, len: Vec<u16>, dir: Vec<u32>, day: Vec<u16> }

impl FileIndex {
    pub fn new(roots: Vec<String>, skip: Vec<String>, cache: PathBuf) -> Self {
        let n = roots.len();
        Self {
            data: (0..n).map(|_| Default::default()).collect(), busy: (0..n).map(|_| Mutex::new(())).collect(), due: Mutex::new(vec![None; n]),
            roots, flood: Mutex::new(vec![None; n]), known: (0..n).map(|_| AtomicBool::new(false)).collect(), turn: Default::default(), news: Default::default(), skip: skip.iter().map(|s| lower(s.trim_end_matches('\\'))).collect(), cache, fresh: Default::default(),
        }
    }
    fn seg(&self, i: usize) -> Arc<Data> { self.data[i].read().unwrap_or_else(|e| e.into_inner()).clone() }
    fn put(&self, i: usize, d: Data) { *self.data[i].write().unwrap_or_else(|e| e.into_inner()) = Arc::new(d); self.known[i].store(true, SeqCst); self.turn.fetch_add(1, SeqCst); }
    /// Toutes les racines ont un index : la liste des fichiers est complète.
    pub fn whole(&self) -> bool { self.known.iter().all(|k| k.load(SeqCst)) }
    pub fn count(&self) -> usize { (0..self.roots.len()).map(|i| self.seg(i).dir.len()).sum() }
    fn skipped(&self, full: &str) -> bool {
        if self.skip.is_empty() { return false; }
        let l = lower(full);
        self.skip.iter().any(|s| l.strip_prefix(s.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('\\')))
    }

    /// Toutes les racines en parallèle.
    pub fn scan(&self, done: &(dyn Fn(&str, usize) + Sync)) {
        std::thread::scope(|s| for i in 0..self.roots.len() { s.spawn(move || { self.scan_root(i); done(&self.roots[i], self.seg(i).dir.len()); }); });
    }

    fn scan_root(&self, seg: usize) {
        let _one = lock(&self.busy[seg]);
        let began = Instant::now();
        let dirs = Mutex::new(vec![self.roots[seg].clone()]);
        let todo = Mutex::new(vec![0u32]);
        let pending = AtomicUsize::new(1);
        let quiet = !self.seg(seg).dir.is_empty();   // déjà un index utilisable : sans gêner les disques
        let parts: Vec<Part> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..4).map(|_| sc.spawn(|| self.worker(quiet, &dirs, &todo, &pending))).collect();
            hs.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        if parts.iter().all(|p| p.dir.is_empty()) { self.known[seg].store(true, SeqCst); return; }   // disque débranché : on garde ce qu'on avait
        if let Ok(d) = self.build(seg, parts, dirs.into_inner().unwrap_or_else(|e| e.into_inner())) { self.put(seg, d); } else { return; }
        // ce qui est arrivé PENDANT le parcours a pu passer entre les mailles : on le garde
        lock(&self.fresh).retain(|p, f| f.at >= began || !p.starts_with(self.roots[seg].as_str()));
        unsafe { let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX); }
    }

    fn worker(&self, quiet: bool, dirs: &Mutex<Vec<String>>, todo: &Mutex<Vec<u32>>, pending: &AtomicUsize) -> Part {
        let mut o = Part { names: vec![], len: vec![], dir: vec![], day: vec![] };
        if quiet { unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN); } }
        while pending.load(SeqCst) > 0 {
            let Some(id) = ({ lock(todo).pop() }) else { std::thread::sleep(Duration::from_millis(1)); continue };
            let path = lock(dirs)[id as usize].clone();
            let base = path.trim_end_matches('\\');
            let mut f = WIN32_FIND_DATAW::default();
            let pat = HSTRING::from(format!("\\\\?\\{base}\\*"));
            unsafe {
                if let Ok(h) = FindFirstFileExW(&pat, FindExInfoBasic, &mut f as *mut _ as _, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH) {
                    loop {
                        self.entry(&f, id, base, &mut o, dirs, todo, pending);
                        if FindNextFileW(h, &mut f).is_err() { break; }
                    }
                    let _ = FindClose(h);
                }
            }
            pending.fetch_sub(1, SeqCst);
        }
        o
    }

    fn entry(&self, f: &WIN32_FIND_DATAW, id: u32, base: &str, o: &mut Part, dirs: &Mutex<Vec<String>>, todo: &Mutex<Vec<u32>>, pending: &AtomicUsize) {
        let n = f.cFileName.iter().position(|&c| c == 0).unwrap_or(260);
        let w = &f.cFileName[..n];
        let dot = b'.' as u16;
        if n == 0 || w == [dot] || w == [dot, dot] { return; }
        let is_dir = f.dwFileAttributes & 16 != 0;
        if is_dir {
            let name = String::from_utf16_lossy(w);
            if ignored(base.len() <= 2, &name) { return; }
            let full = join(base, &name);
            if self.skipped(&full) { return; }
            // jonctions et liens symboliques non suivis : doublons et boucles
            if f.dwFileAttributes & 0x400 != 0 && matches!(f.dwReserved0, 0xA0000003 | 0xA000000C) { return; }
            let nid = { let mut d = lock(dirs); d.push(full); d.len() as u32 - 1 };
            pending.fetch_add(1, SeqCst);
            lock(todo).push(nid);
        } else if f.dwFileAttributes & 4 != 0 || w[0] == b'~' as u16 { return; }
        o.names.extend_from_slice(w); o.len.push(n as u16);
        o.dir.push(if is_dir { id | FOLDER } else { id });
        let t = ((f.ftLastWriteTime.dwHighDateTime as u64) << 32) | f.ftLastWriteTime.dwLowDateTime as u64;
        o.day.push(day((t / 10_000_000) as i64 - 11_644_473_600));
    }

    // ---------- Fichier : entête, racine, noms, dossiers, puis les tableaux ----------

    fn files(&self, seg: usize) -> Vec<PathBuf> {
        let (Some(dir), Some(stem)) = (self.cache.parent(), self.cache.file_stem().and_then(|s| s.to_str())) else { return vec![] };
        let pre = format!("{stem}.{seg}.");
        let mut v: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&pre) && n.ends_with(".idx"))).collect();
        v.sort(); v.reverse(); v
    }

    /// Caches de disques retirés ou d'anciennes versions : ils contiennent des noms de fichiers, on ne les laisse pas traîner.
    fn orphans(&self) {
        let (Some(dir), Some(stem)) = (self.cache.parent(), self.cache.file_stem().and_then(|s| s.to_str())) else { return };
        for p in fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            let Some(n) = p.file_name().and_then(|n| n.to_str()) else { continue };
            let Some(r) = n.strip_prefix(&format!("{stem}.")).and_then(|r| r.strip_suffix(".idx")) else { continue };
            if !r.split_once('.').and_then(|(s, _)| s.parse::<usize>().ok()).is_some_and(|s| s < self.roots.len()) { let _ = fs::remove_file(&p); }
        }
    }

    fn build(&self, seg: usize, parts: Vec<Part>, dirs: Vec<String>) -> io::Result<Data> {
        let chars: usize = parts.iter().map(|p| p.names.len()).sum();
        let n: usize = parts.iter().map(|p| p.dir.len()).sum();
        if chars >= u32::MAX as usize || n >= FOLDER as usize { return Err(io::ErrorKind::OutOfMemory.into()); }
        let mut d = Data { norm: Vec::with_capacity(chars), off: Vec::with_capacity(n + 1), dir: Vec::with_capacity(n), day: Vec::with_capacity(n), dir_off: Vec::with_capacity(dirs.len() + 1), ..Default::default() };
        let mut at = 0u32; d.off.push(0);
        for p in &parts {
            d.norm.extend(p.names.iter().map(|&c| text::fold(c))); d.dir.extend(&p.dir); d.day.extend(&p.day);
            for &l in &p.len { at += l as u32; d.off.push(at); }
        }
        let mut b = 0u32; d.dir_off.push(0);
        for s in &dirs { b += s.len() as u32; d.dir_off.push(b); }

        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_micros();
        let path = self.cache.with_extension(format!("{seg}.{stamp:020}.idx"));
        let tmp = self.cache.with_extension(format!("{seg}.tmp"));
        let root = self.roots[seg].as_bytes();
        let write = |w: &mut dyn Write| -> io::Result<()> {
            for x in [VERSION, root.len() as u64, chars as u64, b as u64, n as u64, dirs.len() as u64] { w.write_all(&x.to_le_bytes())?; }
            w.write_all(root)?;
            for p in &parts { w.write_all(bytes(&p.names))?; }
            for s in &dirs { w.write_all(s.as_bytes())?; }
            w.write_all(bytes(&d.dir_off))?; w.write_all(bytes(&d.off))?; w.write_all(bytes(&d.dir))?; w.write_all(bytes(&d.day))
        };
        d.names = 48 + root.len(); d.dirs = d.names + chars * 2;
        let saved = (|| {
            let mut w = BufWriter::with_capacity(1 << 20, fs::File::create(&tmp)?);
            write(&mut w)?;
            w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
            fs::rename(&tmp, &path)?;
            Blob::map(&fs::File::open(&path)?)
        })();
        // disque plein ou protégé : on continue en mémoire
        d.blob = match saved { Ok(m) => m, Err(_) => { let mut v = vec![]; write(&mut v)?; Blob::Mem(v) } };
        for old in self.files(seg) { if old != path { let _ = fs::remove_file(old); } }   // encore utilisé : enlevé la prochaine fois
        Ok(d)
    }

    /// Lecture seule : un autre Boussole peut être en train d'écrire ces fichiers.
    pub fn load(&self) -> usize { self.load_and(false) }
    fn load_and(&self, tidy: bool) -> usize {
        if tidy { self.orphans(); }
        // arrivées notées par le Boussole en marche depuis la dernière relecture
        for p in fs::read_to_string(self.cache.with_extension("frais")).unwrap_or_default().lines().take(MAX_FRESH) {
            let (Ok(m), Some((_, name))) = (fs::symlink_metadata(p), split(p)) else { continue };
            lock(&self.fresh).insert(p.into(), Fresh { norm: text::norm(name), at: Instant::now(), is_dir: m.is_dir(), day: day_of(&m) });
        }
        (0..self.roots.len()).filter(|&i| {
            let mut ok = false;
            for f in self.files(i) {
                if !ok { if let Ok(d) = self.open(i, &f) { self.put(i, d); ok = true; continue; } }
                if tidy { let _ = fs::remove_file(f); }
            }
            ok
        }).count()
    }
    fn open(&self, seg: usize, f: &PathBuf) -> io::Result<Data> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let blob = Blob::map(&fs::File::open(f)?)?;
        if blob.len() < 48 { return Err(bad()); }
        let h: Vec<usize> = blob[..48].chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap()) as usize).collect();
        if h[0] as u64 != VERSION || h[1..].iter().any(|&x| x > blob.len()) || blob.len() != 48 + h[1] + h[2] * 2 + h[3] + (h[5] + 1) * 4 + (h[4] + 1) * 4 + h[4] * 6 { return Err(bad()); }
        if &blob[48..48 + h[1]] != self.roots[seg].as_bytes() { return Err(bad()); }
        let (names, dirs) = (48 + h[1], 48 + h[1] + h[2] * 2);
        let mut p = dirs + h[3];
        let mut u32s = |n: usize| { let v: Vec<u32> = blob[p..p + n * 4].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect(); p += n * 4; v };
        let (dir_off, off, dir) = (u32s(h[5] + 1), u32s(h[4] + 1), u32s(h[4]));
        let day: Vec<u16> = blob[p..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let rising = |v: &[u32], end: usize| v.windows(2).all(|w| w[0] <= w[1]) && v.last().is_some_and(|&x| x as usize == end);
        if !rising(&off, h[2]) || !rising(&dir_off, h[3]) || dir.iter().any(|x| (x & !FOLDER) as usize >= h[5]) { return Err(bad()); }
        let norm = blob[names..dirs].chunks_exact(2).map(|c| text::fold(u16::from_le_bytes([c[0], c[1]]))).collect();
        Ok(Data { norm, off, dir, day, dir_off, blob, names, dirs })
    }

    // ---------- Suivi en direct ----------

    /// Demande une relecture d'une racine dans `after`, sauf si une plus proche est déjà prévue.
    fn ask(&self, seg: usize, after: Duration) {
        let t = Instant::now() + after; let mut d = lock(&self.due);
        if d[seg].is_none_or(|x| x > t) { d[seg] = Some(t); }
    }

    /// Windows a jeté le détail des changements : on relit, mais jamais en boucle pendant une grosse installation.
    fn flooded(&self, seg: usize) {
        let wait = { let mut f = lock(&self.flood); let gone = f[seg].map(|t| t.elapsed()); let w = match gone { Some(g) if g < QUIET => QUIET - g, _ => Duration::from_secs(5) }; if gone.is_none_or(|g| g >= QUIET) { f[seg] = Some(Instant::now()); } w };
        self.ask(seg, wait);
    }

    /// Charge le cache, surveille, relit au lancement puis à intervalle régulier ou sur demande.
    pub fn serve(&'static self, period: Duration, changed: fn()) {
        std::thread::spawn(move || {
            self.load_and(true); changed();
            self.watch();
            self.scan(&|_, _| changed());
            let every: Vec<Duration> = self.roots.iter().map(|r| if on_usb(r) { period.min(Duration::from_secs(1800)) } else { period }).collect();
            for i in 0..self.roots.len() { self.ask(i, every[i]); }
            let mut noted = 0; let mut tick = 0u32;
            loop {
                std::thread::sleep(Duration::from_secs(1)); tick += 1;
                let now = self.news.load(SeqCst) + self.turn.load(SeqCst);
                if tick % 5 == 0 && now != noted {
                    noted = now; let list: String = lock(&self.fresh).keys().filter(|p| !p.contains('\n')).fold(String::new(), |mut a, p| { a.push_str(p); a.push('\n'); a });
                    let tmp = self.cache.with_extension("frais.tmp"); if fs::write(&tmp, list).is_ok() { let _ = fs::rename(&tmp, self.cache.with_extension("frais")); }
                }
                for i in 0..self.roots.len() {
                    if lock(&self.due)[i].is_some_and(|t| t <= Instant::now()) { lock(&self.due)[i] = None; self.scan_root(i); self.ask(i, every[i]); changed(); }
                }
            }
        });
    }
    pub fn rescan_now(&self) { for i in 0..self.roots.len() { self.ask(i, Duration::ZERO); } }

    pub fn watch(&'static self) {
        for (seg, root) in self.roots.iter().enumerate() {
            if on_usb(root) { continue; }   // l'écouter empêcherait de l'éjecter : il est relu régulièrement à la place
            let (tx, rx) = mpsc::channel::<(String, bool)>(); let tx2 = tx.clone();
            std::thread::spawn(move || loop { unsafe { self.listen(seg, root, &tx2, true); } std::thread::sleep(Duration::from_secs(60)); });
            std::thread::spawn(move || for (p, renamed) in rx { self.arrive(seg, p, renamed); });
            std::thread::spawn(move || {
                loop { unsafe { self.listen(seg, root, &tx, false); } self.ask(seg, Duration::from_secs(60)); std::thread::sleep(Duration::from_secs(60)); }
            });
        }
    }

    /// `edits` : écoute à part les documents modifiés, pour « aujourd'hui ». Y perdre un détail est sans gravité.
    unsafe fn listen(&self, seg: usize, root: &str, tx: &mpsc::Sender<(String, bool)>, edits: bool) {
        let Ok(h) = CreateFileW(&HSTRING::from(root), 1, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, None) else { return };
        let mut buf = vec![0u32; 16384];
        loop {
            let mut got = 0u32;
            if ReadDirectoryChangesW(h, buf.as_mut_ptr() as _, 65536, true, if edits { FILE_NOTIFY_CHANGE_LAST_WRITE } else { FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME }, Some(&mut got), None, None).is_err() { let _ = CloseHandle(h); return; }
            // trop de changements d'un coup, Windows a jeté le détail : on relit cette racine
            if got == 0 { if !edits { self.flooded(seg); } continue; }
            let mut p = 0usize;
            loop {
                let e = &*((buf.as_ptr() as *const u8).add(p) as *const FILE_NOTIFY_INFORMATION);
                if if edits { e.Action.0 == 3 } else { matches!(e.Action.0, 1 | 5) } {
                    let rel = String::from_utf16_lossy(std::slice::from_raw_parts(e.FileName.as_ptr(), e.FileNameLength as usize / 2));
                    if self.wanted(root, &rel) && (!edits || crate::content::is_doc(&rel)) { let _ = tx.send((join(root, &rel), e.Action.0 == 5)); }
                }
                if e.NextEntryOffset == 0 { break; }
                p += e.NextEntryOffset as usize;
            }
        }
    }
    fn wanted(&self, root: &str, rel: &str) -> bool {
        let drive = root.len() <= 3;
        !rel.split('\\').enumerate().any(|(i, s)| s.is_empty() || s.starts_with('~') || ignored(i == 0 && drive, s)) && !self.skipped(&join(root, rel))
    }

    /// Un nouveau venu. Un dossier arrive avec tout son contenu, que Windows n'annonce pas fichier par fichier.
    fn arrive(&self, seg: usize, path: String, renamed: bool) {
        let mut todo = vec![path]; let mut first = true;
        while let Some(p) = todo.pop() {
            let Ok(m) = fs::symlink_metadata(&p) else { first = false; continue };
            if m.file_type().is_symlink() { continue; }
            let Some((_, name)) = split(&p) else { continue };
            if !first && (name.starts_with('~') || (m.is_dir() && (ignored(false, name) || self.skipped(&p)))) { continue; }
            {
                let mut f = lock(&self.fresh);
                if f.len() >= MAX_FRESH { drop(f); self.flooded(seg); return; }
                f.insert(p.clone(), Fresh { norm: text::norm(name), at: Instant::now(), is_dir: m.is_dir(), day: day_of(&m) }); self.news.fetch_add(1, SeqCst);
            }
            if m.is_dir() {
                todo.extend(fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path().to_string_lossy().into_owned()));
                if first && renamed { self.ask(seg, Duration::from_secs(600)); }   // les anciens chemins encombrent l'index
            }
            first = false;
        }
    }

    // ---------- Recherche ----------

    pub fn search(&self, q: &Query, max: usize, stop: &(dyn Fn() -> bool + Sync)) -> Vec<Hit> {
        let now = today(); let mut res: Vec<Hit> = vec![];
        if q.tok.is_empty() && !q.filtered() { return res; }
        for (p, f) in lock(&self.fresh).iter() {
            let Some((dir, name)) = split(p) else { continue };
            let s = rate(&f.norm, || text::norm(dir), f.is_dir, f.day, now, q);
            if s > 0 { res.push(Hit { name: name.into(), dir: dir.into(), is_dir: f.is_dir, score: s }); }
        }
        let segs: Vec<Arc<Data>> = (0..self.roots.len()).map(|i| self.seg(i)).collect();
        // le mot le plus long filtre les noms ; les autres peuvent être dans le chemin
        let key = q.tok.iter().max_by_key(|t| t.len()).cloned().unwrap_or_default();
        let run = |k: &[u8], sq: bool| -> Vec<Hit> { segs.iter().flat_map(|d| sweep(d, k, sq, q, now, max * 6, stop)).collect() };
        let mut raw = run(&key, false);
        if raw.is_empty() && key.len() >= 4 { raw = run(&text::squeeze(&key), true); }
        res.extend(raw);
        res.sort_by(|a, b| b.score.cmp(&a.score));
        let (mut keep, mut seen) = (vec![], HashSet::new());
        for mut h in res {
            if keep.len() >= max || stop() { break; }
            if !seen.insert(lower(&h.full())) { continue; }
            if let Ok(m) = fs::symlink_metadata(h.full()) {
                h.is_dir = m.is_dir();
                if q.days.is_some_and(|(a, b)| { let d = day_of(&m); d < a || d > b }) { continue; }
                keep.push(h);
            }
        }
        keep
    }

    /// Tous les fichiers d'un type, avec leur date : sert à l'index du contenu.
    pub fn each(&self, exts: &[&str], new_only: bool, f: &mut dyn FnMut(String, u16)) {
        let now = today();
        let new: Vec<String> = lock(&self.fresh).iter().filter(|(_, x)| !x.is_dir && exts.iter().any(|e| x.norm.strip_suffix(e.as_bytes()).is_some_and(|r| r.ends_with(b".")))).map(|(p, _)| p.clone()).collect();
        for p in new { f(p, now); }
        if new_only { return; }
        for s in 0..self.roots.len() {
            let d = self.seg(s);
            for i in 0..d.dir.len() {
                if d.dir[i] & FOLDER != 0 { continue; }
                let n = &d.norm[d.off[i] as usize..d.off[i + 1] as usize];
                if n.iter().rposition(|&c| c == b'.').is_some_and(|p| exts.iter().any(|x| x.as_bytes() == &n[p + 1..])) { f(join(d.folder(i), &d.name(i)), d.day[i]); }
            }
        }
    }
}

fn bytes<T: Copy>(v: &[T]) -> &[u8] { unsafe { std::slice::from_raw_parts(v.as_ptr() as _, std::mem::size_of_val(v)) } }

fn squeezed(t: &[u8], k: &[u8]) -> bool {
    (0..t.len()).filter(|&p| t[p] == k[0]).any(|p| {
        let (mut j, mut q) = (1, p + 1);
        while j < k.len() && q < t.len() { if t[q] == k[j] { j += 1 } else if t[q] != t[q - 1] { break } q += 1; }
        j == k.len()
    })
}

fn sweep(d: &Data, key: &[u8], sq: bool, query: &Query, now: u16, max: usize, stop: &(dyn Fn() -> bool + Sync)) -> Vec<Hit> {
    let n = d.dir.len();
    if n == 0 { return vec![]; }
    let nt = if n < 20_000 { 1 } else { std::thread::available_parallelism().map_or(4, |n| n.get()).min(16) };
    let per = n / nt + 1;
    let finder = memchr::memmem::Finder::new(key);
    let part = |b: usize| -> Vec<(i32, usize)> {
        let (from, to) = ((b * per).min(n), ((b + 1) * per).min(n));
        let mut best: Vec<(i32, usize)> = vec![]; let mut floor = 0; let mut seen = 0u32;
        let mut take = |i: usize| -> bool {
            seen += 1; if seen % 512 == 0 && stop() { return false; }
            let s = rate(&d.norm[d.off[i] as usize..d.off[i + 1] as usize], || text::norm(d.folder(i)), d.dir[i] & FOLDER != 0, d.day[i], now, query);
            if s > floor {
                best.push((s, i));
                if best.len() > max * 4 { best.sort_unstable_by(|x, y| y.cmp(x)); best.truncate(max); floor = best[max - 1].0; }
            }
            true
        };
        if sq || key.is_empty() {
            for i in from..to { if (key.is_empty() || squeezed(&d.norm[d.off[i] as usize..d.off[i + 1] as usize], key)) && !take(i) { break; } }
        } else {
            let (mut p, end) = (d.off[from] as usize, d.off[to] as usize);
            while let Some(x) = finder.find(&d.norm[p..end]) {
                let at = p + x;
                let i = d.off.partition_point(|&o| o as usize <= at) - 1;
                // à cheval sur deux noms : fausse trouvaille
                if at + key.len() > d.off[i + 1] as usize { p = at + 1; continue; }
                if !take(i) { break; }
                p = d.off[i + 1] as usize;
            }
        }
        best.sort_unstable_by(|x, y| y.cmp(x)); best.truncate(max); best
    };
    let mut found: Vec<(i32, usize)> = if nt == 1 { part(0) } else {
        std::thread::scope(|sc| { let part = &part; let hs: Vec<_> = (0..nt).map(|b| sc.spawn(move || part(b))).collect(); hs.into_iter().filter_map(|h| h.join().ok()).flatten().collect() })
    };
    found.sort_unstable_by(|x, y| y.cmp(x)); found.truncate(max);
    found.into_iter().map(|(score, i)| Hit { name: d.name(i), dir: d.folder(i).into(), is_dir: d.dir[i] & FOLDER != 0, score }).collect()
}

fn on_usb(root: &str) -> bool {
    let Some(d) = root.get(..2).filter(|d| d.ends_with(':')) else { return false };
    unsafe {
        let Ok(h) = CreateFileW(&HSTRING::from(format!("\\\\.\\{d}")), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) else { return false };
        let ask = [0u32; 3]; let mut out = [0u32; 256];   // STORAGE_PROPERTY_QUERY → STORAGE_DEVICE_DESCRIPTOR, BusType à l'octet 28
        let ok = windows::Win32::System::IO::DeviceIoControl(h, windows::Win32::System::Ioctl::IOCTL_STORAGE_QUERY_PROPERTY, Some(ask.as_ptr() as _), 12, Some(out.as_mut_ptr() as _), 1024, None, None).is_ok();
        let _ = CloseHandle(h); ok && out[7] == 7
    }
}

pub fn fixed_drives() -> Vec<String> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8).filter(|i| mask >> i & 1 == 1).map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|d| unsafe { GetDriveTypeW(PCWSTR(HSTRING::from(d.as_str()).as_ptr())) } == 3).collect()
}

/// Bibliothèques SharePoint synchronisées par OneDrive.
pub fn sharepoint_roots() -> Vec<String> {
    let mut v: Vec<String> = vec![];
    if let Ok(k) = windows_registry::CURRENT_USER.open(r"Software\SyncEngines\Providers\OneDrive") {
        for n in k.keys().into_iter().flatten() {
            let Ok(s) = k.open(&n) else { continue };
            let (Ok(m), Ok(t)) = (s.get_string("MountPoint"), s.get_string("LibraryType")) else { continue };
            if matches!(t.as_str(), "teamsite" | "mysite") && fs::metadata(&m).is_ok() { v.push(m.trim_end_matches('\\').into()); }
        }
    }
    v.sort_by_key(|s| lower(s)); v.dedup_by_key(|s| lower(s));
    let all = v.clone();
    v.retain(|a| !all.iter().any(|b| a.len() > b.len() && lower(a).starts_with(&format!("{}\\", lower(b)))));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(tag: &str) -> (PathBuf, &'static FileIndex) {
        let base = std::env::temp_dir().join(format!("boussole-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("docs");
        fs::create_dir_all(root.join("Durand")).unwrap(); fs::create_dir_all(root.join("node_modules")).unwrap();
        for f in ["Attestation Urssaf 2026.pdf", "Durand/Facture décembre.pdf", "Durand/Facture décembre.xlsx", "node_modules/urssaf.js", "ab.txt", "cd.txt"] { fs::write(root.join(f), "").unwrap(); }
        let ix = Box::leak(Box::new(FileIndex::new(vec![root.to_string_lossy().into()], vec![], base.join("t.idx"))));
        ix.scan(&|_, _| ()); (base, ix)
    }
    fn q(ix: &FileIndex, s: &str) -> Vec<String> { ix.search(&Query::parse(s), 8, &|| false).into_iter().map(|h| h.name).collect() }
    fn soon(f: impl Fn() -> bool) -> bool { (0..100).any(|_| f() || { std::thread::sleep(Duration::from_millis(50)); false }) }
    #[test] fn trouve() {
        let (_, ix) = sample("a");
        assert_eq!(q(ix, "urssaf"), ["Attestation Urssaf 2026.pdf"]);
        assert_eq!(q(ix, "ursaf"), ["Attestation Urssaf 2026.pdf"]);
        assert_eq!(q(ix, "facture durand").len(), 2);
        assert!(q(ix, "txtcd").is_empty() && q(ix, "zzzz").is_empty() && q(ix, "").is_empty());
    }
    #[test] fn filtres() {
        let (_, ix) = sample("f");
        assert_eq!(q(ix, "facture excel"), ["Facture décembre.xlsx"]);
        assert_eq!(q(ix, "facture pdf aujourd'hui"), ["Facture décembre.pdf"]);
        assert!(q(ix, "facture hier").is_empty());
        assert_eq!(q(ix, "durand dossier"), ["Durand"]);
        assert_eq!(q(ix, "aujourd’hui").len(), 6);
        // l'index croit le fichier vieux, il vient d'être modifié : « aujourd'hui » le trouve quand même
        let mut d = Data::default(); std::mem::swap(&mut d, &mut Arc::try_unwrap(std::mem::take(&mut *ix.data[0].write().unwrap())).ok().unwrap()); d.day.iter_mut().for_each(|x| *x -= 90); ix.put(0, d);
        assert_eq!(q(ix, "facture pdf aujourd'hui"), ["Facture décembre.pdf"]);
        assert_eq!(Query::parse("pdf").tok, vec![b"pdf".to_vec()]);
    }
    #[test] fn cache_et_disparus() {
        let (b, ix) = sample("b");
        let two = FileIndex::new(ix.roots.clone(), vec![], ix.cache.clone());
        assert_eq!(two.load(), 1); assert_eq!(two.count(), ix.count()); assert_eq!(q(&two, "decembre").len(), 2);
        fs::remove_file(b.join("docs/Durand/Facture décembre.pdf")).unwrap();
        assert_eq!(q(&two, "decembre").len(), 1);
        for (i, bad) in [&b"casse"[..], &[4u8; 48], &[0xFF; 400], &[]].iter().enumerate() {
            fs::write(b.join(format!("t.0.9{i}.idx")), bad).unwrap();
            let three = FileIndex::new(ix.roots.clone(), vec![], ix.cache.clone());
            assert!(three.load() <= 1);   // jamais de plantage sur un cache abîmé
        }
    }
    #[test] fn arrivees_en_direct() {
        let (b, ix) = sample("c"); ix.watch(); std::thread::sleep(Duration::from_millis(300));
        let d = b.join("docs");
        fs::write(d.join("tout neuf.pdf"), "").unwrap();
        assert!(soon(|| q(ix, "tout neuf").len() == 1));
        fs::rename(d.join("Durand"), d.join("Gestion")).unwrap();   // le contenu suit le dossier renommé
        assert!(soon(|| ix.search(&Query::plain("facture"), 8, &|| false).iter().filter(|h| h.dir.ends_with("Gestion")).count() == 2));
        let out = b.join("ailleurs/sous"); fs::create_dir_all(&out).unwrap(); fs::write(out.join("bail glisse.docx"), "").unwrap();
        fs::rename(b.join("ailleurs"), d.join("ailleurs")).unwrap();
        assert!(soon(|| q(ix, "bail glisse").len() == 1));
        ix.scan(&|_, _| ());
        assert_eq!(q(ix, "bail glisse").len(), 1); assert_eq!(q(ix, "facture").len(), 2);
    }
    #[test] fn rafale_et_ajouts_pendant_la_relecture() {
        let (b, ix) = sample("d"); ix.watch(); std::thread::sleep(Duration::from_millis(300));
        let d = b.join("docs"); let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| while !stop.load(SeqCst) { ix.scan(&|_, _| ()); });
            for k in 0..20 { fs::create_dir(d.join(format!("lot{k}"))).unwrap(); for i in 0..100 { fs::write(d.join(format!("lot{k}/piece{k}x{i}.txt")), "").unwrap(); } }
            stop.store(true, SeqCst);
        });
        let all = || (0..20).all(|k| (0..100).step_by(9).all(|i| q(ix, &format!("piece{k}x{i}.txt")).iter().any(|n| *n == format!("piece{k}x{i}.txt"))));
        assert!(soon(all), "fichiers oubliés");
    }
}
