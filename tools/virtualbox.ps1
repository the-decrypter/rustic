[CmdletBinding(DefaultParameterSetName = 'Iso')]
param(
    [Parameter(Mandatory = $true, ParameterSetName = 'Iso')][string]$Iso,
    [Parameter(Mandatory = $true, ParameterSetName = 'Disk')][string]$BootDisk,
    [string]$Name = 'Rustic Graphite',
    [string]$BaseFolder,
    [string]$VBoxManage,
    [string]$DataImage,
    [switch]$Start,
    [switch]$SessionOnly
)

$ErrorActionPreference = 'Stop'
if ($DataImage -and $SessionOnly) { throw 'Choose either -DataImage or -SessionOnly.' }
$dataPath = if ($DataImage) {
    $image = Get-Item -LiteralPath $DataImage
    $header = [Text.Encoding]::ASCII.GetBytes('RUSTIC-DATA-IDE-V1')
    $buffer = New-Object byte[] $header.Length
    $stream = [IO.File]::OpenRead($image.FullName)
    try {
        if ($stream.Length -ne 4MB -or $stream.Read($buffer, 0, $buffer.Length) -ne $buffer.Length -or
            [Text.Encoding]::ASCII.GetString($buffer) -cnotin 'RUSTIC-DATA-IDE-V1', 'RUSTIC-DATA-IDE-V2') {
            throw 'Choose a raw Rustic data image created by make_data_disk.py.'
        }
    } finally { $stream.Dispose() }
    $image.FullName
}
$bootPath = if ($Iso) { (Resolve-Path -LiteralPath $Iso).Path } else { (Resolve-Path -LiteralPath $BootDisk).Path }
$bootOrder = if ($Iso) { 'dvd' } else { 'disk' }
if (!$BaseFolder) { $BaseFolder = Join-Path (Split-Path -Parent $bootPath) 'Rustic VMs' }
$BaseFolder = [IO.Path]::GetFullPath($BaseFolder)
if (!$VBoxManage) {
    $command = Get-Command VBoxManage.exe -ErrorAction SilentlyContinue
    if ($command) { $VBoxManage = $command.Source }
    else { $VBoxManage = Join-Path $env:ProgramFiles 'Oracle\VirtualBox\VBoxManage.exe' }
}
if (!(Test-Path -LiteralPath $VBoxManage -PathType Leaf)) {
    throw 'VBoxManage.exe was not found. Install Oracle VirtualBox or pass -VBoxManage.'
}
if ($Name.IndexOfAny([IO.Path]::GetInvalidFileNameChars()) -ne -1 -or $Name -in '.', '..') {
    throw 'Choose a VM name that is also a valid Windows folder name.'
}

function Invoke-VBox {
    & $VBoxManage @args
    if ($LASTEXITCODE -ne 0) { throw "VBoxManage $($args[0]) failed with exit code $LASTEXITCODE." }
}

$vmFolder = Join-Path $BaseFolder $Name
if (Test-Path -LiteralPath $vmFolder) { throw "VM folder already exists: $vmFolder" }
if ((Invoke-VBox list vms) -match ('^"' + [regex]::Escape($Name) + '" ')) {
    throw "A registered VM already uses the name $Name. Pass a different -Name."
}

Invoke-VBox createvm --name $Name --ostype Other_64 --basefolder $BaseFolder --register
$serial = Join-Path $vmFolder 'serial.log'
Invoke-VBox modifyvm $Name --firmware efi64 --memory 256 --cpus 1 `
    --graphicscontroller vboxsvga --accelerate-3d off --vram 32 --mouse ps2 --keyboard ps2 `
    --nic1 none --boot1 $bootOrder --boot2 none --uart1 0x3f8 4 --uart-mode1 file $serial
Invoke-VBox storagectl $Name --name IDE --add ide --controller PIIX4
if ($Iso) {
    Invoke-VBox storageattach $Name --storagectl IDE --port 1 --device 0 --type dvddrive --medium $bootPath
} else {
    $bootVdi = Join-Path $vmFolder 'rustic-boot.vdi'
    Invoke-VBox convertfromraw $bootPath $bootVdi --format VDI
    Invoke-VBox storageattach $Name --storagectl IDE --port 1 --device 0 --type hdd --medium $bootVdi
}

if (!$SessionOnly) {
    $vdi = Join-Path $vmFolder 'rustic-data.vdi'
    if ($dataPath) {
        Invoke-VBox convertfromraw $dataPath $vdi --format VDI
    } else {
        $raw = Join-Path $vmFolder 'rustic-data.raw'
        $stream = [IO.File]::Open($raw, [IO.FileMode]::CreateNew)
        try {
            $header = [Text.Encoding]::ASCII.GetBytes('RUSTIC-DATA-IDE-V1')
            $stream.SetLength(4MB)
            $stream.Write($header, 0, $header.Length)
        } finally { $stream.Dispose() }
        Invoke-VBox convertfromraw $raw $vdi --format VDI
        Remove-Item -LiteralPath $raw
    }
    Invoke-VBox storageattach $Name --storagectl IDE --port 0 --device 0 --type hdd --medium $vdi
}

if ($Start) { Invoke-VBox startvm $Name --type gui }
else { Write-Output "Rustic VM configured. Select '$Name' in VirtualBox to start it." }
