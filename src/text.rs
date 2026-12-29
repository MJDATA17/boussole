//! Comparaison de texte : sans accents, sans majuscules, tolérante à une faute de frappe.
use std::sync::LazyLock;

static MAP: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..=0xFFFFu32)
        .map(|c| match char::from_u32(c) {
            Some(ch) if ch.is_ascii() => ch.to_ascii_lowercase() as u8,
            Some('À'..='Å' | 'à'..='å') => b'a',
            Some('Ç' | 'ç') => b'c',
            Some('È'..='Ë' | 'è'..='ë') => b'e',
            Some('Ì'..='Ï' | 'ì'..='ï') => b'i',
            Some('Ñ' | 'ñ') => b'n',
            Some('Ò'..='Ö' | 'ò'..='ö' | 'Ø' | 'ø' | 'Œ' | 'œ') => b'o',
            Some('Ù'..='Ü' | 'ù'..='ü') => b'u',
            Some('Ý' | 'ý' | 'ÿ') => b'y',
            Some('’' | '‘') => b'\'',
            Some('–' | '—') => b'-',
            Some('\u{a0}' | '\u{202f}') => b' ',
            _ => 1,
        })
        .collect()
});

pub fn fold(c: u16) -> u8 { MAP[c as usize] }
pub fn norm(s: &str) -> Vec<u8> { s.encode_utf16().map(fold).collect() }
pub fn tokens(s: &str) -> Vec<Vec<u8>> {
    norm(s).split(|&c| c == b' ').filter(|t| !t.is_empty()).map(|t| t.to_vec()).collect()
}
pub fn squeeze(s: &[u8]) -> Vec<u8> { let mut v = s.to_vec(); v.dedup(); v }

/// Au plus une faute : lettre en trop, manquante, changée, ou deux lettres inversées.
fn near(a: &[u8], b: &[u8]) -> bool {
    if a.len().abs_diff(b.len()) > 1 { return false; }
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[i..], &b[i..]);
    let j = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[..a.len() - j], &b[..b.len() - j]);
    (a.len() <= 1 && b.len() <= 1) || (a.len() == 2 && b.len() == 2 && a[0] == b[1] && a[1] == b[0])
}

/// 0 = ne correspond pas. Tous les mots tapés doivent être trouvés.
pub fn score(t: &[u8], tokens: &[Vec<u8>]) -> i32 {
    let mut total = 0;
    for k in tokens {
        let mut best = 0;
        for p in memchr::memmem::find_iter(t, k) {
            let mut s = if p == 0 { 110 } else if !t[p - 1].is_ascii_alphanumeric() { 100 } else { 60 };
            if s >= 100 && t.get(p + k.len()).map_or(true, |c| !c.is_ascii_alphanumeric()) { s += 20; }
            best = best.max(s);
        }
        if best == 0 && k.len() >= 4 {
            let sk = squeeze(k);
            for w in t.split(|c| !c.is_ascii_alphanumeric()).filter(|w| w.len() >= 3) {
                if squeeze(w).starts_with(&sk) { best = best.max(80); }
                else if near(w, k) || (w.len() > k.len() && near(&w[..k.len()], k)) { best = best.max(50); }
            }
        }
        if best == 0 { return 0; }
        total += best;
    }
    if tokens.is_empty() { 0 } else { total / tokens.len() as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(t: &str, q: &str) -> i32 { score(&norm(t), &tokens(q)) }
    #[test] fn faute_de_frappe() {
        assert!(s("Accueil - Urssaf.fr", "ursaf") > 0);
        assert!(s("Accueil - Urssaf.fr", "urssfa") > 0);
        assert!(s("Accueil - Urssaf.fr", "URSSAF") > s("Accueil - Urssaf.fr", "ursaf"));
    }
    #[test] fn accents() { assert!(s("Déclaration sociale", "declaration") > 0); assert!(s("declaration", "Déclaration") > 0); }
    #[test] fn tous_les_mots() { assert!(s("Urssaf | Firefox", "urssaf firefox") > 0); assert_eq!(s("Urssaf | Firefox", "urssaf chrome"), 0); }
    #[test] fn pas_de_faux_positif() { assert_eq!(s("Facture octobre.pdf", "urssaf"), 0); assert_eq!(s("", "abc"), 0); }
}
