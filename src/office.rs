//! Texte des fichiers Office modernes et LibreOffice : des zips d'XML, lus sans dépendre des lecteurs installés.
use miniz_oxide::inflate::decompress_to_vec_with_limit;

const PART: usize = 16 << 20;   // taille dépliée acceptée par morceau
const ALL: usize = 4 << 20;     // texte gardé par document

fn n16(b: &[u8], i: usize) -> Option<usize> { Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize) }
fn n32(b: &[u8], i: usize) -> Option<usize> { Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize) }

fn wanted(ext: &str, n: &str) -> bool {
    n.ends_with(".xml") && match ext {
        "docx" | "docm" => n == "word/document.xml" || ["word/header", "word/footer", "word/footnotes"].iter().any(|p| n.starts_with(p)),
        "xlsx" | "xlsm" => n == "xl/sharedStrings.xml" || n == "xl/workbook.xml" || n.starts_with("xl/worksheets/sheet"),
        "pptx" => n.starts_with("ppt/slides/slide") || n.starts_with("ppt/notesSlides/notes"),
        _ => n == "content.xml",
    }
}

/// None si ce n'est pas un zip lisible.
pub fn text(z: &[u8], ext: &str) -> Option<String> {
    let from = z.len().saturating_sub(66_000);
    let end = from + memchr::memmem::rfind(&z[from..], b"PK\x05\x06")?;
    let (count, mut at) = (n16(z, end + 10)?, n32(z, end + 16)?); let mut out = String::new();
    for _ in 0..count.min(20_000) {
        if z.get(at..at + 4)? != b"PK\x01\x02" { break; }
        let (how, size, nl, xl, cl, pos) = (n16(z, at + 10)?, n32(z, at + 20)?, n16(z, at + 28)?, n16(z, at + 30)?, n16(z, at + 32)?, n32(z, at + 42)?);
        let name = String::from_utf8_lossy(z.get(at + 46..at + 46 + nl)?).into_owned(); at += 46 + nl + xl + cl;
        if !wanted(ext, &name) { continue; }
        let Some(raw) = (|| { let d = pos + 30 + n16(z, pos + 26)? + n16(z, pos + 28)?; z.get(d..d.checked_add(size)?) })() else { continue };
        let xml = match how { 0 => raw.to_vec(), 8 => decompress_to_vec_with_limit(raw, PART).unwrap_or_else(|e| e.output), _ => continue };
        if name.starts_with("xl/worksheets/") { inline(&xml, &mut out) } else { strip(&xml, &mut out) }
        if out.len() > ALL { break; }
    }
    Some(out)
}

/// Dans une feuille, seuls les textes saisis sur place : le reste est dans sharedStrings.
fn inline(x: &[u8], out: &mut String) {
    let mut i = 0;
    while let Some(a) = memchr::memmem::find(&x[i..], b"<is>") {
        let a = i + a; let Some(b) = memchr::memmem::find(&x[a..], b"</is>") else { return };
        strip(&x[a..a + b + 5], out); i = a + b + 5; if out.len() > ALL { return; }
    }
}

/// Retire les balises. Un mot coupé en deux par une mise en forme reste un mot : seules les fins de bloc séparent.
fn strip(x: &[u8], out: &mut String) {
    let mut i = 0;
    while i < x.len() && out.len() <= ALL {
        let t = i + memchr::memchr(b'<', &x[i..]).unwrap_or(x.len() - i); entities(&x[i..t], out);
        let Some(e) = memchr::memchr(b'>', &x[t..]) else { return };
        let tag = &x[t + 1..t + e]; i = t + e + 1;
        if tag.starts_with(b"sheet ") { if let Some(a) = memchr::memmem::find(tag, b"name=\"") { let r = &tag[a + 6..]; entities(&r[..memchr::memchr(b'"', r).unwrap_or(r.len())], out); out.push(' '); } }
        let name = tag.strip_prefix(b"/").unwrap_or(tag); let name = &name[..name.iter().position(|c| matches!(c, b' ' | b'/')).unwrap_or(name.len())];
        let name = name.rsplit(|&c| c == b':').next().unwrap_or(name);
        if matches!(name, b"p" | b"h" | b"tab" | b"br" | b"cr" | b"si" | b"is" | b"s" | b"line-break" | b"table-cell") { out.push(if matches!(name, b"p" | b"h" | b"si" | b"is" | b"br") { '\n' } else { ' ' }); }
    }
}
fn entities(x: &[u8], out: &mut String) {
    let s = String::from_utf8_lossy(x); let mut s = &*s;
    while let Some(a) = s.find('&') {
        out.push_str(&s[..a]); s = &s[a..];
        let Some(e) = s.find(';').filter(|&e| e < 12) else { out.push(' '); s = &s[1..]; continue };
        let k = &s[1..e]; s = &s[e + 1..];
        let c = match k { "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''),
            _ => k.strip_prefix('#').and_then(|n| n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())).and_then(char::from_u32) };
        out.push(c.unwrap_or(' '));
    }
    out.push_str(s);
}

#[cfg(test)]
mod tests {
    use super::*;
    pub fn zip(parts: &[(&str, &str)]) -> Vec<u8> {
        let (mut z, mut dir) = (vec![], vec![]);
        for (n, t) in parts {
            let c = miniz_oxide::deflate::compress_to_vec(t.as_bytes(), 6); let pos = z.len() as u32;
            let mut mid = vec![20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]; mid.extend((c.len() as u32).to_le_bytes()); mid.extend((t.len() as u32).to_le_bytes()); mid.extend((n.len() as u16).to_le_bytes()); mid.extend([0, 0]);
            z.extend(b"PK\x03\x04"); z.extend(&mid); z.extend(n.as_bytes()); z.extend(&c);
            dir.extend(b"PK\x01\x02\x14\x00"); dir.extend(&mid); dir.extend([0; 10]); dir.extend(pos.to_le_bytes()); dir.extend(n.as_bytes());
        }
        let at = z.len() as u32; z.extend(&dir); z.extend(b"PK\x05\x06\0\0\0\0"); for _ in 0..2 { z.extend((parts.len() as u16).to_le_bytes()); }
        z.extend((dir.len() as u32).to_le_bytes()); z.extend(at.to_le_bytes()); z.extend([0, 0]); z
    }
    #[test] fn lit_les_formats() {
        let d = zip(&[("word/document.xml", "<w:p><w:r><w:t>Attes</w:t></w:r><w:r><w:t>tation r&#233;gl&#xE9;e</w:t></w:r></w:p><w:p><w:t>suite</w:t></w:p>"), ("word/styles.xml", "<a>piege</a>")]);
        assert_eq!(text(&d, "docx").unwrap().split_whitespace().collect::<Vec<_>>(), ["Attestation", "réglée", "suite"]);
        let x = zip(&[("xl/workbook.xml", "<sheets><sheet name=\"Loyers &amp; charges\" id=\"1\"/></sheets>"), ("xl/sharedStrings.xml", "<sst><si><t>Tableau</t></si><si><r><t>zé</t></r><r><t>bre</t></r></si></sst>"), ("xl/worksheets/sheet1.xml", "<c><v>12</v></c><c><is><t>panthère</t></is></c>")]);
        assert_eq!(text(&x, "xlsx").unwrap().split_whitespace().collect::<Vec<_>>(), ["Loyers", "&", "charges", "Tableau", "zébre", "panthère"]);
    }
    /// Coupé n'importe où ou abîmé n'importe où : jamais de plantage.
    #[test] fn fichiers_abimes() {
        let d = zip(&[("content.xml", "<text:p>a &#99999999; & b</text:p><"), ("x", "")]);
        for i in 0..d.len() { let _ = text(&d[..i], "odt"); for v in [0, 0xFF, 0x80] { let mut e = d.clone(); e[i] = v; let _ = text(&e, "odt"); } }
    }
}
