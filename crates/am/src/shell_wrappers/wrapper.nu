# am wrapper: sync after mutations
#
# Nushell can't redefine commands from a hook or from inside this very
# function body (anything `def`'d there is thrown away once it returns), so
# unlike the other shells this wrapper never regenerates the per-name dispatch
# commands themselves — only the `_AM_NU_ALIASES` lookup table they read from.
# `am sync __SHELL__` prints that table as JSON for exactly this reason (see
# `sync_outcome.rs`); every other shell gets shell-code text instead.
#
# A brand-new alias name (one that didn't exist the last time this config was
# sourced) has no dispatcher yet and won't be callable until the next `cd`
# (see `hook.nu`) or a shell restart — `__am_warn_new_dispatchers` below
# prints a heads-up when that's the case, so it isn't a silent surprise.
def --wrapped --env am [...rest: string] {
    ^am ...$rest
    let first = ($rest | get -o 0 | default "")
    let second = ($rest | get -o 1 | default "")
    if $first in ["add" "a" "remove" "r" "trust" "tui" "t"] {
        $env._AM_NU_ALIASES = (^am sync __SHELL__ | from json)
        __am_warn_new_dispatchers
    } else if $first in ["use" "u" "untrust"] {
        $env._AM_NU_ALIASES = (^am sync --quiet __SHELL__ | from json)
    } else if ($first in ["var" "v"]) and ($second in ["set" "unset"]) {
        $env._AM_NU_ALIASES = (^am sync __SHELL__ | from json)
        __am_warn_new_dispatchers
    } else if $first in ["profile" "p"] {
        if $second in ["use" "u"] {
            $env._AM_NU_ALIASES = (^am sync --quiet __SHELL__ | from json)
        } else if $second in ["add" "a" "remove" "r"] {
            $env._AM_NU_ALIASES = (^am sync __SHELL__ | from json)
            __am_warn_new_dispatchers
        }
    }
}

# Names in `_AM_NU_ALIASES` with no matching dispatcher `def` yet — added
# since this config was last sourced/refreshed, so calling them right now
# would just run a real external command of the same name (or fail), not the
# alias. Only `cd` (via `hook.nu`) or re-sourcing can create the dispatcher.
def __am_missing_dispatchers [] {
    let known = ($env._AM_NU_ALIASES? | default {} | columns)
    let defined = (scope commands | get name)
    $known | where {|n| not ($n in $defined) } | sort
}

def __am_warn_new_dispatchers [] {
    let missing = (__am_missing_dispatchers)
    if not ($missing | is-empty) {
        let names = ($missing | str join ", ")
        print $"am: ($names) will be available after your next `cd` \(or shell restart\)."
    }
}
