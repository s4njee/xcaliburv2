# Compare successful release runs of windows_budgets and windows_speed on one machine.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string[]]$BaselineLog,
    [Parameter(Mandatory)][string[]]$CandidateLog
)

$ErrorActionPreference = 'Stop'
$metrics = @(
    'start_200_ms', 'memory_200_mib', 'idle_cpu_pct',
    'open_1000_ms', 'open_100000_first_ms', 'open_100000_all_ms', 'memory_100000_added_mib',
    'copy_256mib_s', 'copy_2000_small_s', 'copy_300_selected_s', 'trash_1000_s', 'restore_1000_s'
)

function Read-BenchmarkSamples([string[]]$Paths) {
    $samples = [ordered]@{}
    foreach ($metric in $metrics) {
        $samples[$metric] = [Collections.Generic.List[decimal]]::new()
    }
    foreach ($path in $Paths) {
        $seen = @{}
        foreach ($line in Get-Content -LiteralPath $path) {
            if ($line -match 'test result:\s+FAILED\.') { throw "The benchmark run failed in $path" }
            if (!$line.StartsWith("xxplorer-benchmark`t", [StringComparison]::Ordinal)) { continue }
            if ($line -cnotmatch '^xxplorer-benchmark\t([a-z0-9_]+)\t([0-9]+(?:\.[0-9]+)?)$') {
                throw "Invalid benchmark measurement in $path"
            }
            $metric = $Matches[1]
            $value = [decimal]::Parse($Matches[2], [Globalization.CultureInfo]::InvariantCulture)
            if (!$samples.Contains($metric) -or $seen.ContainsKey($metric)) {
                throw "Unexpected or duplicate benchmark measurement '$metric' in $path"
            }
            $seen[$metric] = $true
            $samples[$metric].Add($value)
        }
        if ($seen.Count -eq 0) { throw "No benchmark measurements in $path" }
    }
    $counts = @($samples.Values | ForEach-Object Count | Sort-Object -Unique)
    if ($counts.Count -ne 1 -or $counts[0] -eq 0) {
        throw 'Expected the same number of measurements for every benchmark. Include both suites for each run.'
    }
    $samples
}

function Median([decimal[]]$Values) {
    $sorted = @($Values | Sort-Object)
    $middle = $sorted.Count -shr 1
    if ($sorted.Count % 2) { return $sorted[$middle] }
    ($sorted[$middle - 1] + $sorted[$middle]) / 2
}

$baseline = Read-BenchmarkSamples $BaselineLog
$candidate = Read-BenchmarkSamples $CandidateLog
if ($baseline[$metrics[0]].Count -ne $candidate[$metrics[0]].Count) {
    throw 'Baseline and candidate must contain the same number of runs.'
}

$results = foreach ($metric in $metrics) {
    $before = Median $baseline[$metric]
    $after = Median $candidate[$metric]
    [pscustomobject]@{
        Benchmark = $metric
        Baseline = $before
        Candidate = $after
        Regression = $after -gt $before * 1.1d
    }
}
$results | Format-Table -AutoSize
$failures = @($results | Where-Object Regression | ForEach-Object Benchmark)
if ($failures.Count) { throw "Benchmark regressions over 10%: $($failures -join ', ')" }
