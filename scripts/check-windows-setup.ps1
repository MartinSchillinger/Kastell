# Checks on real Windows that the setup offers Kastell as the program for
# mail links, also when it runs over an installed Kastell like an update does,
# and that the uninstaller takes it away again. Installs and removes Kastell
# for the current user.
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

foreach ($round in 'first installation', 'installation over it') {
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
    Write-Output "Kastell is registered after the $round"
}

# With "_?=" the uninstaller runs in place, so that one can wait for it.
Run "$dir\uninstall.exe" "/S _?=$dir"
if (Test-Path "$dir\kastell.exe") { throw 'kastell.exe is still there' }
Expect 'Registration' (Entry 'Software\RegisteredApplications' 'Kastell') $null
foreach ($key in $capabilities, "Software\Classes\$class", 'Software\Classes\mailto') {
    if (Test-Path "HKCU:\$key") { throw "$key is left behind" }
}
Write-Output 'Nothing of it is left after uninstalling'
