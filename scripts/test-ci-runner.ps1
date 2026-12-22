# Verify the fixed native runner commands parse on Windows PowerShell, including
# their encoded-command size. Real JIT execution requires a private GitHub scope
# and a separately prepared non-administrator account; CI never registers one.
$ErrorActionPreference = 'Stop'
$source = Get-Content -Raw (Join-Path $PSScriptRoot '../crates/lan-c0d3r/src/ci.rs')
$gitea = Get-Content -Raw (Join-Path $PSScriptRoot '../crates/lan-c0d3r/src/ci/gitea.rs')
$gitlab = Get-Content -Raw (Join-Path $PSScriptRoot '../crates/lan-c0d3r/src/ci/gitlab.rs')
foreach ($name in @('WINDOWS_CHECK', 'WINDOWS_LAUNCH', 'GITLAB_WINDOWS_CHECK', 'GITLAB_WINDOWS_LAUNCH', 'GITEA_WINDOWS_CHECK', 'GITEA_WINDOWS_LAUNCH')) {
    $scriptSource = if ($name.StartsWith('GITLAB_')) { $gitlab } elseif ($name.StartsWith('GITEA_')) { $gitea } else { $source }
    $match = [regex]::Match($scriptSource, ('const ' + $name + ': &str = r#"(.*?)"#;'), [System.Text.RegularExpressions.RegexOptions]::Singleline)
    if (!$match.Success) { throw "Could not locate fixed CI script $name" }
    $script = $match.Groups[1].Value
    $tokens = $null
    $errors = $null
    [System.Management.Automation.Language.Parser]::ParseInput($script, [ref]$tokens, [ref]$errors) | Out-Null
    if ($errors.Count -ne 0) { throw "Invalid PowerShell in $name`: $($errors | Out-String)" }
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
    if (($encoded.Length + 89) -ge 8000) { throw "$name exceeds the Windows command line budget" }
}
Write-Output 'Fixed CI runner PowerShell commands parse successfully.'
