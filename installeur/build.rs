// Icône, version et manifeste, avec le compilateur de ressources du SDK Windows.
use std::path::PathBuf;
fn main() {
    println!("cargo:rerun-if-changed=installeur.rc"); println!("cargo:rerun-if-changed=../boussole.ico");
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut rc: Vec<PathBuf> = std::fs::read_dir(kits).into_iter().flatten().flatten().map(|e| e.path().join(r"x64\rc.exe")).filter(|p| p.exists()).collect();
    rc.sort();
    let Some(rc) = rc.pop() else { println!("cargo:warning=rc.exe introuvable : exe sans icône"); return };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("boussole.res");
    let ok = std::process::Command::new(rc).args(["/nologo", "/fo"]).arg(&out).arg("installeur.rc").status().is_ok_and(|s| s.success());
    assert!(ok, "rc.exe a échoué");
    println!("cargo:rustc-link-arg-bins={}", out.display()); println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
}
