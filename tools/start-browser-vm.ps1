param([string]$Name = 'Rustic Graphite', [string]$VBoxManage = "$env:ProgramFiles\Oracle\VirtualBox\VBoxManage.exe")
$ErrorActionPreference='Stop'
$info=& $VBoxManage showvminfo $Name --machinereadable
if ($LASTEXITCODE) {throw "Could not find $Name."}
$uuid=(($info | Where-Object {$_ -match '^UUID='}) -split '"')[1]
$pipe="\\.\pipe\RusticBrowser-$uuid"
$bridge=Join-Path $PSScriptRoot 'browser_bridge.py'
$python=(Get-Command py.exe -ErrorAction Stop).Source
if ($info -notcontains 'VMState="poweroff"') {throw 'Shut down this VM before launching with the web bridge.'}
& $VBoxManage modifyvm $Name --uart2 0x2f8 3 --uart-mode2 server $pipe
if ($LASTEXITCODE) {throw 'Could not configure the browser serial port.'}
Start-Process -WindowStyle Hidden -FilePath $python -ArgumentList @('-3', ('"'+$bridge+'"'), '--pipe', $pipe)
& $VBoxManage startvm $Name --type gui
if ($LASTEXITCODE) {throw 'VirtualBox could not start the desktop.'}
