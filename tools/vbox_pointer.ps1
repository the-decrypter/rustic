param(
    [Parameter(Mandatory = $true)][string]$Name,
    [int]$X,
    [int]$Y,
    [ValidateRange(0, 1)][int]$Left
)

$ErrorActionPreference = 'Stop'
$virtualBox = New-Object -ComObject VirtualBox.VirtualBox
$session = New-Object -ComObject VirtualBox.Session
$machine = $virtualBox.FindMachine($Name)
# LockType_Shared attaches to the existing console without changing VM settings.
$machine.LockMachine($session, 1)
try {
    do {
        $dx = [Math]::Min(90, [Math]::Max(-90, $X))
        $dy = [Math]::Min(90, [Math]::Max(-90, $Y))
        $session.Console.Mouse.PutMouseEvent($dx, $dy, 0, 0, $Left)
        Start-Sleep -Milliseconds 70
        $X -= $dx
        $Y -= $dy
    } while ($X -ne 0 -or $Y -ne 0)
} finally { $session.UnlockMachine() }
