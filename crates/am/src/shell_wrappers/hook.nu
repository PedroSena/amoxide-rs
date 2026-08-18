# am cd hook: refresh dispatch commands on directory change
#
# Nushell throws away anything `def`'d or `source`'d from inside a hook
# closure the moment it returns (see `shell::nushell`), so a single closure
# hook can never redefine the per-alias dispatch commands. But nushell
# evaluates each entry in a hook *list* as its own independent parse-and-run
# step — so a two-entry list, where the first entry writes a file and the
# second `source`s it, really does let the second entry see what the first
# just wrote (verified against nushell 0.109). That's what lets a brand-new
# alias name become callable on the next `cd`, without restarting the shell.
#
# Guarded so re-sourcing this config (without restarting nushell) doesn't
# pile up duplicate hook entries that would redo the same work on every `cd`.
let __am_hook_wired = (try {
    $env.config.hooks.env_change.PWD?
    | default []
    | any {|h| ($h | get -o code | default "") | str contains "nu-dispatch.nu" }
} catch { false })

if not $__am_hook_wired {
    $env.config.hooks.env_change.PWD = (
        $env.config.hooks.env_change.PWD?
        | default []
        | append [
            { code: "^am sync --defs __SHELL__ | save -f ~/.cache/amoxide/nu-dispatch.nu" }
            { code: "source ~/.cache/amoxide/nu-dispatch.nu" }
        ]
    )
}
