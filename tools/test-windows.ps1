param(
    [Parameter(Mandatory = $true)][string]$Iso,
    [Parameter(Mandatory = $true)][string]$Ovmf,
    [string]$Qemu = 'qemu-system-x86_64.exe',
    [string]$VBoxManage = (Join-Path $env:ProgramFiles 'Oracle\VirtualBox\VBoxManage.exe'),
    [string]$BootDisk,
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
$bootPath = if ($BootDisk) { (Resolve-Path -LiteralPath $BootDisk).Path }
$diskHash = if ($bootPath) { (Get-FileHash -LiteralPath $bootPath -Algorithm SHA256).Hash.ToLowerInvariant() }
$qemuVersion = & $python.Source -c 'import subprocess, sys; print(subprocess.check_output([sys.argv[1], ''--version''], text=True).splitlines()[0])' $qemuPath
if ($LASTEXITCODE -ne 0) { throw 'QEMU version check failed.' }
$vboxVersion = & $vboxPath --version
if ($LASTEXITCODE -ne 0) { throw 'VirtualBox version check failed.' }

$external = Join-Path $output 'zhost.elf'
$seed = Join-Path $output 'program-data.raw'
& $python.Source (Join-Path $PSScriptRoot 'make_user_elf.py') --hex (Join-Path $project 'examples/hello.hex') $external
if ($LASTEXITCODE -ne 0) { throw 'The external example build failed.' }
& $python.Source (Join-Path $PSScriptRoot 'make_data_disk.py') $seed --file "projects/zhost.elf=$external"
if ($LASTEXITCODE -ne 0) { throw 'The example data image could not be created.' }
$marker = [Text.Encoding]::ASCII.GetBytes('rustic high sector')
$stream = [IO.File]::OpenWrite($seed)
try {
    $stream.Position = 8191 * 512
    $stream.Write($marker, 0, $marker.Length)
} finally { $stream.Dispose() }
$seedHash = (Get-FileHash -LiteralPath $seed -Algorithm SHA256).Hash
$migratedSeed = Join-Path $output 'migrated-program-data.raw'
& $python.Source (Join-Path $PSScriptRoot 'migrate_data_disk.py') $seed $migratedSeed
if ($LASTEXITCODE -ne 0) { throw 'The program data image could not be migrated.' }
$migratedSeedHash = (Get-FileHash -LiteralPath $migratedSeed -Algorithm SHA256).Hash
& $python.Source (Join-Path $PSScriptRoot 'test_data_migration.py') (Join-Path $output 'migration-check')
if ($LASTEXITCODE -ne 0) { throw 'Data image migration checks failed.' }

$largeText = Join-Path $output 'big.txt'
[IO.File]::WriteAllBytes($largeText, [Text.Encoding]::ASCII.GetBytes(('a' * 100) + "`nq`n" + ("Rustic large file.`n" * 30)))
$largeProgram = Join-Path $output 'large-zhost.elf'
$largeSeed = Join-Path $output 'large-program-data.raw'
& $python.Source (Join-Path $PSScriptRoot 'make_user_elf.py') --hex --large-files --data $largeText (Join-Path $project 'examples/hello.hex') $largeProgram
if ($LASTEXITCODE -ne 0) { throw 'The multi-sector example build failed.' }
$largeFiles = @('--file', "projects/big.txt=$largeText", '--file', "projects/zhost.elf=$largeProgram")
for ($item = 0; $item -lt 18; $item++) {
    $largeFiles += @('--file', ('zlist/item{0:00}.txt={1}' -f $item, $largeText))
}
& $python.Source (Join-Path $PSScriptRoot 'make_data_disk.py') $largeSeed --large-files @largeFiles
if ($LASTEXITCODE -ne 0) { throw 'The multi-sector data image could not be created.' }
$largeSeedHash = (Get-FileHash -LiteralPath $largeSeed -Algorithm SHA256).Hash

$qemuArgs = @('--qemu', $qemuPath, '--ovmf', $ovmfPath, '--iso', $isoPath, '--output', (Join-Path $output 'qemu'), '--program-data', $seed, '--large-data', $largeSeed, '--migrated-data', $migratedSeed)
if ($bootPath) { $qemuArgs += @('--boot-disk', $bootPath) }
& $python.Source (Join-Path $PSScriptRoot 'smoke.py') @qemuArgs
if ($LASTEXITCODE -ne 0) { throw 'The QEMU smoke suite failed.' }

function Invoke-VirtualBoxCheck($Mode, $Media) {
    $vmName = "Rustic smoke $run $Mode"
    $vmRoot = Join-Path $output 'vms'
    $vmFolder = Join-Path $vmRoot $vmName
    $created = $false
    try {
        $mediaArgs = switch ($Mode) {
            iso { @('-Iso', $Media, '-DataImage', $seed) }
            large { @('-Iso', $Media, '-DataImage', $largeSeed) }
            migrated { @('-Iso', $Media, '-DataImage', $migratedSeed) }
            disk { @('-BootDisk', $Media) }
        }
        powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'virtualbox.ps1') `
            @mediaArgs -Name $vmName -BaseFolder $vmRoot -VBoxManage $vboxPath
        if ($LASTEXITCODE -ne 0) { throw "Setup failed for $vmName." }
        $created = $true
        $vdi = Join-Path $vmFolder 'rustic-data.vdi'
        [string[]]$testArgs = switch ($Mode) {
            iso { @('--data-vdi', $vdi, '--external-program') }
            large { @('--large-data-vdi', $vdi) }
            migrated { @('--migrated-data-vdi', $vdi) }
            disk { @('--boot-only') }
        }
        $logFolder = if ($Mode -eq 'iso') { 'virtualbox' } else { "virtualbox-$Mode" }
        & $python.Source (Join-Path $PSScriptRoot 'vbox_smoke.py') --vbox $vboxPath --vm $vmName `
            @testArgs --output (Join-Path $output $logFolder)
        if ($LASTEXITCODE -ne 0) { throw "The VirtualBox $Mode check failed." }
    } finally {
        if ($created) {
            $state = & $vboxPath showvminfo $vmName --machinereadable
            if ($LASTEXITCODE -eq 0 -and $state -contains 'VMState="poweroff"') {
                & $vboxPath unregistervm $vmName
                if ($LASTEXITCODE -ne 0) { Write-Warning "Could not unregister $vmName." }
            } else { Write-Warning "Check the state of test VM $vmName before removing it." }
        }
    }
}

Invoke-VirtualBoxCheck iso $isoPath
Invoke-VirtualBoxCheck large $isoPath
Invoke-VirtualBoxCheck migrated $isoPath
if ($bootPath) { Invoke-VirtualBoxCheck disk $bootPath }

$finalHash = (Get-FileHash -LiteralPath $isoPath -Algorithm SHA256).Hash.ToLowerInvariant()
if ($finalHash -ne $isoHash) { throw 'The ISO changed while tests were running.' }
if ($bootPath -and (Get-FileHash -LiteralPath $bootPath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $diskHash) {
    throw 'The raw boot disk changed while tests were running.'
}
if ((Get-FileHash -LiteralPath $seed -Algorithm SHA256).Hash -ne $seedHash -or
    (Get-FileHash -LiteralPath $largeSeed -Algorithm SHA256).Hash -ne $largeSeedHash -or
    (Get-FileHash -LiteralPath $migratedSeed -Algorithm SHA256).Hash -ne $migratedSeedHash) {
    throw 'The reusable program data image changed during testing.'
}
$evidence = Join-Path $output 'passed.json'
[ordered]@{ iso = $isoPath; sha256 = $isoHash; qemu = $qemuVersion; virtualbox = $vboxVersion;
    boot_disk_sha256 = $diskHash; checks = @('qemu', 'virtualbox'); completed_utc = [DateTime]::UtcNow.ToString('o') } |
    ConvertTo-Json | Set-Content -Encoding UTF8 -LiteralPath $evidence
Write-Output "Both Windows VM suites passed. Evidence: $evidence"
