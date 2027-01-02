# Keep original arguments intact while locating the top-level subcommand.
function over {
    local -a over_argv
    over_argv=("$@")
    local over_arg over_target over_status
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -H|--home|--log-file) [ "$#" -ge 2 ] || break; shift 2 ;;
            --home=*|--log-file=*|--debug|--verbose|--color|--no-color) shift ;;
            --*) break ;;
            -*)
                over_arg=${1#-}
                # Short flags may be clustered; H consumes the remainder or the next argument.
                while [ -n "$over_arg" ]; do
                    case "$over_arg" in
                        d*|v*) over_arg=${over_arg#?} ;;
                        H) [ "$#" -ge 2 ] && shift; over_arg= ;;
                        H*) over_arg= ;;
                        *) break 2 ;;
                    esac
                done
                shift ;;
            *) break ;;
        esac
    done
    if [ "${1-}" != cd ]; then
        command over "${over_argv[@]}"
        return $?
    fi
    # Capture failures separately: a local assignment would mask the resolver's status.
    if over_target=$(command over "${over_argv[@]}"); then
        # Successful help output is text, whereas the resolver emits one absolute directory.
        case "$over_target" in
            /*|[A-Za-z]:*|\\\\*)
                if [ -d "$over_target" ]; then
                    builtin cd -- "$over_target" > /dev/null
                    return $?
                fi ;;
        esac
        printf '%s\n' "$over_target"
    else
        over_status=$?
        return "$over_status"
    fi
}
