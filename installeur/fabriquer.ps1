# Fabrique les deux installateurs dans le dossier sortie. Pour les signer : -Certificat <empreinte>
param([string]$Certificat)
$ErrorActionPreference = 'Stop'
$racine = Split-Path $PSScriptRoot; $sortie = Join-Path $racine 'sortie'; New-Item -ItemType Directory -Force $sortie | Out-Null
$cache = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$cible = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $racine 'target' }; $env:CARGO_TARGET_DIR = $cible
# aucun chemin de la machine dans les programmes livrés
$env:CARGO_ENCODED_RUSTFLAGS = @('-C', 'target-feature=+crt-static', "--remap-path-prefix=$cache=cargo", "--remap-path-prefix=$racine=boussole") -join [char]0x1f
function Sign-File($f) {
    if (-not $Certificat) { return }
    $outil = (Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe' | Select-Object -Last 1).FullName
    & $outil sign /sha1 $Certificat /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $f; if ($LASTEXITCODE) { throw "signature refusée : $f" }
}
foreach ($a in @(@('x64', 'x86_64-pc-windows-msvc'), @('ARM64', 'aarch64-pc-windows-msvc'))) {
    cargo build --release --target $a[1] --manifest-path "$racine\Cargo.toml"; if ($LASTEXITCODE) { throw 'compilation' }
    $env:BOUSSOLE_EXE = "$cible\$($a[1])\release\boussole.exe"; Sign-File $env:BOUSSOLE_EXE
    cargo build --release --target $a[1] --manifest-path "$racine\installeur\Cargo.toml"; if ($LASTEXITCODE) { throw 'compilation' }
    $f = "$sortie\Boussole-Installation-$($a[0]).exe"; Copy-Item "$cible\$($a[1])\release\boussole-installeur.exe" $f -Force; Sign-File $f
}
Get-ChildItem $sortie | Select-Object Name, Length
