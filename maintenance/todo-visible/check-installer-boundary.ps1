param([Parameter(Mandatory)][string]$Installer, [Parameter(Mandatory)][string]$Fixture)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (Test-Path -LiteralPath $Fixture) { throw 'Fixture must be new' }
$parseTokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($Installer, [ref]$parseTokens, [ref]$parseErrors)
if ($parseErrors.Count) { throw 'Candidate installer does not parse' }
$selectionCalls = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and
    $node.GetCommandName() -eq 'Ensure-Junction' -and
    $node.Extent.Text -match '-LinkPath\s+\$currentDir\b'
}, $true))
if ($selectionCalls.Count -ne 1 -or
    $selectionCalls[0].Extent.Text -notmatch '-InstallerOwnedTargetPrefix\s+\$releasesDir\b') {
    throw 'Candidate installer selection call does not enforce its releases ownership prefix'
}
# Load only the actual ownership primitives, never the installer's top-level actions.
foreach ($name in @('Add-JunctionSupportType', 'Test-IsJunction', 'Set-JunctionTarget', 'Ensure-Junction')) {
    $definitions = @($ast.FindAll({ param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $true))
    if ($definitions.Count -ne 1) { throw "Missing/ambiguous candidate ownership primitive: $name" }
    . ([scriptblock]::Create($definitions[0].Extent.Text))
}
$custom = Join-Path $Fixture 'custom\accepted'
$releases = Join-Path $Fixture 'releases'
$old = Join-Path $releases 'old'
$new = Join-Path $releases 'new'
$current = Join-Path $Fixture 'current'
$owned = Join-Path $Fixture 'owned-current'
New-Item -ItemType Directory -Path $custom, $old, $new | Out-Null
New-Item -ItemType Junction -Path $current -Target $custom | Out-Null
New-Item -ItemType Junction -Path $owned -Target $old | Out-Null
$rejected = $false
try {
    Ensure-Junction -LinkPath $current -TargetPath $new -InstallerOwnedTargetPrefix $releases
} catch {
    if ($_.Exception.Message -notlike '*not managed by this installer*') { throw }
    $rejected = $true
}
if (-not $rejected) { throw 'Candidate installer accepted replacement of a protected selection' }
if ([CodexInstaller.JunctionV3]::ResolveDirectory($current) -ne [CodexInstaller.JunctionV3]::ResolveDirectory($custom)) {
    throw 'Protected selection changed during the refusal'
}
# Positive control: the same actual function can update its own managed selection.
Ensure-Junction -LinkPath $owned -TargetPath $new -InstallerOwnedTargetPrefix $releases
if ([CodexInstaller.JunctionV3]::ResolveDirectory($owned) -ne [CodexInstaller.JunctionV3]::ResolveDirectory($new)) {
    throw 'Ownership positive control failed'
}
Write-Output 'TODO_INSTALLER_BOUNDARY_PASS protected-refusal and owned-selection positive control'
