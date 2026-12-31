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
# The dist SHA256SUMS.txt must agree with the exe being packaged.
$sumsLine = Get-Content (Join-Path $Dist 'SHA256SUMS.txt') -Raw
if ($sumsLine -notmatch [regex]::Escape($ExeHash)) { throw 'dist SHA256SUMS.txt does not match LukeCapture.exe hash' }
$VersionNumericEarly = if ($Version -match '^(\d+\.\d+\.\d+)(?:-rc\.?(\d+))?$') {
  if ($Matches[2]) { "$($Matches[1]).$($Matches[2])" } else { "$($Matches[1]).0" }
} else { throw "Versi tidak dikenali: $Version" }
$fileInfo = (Get-Item (Join-Path $Dist 'LukeCapture.exe')).VersionInfo
Write-Host "VS_FIXEDFILEINFO FileVersion=$($fileInfo.FileVersion) ProductVersion=$($fileInfo.ProductVersion)"
if ($fileInfo.FileVersion -ne $VersionNumericEarly) { throw "FileVersion '$($fileInfo.FileVersion)' != '$VersionNumericEarly'" }
if ($fileInfo.ProductVersion -ne $VersionNumericEarly) { throw "ProductVersion '$($fileInfo.ProductVersion)' != '$VersionNumericEarly'" }
function Assert-NoBackgroundPersistence([string]$Stage) {
  $run = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue
  if ($run -and $run.PSObject.Properties.Name -contains 'LukeCapture') { throw "$Stage membuat entri Startup Run" }
  $tasks = @(Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { $_.TaskName -match 'Luke' -or $_.TaskPath -match 'Luke' })
  if ($tasks.Count -gt 0) { throw "$Stage membuat Scheduled Task" }
  $services = @(Get-Service -ErrorAction SilentlyContinue | Where-Object { $_.Name -match 'Luke' -or $_.DisplayName -match 'Luke Capture' })
  if ($services.Count -gt 0) { throw "$Stage membuat Windows Service" }
  Write-Host "$Stage OK: tanpa Startup Run / Scheduled Task / Service"
}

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
# Versi numerik untuk VersionInfoVersion: 2.0.0-rc5 -> 2.0.0.5, 2.0.0 -> 2.0.0.0
$VersionNumeric = if ($Version -match '^(\d+\.\d+\.\d+)(?:-rc\.?(\d+))?$') {
  if ($Matches[2]) { "$($Matches[1]).$($Matches[2])" } else { "$($Matches[1]).0" }
} else { throw "Versi tidak dikenali untuk VersionInfoVersion: $Version" }
# RC10: warning ISCC fatal (0 warning gate).
$isccOutput = & $iscc "/DAppVersion=$Version" "/DAppVersionNumeric=$VersionNumeric" "/DSourceDir=$Dist" "/DOutputDir=$Out" (Join-Path $Root 'packaging\LukeCapture.iss') 2>&1
$isccOutput | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup build failed' }
if ($isccOutput -match 'Warning:') { throw 'ISCC mengeluarkan warning (gate 0 warning)' }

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
# --- Uji upgrade in-place: timpa installer yang sama TANPA uninstall ---
# Config + hasil pengguna harus utuh, entri Apps & features tetap satu,
# DisplayVersion tetap versi ini. (Upgrade antar-versi RC lama -> RC ini
# diuji di windows.yml dengan installer rilis sebelumnya.)
$configMarker = Join-Path $installDir 'config.toml'
$resultMarker = Join-Path $installDir 'hasil-pengguna.txt'
@('# config uji upgrade - jangan ditimpa', 'output_directory = "D:\Hasil"') | Out-File -Encoding ascii $configMarker
'hasil pengguna' | Out-File -Encoding ascii $resultMarker
$configHashBefore = (Get-FileHash $configMarker -Algorithm SHA256).Hash
$process = Start-Process $setup -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CLOSEAPPLICATIONS',"/DIR=$installDir" -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "In-place upgrade install failed: $($process.ExitCode)" }
if ((Get-FileHash $configMarker -Algorithm SHA256).Hash -ne $configHashBefore) { throw 'config.toml berubah setelah upgrade in-place' }
if (-not (Test-Path $resultMarker)) { throw 'File hasil pengguna hilang setelah upgrade in-place' }
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{7F3D2E4A-9B61-4C2D-8E5A-1A2B3C4D5E6F}_is1'
$entries = @(Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall' |
  Where-Object { $_.PSChildName -like '*7F3D2E4A-9B61-4C2D-8E5A-1A2B3C4D5E6F*' })
if ($entries.Count -ne 1) { throw "Entri uninstall duplikat setelah upgrade: $($entries.Count)" }
$displayVersion = (Get-ItemProperty $uninstallKey).DisplayVersion
if ($displayVersion -ne $Version) { throw "DisplayVersion '$displayVersion' != '$Version'" }
foreach ($mode in @('--version','--self-check')) {
  $p = Start-Process (Join-Path $installDir 'LukeCapture.exe') -ArgumentList $mode -Wait -PassThru -WindowStyle Hidden
  if ($p.ExitCode -ne 0) { throw "Upgraded $mode failed: $($p.ExitCode)" }
}
Write-Host "In-place upgrade verified: config utuh, 1 entri uninstall, DisplayVersion $displayVersion"

$uninstaller = Get-ChildItem $installDir -Filter 'unins*.exe' | Select-Object -First 1
if (-not $uninstaller) { throw 'Uninstaller missing' }
$process = Start-Process $uninstaller.FullName -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Silent uninstall failed: $($process.ExitCode)" }
Start-Sleep -Seconds 2
if (Test-Path (Join-Path $installDir 'LukeCapture.exe')) { throw 'Exe remains after uninstall' }
if (Test-Path $shortcut) { throw 'Shortcut remains after uninstall' }
Assert-NoBackgroundPersistence 'Setelah uninstall setup.exe'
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
  # MSI hanya membandingkan 3 field pertama: RC dipetakan ke
  # field ketiga = patch*100 + rc (final = +99). Nilai ini WAJIB
  # diteruskan ke WiX; tanpa -d, wxs memakai default lama.
  $MsiVersionExpected = if ($Version -match '^(\d+)\.(\d+)\.(\d+)(?:-rc\.?(\d+))?$') {
    $patch = [int]$Matches[3]
    $third = if ($Matches[4]) { $patch * 100 + [int]$Matches[4] } else { $patch * 100 + 99 }
    "$($Matches[1]).$($Matches[2]).$third.0"
  } else { throw "Versi tidak dikenali: $Version" }
  Push-Location $Root
  & $wix build (Join-Path $Root 'packaging\LukeCapture.wxs') -d "ProductVersion=$MsiVersionExpected" -o $msi | Out-Host
  $wixExit = $LASTEXITCODE
  Pop-Location
  if ($wixExit -ne 0) { throw "WiX build failed: $wixExit" }
  $msiDir = Join-Path $env:LOCALAPPDATA 'Programs\LukeCapture-MSI-Test'
  $msiInstaller = New-Object -ComObject WindowsInstaller.Installer
  $msiDb = $msiInstaller.OpenDatabase((Resolve-Path $msi).Path, 0)
  $msiView = $msiDb.OpenView("SELECT Value FROM Property WHERE Property='ProductVersion'")
  $msiView.Execute()
  $msiProductVersion = $msiView.Fetch().StringData(1)
  Write-Host "MSI ProductVersion: $msiProductVersion (diharapkan $MsiVersionExpected)"
  if ($msiProductVersion -ne $MsiVersionExpected) { throw "MSI ProductVersion '$msiProductVersion' != '$MsiVersionExpected'" }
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
  Assert-NoBackgroundPersistence 'Setelah uninstall MSI'
  Write-Host 'MSI silent install -> version/self-check -> silent uninstall verified'
} catch {
  # A release without its MSI is incomplete: fail the build instead
  # of publishing a partial asset set.
  $badMsi = Join-Path $Out "$Base.msi"
  if (Test-Path $badMsi) { Remove-Item $badMsi }
  throw "MSI build/install verification failed: $($_.Exception.Message)"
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
