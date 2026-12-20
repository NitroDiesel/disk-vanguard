# Elevated Windows integration check. Takes no disk or path arguments. Only creates a new disposable VHDX.
# Run after cargo build -p dv-cli. The normal workspace checks do not run this script.
#Requires -RunAsAdministrator
$ErrorActionPreference = 'Stop'
$cli = (Resolve-Path "$PSScriptRoot\..\target\debug\dvg.exe").Path
$work = New-Item -ItemType Directory -Path (Join-Path (Split-Path $cli) ("vhd-test-" + [guid]::NewGuid()))
$image = Join-Path $work.FullName 'test.vhdx'
$create = Join-Path $work.FullName 'create.txt'
$sizeMiB = 197

function Get-TestImageDisk {
    $disk = Get-DiskImage -ImagePath $image | Get-Disk
    if (@($disk).Count -ne 1 -or $disk.IsSystem -or $disk.IsBoot -or
        $disk.BusType -ne 'File Backed Virtual' -or $disk.Size -ne $sizeMiB * 1MB -or
        $disk.Number -ne $number -or $disk.UniqueId -ne $identity) {
        throw 'Disposable disk identity check failed'
    }
    $disk
}

function Invoke-ImageCheck([int]$expected, [string[]]$options, [string]$matchText) {
    $null = Get-TestImageDisk
    $result = & $cli repair $number @options
    if ($LASTEXITCODE -ne $expected -or ($matchText -and ($result -join ' ') -notmatch $matchText)) {
        throw "Unexpected exit or output for $options ($LASTEXITCODE) $result"
    }
    Write-Output "PASS $options $result"
}

try {
    if ($image -match '[^\x20-\x7e]|"') { throw 'Use an ASCII workspace path' }
    Set-Content -LiteralPath $create -Encoding ascii -Value "create vdisk file=`"$image`" maximum=$sizeMiB type=expandable"
    & "$env:SystemRoot\System32\diskpart.exe" /s $create | Out-Null
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $image)) { throw 'Cannot create test VHDX' }
    $attached = Mount-DiskImage -ImagePath $image -NoDriveLetter -PassThru
    $initial = $attached | Get-Disk
    $number = $initial.Number
    $identity = $initial.UniqueId
    $token = "DRIVE$number-${sizeMiB}MB"
    $disk = Get-TestImageDisk
    if ($disk.PartitionStyle -ne 'RAW' -or $disk.LogicalSectorSize -ne 512) { throw 'Expected new blank 512-byte disk' }
    Invoke-ImageCheck 3 @('repair','--confirm','WRONG') ''
    Invoke-ImageCheck 2 @('overwrite','--erase','--range','0:198','--confirm',$token) ''
    Invoke-ImageCheck 0 @('overwrite','--erase','--range','1:3','--pattern','alt','--confirm',$token) 'sectors written 4096\b'
    Invoke-ImageCheck 0 @('refresh','--range','1:3','--confirm',$token) 'sectors written 4096\b'
    Invoke-ImageCheck 0 @('repair','--confirm',$token) 'sectors written 0\b'
    $null = Get-TestImageDisk
    $stream = [IO.File]::Open("\\.\PhysicalDrive$number",'Open','Read','ReadWrite')
    try {
        $bytes = New-Object byte[] (4MB)
        if ($stream.Read($bytes,0,$bytes.Length) -ne $bytes.Length) { throw 'Short read' }
        $zeros = [Convert]::ToBase64String((New-Object byte[] (1MB)))
        if ([Convert]::ToBase64String($bytes,0,1MB) -ne $zeros -or
            [Convert]::ToBase64String($bytes,3MB,1MB) -ne $zeros -or
            [Convert]::ToBase64String($bytes,1MB,1MB) -eq $zeros) { throw 'Unexpected range contents' }
    } finally { $stream.Dispose() }
    Write-Output 'PASS untouched range boundaries'
    $null = Get-TestImageDisk | Initialize-Disk -PartitionStyle GPT
    $partition = Get-TestImageDisk | New-Partition -Size 64MB -AssignDriveLetter
    if ($partition.DiskNumber -ne $number -or !$partition.DriveLetter) { throw 'Unexpected test partition' }
    $null = Get-TestImageDisk
    $null = $partition | Format-Volume -FileSystem NTFS -NewFileSystemLabel DVGTEST -Confirm:$false
    $file = "$($partition.DriveLetter):\sample.bin"
    $sample = New-Object byte[] (4MB)
    [Random]::new(19).NextBytes($sample)
    [IO.File]::WriteAllBytes($file,$sample)
    $before = (Get-FileHash -LiteralPath $file).Hash
    $held = [IO.File]::OpenRead($file)
    try { Invoke-ImageCheck 1 @('refresh','--confirm',$token) '' } finally { $held.Dispose() }
    Invoke-ImageCheck 0 @('refresh','--confirm',$token) 'sectors written 403456\b'
    if ((Get-FileHash -LiteralPath $file).Hash -ne $before) { throw 'Mounted file changed' }
    Write-Output 'PASS mounted NTFS file hash after full refresh'
    $null = Get-TestImageDisk | New-Partition -UseMaximumSize -GptType '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}'
    Invoke-ImageCheck 1 @('refresh','--confirm',$token) ''
} finally {
    if ($attached) { $null = Dismount-DiskImage -ImagePath $image }
    if (Test-Path -LiteralPath $image) { Remove-Item -LiteralPath $image }
    if (Test-Path -LiteralPath $create) { Remove-Item -LiteralPath $create }
    Remove-Item -LiteralPath $work.FullName
}
