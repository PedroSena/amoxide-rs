use std::format;

use super::ShellAdapter;
use crate::alias::AliasEntry;
use crate::env_vars;
use crate::precedence::{EntryKind, PrecedenceDiff};
use crate::subcommand::SubcommandEntry;

/// Nushell can't redefine commands from inside a hook or closure — anything
/// `def`'d or `source`'d there is scoped to that closure and thrown away the
/// moment it returns (verified against nushell 0.109: neither plain closures
/// nor `def --env` bodies leak new definitions to the caller).
///
/// So instead of emitting a fresh definition per alias on every `cd` (like
/// every other adapter here), `alias`/`unalias` only upsert/reject an entry
/// in the `_AM_NU_ALIASES` env record — a plain runtime value, which hooks
/// *can* mutate freely. The actual `def --wrapped --env <name>` commands are
/// static: generated once by `am init nushell` and only refreshed when the
/// user's nushell config is re-sourced (see `init.rs`). Each one looks its
/// own name up in this table at call time and dispatches accordingly.
#[derive(Debug, Default)]
pub struct Nushell;

/// Escape `s` for embedding in a plain (non-interpolating) nushell
/// double-quoted string literal. Plain `"..."` strings in nushell only
/// process backslash escapes — `$var` inside one is literal text, unlike
/// `$"..."` interpolated strings — so this only needs to guard `"` and `\`.
fn nu_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl ShellAdapter for Nushell {
    fn unalias(&self, alias_name: &str) -> String {
        format!(
            "$env.{table} = ($env.{table}? | default {{}} | reject -o {name})",
            table = env_vars::AM_NU_ALIASES,
            name = nu_quote(alias_name),
        )
    }

    fn alias(&self, entry: &AliasEntry) -> String {
        format!(
            "$env.{table} = ($env.{table}? | default {{}} | upsert {name} {cmd})",
            table = env_vars::AM_NU_ALIASES,
            name = nu_quote(entry.name),
            cmd = nu_quote(entry.command),
        )
    }

    fn set_env(&self, var_name: &str, value: &str) -> String {
        format!("$env.{var_name} = {}", nu_quote(value))
    }

    fn unset_env(&self, var_name: &str) -> String {
        format!("hide-env -i {var_name}")
    }

    fn echo(&self, message: &str) -> String {
        format!("print {}", nu_quote(message))
    }

    fn subcommand_wrapper(
        &self,
        _program: &str,
        _base_cmd: &str,
        _entries: &[SubcommandEntry],
    ) -> String {
        // Subcommand wrappers are deferred to a follow-up slice — they need
        // the same static-dispatch treatment as plain aliases, plus their own
        // lookup shape. Nothing to emit yet.
        String::new()
    }
}

/// Emit the static `def --wrapped --env <name> [...]` dispatcher for every
/// alias name currently in `diff` (added + changed + unchanged — the full
/// current set, not just what changed). Nushell can't redefine these
/// reactively from inside a hook closure (see the module doc above), so
/// callers regenerate the whole set fresh and `source` it: `am init nushell`
/// does this once at shell startup, and the cd hook's `am sync --defs`
/// output does it again on every `cd` (see `sync_outcome.rs`).
///
/// v1: plain aliases only, no `{{n}}`/`{{@}}` template support and no
/// subcommand wrappers — the looked-up command is split on whitespace and
/// run directly, with the caller's own args appended.
pub(crate) fn dispatchers(diff: &PrecedenceDiff) -> String {
    let mut names: Vec<&str> = diff
        .added
        .iter()
        .chain(diff.changed.iter())
        .chain(diff.unchanged.iter())
        .filter_map(|e| match &e.kind {
            EntryKind::Alias(_) => Some(e.name.as_str()),
            _ => None,
        })
        .collect();
    names.sort_unstable();
    names.dedup();

    names
        .iter()
        .map(|name| {
            let lookup = format!("$env._AM_NU_ALIASES? | default {{}} | get -o \"{name}\"");
            [
                format!("def --wrapped --env {name} [...rest: string] {{"),
                format!("    let cmd = ({lookup})"),
                "    if $cmd == null {".to_string(),
                format!("        run-external \"{name}\" ...$rest"),
                "    } else {".to_string(),
                "        let words = ($cmd | split row \" \")".to_string(),
                "        run-external ($words | first) ...($words | skip 1) ...$rest".to_string(),
                "    }".to_string(),
                "}".to_string(),
            ]
            .join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Append `dispatchers(diff)` to `output`, separated by a blank line if
/// `output` isn't already empty. Shared by the two places that (re)generate
/// nushell dispatchers: `am init nushell` once at shell startup (`init.rs`),
/// and the cd hook's `am sync --defs` on every `cd` (`sync_outcome.rs`).
pub(crate) fn append_dispatchers(output: &mut String, diff: &PrecedenceDiff) {
    let dispatchers = dispatchers(diff);
    if dispatchers.is_empty() {
        return;
    }
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(&dispatchers);
}

#[cfg(test)]
mod tests {
    use std::assert_eq;

    use super::*;
    use crate::shell::test_helpers::{raw, simple};

    #[test]
    fn test_nushell_simple_alias() {
        assert_eq!(
            Nushell.alias(&simple("gs", "git status")),
            r#"$env._AM_NU_ALIASES = ($env._AM_NU_ALIASES? | default {} | upsert "gs" "git status")"#
        );
    }

    #[test]
    fn test_nushell_alias_escapes_quotes_and_backslashes() {
        assert_eq!(
            Nushell.alias(&simple("my-awk", r#"awk '{print "1"}' \x"#)),
            r#"$env._AM_NU_ALIASES = ($env._AM_NU_ALIASES? | default {} | upsert "my-awk" "awk '{print \"1\"}' \\x")"#
        );
    }

    #[test]
    fn test_nushell_raw_alias_stores_verbatim() {
        // "raw" only matters to shells that do template substitution at
        // definition time (fish/bash/powershell). Nushell always stores the
        // literal text — template handling happens at call time instead.
        assert_eq!(
            Nushell.alias(&raw("my-awk", "awk '{print {{1}}}'")),
            r#"$env._AM_NU_ALIASES = ($env._AM_NU_ALIASES? | default {} | upsert "my-awk" "awk '{print {{1}}}'")"#
        );
    }

    #[test]
    fn test_nushell_unalias() {
        assert_eq!(
            Nushell.unalias("gs"),
            r#"$env._AM_NU_ALIASES = ($env._AM_NU_ALIASES? | default {} | reject -o "gs")"#
        );
    }

    #[test]
    fn test_nushell_env() {
        assert_eq!(Nushell.set_env("FOO", "bar"), r#"$env.FOO = "bar""#);
        assert_eq!(Nushell.unset_env("FOO"), "hide-env -i FOO");
    }

    #[test]
    fn test_nushell_echo() {
        assert_eq!(Nushell.echo("hello"), r#"print "hello""#);
        assert_eq!(Nushell.echo(r#"say "hi""#), r#"print "say \"hi\"""#);
    }

    fn alias_entry(name: &str, cmd: &str) -> crate::precedence::EffectiveEntry {
        crate::precedence::EffectiveEntry {
            name: name.to_string(),
            kind: EntryKind::Alias(crate::alias::TomlAlias::Command(cmd.to_string())),
            hash: "irrelevant-for-this-test".to_string(),
        }
    }

    #[test]
    fn dispatchers_sorts_dedups_and_skips_non_alias_entries() {
        let mut diff = PrecedenceDiff::default();
        diff.added.push(alias_entry("zz", "echo zz"));
        diff.changed.push(alias_entry("aa", "echo aa"));
        // Same name resolved in two buckets at once (e.g. unchanged from a
        // prior sync plus a fresh classification) — must not double-emit.
        diff.unchanged.push(alias_entry("aa", "echo aa"));
        // Non-alias entries (subcommands) must not get a dispatcher.
        diff.unchanged.push(crate::precedence::EffectiveEntry {
            name: "jj".to_string(),
            kind: EntryKind::SubcommandKey {
                longs: vec!["abandon".to_string()],
            },
            hash: "irrelevant".to_string(),
        });

        let output = dispatchers(&diff);

        let aa_pos = output.find("def --wrapped --env aa").unwrap();
        let zz_pos = output.find("def --wrapped --env zz").unwrap();
        assert!(
            aa_pos < zz_pos,
            "dispatchers should be sorted alphabetically, not by insertion order"
        );
        assert_eq!(
            output.matches("def --wrapped --env aa").count(),
            1,
            "an entry appearing in multiple diff buckets must only get one dispatcher"
        );
        assert!(
            !output.contains("jj"),
            "non-alias entries must not get a dispatcher"
        );
    }

    #[test]
    fn append_dispatchers_is_a_noop_when_diff_has_no_aliases() {
        let diff = PrecedenceDiff::default();
        let mut output = String::from("existing content");
        append_dispatchers(&mut output, &diff);
        assert_eq!(output, "existing content");
    }

    #[test]
    fn append_dispatchers_separates_with_blank_line_when_output_nonempty() {
        let mut diff = PrecedenceDiff::default();
        diff.added.push(alias_entry("gs", "git status"));

        let mut output = String::from("existing content");
        append_dispatchers(&mut output, &diff);
        assert_eq!(
            output,
            "existing content\ndef --wrapped --env gs [...rest: string] {\n    let cmd = ($env._AM_NU_ALIASES? | default {} | get -o \"gs\")\n    if $cmd == null {\n        run-external \"gs\" ...$rest\n    } else {\n        let words = ($cmd | split row \" \")\n        run-external ($words | first) ...($words | skip 1) ...$rest\n    }\n}"
        );
    }
}
