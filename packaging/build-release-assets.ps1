param(
  [Parameter(Mandatory=$true)][string]$Tag,
  [Parameter(Mandatory=$true)][string]$DistDir,
  [string]$ExpectedExeSha256 = ""
)
$ErrorActionPreference = 'Stop'
$Version = $Tag.TrimStart('v')
$Base = "LukeCapture-v$Version-windows-x64"
$Root = (Get-Location).Path
$Dist = (Resolve-Path $DistDir).Path
$Out = Join-Path $Root 'release-assets'
New-Item -ItemType Directory -Force $Out | Out-Null
$Required = @('LukeCapture.exe','config.example.toml','README.md','ARCHITECTURE.md','BENCHMARK-REPORT.md','TESTING-CHECKLIST.md','BUILD-INFO.txt','LICENSE','SHA256SUMS.txt')
foreach ($name in $Required) {
  if (-not (Test-Path (Join-Path $Dist $name))) { throw "Missing portable file: $name" }
}
$ExeHash = (Get-FileHash (Join-Path $Dist 'LukeCapture.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
if ($ExpectedExeSha256 -and $ExeHash -ne $ExpectedExeSha256.ToLowerInvariant()) {
  throw "LukeCapture.exe hash mismatch: $ExeHash"
}
Write-Host "Verified LukeCapture.exe SHA-256: $ExeHash"

Copy-Item (Join-Path $Dist 'LukeCapture.exe') (Join-Path $Out "$Base.exe") -Force
$zip = Join-Path $Out "$Base.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path ($Required | ForEach-Object { Join-Path $Dist $_ }) -DestinationPath $zip

$sevenZip = (Get-Command 7z -ErrorAction SilentlyContinue).Source
if (-not $sevenZip) { $sevenZip = 'C:\Program Files\7-Zip\7z.exe' }
if (-not (Test-Path $sevenZip)) { throw '7-Zip not found' }
$seven = Join-Path $Out "$Base.7z"
if (Test-Path $seven) { Remove-Item $seven }
Push-Location $Dist
& $sevenZip a -t7z -mx=9 -m0=lzma2 $seven $Required | Out-Host
if ($LASTEXITCODE -ne 0) { throw '7z creation failed' }
Pop-Location

$tarball = Join-Path $Out "$Base.tar.gz"
if (Test-Path $tarball) { Remove-Item $tarball }
& tar.exe -czf $tarball -C $Dist $Required
if ($LASTEXITCODE -ne 0) { throw 'tar.gz creation failed' }

foreach ($archive in @($zip,$seven,$tarball)) {
  $extract = Join-Path $Root ("verify-" + [IO.Path]::GetFileNameWithoutExtension($archive))
  if (Test-Path $extract) { Remove-Item $extract -Recurse -Force }
  New-Item -ItemType Directory -Force $extract | Out-Null
  if ($archive.EndsWith('.zip')) { Expand-Archive $archive $extract }
  elseif ($archive.EndsWith('.7z')) { & $sevenZip x $archive "-o$extract" -y | Out-Host; if ($LASTEXITCODE -ne 0) { throw "7z extract failed: $archive" } }
  else { & tar.exe -xzf $archive -C $extract; if ($LASTEXITCODE -ne 0) { throw "tar extract failed: $archive" } }
  $files = Get-ChildItem $extract -File
  if ($files.Count -ne 9) { throw "$archive contains $($files.Count) files, expected 9" }
  $hash = (Get-FileHash (Join-Path $extract 'LukeCapture.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($hash -ne $ExeHash) { throw "$archive exe hash mismatch" }
  Write-Host "Archive verified: $([IO.Path]::GetFileName($archive)) 9 files, exe hash identical"
}

$iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
if (-not $iscc) { $iscc = 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' }
if (-not (Test-Path $iscc)) {
  Write-Host 'Installing Inno Setup via Chocolatey'
  choco install innosetup -y --no-progress | Out-Host
}
if (-not (Test-Path $iscc)) { throw 'Inno Setup ISCC.exe not found' }
& $iscc "/DAppVersion=$Version" "/DSourceDir=$Dist" "/DOutputDir=$Out" (Join-Path $Root 'packaging\LukeCapture.iss') | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup build failed' }

$setup = Join-Path $Out "$Base-setup.exe"
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\LukeCapture-CI-Test'
if (Test-Path $installDir) { Remove-Item $installDir -Recurse -Force }
$process = Start-Process $setup -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/DIR=$installDir" -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Silent install failed: $($process.ExitCode)" }
if (-not (Test-Path (Join-Path $installDir 'LukeCapture.exe'))) { throw 'Installed exe missing' }
foreach ($mode in @('--version','--self-check')) {
  $p = Start-Process (Join-Path $installDir 'LukeCapture.exe') -ArgumentList $mode -Wait -PassThru -WindowStyle Hidden
  if ($p.ExitCode -ne 0) { throw "Installed $mode failed: $($p.ExitCode)" }
}
$shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Luke Capture\Luke Capture.lnk'
$programDataShortcut = 'C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Luke Capture\Luke Capture.lnk'
if (Test-Path $programDataShortcut) { throw 'Start Menu shortcut leaked to ProgramData (all-users)' }
if (-not $installDir.StartsWith($env:LOCALAPPDATA)) { throw 'Install dir is not per-user LocalAppData' }
if (-not (Test-Path $shortcut)) { throw 'Start Menu shortcut missing after install' }
$uninstaller = Get-ChildItem $installDir -Filter 'unins*.exe' | Select-Object -First 1
if (-not $uninstaller) { throw 'Uninstaller missing' }
$process = Start-Process $uninstaller.FullName -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Silent uninstall failed: $($process.ExitCode)" }
Start-Sleep -Seconds 2
if (Test-Path (Join-Path $installDir 'LukeCapture.exe')) { throw 'Exe remains after uninstall' }
if (Test-Path $shortcut) { throw 'Shortcut remains after uninstall' }
Write-Host 'Inno Setup silent install -> version/self-check -> silent uninstall verified'

$msiStatus = 'skipped'
try {
  $wix = (Get-Command wix -ErrorAction SilentlyContinue).Source
  if (-not $wix) {
    dotnet tool install --global wix --version 5.0.2 | Out-Host
    $env:PATH += ";$env:USERPROFILE\.dotnet\tools"
    $wix = (Get-Command wix -ErrorAction Stop).Source
  }
  $msi = Join-Path $Out "$Base.msi"
  Push-Location $Root
  & $wix build (Join-Path $Root 'packaging\LukeCapture.wxs') -o $msi | Out-Host
  $wixExit = $LASTEXITCODE
  Pop-Location
  if ($wixExit -ne 0) { throw "WiX build failed: $wixExit" }
  $msiDir = Join-Path $env:LOCALAPPDATA 'Programs\LukeCapture-MSI-Test'
  $process = Start-Process msiexec.exe -ArgumentList '/i',"`"$msi`"",'/qn','/norestart',"INSTALLFOLDER=`"$msiDir`"" -Wait -PassThru
  if ($process.ExitCode -ne 0) { throw "MSI silent install failed: $($process.ExitCode)" }
  foreach ($mode in @('--version','--self-check')) {
    $p = Start-Process (Join-Path $msiDir 'LukeCapture.exe') -ArgumentList $mode -Wait -PassThru -WindowStyle Hidden
    if ($p.ExitCode -ne 0) { throw "MSI installed $mode failed" }
  }
  $process = Start-Process msiexec.exe -ArgumentList '/x',"`"$msi`"",'/qn','/norestart' -Wait -PassThru
  if ($process.ExitCode -ne 0) { throw "MSI silent uninstall failed: $($process.ExitCode)" }
  if (Test-Path (Join-Path $msiDir 'LukeCapture.exe')) { throw 'MSI exe remains after uninstall' }
  $msiStatus = 'passed'
  Write-Host 'MSI silent install -> version/self-check -> silent uninstall verified'
} catch {
  Write-Warning "MSI skipped: $($_.Exception.Message)"
  $badMsi = Join-Path $Out "$Base.msi"
  if (Test-Path $badMsi) { Remove-Item $badMsi }
}
"MSI_STATUS=$msiStatus" | Out-File -Encoding ascii (Join-Path $Root 'msi-status.txt')

Get-ChildItem $Out -Filter '*.wixpdb' | Remove-Item -Force
$checksumFile = Join-Path $Out "SHA256SUMS-v$Version.txt"
$lines = Get-ChildItem $Out -File | Where-Object Name -ne (Split-Path $checksumFile -Leaf) | Sort-Object Name | ForEach-Object {
  "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant())  $($_.Name)"
}
$lines | Out-File -Encoding ascii $checksumFile
Get-ChildItem $Out -File | Sort-Object Name | ForEach-Object {
  Write-Host "$($_.Name) $($_.Length) bytes $((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant())"
}

exit 0
