# Embedded by dvg. All inputs are data. The URL travels only through a pipe.
$ErrorActionPreference = 'Stop'
$taskName = 'Disk Vanguard Monitor'
$keyPath = 'SOFTWARE\DiskVanguard\Monitor'
$hive = [Microsoft.Win32.Registry]::LocalMachine
$data = [IO.Path]::Combine([Environment]::GetFolderPath('CommonApplicationData'), 'DiskVanguard')
$access = [Security.AccessControl.AccessControlSections]::Access
$private = 'D:P(A;;KA;;;SY)(A;;KA;;;BA)'

function Set-MonitorSecret([byte[]]$bytes) {
    if (!$bytes.Length) {
        $key = $hive.OpenSubKey($keyPath, $true)
        if ($key) {
            try { $key.DeleteValue('Webhook', $false) } finally { $key.Dispose() }
        }
        return
    }
    Add-Type -AssemblyName System.Security
    $blob = [Security.Cryptography.ProtectedData]::Protect($bytes, $null, 'LocalMachine')
    # Machine DPAPI alone permits local decryption. Restrict access before writing even on reinstall.
    $acl = [Security.AccessControl.RegistrySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm($private, $access)
    $key = $hive.CreateSubKey($keyPath, 'ReadWriteSubTree', $acl)
    try {
        $key.SetAccessControl($acl)
        $key.SetValue('Webhook', $blob, 'Binary')
    } finally { $key.Dispose() }
}

function Get-MonitorSecret {
    Add-Type -AssemblyName System.Security
    $key = $hive.OpenSubKey($keyPath)
    try { $blob = $key.GetValue('Webhook') } finally { if ($key) { $key.Dispose() } }
    $bytes = [Security.Cryptography.ProtectedData]::Unprotect($blob, $null, 'LocalMachine')
    [Console]::OpenStandardOutput().Write($bytes, 0, $bytes.Length)
}

function Protect-MonitorDirectory {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    # Users can traverse the directory. Only status.json grants them read access explicitly.
    $acl.SetSecurityDescriptorSddlForm('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a0;;;BU)', $access)
    $dir = [IO.Directory]::CreateDirectory($data, $acl)
    $trusted = @('S-1-5-18', 'S-1-5-32-544')
    if (($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $dir.GetAccessControl().GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) {
        throw 'Unexpected owner or link at the monitor data directory'
    }
    $dir.SetAccessControl($acl)
    foreach ($file in $dir.EnumerateFileSystemInfos()) {
        if (($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            $file.GetAccessControl().GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) {
            throw 'Review untrusted files in the monitor data directory before installation'
        }
    }
}

function New-MonitorDefinition($scheduler) {
    $task = $scheduler.NewTask(0)
    $task.Principal.UserId = 'SYSTEM'
    $task.Principal.LogonType = 5
    $task.Principal.RunLevel = 1
    $task.Settings.ExecutionTimeLimit = 'PT0S'
    $task.Settings.DisallowStartIfOnBatteries = $false
    $task.Settings.StopIfGoingOnBatteries = $false
    $task.Settings.StartWhenAvailable = $true
    $task.Settings.MultipleInstances = 2
    $task.Settings.RestartInterval = 'PT1M'
    $task.Settings.RestartCount = 3
    $null = $task.Triggers.Create(8)
    $action = $task.Actions.Create(0)
    $action.Path = $env:DVG_MONITOR_EXE
    $action.Arguments = $env:DVG_MONITOR_ARGS
    return $task
}

function Stop-MonitorTask($task) {
    if ($task.GetInstances(0).Count -eq 0) { return }
    $task.Stop(0)
    for ($attempt = 0; $attempt -lt 50; $attempt++) {
        if ($task.GetInstances(0).Count -eq 0) { return }
        Start-Sleep -Milliseconds 100
    }
    throw 'The old monitor did not stop in time'
}

if ($env:DVG_MONITOR_OPERATION -eq 'read') {
    Get-MonitorSecret
    exit 0
}
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')
try { $old = $folder.GetTask($taskName) }
catch { if ($_.Exception.HResult -ne -2147024894) { throw } }
if ($env:DVG_MONITOR_OPERATION -eq 'uninstall') {
    if ($old) {
        Stop-MonitorTask $old
        $folder.DeleteTask($taskName, 0)
    }
    Set-MonitorSecret $null
    exit 0
}
if ($env:DVG_MONITOR_OPERATION -ne 'install') { throw 'Invalid monitor operation' }
$inputBytes = [IO.MemoryStream]::new()
[Console]::OpenStandardInput().CopyTo($inputBytes)
if ($env:DVG_MONITOR_KEEP -eq '1') {
    $key = $hive.OpenSubKey($keyPath)
    try { $saved = $key -and ($key.GetValueNames() -contains 'Webhook') }
    finally { if ($key) { $key.Dispose() } }
    if ($old -and $old.Definition.Actions.Item(1).Arguments -match '(^|\s)--webhook\s') {
        throw 'Legacy webhook found. Use --webhook-stdin to replace it or --no-webhook to remove it.'
    }
    if ($saved) { $env:DVG_MONITOR_ARGS += ' --service-webhook' }
}
if (!$inputBytes.Length -and $env:DVG_MONITOR_ARGS -match '--service-webhook' -and !$saved) {
    throw 'No webhook received'
}
$definition = New-MonitorDefinition $scheduler
# Validate before changing any installed state.
$null = $folder.RegisterTaskDefinition($taskName, $definition, 1, 'SYSTEM', $null, 5)
Protect-MonitorDirectory
if ($inputBytes.Length) { Set-MonitorSecret $inputBytes.ToArray() }
$registered = $folder.RegisterTaskDefinition($taskName, $definition, 6, 'SYSTEM', $null, 5)
# Replacing a task definition does not replace a running monitor with its old command line.
Stop-MonitorTask $registered
if (!$inputBytes.Length -and $env:DVG_MONITOR_KEEP -ne '1') { Set-MonitorSecret $null }
$null = $registered.Run($null)
