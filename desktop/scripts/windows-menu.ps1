# Adds MaaX to the Start menu and to the right-click menu of folders, for the
# current user only. Undo with: windows-menu.ps1 -Remove
param(
    [switch]$Remove,
    # Where the programs are, and where the CLI starts.
    [string]$Programs = (Join-Path $env:USERPROFILE '.cargo\bin'),
    [string]$Work = (Join-Path ([Environment]::GetFolderPath('MyDocuments')) 'MaaX')
)
$ErrorActionPreference = 'Stop'

$app = Join-Path $Programs 'maax-desktop.exe'
$cli = Join-Path $Programs 'maax.exe'
$start = Join-Path ([Environment]::GetFolderPath('Programs')) 'MaaX'
$classes = 'HKCU:\Software\Classes'
# A folder itself, and the empty space inside an open folder.
$places = "$classes\Directory\shell", "$classes\Directory\Background\shell"

if ($Remove) {
    foreach ($place in $places) {
        foreach ($name in 'MaaX', 'MaaXCli') {
            if (Test-Path "$place\$name") { Remove-Item "$place\$name" -Recurse }
        }
    }
    foreach ($name in 'MaaX.lnk', 'MaaX CLI.lnk') {
        if (Test-Path "$start\$name") { Remove-Item "$start\$name" }
    }
    if ((Test-Path $start) -and -not (Get-ChildItem $start)) { Remove-Item $start }
    Write-Output 'MaaX was removed from the menus. The programs are still installed.'
    return
}

foreach ($program in $app, $cli) {
    if (-not (Test-Path $program)) { throw "$program is missing. Install it with cargo first." }
}

[void](New-Item $start -ItemType Directory -Force)
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut("$start\MaaX.lnk")
$link.TargetPath = $app
$link.WorkingDirectory = $env:USERPROFILE
$link.Description = 'MaaX desktop app'
$link.Save()
# The CLI starts in a folder of its own: it can read everything where it starts.
[void](New-Item $Work -ItemType Directory -Force)
$link = $shell.CreateShortcut("$start\MaaX CLI.lnk")
$link.TargetPath = $cli
$link.Arguments = ''
$link.WorkingDirectory = $Work
$link.IconLocation = "$cli,0"
$link.Description = 'MaaX in a terminal'
$link.Save()

function Add-Entry($place, $name, $text, $icon, $command) {
    [void](New-Item "$place\$name\command" -Force)
    Set-Item "$place\$name" $text
    Set-ItemProperty "$place\$name" Icon "$icon,0"
    Set-Item "$place\$name\command" $command
}
foreach ($place in $places) {
    # The dot after %V keeps the \ of a drive such as C:\ from escaping the quote.
    Add-Entry $place 'MaaX' 'Open in MaaX' $app "`"$app`" `"%V.`""
    Add-Entry $place 'MaaXCli' 'Open in MaaX CLI' $cli "`"$cli`" chat --folder `"%V.`""
}
Write-Output 'MaaX was added to the Start menu and to the right-click menu of folders.'
