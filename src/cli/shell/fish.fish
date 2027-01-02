function over
    set -l over_argv $argv
    while test (count $argv) -gt 0
        switch $argv[1]
            case -H --home --log-file
                test (count $argv) -ge 2; or break
                set -e argv[1..2]
            case '--home=*' '--log-file=*' --debug --verbose --color --no-color
                set -e argv[1]
            case '--*'
                break
            case '-*'
                set -l flags (string sub -s 2 -- $argv[1])
                if string match -qr '^[dv]*H$' -- $flags
                    test (count $argv) -ge 2; or break
                    set -e argv[1..2]
                else if string match -qr '^([dv]+|[dv]*H.+)$' -- $flags
                    set -e argv[1]
                else
                    break
                end
            case '*'
                break
        end
    end
    if test (count $argv) -eq 0; or test "$argv[1]" != cd
        command over $over_argv
        return $status
    end
    # collect preserves help as a single value and keeps spaces in navigation paths.
    set -l target (command over $over_argv | string collect)
    set -l result $pipestatus[1]
    test $result -eq 0; or return $result
    if test (count $target) -eq 1; and test -d "$target"
        builtin cd -- "$target"
    else
        printf '%s\n' "$target"
    end
end
