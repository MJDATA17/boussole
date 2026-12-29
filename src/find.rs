//! Mélange onglets, fenêtres, applications, réglages et fichiers dans une seule liste.
use crate::{content::Content, index::{FileIndex, Query}, pics::{fav_key, Want}, sources::{self, AppItem, TabItem}, text};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)] pub enum Act { App(String), File(String), Tab(Arc<TabItem>), Win(isize), Setting(&'static str), More(&'static str) }
#[derive(Clone)] pub struct Row { pub title: String, pub sub: String, pub kind: &'static str, pub icon: String, pub fav: String, pub score: i32, pub act: Act }
impl Row {
    pub fn want(&self) -> Option<Want> {
        match &self.act { Act::Tab(t) => Some(Want::Tab(t.hwnd, t.title.clone())), Act::Win(h) => Some(Want::Win(*h)), Act::File(f) => Some(Want::File(f.clone())), _ => None }
    }
}
pub const FOLDER: &str = "<dossier>";
pub const ROWS: usize = 9;
/// Liste complète d'une catégorie : au-delà, mieux vaut préciser la recherche.
pub const ALL: usize = 300;

#[derive(Clone, Default)]
pub struct Habits { pub uses: HashMap<String, i32>, pub pins: HashSet<String>, file: PathBuf }
impl Habits {
    pub fn load(file: PathBuf) -> Self {
        let mut h = Habits { file, ..Default::default() };
        for l in std::fs::read_to_string(&h.file).unwrap_or_default().lines() {
            let p: Vec<_> = l.splitn(3, '\t').collect();
            if let [n, pin, id] = p[..] { if let Ok(n) = n.parse() { h.uses.insert(id.into(), n); } if pin == "1" { h.pins.insert(id.into()); } }
        }
        h
    }
    pub fn save(&self) {
        let ids: HashSet<_> = self.uses.keys().chain(&self.pins).collect();
        let s: String = ids.iter().map(|i| format!("{}\t{}\t{i}\n", self.uses.get(*i).unwrap_or(&0), self.pins.contains(*i) as i32)).collect();
        let tmp = self.file.with_extension("tmp");
        if std::fs::write(&tmp, s).is_ok() { let _ = std::fs::rename(tmp, &self.file); }
    }
    // notre compteur suffit à lui seul le jour où celui de Windows change
    fn runs(&self, a: &AppItem) -> i32 { a.runs.saturating_add(self.uses.get(&a.id).unwrap_or(&0).saturating_mul(5)) }
}

fn app_row(a: &AppItem, score: i32) -> Row {
    Row { title: a.name.clone(), sub: "Ouvrir l’application".into(), kind: "Applications", icon: format!("shell:AppsFolder\\{}", a.id), fav: String::new(), score, act: Act::App(a.id.clone()) }
}

pub fn favourites(h: &Habits) -> Vec<Row> {
    let apps = sources::apps();
    let mut v: Vec<_> = apps.iter().map(|a| (h.pins.contains(&a.id), h.runs(a), a)).filter(|x| x.0 || x.1 > 0).collect();
    v.sort_by(|a, b| (b.0, b.1, b.2.last).cmp(&(a.0, a.1, a.2.last)));
    v.iter().take(8).map(|x| app_row(x.2, x.1)).collect()
}

pub fn find(q: &str, files: &FileIndex, texts: &Content, share_roots: &[String], share: bool, only: Option<&'static str>, h: &Habits, stop: &(dyn Fn() -> bool + Sync)) -> Vec<Row> {
    let tok = text::tokens(q); if tok.is_empty() { return vec![]; }
    let mut res = vec![];
    let tabs = sources::tabs();
    let mut order: Vec<(&str, isize)> = vec![];
    for t in tabs.iter() { if !order.contains(&(t.browser, t.hwnd)) { order.push((t.browser, t.hwnd)); } }
    for t in tabs.iter() {
        let s = text::score(&text::norm(&format!("{} | {}", t.title, t.browser)), &tok);
        if s == 0 { continue; }
        let num = order.iter().filter(|o| o.0 == t.browser).position(|o| o.1 == t.hwnd).unwrap_or(0) + 1;
        let sub = if num > 1 { format!("Dans {}, fenêtre {num}", t.browser) } else { format!("Dans {}", t.browser) };
        res.push(Row { title: t.title.clone(), sub, kind: "Onglets", icon: t.exe.clone(), fav: fav_key(t.browser, &t.title), score: s + 12, act: Act::Tab(t.clone()) });
    }
    for w in sources::wins().iter().filter(|w| !order.iter().any(|o| o.1 == w.hwnd)) {
        let app = sources::pretty(&w.exe);
        let s = text::score(&text::norm(&format!("{} | {app}", w.title)), &tok);
        if s > 0 { res.push(Row { title: w.title.clone(), sub: format!("{app}, déjà ouvert"), kind: "Ouverts en ce moment", icon: w.exe.clone(), fav: String::new(), score: s + 8, act: Act::Win(w.hwnd) }); }
    }
    for a in sources::apps().iter() {
        let s = text::score(&a.norm, &tok);
        if s > 0 { res.push(app_row(a, s + (h.runs(a) / 4).min(15))); }
    }
    for (name, words, uri) in sources::SETTINGS {
        let s = text::score(&text::norm(&format!("{name} {words}")), &tok);
        if s >= 80 { res.push(Row { title: name.into(), sub: "Réglage de Windows".into(), kind: "Réglages", icon: "shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel".into(), fav: String::new(), score: s - 12, act: Act::Setting(uri) }); }
    }
    if tok.iter().any(|t| t.len() >= 2) {
        let want = Query::parse(q); let mut seen = HashSet::new();
        let max = if only.is_some() { ALL } else { ROWS + 1 };
        let mut names = files.search(&want, max, stop);
        // « rapport image.docx » : si le filtre ne donne rien, on prend les mots au pied de la lettre
        if names.is_empty() && want.filtered() { names = files.search(&Query::plain(q), max, stop); }
        let mut row = |f: crate::index::Hit, kind, score| { let full = f.full(); if seen.insert(crate::index::lower(&full)) { res.push(Row { title: f.name, sub: f.dir, kind, icon: if f.is_dir { FOLDER.into() } else { full.clone() }, fav: String::new(), score, act: Act::File(full) }); } };
        for f in names { let s = (f.score / 10).min(125); row(f, if share { "Fichiers SharePoint" } else { "Fichiers" }, s); }
        for f in texts.search(&want, share_roots, share, max) { let s = 20 + f.score / 2; row(f, "Dans le texte des documents", s); }
    }
    // groupes rangés par leur meilleur résultat, chacun son tour
    res.sort_by(|a, b| b.score.cmp(&a.score));
    let mut groups: Vec<Vec<Row>> = vec![];
    for r in res { match groups.iter_mut().find(|g| g[0].kind == r.kind) { Some(g) => g.push(r), None => groups.push(vec![r]) } }
    if let Some(k) = only { return groups.into_iter().find(|g| g[0].kind == k).unwrap_or_default(); }
    let mut take = vec![0; groups.len()]; let mut left = ROWS;
    for _ in 0..ROWS { for (g, t) in groups.iter().zip(&mut take) { if left > 0 && *t < g.len() { *t += 1; left -= 1; } } }
    groups.into_iter().zip(take).flat_map(|(mut g, t)| {
        if g.len() > t { let k = g[0].kind; g.truncate(t); g.push(Row { title: "Voir plus".into(), sub: String::new(), kind: k, icon: String::new(), fav: String::new(), score: 0, act: Act::More(k) }); } g
    }).collect()
}
