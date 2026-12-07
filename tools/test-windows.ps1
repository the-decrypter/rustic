param(
    [Parameter(Mandatory = $true)][string]$Iso,
    [Parameter(Mandatory = $true)][string]$Ovmf,
    [string]$Qemu = 'qemu-system-x86_64.exe',
    [string]$VBoxManage = (Join-Path $env:ProgramFiles 'Oracle\VirtualBox\VBoxManage.exe'),
    [string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$isoPath = (Resolve-Path -LiteralPath $Iso).Path
$ovmfPath = (Resolve-Path -LiteralPath $Ovmf).Path
$qemuPath = (Get-Command $Qemu -ErrorAction Stop).Source
$vboxPath = (Get-Command $VBoxManage -ErrorAction Stop).Source
$python = Get-Command py.exe -ErrorAction SilentlyContinue
if (!$python) { $python = Get-Command python.exe -ErrorAction Stop }

$run = [guid]::NewGuid().ToString('n').Substring(0, 12)
if (!$OutputDirectory) { $OutputDirectory = Join-Path $project "build\check-$run" }
$output = [IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path -LiteralPath $output) { throw 'Choose a new output directory for the test.' }
New-Item -Type Directory -Path $output | Out-Null
$isoHash = (Get-FileHash -LiteralPath $isoPath -Algorithm SHA256).Hash.ToLowerInvariant()
$qemuVersion = & $python.Source -c 'import subprocess, sys; print(subprocess.check_output([sys.argv[1], ''--version''], text=True).splitlines()[0])' $qemuPath
if ($LASTEXITCODE -ne 0) { throw 'QEMU version check failed.' }
$vboxVersion = & $vboxPath --version
if ($LASTEXITCODE -ne 0) { throw 'VirtualBox version check failed.' }

& $python.Source (Join-Path $PSScriptRoot 'smoke.py') --qemu $qemuPath --ovmf $ovmfPath `
    --iso $isoPath --output (Join-Path $output 'qemu')
if ($LASTEXITCODE -ne 0) { throw 'The QEMU smoke suite failed.' }

$vmName = "Rustic smoke $run"
$vmRoot = Join-Path $output 'vms'
$vmFolder = Join-Path $vmRoot $vmName
$created = $false
try {
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'virtualbox.ps1') `
        -Iso $isoPath -Name $vmName -BaseFolder $vmRoot -VBoxManage $vboxPath
    if ($LASTEXITCODE -ne 0) { throw "Setup failed for $vmName." }
    $created = $true
    & $python.Source (Join-Path $PSScriptRoot 'vbox_smoke.py') --vbox $vboxPath --vm $vmName `
        --data-vdi (Join-Path $vmFolder 'rustic-data.vdi') --output (Join-Path $output 'virtualbox')
    if ($LASTEXITCODE -ne 0) { throw 'The VirtualBox smoke suite failed.' }
} finally {
    if ($created) {
        $state = & $vboxPath showvminfo $vmName --machinereadable
        if ($LASTEXITCODE -eq 0 -and $state -contains 'VMState="poweroff"') {
            & $vboxPath unregistervm $vmName
            if ($LASTEXITCODE -ne 0) { Write-Warning "Could not unregister $vmName." }
        } else { Write-Warning "Check the state of test VM $vmName before removing it." }
    }
}

$finalHash = (Get-FileHash -LiteralPath $isoPath -Algorithm SHA256).Hash.ToLowerInvariant()
if ($finalHash -ne $isoHash) { throw 'The ISO changed while tests were running.' }
$evidence = Join-Path $output 'passed.json'
[ordered]@{ iso = $isoPath; sha256 = $isoHash; qemu = $qemuVersion; virtualbox = $vboxVersion;
    checks = @('qemu', 'virtualbox'); completed_utc = [DateTime]::UtcNow.ToString('o') } |
    ConvertTo-Json | Set-Content -Encoding UTF8 -LiteralPath $evidence
Write-Output "Both Windows VM suites passed. Evidence: $evidence"
