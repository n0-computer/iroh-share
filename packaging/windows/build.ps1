$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$version = python -c "import tomllib; print(tomllib.load(open('Cargo.toml','rb'))['workspace']['package']['version'])"
if ($LASTEXITCODE -ne 0) { throw 'Could not read workspace version' }
$compiler = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (!(Test-Path $compiler)) {
    choco install innosetup --version=6.4.3 --yes --no-progress
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup installation failed' }
}
if (!(Test-Path $compiler)) { throw 'Inno Setup compiler not found' }
$build = "$root\target\x86_64-pc-windows-msvc\release"
& "$build\iroh-share.exe" service package-files --format inno --binary iroh-share.exe --arch x86_64 --after-install 'control pair-gui' -o "$PSScriptRoot\generated"
if ($LASTEXITCODE -ne 0) { throw 'Writing the n0-daemon include failed' }
& $compiler "/DAppVersion=$version" "/DBuildDir=$build" "$PSScriptRoot\iroh-share.iss"
if ($LASTEXITCODE -ne 0) { throw 'Installer compilation failed' }
$installer = Get-Item "$root/dist/iroh-share-$version-windows-x64-setup.exe"
$hash = (Get-FileHash $installer.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -Path "$($installer.FullName).sha256" -Value "$hash  $($installer.Name)" -Encoding ascii
