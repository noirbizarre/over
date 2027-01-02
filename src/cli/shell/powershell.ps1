function global:over {
    # Application lookup bypasses this function, including after repeated sourcing.
    $executable = (Get-Command over -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
    $index = 0
    while ($index -lt $args.Count) {
        $argument = [string]$args[$index]
        if ($argument -in '-H', '--home', '--log-file' -or $argument -cmatch '^-[dv]*H$') {
            $index += 2
        } elseif ($argument -in '--debug', '--verbose', '--color', '--no-color' -or $argument -like '--home=*' -or $argument -like '--log-file=*' -or $argument -cmatch '^-(?:[dv]+|[dv]*H.+)$') {
            $index++
        } else {
            break
        }
    }
    if ($index -ge $args.Count -or $args[$index] -cne 'cd') {
        & $executable @args
        return
    }
    $target = @(& $executable @args)
    if ($LASTEXITCODE -ne 0) { return }
    # Help succeeds too; only a single literal directory is navigation output.
    if ($target.Count -eq 1 -and [System.IO.Directory]::Exists($target[0])) {
        try {
            Set-Location -LiteralPath $target[0] -ErrorAction Stop
        } catch {
            $global:LASTEXITCODE = 1
            Write-Error $_
        }
    } else {
        $target
    }
}
