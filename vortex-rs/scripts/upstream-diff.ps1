# Lists upstream Vortex changes since the last commit ported to vortex-rs.
#
#   pwsh vortex-rs/scripts/upstream-diff.ps1            # summary of changed areas
#   pwsh vortex-rs/scripts/upstream-diff.ps1 -Full      # every changed file
#   pwsh vortex-rs/scripts/upstream-diff.ps1 -Log       # upstream commit log
#
# The baseline lives in vortex-rs/UPSTREAM_BASE. After porting, merge
# upstream/master into the fork and write the new commit hash there.
param(
    [switch]$Full,
    [switch]$Log,
    [string]$Upstream = "upstream/master"
)
$ErrorActionPreference = "Stop"
$repo = git rev-parse --show-toplevel
$base = (Get-Content (Join-Path $repo "vortex-rs/UPSTREAM_BASE") -TotalCount 1).Trim()

if (-not (git remote | Select-String -SimpleMatch "upstream")) {
    git remote add upstream https://github.com/Nexus-Mods/Vortex.git
}
git fetch upstream --quiet

$head = git rev-parse $Upstream
$count = git rev-list --count "$base..$head"
Write-Host "Baseline $($base.Substring(0,9)) -> $Upstream $($head.Substring(0,9)): $count new upstream commits"
if ($count -eq "0") { return }

if ($Log) {
    git log --no-merges --format="%h %ad %s" --date=short "$base..$head"
    return
}

$files = git diff --name-only "$base" "$head" -- src extensions packages
if ($Full) {
    git diff --stat=200 "$base" "$head" -- src extensions packages
    return
}

# Group by the area that maps to a vortex-rs module (see UPSTREAM.md).
$files |
    ForEach-Object {
        $p = $_ -split "/"
        if ($p[0] -eq "src" -and $p.Length -gt 4 -and $p[3] -eq "extensions") { "src/renderer/src/extensions/" + $p[4] }
        elseif ($p[0] -eq "extensions" -and $p[1] -eq "games") { "extensions/games/" + $p[2] }
        elseif ($p.Length -gt 1) { $p[0] + "/" + $p[1] }
        else { $p[0] }
    } |
    Group-Object |
    Sort-Object Count -Descending |
    ForEach-Object { "{0,5}  {1}" -f $_.Count, $_.Name }
