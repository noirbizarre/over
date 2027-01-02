use str
use re
use os
use builtin

fn over {|@argv|
    var index = 0
    while (< $index (count $argv)) {
        var arg = $argv[$index]
        if (or (has-value [-H --home --log-file] $arg) (re:match '^-[dv]*H$' $arg)) {
            set index = (+ $index 2)
        } elif (or (has-value [--debug --verbose --color --no-color] $arg) (str:has-prefix $arg '--home=') (str:has-prefix $arg '--log-file=') (re:match '^-(?:[dv]+|[dv]*H.+)$' $arg)) {
            set index = (+ $index 1)
        } else {
            break
        }
    }
    var navigate = $false
    if (< $index (count $argv)) {
        set navigate = (eq $argv[$index] cd)
    }
    if $navigate {
        # A failed external command throws before cd, leaving the current directory intact.
        var target = [(e:over $@argv)]
        if (== (count $target) 1) {
            if (os:is-dir $target[0]) {
                builtin:cd $target[0]
                return
            }
        }
        each {|line| echo $line } $target
    } else {
        e:over $@argv
    }
}
