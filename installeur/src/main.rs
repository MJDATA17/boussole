//! Installe Boussole pour l'utilisateur courant, sans droits d'administrateur, et sait la retirer.
//! /S : sans question   /D=dossier : autre emplacement   /desinstaller : retirer
#![windows_subsystem = "windows"]
use std::{fs, io, os::windows::process::CommandExt, path::{Path, PathBuf}, process::Command, time::Duration};
use windows::{core::*, Win32::{Foundation::*, System::{Com::*, LibraryLoader::GetModuleHandleW, SystemInformation::*, Threading::*}, UI::{Controls::*, Shell::*, WindowsAndMessaging::*}}};
use windows_registry::CURRENT_USER;

static PROGRAM: &[u8] = include_bytes!(env!("BOUSSOLE_EXE"));
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const REMOVER: &str = "Desinstaller.exe";
/// Message par lequel une Boussole ouverte accepte de se fermer (WM_YIELD dans hook.rs).
const WM_YIELD: u32 = WM_APP + 11;

/// Pendant un essai, rien ne touche à la vraie Boussole : ni ses raccourcis, ni son programme ouvert.
fn trial() -> bool { std::env::var_os("BOUSSOLE_ESSAI").is_some() }
fn name() -> &'static str { if trial() { "Boussole-essai" } else { "Boussole" } }
fn uninstall_key() -> String { format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}", name()) }
fn local() -> PathBuf { std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default() }

fn main() {
    unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
    let args: Vec<String> = std::env::args().skip(1).collect(); let me = std::env::current_exe().unwrap_or_default();
    let quiet = args.iter().any(|a| a.eq_ignore_ascii_case("/S"));
    let remove = args.iter().any(|a| a == "/desinstaller") || me.file_name().is_some_and(|n| n.eq_ignore_ascii_case(REMOVER));
    let res = if remove {
        let dir = me.parent().unwrap_or(Path::new("")).to_path_buf();
        let wipe = if quiet { false } else { match ask("Retirer Boussole ?", "La touche Windows rouvrira le menu Démarrer.", "Retirer", "Effacer aussi l’index et les réglages", false) { Some(c) => c, None => return } };
        uninstall(&dir, wipe).map(|_| if !quiet { say("Boussole est retirée", "", TD_INFORMATION_ICON) })
    } else {
        let dir = args.iter().find_map(|a| a.strip_prefix("/D=")).map(PathBuf::from).unwrap_or_else(|| local().join(r"Programs\Boussole"));
        let auto = if quiet { false } else {
            let mut t = String::from("Une recherche pour les onglets, les programmes et les fichiers, ouverte par la touche Windows.\n\nL’installation ne demande pas de droits d’administrateur.");
            if emulated() { t += "\n\nCe PC est un PC ARM : la version ARM64 y sera plus rapide."; }
            match ask("Installer Boussole", &t, "Installer", "Lancer au démarrage de Windows", true) { Some(c) => c, None => return }
        };
        install(&dir, if quiet { None } else { Some(auto) }).map(|_| if !quiet {
            if !trial() { let _ = Command::new(dir.join("Boussole.exe")).current_dir(&dir).spawn(); }
            say("Boussole est installée", "Appuie sur la touche Windows et tape ce que tu cherches.\n\nLa première lecture des disques prend quelques instants. Pour quitter : clic droit sur l’icône près de l’horloge.", TD_INFORMATION_ICON)
        })
    };
    if let Err(e) = res { if !quiet { say("Ça n’a pas marché", &e.to_string(), TD_ERROR_ICON); } std::process::exit(1); }
}

fn install(dir: &Path, auto: Option<bool>) -> io::Result<()> {
    close(); fs::create_dir_all(dir)?;
    let (exe, new, old) = (dir.join("Boussole.exe"), dir.join("Boussole.nouveau"), dir.join("Boussole.ancien"));
    fs::write(&new, PROGRAM)?; let _ = fs::remove_file(&old);
    // un programme ouvert ne s'écrase pas, mais il se renomme
    if exe.exists() { fs::rename(&exe, &old)?; }
    if let Err(e) = fs::rename(&new, &exe) { let _ = fs::rename(&old, &exe); return Err(e); }
    let _ = fs::remove_file(&old);
    let (me, rem) = (std::env::current_exe()?, dir.join(REMOVER)); if me != rem { fs::copy(&me, &rem)?; }
    let quoted = format!("\"{}\"", rem.display());
    let k = CURRENT_USER.create(uninstall_key()).map_err(reg)?;
    for (n, v) in [("DisplayName", name().to_string()), ("DisplayVersion", env!("CARGO_PKG_VERSION").into()), ("Publisher", "MJ DATA".into()), ("DisplayIcon", exe.display().to_string()), ("InstallLocation", dir.display().to_string()), ("UninstallString", quoted.clone()), ("QuietUninstallString", format!("{quoted} /S"))] { k.set_string(n, v).map_err(reg)?; }
    for (n, v) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", (PROGRAM.len() as u64 + fs::metadata(&rem)?.len()) as u32 / 1024)] { k.set_u32(n, v).map_err(reg)?; }
    // sans question, le choix déjà fait par l'utilisateur ne bouge pas
    if let Some(on) = auto { let r = CURRENT_USER.create(RUN).map_err(reg)?; if on { r.set_string(name(), format!("\"{}\"", exe.display())).map_err(reg)?; } else { let _ = r.remove_value(name()); } }
    shortcut(&exe).map_err(reg)
}

fn uninstall(dir: &Path, wipe: bool) -> io::Result<()> {
    close();
    // seulement nos fichiers : le dossier peut contenir autre chose
    for f in ["Boussole.exe", "Boussole.ancien", "Boussole.nouveau"] { match fs::remove_file(dir.join(f)) { Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e), _ => {} } }
    let _ = CURRENT_USER.remove_tree(uninstall_key());
    if let Ok(r) = CURRENT_USER.create(RUN) { let _ = r.remove_value(name()); }
    if let Ok(l) = link() { let _ = fs::remove_file(l); }
    if wipe && !trial() { let _ = fs::remove_dir_all(local().join("Boussole")); }
    // ce programme ne peut pas s'effacer lui-même : une commande le fait juste après
    let me = std::env::current_exe()?;
    if me.parent() == Some(dir) { let _ = Command::new("cmd").raw_arg(format!("/d /c ping -n 3 127.0.0.1 >nul & del /q \"{}\" & rmdir \"{}\"", me.display(), dir.display())).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW.0).spawn(); }
    Ok(())
}

/// Demande à la Boussole ouverte de se fermer, et l'attend.
fn close() {
    if trial() { return; }
    for i in 0..25 { unsafe { let Ok(h) = FindWindowW(w!("Boussole"), None) else { return }; if i == 0 { let _ = PostMessageW(Some(h), WM_YIELD, WPARAM(0), LPARAM(0)); } } std::thread::sleep(Duration::from_millis(200)); }
}
fn link() -> Result<PathBuf> { unsafe { let p = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?; let s = p.to_string(); CoTaskMemFree(Some(p.0 as _)); Ok(PathBuf::from(s.unwrap_or_default()).join(format!("{}.lnk", name()))) } }
fn shortcut(exe: &Path) -> Result<()> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&HSTRING::from(exe))?; l.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe)))?; l.SetDescription(w!("Chercher un onglet, un programme ou un fichier"))?;
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(link()?.as_path()), true)
    }
}
/// Version x64 lancée sur un PC ARM ?
fn emulated() -> bool { let (mut a, mut b) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default()); cfg!(target_arch = "x86_64") && unsafe { IsWow64Process2(GetCurrentProcess(), &mut a, Some(&mut b)) }.is_ok() && b == IMAGE_FILE_MACHINE_ARM64 }
fn reg(e: windows::core::Error) -> io::Error { io::Error::other(e.message()) }

/// Rend l'état de la case, ou rien si la personne renonce.
fn ask(title: &str, text: &str, go: &str, check: &str, on: bool) -> Option<bool> {
    unsafe {
        let (t, x, g, c) = (HSTRING::from(title), HSTRING::from(text), HSTRING::from(go), HSTRING::from(check));
        let b = [TASKDIALOG_BUTTON { nButtonID: 100, pszButtonText: PCWSTR(g.as_ptr()) }];
        let mut d = base(&t, &x); if on { d.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_USE_HICON_MAIN | TDF_VERIFICATION_FLAG_CHECKED; } d.dwCommonButtons = TDCBF_CANCEL_BUTTON; d.cButtons = 1; d.pButtons = b.as_ptr(); d.nDefaultButton = 100; d.pszVerificationText = PCWSTR(c.as_ptr());
        let (mut hit, mut chk) = (0, BOOL(0)); TaskDialogIndirect(&d, Some(&mut hit), None, Some(&mut chk)).ok()?; (hit == 100).then_some(chk.as_bool())
    }
}
fn say(title: &str, text: &str, icon: PCWSTR) {
    unsafe { let (t, x) = (HSTRING::from(title), HSTRING::from(text)); let mut d = base(&t, &x); d.dwCommonButtons = TDCBF_OK_BUTTON; if icon == TD_ERROR_ICON { d.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION; d.Anonymous1.pszMainIcon = icon; } let _ = TaskDialogIndirect(&d, None, None, None); }
}
fn base(t: &HSTRING, x: &HSTRING) -> TASKDIALOGCONFIG {
    unsafe {
        let m = GetModuleHandleW(None).unwrap_or_default();
        let mut d = TASKDIALOGCONFIG { cbSize: size_of::<TASKDIALOGCONFIG>() as u32, hInstance: m.into(), dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_USE_HICON_MAIN, pszWindowTitle: w!("Boussole"), pszMainInstruction: PCWSTR(t.as_ptr()), pszContent: PCWSTR(x.as_ptr()), ..Default::default() };
        d.Anonymous1.hMainIcon = LoadIconW(Some(m.into()), PCWSTR(1 as _)).unwrap_or_default(); d
    }
}
