# apply-gpui-fold-patch.ps1
# ----------------------------------------------------------------------------
# Self-healing patch for the gpui-component git checkout used by this project.
#
# Problem: preview.rs (src/editor_app/preview.rs) relies on two methods that
# are NOT in the upstream gpui-component public API:
#   * InputState::folded_ranges()
#   * InputState::set_folded(...)
# These are added by the patch described in
# PREVIEW_FOLD_PRESERVATION_gpui-component_Patch.md.
#
# Cargo fingerprints git-sourced crates by their commit rev, NOT by file mtime.
# That means editing the cached checkout source does NOT trigger recompilation,
# so the binary links a STALE rlib that lacks the patched methods -> E0599.
#
# This script:
#   1. Reads the current gpui-component rev from Cargo.lock.
#   2. Locates the matching git checkout of crates/ui/src/input/state.rs.
#   3. Applies the two methods if they are missing.
#   4. If it had to patch (or the marker is stale), runs
#      `cargo clean -p gpui-component` so the next build recompiles the crate
#      against the patched source.
#
# It is idempotent: if the patch is already present and the marker exists it
# does nothing (no forced recompile, fast).
# ----------------------------------------------------------------------------
$ErrorActionPreference = 'Stop'

$ProjectRoot = Split-Path -Parent $MyInvocation.MyCommand.Definition
$CargoLock   = Join-Path $ProjectRoot 'Cargo.lock'
$Marker      = Join-Path $ProjectRoot '.gpui_fold_patch_marker'

if (-not (Test-Path $CargoLock)) {
    Write-Host "apply-gpui-fold-patch: Cargo.lock not found at $CargoLock - skipping"
    exit 0
}

# --- 1. determine current gpui-component rev from Cargo.lock -----------------
$rev = $null
foreach ($line in (Get-Content $CargoLock)) {
    if ($line -match 'gpui-component#([0-9a-f]+)') {
        $rev = $Matches[1]
        break
    }
}
if (-not $rev) {
    Write-Host 'apply-gpui-fold-patch: could not find gpui-component rev in Cargo.lock - skipping'
    exit 0
}
$short = $rev.Substring(0, 7)

# --- 2. locate the checkout's state.rs ---------------------------------------
$cargoGit = Join-Path $env:USERPROFILE '.cargo\git\checkouts'
$stateRs = $null
if (Test-Path $cargoGit) {
    foreach ($pkgDir in (Get-ChildItem -Path $cargoGit -Directory -Filter '*gpui-component*')) {
        $candidate = Join-Path $pkgDir.FullName (Join-Path $short 'crates\ui\src\input\state.rs')
        if (Test-Path $candidate) { $stateRs = $candidate; break }
    }
}
if (-not $stateRs) {
    Write-Host "apply-gpui-fold-patch: checkout for rev $short not found under $cargoGit - skipping"
    exit 0
}

# --- 3. reconstruct the desired (patched) source from the PRISTINE git db -----
# We always build the desired content from the pristine upstream source so the
# result is correct regardless of the checkout's current state (unpatched,
# already-patched, or broken by a previous edit). We only rewrite the file and
# force a recompile when the result actually differs from what is on disk.
$inputDir  = Split-Path -Parent $stateRs                                  # .../input
$pkgRevDir = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $inputDir))) # .../checkouts/HASH/REV
$hashName  = Split-Path -Leaf (Split-Path -Parent $pkgRevDir)            # HASH
$gitDir    = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $pkgRevDir)) # .../git
$dbDir     = Join-Path (Join-Path $gitDir 'db') $hashName
$gitSpec   = if (Test-Path (Join-Path $dbDir 'git')) { Join-Path $dbDir 'git' } else { $dbDir }

$pristine = & git --git-dir=$gitSpec show ($rev + ':crates/ui/src/input/state.rs') 2>$null
if (-not $pristine -or $pristine.Length -eq 0) {
    Write-Host 'apply-gpui-fold-patch: could not read pristine source from git db - skipping'
    exit 0
}

$lines = $pristine
$start = -1
for ($i = 0; $i -lt $lines.Length; $i++) {
    if ($lines[$i] -match 'pub fn set_scroll_offset\(') { $start = $i; break }
}
if ($start -lt 0) {
    Write-Error 'apply-gpui-fold-patch: could not find set_scroll_offset anchor'
    exit 1
}
# find the closing brace of the set_scroll_offset method via brace counting
$depth = 0; $end = $start
for ($j = $start; $j -lt $lines.Length; $j++) {
    foreach ($ch in $lines[$j].ToCharArray()) {
        if ($ch -eq '{') { $depth++ } elseif ($ch -eq '}') { $depth-- }
    }
    if ($depth -eq 0) { $end = $j; break }
}
$insert = @(
    '    /// Returns all currently folded ranges.',
    '    pub fn folded_ranges(&self) -> &[crate::input::display_map::FoldRange] {',
    '        self.display_map.folded_ranges()',
    '    }',
    '',
    '    /// Set the fold state for a fold candidate at the given start_line.',
    '    pub fn set_folded(',
    '        &mut self,',
    '        start_line: usize,',
    '        folded: bool,',
    '        _window: &mut Window,',
    '        cx: &mut Context<Self>,',
    '    ) {',
    '        self.display_map.set_folded(start_line, folded);',
    '        cx.notify();',
    '    }',
    '',
    '    /// Returns the Y coordinate (relative to the editor''s top, i.e. in the',
    '    /// same space used for overlaying absolutely-positioned children) of the',
    '    /// given buffer byte `offset`, correctly accounting for folding and',
    '    /// scrolling. Returns `None` if the editor has not been laid out yet.',
    '    /// Used to anchor floating toolboxes to their source lines.',
    '    pub fn offset_y(&self, offset: usize) -> Option<gpui::Pixels> {',
    '        let (_, _, pos) = self.line_and_position_for_offset(offset);',
    '        pos.map(|p| p.y)',
    '    }',
    ''
)
$desired = [System.Collections.Generic.List[string]]::new()
for ($k = 0; $k -le $end; $k++) { $desired.Add($lines[$k]) }
foreach ($l in $insert) { $desired.Add($l) }
for ($k = $end + 1; $k -lt $lines.Length; $k++) { $desired.Add($lines[$k]) }
$desiredText = $desired -join "`n"

# Normalize line endings so a CRLF checkout compares equal to our LF desired text.
$current = [System.IO.File]::ReadAllText($stateRs) -replace "`r`n", "`n"
if ($current -eq $desiredText) {
    if (-not (Test-Path $Marker) -or ((Get-Content $Marker) -ne $short)) {
        Set-Content -Path $Marker -Value $short
    }
    Write-Host "apply-gpui-fold-patch: already correctly patched for rev $short - nothing to do"
} else {
    [System.IO.File]::WriteAllText($stateRs, $desiredText)
    Write-Host 'apply-gpui-fold-patch: wrote patched state.rs'
    # git-sourced crates are fingerprinted by commit rev, not file mtime, so a
    # rewrite alone will NOT trigger recompilation - force it explicitly.
    Push-Location $ProjectRoot
    try {
        Write-Host 'apply-gpui-fold-patch: cargo clean -p gpui-component (forces recompile with patch)'
        cargo clean -p gpui-component
    } finally {
        Pop-Location
    }
    Set-Content -Path $Marker -Value $short
    Write-Host "apply-gpui-fold-patch: done (rev $short)"
}
