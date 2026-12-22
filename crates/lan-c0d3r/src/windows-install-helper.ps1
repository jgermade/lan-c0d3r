# Fixed script executed without a PTY over the pinned SSH connection.
$ErrorActionPreference = 'Stop'
$root = $env:LOCALAPPDATA
if (!$root -or ![IO.Path]::IsPathRooted($root)) { throw 'LOCALAPPDATA is unavailable' }
function PrivateDirectory([string]$path) {
    $directory = [IO.Directory]::CreateDirectory($path)
    if ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Refusing a reparse point' }
    return $directory.FullName
}
$root = PrivateDirectory $root
$dir = PrivateDirectory ([IO.Path]::Combine($root, 'lan-c0d3r'))
$dir = PrivateDirectory ([IO.Path]::Combine($dir, 'bin'))
$destination = [IO.Path]::Combine($dir, 'lan-c0d3r-session.exe')
function CheckDestination {
    if ([IO.File]::Exists($destination) -or [IO.Directory]::Exists($destination)) {
        $attributes = [IO.File]::GetAttributes($destination)
        if (($attributes -band [IO.FileAttributes]::ReparsePoint) -or ($attributes -band [IO.FileAttributes]::Directory)) { throw 'Refusing a non-regular helper file' }
    }
}
function Digest([string]$path) {
    $stream = [IO.File]::OpenRead($path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','').ToLowerInvariant() } finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}
CheckDestination
$inputStream = [Console]::OpenStandardInput()
$header = New-Object byte[] 64
$offset = 0
while ($offset -lt $header.Length) {
    $read = $inputStream.Read($header, $offset, $header.Length - $offset)
    if ($read -le 0) { throw 'Missing helper digest' }
    $offset += $read
}
$expected = [Text.Encoding]::ASCII.GetString($header)
if ($expected -cnotmatch '^[0-9a-f]{64}$') { throw 'Invalid helper digest' }
$tmp = [IO.Path]::Combine($dir, '.lan-c0d3r-session-' + [Guid]::NewGuid().ToString('N') + '.tmp')
try {
    $file = [IO.File]::Open($tmp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        $buffer = New-Object byte[] 65536
        $total = 0
        while (($read = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
            $total += $read
            if ($total -gt 8388608) { throw 'Helper exceeds the size limit' }
            $file.Write($buffer, 0, $read)
        }
        if ($total -eq 0) { throw 'Empty helper' }
    } finally { $file.Dispose() }
    if ((Digest $tmp) -cne $expected) {
        throw 'Helper checksum mismatch; the installed file was not changed'
    }
    # Publish only the managed file, never a manual PATH helper.
    CheckDestination
    if ([IO.File]::Exists($destination)) {
        if ((Digest $destination) -cne $expected) {
            [IO.File]::Replace($tmp, $destination, [NullString]::Value)
        }
    } else {
        [IO.File]::Move($tmp, $destination)
    }
    'installed=yes'
} finally {
    if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) }
}
