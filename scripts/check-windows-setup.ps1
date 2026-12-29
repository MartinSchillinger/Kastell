# Checks on real Windows that the setup offers Kastell as the program for
# mail links, also when it runs over an installed Kastell like an update does,
# and that the uninstaller takes it away again. The entry that starts Kastell
# with the system and the icon for notifications have to outlive a new version,
# but not Kastell. Installs and removes Kastell for the current user.
param([Parameter(Mandatory)] [string] $Setup)
$ErrorActionPreference = 'Stop'

function Run($file, $arguments) {
    $process = Start-Process $file $arguments -PassThru
    if (-not $process.WaitForExit(120000)) { throw "$file does not end" }
    if ($process.ExitCode -ne 0) { throw "$file ended with $($process.ExitCode)" }
}

# The value of a registry entry of the current user, or nothing. An empty
# name means the key's default value.
function Entry($key, $name) {
    $open = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($key)
    if ($null -eq $open) { return $null }
    try { $open.GetValue($name) } finally { $open.Dispose() }
}

function Expect($what, $actual, $expected) {
    if ($actual -ne $expected) { throw "${what}: '$actual' instead of '$expected'" }
}

$dir = Join-Path $env:LOCALAPPDATA 'Kastell'
$command = "`"$dir\kastell.exe`" `"%1`""
$run = 'Software\Microsoft\Windows\CurrentVersion\Run'
$autostart = "`"$dir\kastell.exe`" --autostart"
$notifications = 'Software\Classes\AppUserModelId\io.github.martinschillinger.kastell'
$icon = "$dir\notification-icon.png"

foreach ($round in 'first installation', 'installation over it', 'installation that replaces it') {
    # What the setup does when the user lets it uninstall the old version.
    if ($round -eq 'installation that replaces it') { Run "$dir\uninstall.exe" "/S /P _?=$dir" }
    Run $Setup '/S'
    if (-not (Test-Path "$dir\kastell.exe")) { throw "$round put no kastell.exe into $dir" }
    # The way Windows goes from the list of programs to the command.
    $capabilities = Entry 'Software\RegisteredApplications' 'Kastell'
    if (-not $capabilities) { throw "Kastell is not registered after the $round" }
    Expect 'Name' (Entry $capabilities 'ApplicationName') 'Kastell'
    if (-not (Entry $capabilities 'ApplicationDescription')) { throw 'Windows hides programs without a description' }
    $class = Entry "$capabilities\UrlAssociations" 'mailto'
    Expect 'Class' $class 'Kastell.Url.mailto'
    if ($null -eq (Entry "Software\Classes\$class" 'URL Protocol')) { throw 'The class is not one for links' }
    Expect 'Command' (Entry "Software\Classes\$class\shell\open\command" '') $command
    if ($round -eq 'first installation') {
        # Kastell writes this once the user wants it.
        if (-not (Test-Path "HKCU:\$run")) { New-Item "HKCU:\$run" | Out-Null }
        Set-ItemProperty "HKCU:\$run" 'Kastell' $autostart
        # And this at every start.
        New-Item "HKCU:\$notifications" -Force | Out-Null
        Set-ItemProperty "HKCU:\$notifications" 'IconUri' $icon
        Set-Content $icon 'icon'
    }
    Expect 'Start with the system' (Entry $run 'Kastell') $autostart
    Expect 'Icon for notifications' (Entry $notifications 'IconUri') $icon
    if (-not (Test-Path $icon)) { throw "$icon is gone after the $round" }
    Write-Output "Kastell is registered after the $round"
}

# With "_?=" the uninstaller runs in place, so that one can wait for it.
Run "$dir\uninstall.exe" "/S _?=$dir"
if (Test-Path "$dir\kastell.exe") { throw 'kastell.exe is still there' }
Expect 'Registration' (Entry 'Software\RegisteredApplications' 'Kastell') $null
Expect 'Start with the system' (Entry $run 'Kastell') $null
foreach ($key in $capabilities, "Software\Classes\$class", 'Software\Classes\mailto', $notifications) {
    if (Test-Path "HKCU:\$key") { throw "$key is left behind" }
}
if (Test-Path $icon) { throw "$icon is left behind" }
Write-Output 'Nothing of it is left after uninstalling'
