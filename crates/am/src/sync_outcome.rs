use crate::config::{LogVerbosity, LoggingConfig, ShellsTomlConfig};
use crate::effects::Echo;
use crate::env_vars;
use crate::precedence::{EntryKind, PrecedenceDiff};
use crate::shell::Shell;
use crate::subcommand::SubcommandSet;
use crate::trust::render_load_lines;
use crate::AliasSet;

#[derive(Debug, PartialEq)]
pub enum ProjectTransition {
    FreshLoad {
        aliases: AliasSet,
        subcommands: SubcommandSet,
    },
    Unloaded,
    None,
}

#[derive(Debug, PartialEq)]
pub enum PathUpdate {
    Set(String),
    Unset,
    Unchanged,
}

#[derive(Debug, PartialEq)]
pub struct SyncOutcome {
    shell: Shell,
    shell_cfg: ShellsTomlConfig,
    quiet: bool,
    transition: ProjectTransition,
    diff: PrecedenceDiff,
    security_warnings: Vec<String>,
    path_update: PathUpdate,
    defs: bool,
}

pub struct SyncOutcomeBuilder {
    shell: Shell,
    shell_cfg: ShellsTomlConfig,
    quiet: bool,
    transition: ProjectTransition,
    diff: PrecedenceDiff,
    security_warnings: Vec<String>,
    path_update: PathUpdate,
    defs: bool,
}

impl SyncOutcomeBuilder {
    pub fn transition(mut self, transition: ProjectTransition) -> Self {
        self.transition = transition;
        self
    }

    pub fn diff(mut self, diff: PrecedenceDiff) -> Self {
        self.diff = diff;
        self
    }

    /// Nushell only: request dispatcher `def` code instead of the JSON alias
    /// table. See `SyncOutcome::render_nushell_defs`.
    pub fn defs(mut self, defs: bool) -> Self {
        self.defs = defs;
        self
    }

    pub fn security_warning(mut self, warning: String) -> Self {
        self.security_warnings.push(warning);
        self
    }

    pub fn path_update(mut self, path_update: PathUpdate) -> Self {
        self.path_update = path_update;
        self
    }

    pub fn build(self) -> SyncOutcome {
        SyncOutcome {
            shell: self.shell,
            shell_cfg: self.shell_cfg,
            quiet: self.quiet,
            transition: self.transition,
            diff: self.diff,
            security_warnings: self.security_warnings,
            path_update: self.path_update,
            defs: self.defs,
        }
    }
}

impl SyncOutcome {
    pub fn builder(shell: Shell, shell_cfg: ShellsTomlConfig, quiet: bool) -> SyncOutcomeBuilder {
        SyncOutcomeBuilder {
            shell,
            shell_cfg,
            quiet,
            transition: ProjectTransition::None,
            diff: PrecedenceDiff::default(),
            security_warnings: Vec::new(),
            path_update: PathUpdate::Unchanged,
            defs: false,
        }
    }
}

impl SyncOutcome {
    pub fn render(&self, logging: &LoggingConfig) -> Vec<Echo> {
        if self.shell == Shell::Nushell {
            return vec![if self.defs {
                self.render_nushell_defs()
            } else {
                self.render_nushell_table()
            }];
        }

        let shell_impl =
            self.shell
                .clone()
                .as_shell(&self.shell_cfg, Default::default(), Default::default());
        let mut lines = Vec::new();

        // Security warnings (unless quiet)
        if !self.quiet {
            for warn in &self.security_warnings {
                lines.push(Echo::Line(shell_impl.echo(warn)));
            }
        }

        // Human-readable transition message (unless quiet)
        if !self.quiet {
            match &self.transition {
                ProjectTransition::FreshLoad {
                    aliases,
                    subcommands,
                } => {
                    let verbosity = logging
                        .project_loading
                        .as_ref()
                        .unwrap_or(&LogVerbosity::Verbose);
                    lines.extend(render_load_lines(
                        aliases,
                        subcommands,
                        verbosity,
                        shell_impl.as_ref(),
                    ));
                }
                ProjectTransition::Unloaded => {
                    let verbosity = logging
                        .project_unloading
                        .as_ref()
                        .unwrap_or(&LogVerbosity::Verbose);
                    lines.push(Echo::from_verbosity(
                        verbosity,
                        || shell_impl.echo("am: .aliases unloaded"),
                        || {
                            let msg = self
                                .diff
                                .unload_summary()
                                .unwrap_or_else(|| "am: .aliases unloaded".to_string());
                            shell_impl.echo(&msg)
                        },
                    ));
                }
                ProjectTransition::None => {
                    if let Some(msg) = self.diff.change_summary() {
                        lines.push(Echo::Line(shell_impl.echo(&msg)));
                    }
                }
            }
        }

        // Functional shell commands (always — these ARE the program output)
        let rendered = self.diff.render(shell_impl.as_ref());
        if !rendered.is_empty() {
            for line in rendered.lines() {
                lines.push(Echo::always(line.to_string()));
            }
        }

        // Path tracking (always)
        match &self.path_update {
            PathUpdate::Set(p) => {
                lines.push(Echo::Line(shell_impl.set_env(env_vars::AM_PROJECT_PATH, p)));
            }
            PathUpdate::Unset => {
                lines.push(Echo::Line(shell_impl.unset_env(env_vars::AM_PROJECT_PATH)));
            }
            PathUpdate::Unchanged => {}
        }

        lines
    }

    /// Nushell can't `eval` shell-code text from within an already-running
    /// session (see `shell::nushell` for why) — its wrapper needs *data* it
    /// can assign straight to `$env`, not code to source. So instead of the
    /// diff-rendered shell snippets every other shell gets, nushell's sync
    /// output is a flat JSON object of `{name: command}` for every alias
    /// currently in effect, which `wrapper.nu` loads with `| from json`.
    fn render_nushell_table(&self) -> Echo {
        let table: std::collections::BTreeMap<&str, &str> = self
            .diff
            .added
            .iter()
            .chain(self.diff.changed.iter())
            .chain(self.diff.unchanged.iter())
            .filter_map(|e| match &e.kind {
                EntryKind::Alias(alias) => Some((e.name.as_str(), alias.command())),
                _ => None,
            })
            .collect();
        let json = serde_json::to_string(&table).unwrap_or_else(|_| "{}".to_string());
        Echo::always(json)
    }

    /// The cd hook's `am sync --defs nushell` output: real dispatcher `def`
    /// code (not JSON), because it's `source`d — via the two-entry hook-list
    /// trick in `hook.nu` — rather than assigned straight to `$env` like the
    /// wrapper's JSON path. Mirrors what `am init nushell` emits for the
    /// alias-and-dispatcher portion of its output (`init.rs`), just computed
    /// from this sync's cwd/project-aware diff instead of the init-time one.
    fn render_nushell_defs(&self) -> Echo {
        let shell_impl =
            self.shell
                .clone()
                .as_shell(&self.shell_cfg, Default::default(), Default::default());
        let mut code = self.diff.render(shell_impl.as_ref());
        crate::shell::nushell::append_dispatchers(&mut code, &self.diff);
        Echo::always(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alias::TomlAlias;
    use crate::precedence::EffectiveEntry;

    fn alias_entry(name: &str, cmd: &str) -> EffectiveEntry {
        EffectiveEntry {
            name: name.to_string(),
            kind: EntryKind::Alias(TomlAlias::Command(cmd.to_string())),
            hash: "irrelevant-for-this-test".to_string(),
        }
    }

    #[test]
    fn render_nushell_table_emits_json_for_all_current_aliases() {
        let mut diff = PrecedenceDiff::default();
        diff.added.push(alias_entry("gs", "git status"));
        diff.unchanged.push(alias_entry("ll", "ls -lha"));

        let outcome = SyncOutcome::builder(Shell::Nushell, ShellsTomlConfig::default(), false)
            .diff(diff)
            .build();
        let lines = outcome.render(&LoggingConfig::default());

        assert_eq!(lines.len(), 1);
        let Echo::Line(json) = &lines[0] else {
            panic!("expected a single Echo::Line, got {lines:?}");
        };
        let table: std::collections::BTreeMap<String, String> = serde_json::from_str(json).unwrap();
        assert_eq!(table.get("gs").map(String::as_str), Some("git status"));
        assert_eq!(table.get("ll").map(String::as_str), Some("ls -lha"));
    }

    #[test]
    fn render_nushell_defs_emits_dispatcher_for_every_current_alias() {
        let mut diff = PrecedenceDiff::default();
        diff.added.push(alias_entry("gs", "git status"));
        diff.unchanged.push(alias_entry("ll", "ls -lha"));

        let outcome = SyncOutcome::builder(Shell::Nushell, ShellsTomlConfig::default(), false)
            .diff(diff)
            .defs(true)
            .build();
        let lines = outcome.render(&LoggingConfig::default());

        assert_eq!(lines.len(), 1);
        let Echo::Line(code) = &lines[0] else {
            panic!("expected a single Echo::Line, got {lines:?}");
        };
        // `unchanged` still gets a dispatcher — this is what makes the cd
        // hook able to fill in a brand-new name even though its *value*
        // hasn't changed since the last sync.
        assert!(code.contains("def --wrapped --env gs [...rest: string] {"));
        assert!(code.contains("def --wrapped --env ll [...rest: string] {"));
        // Only `added`/`changed` need a fresh `_AM_NU_ALIASES` upsert.
        assert!(code.contains(r#"upsert "gs" "git status""#));
        assert!(!code.contains(r#"upsert "ll""#));
    }

    fn make_outcome(
        transition: ProjectTransition,
        quiet: bool,
        path_update: PathUpdate,
    ) -> SyncOutcome {
        SyncOutcome::builder(Shell::Fish, ShellsTomlConfig::default(), quiet)
            .transition(transition)
            .path_update(path_update)
            .build()
    }

    #[test]
    fn render_quiet_suppresses_all_messages() {
        let outcome = make_outcome(ProjectTransition::Unloaded, true, PathUpdate::Unchanged);
        let logging = LoggingConfig::default();
        let lines = outcome.render(&logging);
        assert!(lines.iter().all(|l| matches!(l, Echo::Silent)));
    }

    #[test]
    fn render_unloaded_off_produces_silent() {
        let outcome = make_outcome(ProjectTransition::Unloaded, false, PathUpdate::Unchanged);
        let logging = LoggingConfig {
            project_loading: None,
            project_unloading: Some(LogVerbosity::Off),
        };
        let lines = outcome.render(&logging);
        assert!(lines.iter().all(|l| matches!(l, Echo::Silent)));
    }

    #[test]
    fn render_unloaded_short_produces_message() {
        let outcome = make_outcome(ProjectTransition::Unloaded, false, PathUpdate::Unchanged);
        let logging = LoggingConfig {
            project_loading: None,
            project_unloading: Some(LogVerbosity::Short),
        };
        let lines = outcome.render(&logging);
        let text_lines: Vec<&str> = lines
            .iter()
            .filter_map(|l| match l {
                Echo::Line(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(text_lines
            .iter()
            .any(|s| s.contains("am: .aliases unloaded")));
    }

    #[test]
    fn render_path_set_emits_set_env() {
        let outcome = make_outcome(
            ProjectTransition::None,
            true,
            PathUpdate::Set("/project/.aliases".into()),
        );
        let logging = LoggingConfig::default();
        let lines = outcome.render(&logging);
        let text_lines: Vec<&str> = lines
            .iter()
            .filter_map(|l| match l {
                Echo::Line(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(text_lines.iter().any(|s| s.contains("_AM_PROJECT_PATH")));
    }

    #[test]
    fn render_path_unset_emits_unset_env() {
        let outcome = make_outcome(ProjectTransition::None, true, PathUpdate::Unset);
        let logging = LoggingConfig::default();
        let lines = outcome.render(&logging);
        let text_lines: Vec<&str> = lines
            .iter()
            .filter_map(|l| match l {
                Echo::Line(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(text_lines.iter().any(|s| s.contains("_AM_PROJECT_PATH")));
    }

    #[test]
    fn render_security_warnings_unless_quiet() {
        let outcome = SyncOutcome::builder(Shell::Fish, ShellsTomlConfig::default(), false)
            .security_warning("am: .aliases found but not trusted.".into())
            .build();
        let logging = LoggingConfig::default();
        let lines = outcome.render(&logging);
        let text_lines: Vec<&str> = lines
            .iter()
            .filter_map(|l| match l {
                Echo::Line(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(text_lines.iter().any(|s| s.contains("not trusted")));
    }
}
