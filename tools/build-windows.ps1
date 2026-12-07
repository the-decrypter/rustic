param([string]$Output, [string]$BuildDirectory, [string]$BootDisk)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $project 'Cargo.toml'
$target = 'x86_64-unknown-uefi'
if (!$BuildDirectory) { $BuildDirectory = Join-Path $project 'build' }
$BuildDirectory = [IO.Path]::GetFullPath($BuildDirectory)
if (!$Output) { $Output = Join-Path $BuildDirectory 'rustic-graphite-x86_64.iso' }
$Output = [IO.Path]::GetFullPath($Output)
$cargo = (Get-Command cargo.exe -ErrorAction Stop).Source
$rustup = (Get-Command rustup.exe -ErrorAction Stop).Source
$python = Get-Command py.exe -ErrorAction SilentlyContinue
if (!$python) { $python = Get-Command python.exe -ErrorAction Stop }

function Invoke-Tool($Executable, $Arguments) {
    & $Executable @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Executable failed with exit code $LASTEXITCODE." }
}

$rustBuild = Join-Path $BuildDirectory 'target'
$venv = Join-Path $BuildDirectory 'python'
$packagerPython = Join-Path $venv 'Scripts\python.exe'
Invoke-Tool $rustup @('target', 'add', $target)
Invoke-Tool $cargo @('build', '--locked', '--release', '--manifest-path', $manifest,
    '--target', $target, '--target-dir', $rustBuild)
if (!(Test-Path -LiteralPath $packagerPython)) {
    Invoke-Tool $python.Source @('-m', 'venv', $venv)
}
Invoke-Tool $packagerPython @('-m', 'pip', 'install', '-r', (Join-Path $PSScriptRoot 'requirements.txt'))
$bootExecutable = Join-Path $rustBuild "$target\release\rustic-boot.efi"
Invoke-Tool $packagerPython @((Join-Path $PSScriptRoot 'make_iso.py'), $bootExecutable, $Output)
Get-Item -LiteralPath $Output | Select-Object -ExpandProperty FullName
if ($BootDisk) {
    Invoke-Tool $packagerPython @((Join-Path $PSScriptRoot 'make_boot_disk.py'), $bootExecutable, [IO.Path]::GetFullPath($BootDisk))
    Get-Item -LiteralPath $BootDisk | Select-Object -ExpandProperty FullName
}
