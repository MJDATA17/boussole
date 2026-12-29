//! Recherche dans le TEXTE des documents. Coupée par défaut.
//! L'extraction passe par les lecteurs de Windows (IFilter), dans un processus à part : un document
//! piégé ou abîmé peut le faire tomber sans toucher à la barre. On garde les mots distincts, pas les phrases.
use crate::index::{lower, today, Blob, FileIndex, Hit, Query};
use crate::{lock, text};
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::os::windows::{fs::MetadataExt, process::CommandExt};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::Duration;
use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::Storage::IndexServer::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::{PropertiesSystem::IInitializeWithStream, SHCreateStreamOnFileEx};

const EXTS: [&str; 14] = ["pdf", "docx", "doc", "xlsx", "xlsm", "xls", "pptx", "ppt", "odt", "ods", "rtf", "txt", "md", "csv"];
const MAX_FILE: u64 = 60 << 20;
const MAX_WORDS: usize = 40_000;
pub fn is_doc(p: &str) -> bool { p.rsplit_once('.').is_some_and(|(_, e)| { let e = lower(e); EXTS.contains(&e.as_str()) || matches!(e.as_str(), "jpg" | "jpeg" | "png" | "msg" | "eml" | "zip") }) }
/// Fichier « en ligne seulement » : l'ouvrir le téléchargerait.
pub fn online_only(attr: u32) -> bool { attr & (0x1000 | 0x40000 | 0x400000) != 0 }

// Enregistrement : longueur totale u32 | empreinte u64 | longueur du chemin u32 | chemin | \nmot\nmot...\n
const HEAD: usize = 16;
#[derive(Clone, Copy)] struct Rec { at: usize, len: usize }
#[derive(Default)] struct Book { bytes: Blob, recs: Vec<Rec> }

pub struct Content { file: PathBuf, book: RwLock<Arc<Book>>, seen: Mutex<HashMap<u64, u64>>, io: Mutex<()>, pub on: AtomicBool }

fn key(p: &str) -> u64 { let mut h = std::collections::hash_map::DefaultHasher::new(); lower(p).hash(&mut h); h.finish() }
fn stamp(m: &fs::Metadata) -> u64 { m.last_write_time() ^ m.len().rotate_left(40) }

fn parse(b: &[u8]) -> (Vec<Rec>, usize) {
    let (mut v, mut p) = (vec![], 0);
    while p + HEAD <= b.len() {
        let n = u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize;
        let l = u32::from_le_bytes(b[p + 12..p + 16].try_into().unwrap()) as usize;
        if n < HEAD + l || p + n > b.len() || std::str::from_utf8(&b[p + HEAD..p + HEAD + l]).is_err() { break; }
        v.push(Rec { at: p, len: n }); p += n;
    }
    (v, p)
}
impl Book {
    fn path(&self, r: Rec) -> &str { let l = u32::from_le_bytes(self.bytes[r.at + 12..r.at + 16].try_into().unwrap()) as usize; std::str::from_utf8(&self.bytes[r.at + HEAD..r.at + HEAD + l]).unwrap_or("") }
    fn stamp(&self, r: Rec) -> u64 { u64::from_le_bytes(self.bytes[r.at + 4..r.at + 12].try_into().unwrap()) }
    fn words(&self, r: Rec) -> &[u8] { &self.bytes[r.at + HEAD + self.path(r).len()..r.at + r.len] }
}

impl Content {
    pub fn new(file: PathBuf) -> Self { Content { file, book: Default::default(), seen: Default::default(), io: Mutex::new(()), on: AtomicBool::new(false) } }
    pub fn count(&self) -> usize { self.book.read().unwrap_or_else(|e| e.into_inner()).recs.len() }

    pub fn load(&self) { self.load_and(true) }
    pub fn load_only(&self) { self.load_and(false) }
    /// Relit le carnet ; une fin de fichier abîmée est coupée, les fiches périmées sont enlevées.
    fn load_and(&self, tidy: bool) { let _io = lock(&self.io); self.reload(tidy, None); }
    /// `keep` : clés des documents encore présents ; les autres fiches sont effacées.
    fn reload(&self, tidy: bool, alive: Option<&dyn Fn(u64, &str) -> bool>) {
        let map = || File::open(&self.file).and_then(|f| Blob::map(&f)).unwrap_or_default();
        *self.book.write().unwrap_or_else(|e| e.into_inner()) = Default::default();   // libère l'ancien fichier mappé
        let mut bytes = map();
        let (recs, end) = parse(&bytes);
        if tidy && end < bytes.len() { bytes = Blob::default(); let _ = OpenOptions::new().write(true).open(&self.file).and_then(|f| f.set_len(end as u64)); }
        if end > 0 && bytes.is_empty() { bytes = map(); }
        if bytes.len() < end { return; }
        let mut last: HashMap<u64, Rec> = HashMap::new();
        let b = Book { bytes, recs };
        for &r in &b.recs { last.insert(key(b.path(r)), r); }
        let old = last.len(); if let Some(f) = alive { last.retain(|k, r| f(*k, b.path(*r))); } let gone = old - last.len();
        let mut keep: Vec<Rec> = last.values().copied().collect(); keep.sort_by_key(|r| r.at);
        let seen = last.iter().map(|(k, r)| (*k, b.stamp(*r))).collect();
        // un cinquième de fiches périmées : on recopie les bonnes
        let book = if gone > 0 || tidy && b.recs.len() > keep.len() + keep.len() / 5 {
            let mut n = Vec::new(); for r in &keep { n.extend_from_slice(&b.bytes[r.at..r.at + r.len]); }
            let tmp = self.file.with_extension("tmp"); let recs = parse(&n).0; drop(b);
            if fs::write(&tmp, &n).and_then(|_| fs::rename(&tmp, &self.file)).is_ok() { let m = map(); if m.len() == n.len() { Book { bytes: m, recs } } else { Book { bytes: Blob::Mem(n), recs } } } else { Book { bytes: Blob::Mem(n), recs } }
        } else { Book { bytes: b.bytes, recs: keep } };
        *lock(&self.seen) = seen;
        *self.book.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(book);
    }
    fn append(&self, new: &[u8]) -> io::Result<()> {
        let mut f = OpenOptions::new().create(true).append(true).open(&self.file)?;
        f.seek(SeekFrom::End(0))?; f.write_all(new)
    }

    pub fn forget(&self) {
        let _io = lock(&self.io);   // attend la fin d'une écriture en cours : rien ne sera réécrit après
        for _ in 0..50 {
            *self.book.write().unwrap_or_else(|e| e.into_inner()) = Default::default(); lock(&self.seen).clear();
            let _ = fs::remove_file(self.file.with_extension("tmp"));
            if fs::remove_file(&self.file).is_ok() || !self.file.exists() { return; }
            std::thread::sleep(Duration::from_millis(100));   // une recherche lit encore le carnet
        }
    }

    pub fn search(&self, q: &Query, share: &[String], want_share: bool, max: usize) -> Vec<Hit> {
        if q.tok.is_empty() || !self.on.load(Relaxed) || q.tok.iter().all(|t| t.len() < 3) { return vec![]; }
        let book = self.book.read().unwrap_or_else(|e| e.into_inner()).clone();
        let keys: Vec<Vec<u8>> = q.tok.iter().map(|t| [b"\n", &t[..]].concat()).collect();
        let finders: Vec<_> = keys.iter().map(|k| memchr::memmem::Finder::new(k)).collect();
        let roots: Vec<String> = share.iter().map(|s| format!("{}\\", lower(s))).collect();
        let nt = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8);
        let per = book.recs.len() / nt + 1;
        let mut v: Vec<(i32, Rec)> = std::thread::scope(|sc| {
            let hs: Vec<_> = book.recs.chunks(per).map(|c| { let (book, finders, keys, roots) = (&book, &finders, &keys, &roots); sc.spawn(move || {
                let mut out = vec![];
                for &r in c {
                    let w = book.words(r); let mut s = 0;
                    if !finders.iter().zip(keys).all(|(f, k)| f.find(w).is_some_and(|p| { if w.get(p + k.len()) == Some(&b'\n') { s += 30; } true })) { continue; }
                    let p = lower(book.path(r));
                    if roots.iter().any(|x| p.starts_with(x.as_str())) != want_share { continue; }
                    out.push((s / keys.len() as i32, r));
                }
                out
            }) }).collect();
            hs.into_iter().filter_map(|h| h.join().ok()).flatten().collect()
        });
        // à égalité, les plus récents d'abord : le carnet commence par eux au premier passage
        v.sort_by_key(|(s, r)| (-s, r.at)); v.truncate(400);
        let now = today(); let mut hits: Vec<Hit> = vec![];
        for (s, r) in v {
            let p = book.path(r); let Some((dir, name)) = p.rsplit_once('\\') else { continue };
            let Ok(m) = fs::symlink_metadata(p) else { continue };
            let day = crate::index::day_of(&m);
            if q.days.is_some_and(|(a, b)| day < a || day > b) || q.dirs { continue; }
            if q.exts.is_some_and(|e| !e.iter().any(|x| lower(name).ends_with(&format!(".{x}")))) { continue; }
            hits.push(Hit { name: name.into(), dir: dir.into(), is_dir: false, score: s + match now.saturating_sub(day) { 0..=7 => 15, 8..=60 => 10, 61..=400 => 5, _ => 0 } });
        }
        hits.sort_by_key(|h| -h.score); hits.truncate(max); hits
    }

    /// Passe en fond, tant que l'option est active. Un document à la fois, jamais sur batterie.
    pub fn serve(&'static self, sets: [&'static FileIndex; 2]) {
        std::thread::spawn(move || {
            unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN); }
            if !self.on.load(Relaxed) && self.file.exists() { self.forget(); }   // coupé pendant que Boussole était fermée
            let mut loaded = false; let mut done = (usize::MAX, usize::MAX);
            loop {
                if !self.on.load(Relaxed) { done = (usize::MAX, usize::MAX); std::thread::sleep(Duration::from_secs(2)); continue; }
                if !loaded { self.load(); loaded = true; }
                if on_battery() || !sets.iter().all(|s| s.whole()) { std::thread::sleep(Duration::from_secs(5)); continue; }
                // rien de neuf : rien à faire. Des arrivées : elles seules. Une relecture terminée : tout.
                let now = (sets.iter().map(|s| s.turn.load(Relaxed)).sum(), sets.iter().map(|s| s.news.load(Relaxed)).sum());
                if now == done { std::thread::sleep(Duration::from_secs(20)); continue; }
                let all = now.0 != done.0; done = now;
                let mut list: Vec<(u16, String)> = vec![];
                for s in sets { s.each(&EXTS, !all, &mut |p, d| list.push((d, p))); }
                list.sort_by(|a, b| b.0.cmp(&a.0));
                if all {   // documents supprimés, déplacés ou exclus : leurs mots partent aussi
                    let have: std::collections::HashSet<u64> = list.iter().map(|x| key(&x.1)).collect();
                    let _io = lock(&self.io); if self.on.load(Relaxed) { self.reload(true, Some(&|k, p| have.contains(&k) || p.get(..3).is_some_and(|d| fs::metadata(d).is_err()))); }
                }
                self.pass(list.into_iter().map(|x| x.1), &mut Reader::new("--extraire", 25));
                for _ in 0..30 { if !self.on.load(Relaxed) { done = (usize::MAX, usize::MAX); break; } std::thread::sleep(Duration::from_secs(2)); }
            }
        });
    }

    fn pass(&self, list: impl Iterator<Item = String>, rd: &mut Reader) {
        let (mut new, mut n) = (vec![], 0);
        for p in list {
            if !self.on.load(Relaxed) { break; }
            let Ok(m) = fs::symlink_metadata(&p) else { continue };
            if online_only(m.file_attributes()) || m.len() == 0 || m.len() > MAX_FILE { continue; }
            let (k, st) = (key(&p), stamp(&m));
            if lock(&self.seen).get(&k) == Some(&st) { continue; }
            while on_battery() && self.on.load(Relaxed) { std::thread::sleep(Duration::from_secs(30)); }
            let words = rd.read(&p);
            lock(&self.seen).insert(k, st);   // même en échec : pas de nouvel essai tant que le fichier ne change pas
            new.extend(((HEAD + p.len() + words.len()) as u32).to_le_bytes()); new.extend(st.to_le_bytes()); new.extend((p.len() as u32).to_le_bytes());
            new.extend(p.as_bytes()); new.extend(words); n += 1;
            if n % 200 == 0 { self.flush(&mut new); }
        }
        self.flush(&mut new);
    }
    fn flush(&self, new: &mut Vec<u8>) {
        if new.is_empty() { return; }
        { let _io = lock(&self.io); if self.on.load(Relaxed) && self.append(new).is_ok() { self.reload(true, None); } }
        new.clear();
    }
}

fn on_battery() -> bool {
    let mut s = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut s).is_ok() && s.ACLineStatus == 0 }
}

/// Le processus d'extraction, relancé s'il tombe ou s'il s'endort.
pub struct Reader { child: Option<(Child, mpsc::Receiver<Vec<u8>>)>, arg: &'static str, wait: u64 }
impl Reader {
    pub fn new(arg: &'static str, wait: u64) -> Self { Reader { child: None, arg, wait } }
    fn start(arg: &str, calm: bool) -> io::Result<(Child, mpsc::Receiver<Vec<u8>>)> {
        let mut c = Command::new(std::env::current_exe()?).arg(arg).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0 | if calm { IDLE_PRIORITY_CLASS.0 } else { 0 }).spawn()?;
        let mut out = c.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || loop {
            let mut n = [0; 4]; if out.read_exact(&mut n).is_err() { return; }
            let n = u32::from_le_bytes(n) as usize; if n > 8 << 20 { return; }
            let mut b = vec![0; n]; if out.read_exact(&mut b).is_err() || tx.send(b).is_err() { return; }
        });
        Ok((c, rx))
    }
    pub fn read(&mut self, p: &str) -> Vec<u8> {
        if self.child.is_none() { self.child = Self::start(self.arg, self.arg == "--extraire").ok(); }
        let Some((c, rx)) = &mut self.child else { return vec![] };
        let sent = c.stdin.as_mut().is_some_and(|i| i.write_all(format!("{p}\n").as_bytes()).and_then(|_| i.flush()).is_ok());
        if sent { if let Ok(b) = rx.recv_timeout(Duration::from_secs(self.wait)) { return b; } }
        self.stop(); vec![]
    }
    pub fn stop(&mut self) { if let Some((mut c, _)) = self.child.take() { let _ = c.kill(); let _ = c.wait(); } }
}
impl Drop for Reader { fn drop(&mut self) { self.stop() } }

/// Le côté extraction : un chemin par ligne en entrée, les mots en sortie.
pub fn extract_loop() { answer(|l| words(&extract(l))) }
pub fn answer(f: impl Fn(&str) -> Vec<u8>) {
    unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
    // Lecture à part : si Boussole s'en va pendant qu'un fichier bloque, ce processus s'arrête quand même.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || { for l in io::stdin().lock().lines() { let Ok(l) = l else { break }; if tx.send(l).is_err() { break; } } std::process::exit(0) });
    let mut out = io::stdout().lock();
    for l in rx {
        let w = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&l))).unwrap_or_default();
        if out.write_all(&(w.len() as u32).to_le_bytes()).and_then(|_| out.write_all(&w)).and_then(|_| out.flush()).is_err() { return; }
    }
}

fn words(t: &str) -> Vec<u8> {
    let n = text::norm(t); let mut set = BTreeSet::new();
    for w in n.split(|c| !c.is_ascii_alphanumeric()) { if (3..=40).contains(&w.len()) { set.insert(w); if set.len() >= MAX_WORDS { break; } } }
    if set.is_empty() { return vec![]; }
    let mut v = vec![b'\n']; for w in set { v.extend_from_slice(w); v.push(b'\n'); } v
}

/// Le lecteur que Windows associe à l'extension. Les récents (PDF) s'ouvrent sur un flux, les anciens (Office) sur un fichier.
unsafe fn open_filter(p: &str, ext: &str) -> Option<IFilter> {
    let start = |f: &IFilter| { let mut fl = 0; let how = (IFILTER_INIT_CANON_PARAGRAPHS.0 | IFILTER_INIT_CANON_SPACES.0 | IFILTER_INIT_APPLY_INDEX_ATTRIBUTES.0) as u32;
        (Interface::vtable(f).Init)(f.as_raw(), how, 0, std::ptr::null(), &mut fl) == 0 };
    let val = |k: String| windows_registry::CLASSES_ROOT.open(k).and_then(|k| k.get_string("")).ok();
    let id = val(format!("{ext}\\PersistentHandler")).and_then(|h| val(format!("CLSID\\{h}\\PersistentAddinsRegistered\\{{89BCB740-6119-101A-BCB7-00DD010655AF}}"))).and_then(|c| CLSIDFromString(&HSTRING::from(c)).ok());
    if let Some(id) = id {
        if let Ok(u) = CoCreateInstance::<_, windows::core::IUnknown>(&id, None, CLSCTX_INPROC_SERVER) {
            let ready = match u.cast::<IInitializeWithStream>() {
                Ok(i) => SHCreateStreamOnFileEx(&HSTRING::from(p), 0x40, 0, false, None).and_then(|st| i.Initialize(&st, 0)).is_ok(),   // lecture, sans bloquer les autres
                Err(_) => u.cast::<IPersistFile>().and_then(|i| i.Load(&HSTRING::from(p), STGM(0x40))).is_ok(),
            };
            if ready { if let Ok(f) = u.cast::<IFilter>() { if start(&f) { return Some(f); } } }
        }
    }
    let mut raw = std::ptr::null_mut();
    if LoadIFilter(&HSTRING::from(p), None, &mut raw).is_err() || raw.is_null() { return None; }
    let f = IFilter::from_raw(raw); start(&f).then_some(f)
}

pub fn extract(p: &str) -> String {
    let ext = p.rsplit('.').next().map(lower).unwrap_or_default();
    if matches!(ext.as_str(), "txt" | "md" | "csv") {
        let mut b = vec![]; if let Ok(f) = File::open(p) { let _ = f.take(2 << 20).read_to_end(&mut b); }
        if b.starts_with(&[0xFF, 0xFE]) { return String::from_utf16_lossy(&b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()); }
        return match String::from_utf8(b) { Ok(s) => s, Err(e) => e.into_bytes().iter().map(|&c| c as char).collect() };   // vieux fichiers Windows
    }
    if matches!(ext.as_str(), "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "odt" | "ods" | "odp") {
        let mut b = vec![]; if let Ok(f) = File::open(p) { let _ = f.take(64 << 20).read_to_end(&mut b); }
        return crate::office::text(&b, &ext).unwrap_or_default();
    }
    let mut out = String::new();
    unsafe {
        let Some(f) = open_filter(p, &format!(".{ext}")) else { return out };
        let mut buf = vec![0u16; 8192]; let mut miss = 0;
        while out.len() < 4 << 20 {
            let mut st = STAT_CHUNK::default(); let r = f.GetChunk(&mut st);
            if r != 0 { miss += 1; if miss > 50 || r == 0x8004_1700_u32 as i32 { break; } continue; }
            if st.flags.0 & CHUNK_TEXT.0 == 0 { continue; }
            loop {
                let mut n = buf.len() as u32 - 1; let r = f.GetText(&mut n, PWSTR(buf.as_mut_ptr()));
                if r < 0 { break; }
                out.push_str(&String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]));
                if n == 0 || out.len() > 4 << 20 { break; }
            }
            out.push(' ');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rec(p: &str, w: &str) -> Vec<u8> { let w = words(w); let mut n = ((HEAD + p.len() + w.len()) as u32).to_le_bytes().to_vec(); n.extend(7u64.to_le_bytes()); n.extend((p.len() as u32).to_le_bytes()); n.extend(p.as_bytes()); n.extend(w); n }
    #[test] fn carnet() {
        let d = std::env::temp_dir().join(format!("boussole-test-texte-{}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap();
        let a = d.join("bail.txt"); fs::write(&a, "x").unwrap(); let a = a.to_string_lossy().into_owned();
        let c = Content::new(d.join("texte.bin")); c.on.store(true, Relaxed);
        let mut b = rec(&a, "ancien texte"); b.extend(rec(&a, "Le locataire règle la caution à Déclaration")); b.extend(rec(r"C:\parti\efface.txt", "caution"));
        b.extend([9, 9, 9]);   // écriture coupée net
        fs::write(&c.file, &b).unwrap(); c.load();
        let q = |s: &str| c.search(&Query::plain(s), &[], false, 8).len();
        assert_eq!((q("caution"), q("declaration locataire"), q("ancien"), q("caution absente"), q("aution")), (1, 1, 0, 0, 0));
        c.append(&rec(&a, "loyer")).unwrap(); c.load(); assert_eq!((q("loyer"), q("caution")), (1, 0));
        let s = d.to_string_lossy().into_owned();
        assert_eq!(c.search(&Query::plain("loyer"), &[s.clone()], true, 8).len(), 1); assert_eq!(c.search(&Query::plain("loyer"), &[s], false, 8).len(), 0);
        c.on.store(false, Relaxed); assert_eq!(q("loyer"), 0);
        // documents partis, puis option coupée : plus rien sur le disque
        c.on.store(true, Relaxed); c.reload(true, Some(&|_, _| false)); assert_eq!((q("loyer"), c.count()), (0, 0));
        let mut late = rec(&a, "secret"); c.on.store(false, Relaxed); c.forget(); c.flush(&mut late); assert!(!c.file.exists());
    }
    #[test] fn texte_brut() {
        let d = std::env::temp_dir().join(format!("boussole-test-brut-{}.txt", std::process::id()));
        fs::write(&d, b"R\xE9glement de copropri\xE9t\xE9").unwrap();
        assert!(memchr::memmem::find(&words(&extract(&d.to_string_lossy())), b"\ncopropriete\n").is_some()); let _ = fs::remove_file(d);
    }
}
