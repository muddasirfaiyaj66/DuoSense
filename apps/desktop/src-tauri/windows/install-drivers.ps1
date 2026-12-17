<#
  DuoSense driver installer for Windows.

  Installs what DuoSense needs, downloaded from the official sources (DuoSense
  does not redistribute either one):
    * VB-CABLE (VB-Audio, donationware)   -> the "CABLE Output" microphone
    * OBS Studio (GPL-2, OBS Project)      -> the "OBS Virtual Camera"

  Every installer is checked before it runs: its Authenticode signature must be
  valid and issued to the expected publisher. Anything already installed is
  skipped.

  Usage:
    install-drivers.ps1 -Check          exit 0 if everything is installed, 2 if not
    install-drivers.ps1 -VerifyOnly     download and check signatures, install nothing
    install-drivers.ps1 [-Mic] [-Camera] [-Log file]
                                        install (both when neither is given)
  Exit codes: 0 done, 1 failed, 3 done but Windows must restart.
#>
param(
  [switch]$Check,
  [switch]$Mic,
  [switch]$Camera,
  [switch]$VerifyOnly,
  [string]$Log
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is 10x faster without it
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if (-not $Mic -and -not $Camera) { $Mic = $true; $Camera = $true }

function Say([string]$line) {
  # Straight to stdout, not the pipeline, so it never becomes a return value.
  [Console]::Out.WriteLine($line)
  if ($Log) { Add-Content -Path $Log -Value $line -Encoding UTF8 }
}

function Test-MicInstalled {
  [bool](Get-PnpDevice -FriendlyName '*VB-Audio Virtual Cable*' -ErrorAction SilentlyContinue)
}

function Test-CameraInstalled {
  # The OBS Virtual Camera DirectShow filter.
  Test-Path 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\{A3FCE0F5-3493-419F-958A-ABA1250EC20B}\InprocServer32'
}

function Test-Admin {
  ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Assert-Publisher([string]$Path, [string]$Pattern) {
  $sig = Get-AuthenticodeSignature -FilePath $Path
  if ($sig.Status -ne 'Valid') {
    throw "$([IO.Path]::GetFileName($Path)): signature is $($sig.Status). Not running it."
  }
  if ($sig.SignerCertificate.Subject -notmatch $Pattern) {
    throw "$([IO.Path]::GetFileName($Path)) is signed by '$($sig.SignerCertificate.Subject)', not the expected publisher. Not running it."
  }
}

function Invoke-Elevated([string]$File, [string[]]$Arguments) {
  if ($VerifyOnly) { Say "VERIFIED $([IO.Path]::GetFileName($File)) (not run: -VerifyOnly)"; return 0 }
  if (Test-Admin) {
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -Wait -PassThru
  } else {
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -Wait -PassThru -Verb RunAs
  }
  return $p.ExitCode
}

if ($Check) {
  $ok = (Test-MicInstalled) -and (Test-CameraInstalled)
  if ($ok) { exit 0 } else { exit 2 }
}

$work = Join-Path $env:TEMP ("duosense-drivers-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$restart = $false
$failed = $false

try {
  if ($Mic) {
    if ((Test-MicInstalled) -and -not $VerifyOnly) {
      Say 'OK mic: VB-CABLE is already installed'
    } else {
      try {
        Say 'STEP mic: downloading VB-CABLE from vb-audio.com'
        $zip = Join-Path $work 'vbcable.zip'
        Invoke-WebRequest -UseBasicParsing -Uri 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip' -OutFile $zip
        Expand-Archive -Path $zip -DestinationPath (Join-Path $work 'vbcable')
        $exe = Get-ChildItem -Path (Join-Path $work 'vbcable') -Recurse -Filter 'VBCABLE_Setup_x64.exe' | Select-Object -First 1
        if (-not $exe) { throw 'VBCABLE_Setup_x64.exe not found in the download' }
        Assert-Publisher $exe.FullName 'BUREL VINCENT|VB-Audio'
        Say 'STEP mic: installing VB-CABLE (Windows may ask to allow the driver)'
        $code = Invoke-Elevated $exe.FullName @('-i', '-h')
        Start-Sleep -Seconds 3
        if ((Test-MicInstalled) -or $VerifyOnly) {
          Say 'OK mic: VB-CABLE installed'
        } else {
          Say "OK mic: VB-CABLE setup finished (code $code); it appears after a restart"
          $restart = $true
        }
      } catch {
        $failed = $true
        Say "ERROR mic: $($_.Exception.Message)"
      }
    }
  }

  if ($Camera) {
    if ((Test-CameraInstalled) -and -not $VerifyOnly) {
      Say 'OK camera: OBS Virtual Camera is already installed'
    } else {
      try {
        $winget = Get-Command winget -ErrorAction SilentlyContinue
        $done = $false
        if ($winget -and -not $VerifyOnly) {
          Say 'STEP camera: installing OBS Studio with winget'
          & winget install --id OBSProject.OBSStudio --exact --silent --accept-package-agreements --accept-source-agreements --disable-interactivity | Out-Null
          $done = Test-CameraInstalled
        }
        if (-not $done) {
          Say 'STEP camera: downloading OBS Studio from github.com/obsproject'
          $rel = Invoke-RestMethod -UseBasicParsing -Uri 'https://api.github.com/repos/obsproject/obs-studio/releases/latest' -Headers @{ 'User-Agent' = 'DuoSense-installer' }
          $asset = $rel.assets | Where-Object { $_.name -match 'Windows.*x64.*Installer\.exe$' -or $_.name -match '^OBS-Studio-[\d.]+-Windows-Installer\.exe$' } | Select-Object -First 1
          if (-not $asset) { throw "no Windows installer in OBS release $($rel.tag_name)" }
          $exe = Join-Path $work $asset.name
          Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $exe
          Assert-Publisher $exe 'OBS Project'
          Say "STEP camera: installing OBS Studio $($rel.tag_name)"
          $null = Invoke-Elevated $exe @('/S')
          $done = Test-CameraInstalled -and -not $VerifyOnly
        }
        if ($VerifyOnly) { $done = $true }
        if ($done) { Say 'OK camera: OBS Virtual Camera installed' }
        else { throw 'OBS installed, but its virtual camera is not registered. Open OBS once and click "Start Virtual Camera".' }
      } catch {
        $failed = $true
        Say "ERROR camera: $($_.Exception.Message)"
      }
    }
  }
} finally {
  Remove-Item -Recurse -Force -Path $work -ErrorAction SilentlyContinue
}

if ($failed) { exit 1 }
if ($restart) { Say 'RESTART Windows must restart before the new microphone works'; exit 3 }
exit 0
