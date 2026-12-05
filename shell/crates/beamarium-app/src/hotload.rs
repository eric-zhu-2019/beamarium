//! What the window shows about builds and reloads: the last build in the status bar, a toast
//! after each reload, and the prompt that asks before killing processes that still run old
//! code. Holds no GPUI state.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use beamarium_protocol::{BuildState, ModuleReload, OldCodeProc, Severity};

/// How long a toast shows.
pub const TOAST_FOR: Duration = Duration::from_secs(5);
/// How many perf samples are kept.
const KEEP: usize = 100;
/// How many module names a toast lists before it counts the rest.
const NAMES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastBuild {
    Running,
    Ok { ms: u64, warnings: usize },
    Failed { ms: u64, errors: usize },
}

impl LastBuild {
    pub fn text(&self) -> String {
        let secs = |ms: &u64| *ms as f64 / 1000.0;
        match self {
            LastBuild::Running => "Building".into(),
            LastBuild::Ok { ms, warnings: 0 } => format!("Build ok · {:.2} s", secs(ms)),
            LastBuild::Ok { ms, warnings } => {
                format!(
                    "Build ok · {} · {:.2} s",
                    count(*warnings, "warning"),
                    secs(ms)
                )
            }
            LastBuild::Failed { ms, errors } => {
                format!(
                    "Build failed · {} · {:.2} s",
                    count(*errors, "error"),
                    secs(ms)
                )
            }
        }
    }
}

fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// Processes that still run `module`'s old code on `node`. Nothing is killed unless the
/// user confirms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub project: PathBuf,
    pub node: String,
    pub module: String,
    pub procs: Vec<OldCodeProc>,
    /// Whether the new code is already in, so only those processes are behind.
    pub loaded: bool,
}

impl Prompt {
    fn same_module(&self, other: &Prompt) -> bool {
        self.project == other.project && self.node == other.node && self.module == other.module
    }

    /// Whether `block` is this kept block again: the same old code, and no new process on it.
    fn covers(&self, block: &Prompt) -> bool {
        self.same_module(block)
            && self.loaded == block.loaded
            && block
                .procs
                .iter()
                .all(|p| self.procs.iter().any(|k| k.pid == p.pid))
    }

    pub fn text(&self) -> String {
        let who = self
            .procs
            .iter()
            .map(|p| format!("{} ({})", p.pid, p.name))
            .collect::<Vec<_>>()
            .join(", ");
        let runs = if self.procs.len() == 1 { "runs" } else { "run" };
        if self.loaded {
            format!(
                "{who} still {runs} the old code of {}. The new code is loaded, and they stay \
                 on the old code until they end. Kill them to finish the reload?",
                self.module
            )
        } else {
            format!(
                "{who} still {runs} older code of {}, so the new code is not loaded. Kill them \
                 to load it?",
                self.module
            )
        }
    }
}

/// Save pressed to toast painted, and the core's part of it.
#[derive(Debug, Default)]
pub struct Perf {
    pub save_pressed: Option<Instant>,
    /// The press the latest toast answers, until the toast is painted. A toast that never
    /// paints, as in a covered window, is replaced by the next one, so no sample pairs a
    /// toast with another save's press.
    unpainted: Option<Instant>,
    pub save_to_toast_ms: VecDeque<f64>,
    pub compile_ms: VecDeque<f64>,
    pub load_ms: VecDeque<f64>,
}

fn keep(samples: &mut VecDeque<f64>, value: f64) {
    if samples.len() == KEEP {
        samples.pop_front();
    }
    samples.push_back(value);
}

#[derive(Debug, Default)]
pub struct HotLoad {
    pub last_build: Option<LastBuild>,
    pub toast: Option<(String, Instant)>,
    pub prompt: Option<Prompt>,
    pub toasts: u64,
    pub perf: Perf,
    /// The module and process count of a kill the user confirmed, until its reload comes.
    killed: Option<(String, usize)>,
    /// The prompts the user answered with Keep, while their modules are still blocked.
    kept: Vec<Prompt>,
}

impl HotLoad {
    pub fn build(&mut self, build: &BuildState) {
        let severities = |ds: &[beamarium_protocol::BuildDiagnostic], s| {
            ds.iter().filter(|d| d.severity == s).count()
        };
        self.last_build = Some(match build {
            BuildState::Running => LastBuild::Running,
            BuildState::Ok { ms, diagnostics } => {
                keep(&mut self.perf.compile_ms, *ms as f64);
                LastBuild::Ok {
                    ms: *ms,
                    warnings: severities(diagnostics, Severity::Warning),
                }
            }
            BuildState::Failed { ms, diagnostics } => LastBuild::Failed {
                ms: *ms,
                errors: severities(diagnostics, Severity::Error).max(1),
            },
        });
    }

    /// Puts the prompt away and remembers the answer, so the same processes on the same old
    /// code do not bring it back.
    pub fn keep(&mut self) {
        if let Some(prompt) = self.prompt.take() {
            self.kept.retain(|k| !k.same_module(&prompt));
            self.kept.push(prompt);
        }
    }

    /// Takes the prompt the user answered with a kill, so the next toast says what it did.
    pub fn kill(&mut self) -> Option<Prompt> {
        let prompt = self.prompt.take()?;
        self.killed = Some((prompt.module.clone(), prompt.procs.len()));
        Some(prompt)
    }

    /// Shows what a reload did, and asks about the first module whose old code is still in
    /// use. The node reports old code in use on every reload until it is gone, so an
    /// unanswered prompt stays until then, and a reload that failed leaves it as it was. A
    /// kept block asks again only when new code meets it or more processes join it.
    pub fn reload(
        &mut self,
        project: PathBuf,
        node: String,
        ms: u64,
        modules: &[ModuleReload],
        error: Option<&str>,
        now: Instant,
    ) {
        keep(&mut self.perf.load_ms, ms as f64);
        if let Some(error) = error {
            self.show(error.to_string(), now);
            return;
        }
        let blocks: Vec<(Prompt, bool)> = modules
            .iter()
            .filter_map(|m| {
                // Code that could not load is tried again on every reload, so only code that
                // loaded is sure to be new.
                let (module, procs, loaded, new) = match m {
                    ModuleReload::Blocked {
                        module,
                        procs,
                        loaded,
                    } => (module, procs, *loaded, *loaded),
                    ModuleReload::StillBlocked { module, procs } => (module, procs, true, false),
                    _ => return None,
                };
                let prompt = Prompt {
                    project: project.clone(),
                    node: node.clone(),
                    module: module.clone(),
                    procs: procs.clone(),
                    loaded,
                };
                (!procs.is_empty()).then_some((prompt, new))
            })
            .collect();
        self.kept
            .retain(|k| k.project != project || blocks.iter().any(|(b, _)| b.same_module(k)));
        self.prompt = blocks
            .into_iter()
            .find(|(b, new)| *new || !self.kept.iter().any(|k| k.covers(b)))
            .map(|(b, _)| b);
        let mut text = toast_text(modules);
        if let Some((module, n)) = self.killed.take()
            && !modules.iter().any(|m| {
                matches!(m, ModuleReload::Blocked { module: b, .. }
                    | ModuleReload::StillBlocked { module: b, .. } if *b == module)
            })
        {
            let killed = format!("Killed {}. {module} runs the new code", count(n, "process"));
            text = if modules.is_empty() {
                killed
            } else {
                format!("{killed} · {text}")
            };
        } else if modules
            .iter()
            .all(|m| matches!(m, ModuleReload::StillBlocked { .. }))
            && let Some(showing) = self.toast(now)
        {
            // The last build of a burst finds the code its first build already loaded, so the
            // toast that said so stays.
            text = showing.to_string();
        }
        self.show(text, now);
    }

    fn show(&mut self, text: String, now: Instant) {
        self.toast = Some((text, now));
        self.toasts += 1;
        self.perf.unpainted = self.perf.save_pressed.take();
    }

    /// The toast's text while it shows.
    pub fn toast(&self, now: Instant) -> Option<&str> {
        self.toast
            .as_ref()
            .filter(|(_, at)| now.duration_since(*at) < TOAST_FOR)
            .map(|(text, _)| text.as_str())
    }

    /// Called on each paint, so a sample ends when the user can see the toast.
    pub fn painted(&mut self, now: Instant) {
        if let Some(pressed) = self.perf.unpainted.take() {
            keep(
                &mut self.perf.save_to_toast_ms,
                now.duration_since(pressed).as_secs_f64() * 1000.0,
            );
        }
    }
}

/// `Reloaded ToyMix.Counter`, or why nothing was.
pub fn toast_text(modules: &[ModuleReload]) -> String {
    let mut loaded = vec![];
    let mut parts = vec![];
    for m in modules {
        match m {
            ModuleReload::Loaded { module }
            | ModuleReload::Blocked {
                module,
                loaded: true,
                ..
            } => loaded.push(module.as_str()),
            ModuleReload::Blocked { module, procs, .. } => parts.push(format!(
                "{module} waits for {}",
                count(procs.len(), "process")
            )),
            ModuleReload::Failed { module, reason } => {
                parts.push(format!("Could not load {module}: {reason}"))
            }
            ModuleReload::StillBlocked { .. } => {}
        }
    }
    if !loaded.is_empty() {
        let names = match loaded.len() {
            n if n <= NAMES => loaded.join(", "),
            n => format!("{} and {} more", loaded[..NAMES].join(", "), n - NAMES),
        };
        parts.insert(0, format!("Reloaded {names}"));
    }
    let behind: usize = modules
        .iter()
        .map(|m| match m {
            ModuleReload::Blocked {
                procs,
                loaded: true,
                ..
            }
            | ModuleReload::StillBlocked { procs, .. } => procs.len(),
            _ => 0,
        })
        .sum();
    if behind > 0 {
        parts.push(format!("{} still on old code", count(behind, "process")));
    }
    if parts.is_empty() {
        // A module the node has not loaded yet loads the new code from disk on first use.
        "Saved. No loaded module changed".into()
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(m: &str) -> ModuleReload {
        ModuleReload::Loaded { module: m.into() }
    }

    fn waiter(loaded: bool) -> ModuleReload {
        ModuleReload::Blocked {
            module: "ToyMix.Waiter".into(),
            procs: vec![OldCodeProc {
                pid: "<0.230.0>".into(),
                name: "ToyMix.Waiter".into(),
            }],
            loaded,
        }
    }

    #[test]
    fn a_reload_names_the_modules_it_loaded() {
        assert_eq!(
            toast_text(&[loaded("ToyMix.Counter")]),
            "Reloaded ToyMix.Counter"
        );
        let many: Vec<_> = ["A", "B", "C", "D", "E"].map(loaded).into();
        assert_eq!(toast_text(&many), "Reloaded A, B, C and 2 more");
        assert_eq!(toast_text(&[]), "Saved. No loaded module changed");
    }

    fn still_blocked(m: &str, pids: &[&str]) -> ModuleReload {
        ModuleReload::StillBlocked {
            module: m.into(),
            procs: pids
                .iter()
                .map(|pid| OldCodeProc {
                    pid: (*pid).into(),
                    name: m.into(),
                })
                .collect(),
        }
    }

    #[test]
    fn keep_is_remembered_until_a_new_block() {
        let mut hl = HotLoad::default();
        let now = Instant::now();
        let reload = |hl: &mut HotLoad, modules: &[ModuleReload]| {
            hl.reload("/p".into(), "n".into(), 1, modules, None, now)
        };
        let waiter_still = || still_blocked("ToyMix.Waiter", &["<0.230.0>"]);
        reload(&mut hl, &[waiter(true)]);
        hl.keep();
        assert!(hl.prompt.is_none());

        for _ in 0..2 {
            reload(&mut hl, &[loaded("ToyMix.Counter"), waiter_still()]);
            assert!(hl.prompt.is_none());
            assert_eq!(
                hl.toast(now),
                Some("Reloaded ToyMix.Counter · 1 process still on old code")
            );
        }

        reload(
            &mut hl,
            &[still_blocked("ToyMix.Waiter", &["<0.230.0>", "<0.231.0>"])],
        );
        assert_eq!(hl.prompt.as_ref().unwrap().procs.len(), 2);
        hl.keep();
        reload(&mut hl, &[waiter_still()]);
        assert!(hl.prompt.is_none());

        reload(&mut hl, &[waiter(false)]);
        assert!(!hl.prompt.as_ref().unwrap().loaded);
        hl.keep();
        reload(&mut hl, &[loaded("ToyMix.Counter"), waiter(false)]);
        assert!(hl.prompt.is_none());

        reload(&mut hl, &[waiter(true)]);
        assert!(hl.prompt.as_ref().unwrap().loaded);
    }

    #[test]
    fn a_kept_block_that_ends_is_forgotten() {
        let mut hl = HotLoad::default();
        let now = Instant::now();
        let reload = |hl: &mut HotLoad, modules: &[ModuleReload]| {
            hl.reload("/p".into(), "n".into(), 1, modules, None, now)
        };
        reload(&mut hl, &[waiter(false)]);
        hl.keep();
        reload(&mut hl, &[loaded("ToyMix.Waiter")]);
        reload(&mut hl, &[waiter(false)]);
        assert!(hl.prompt.is_some());
    }

    #[test]
    fn the_prompt_stays_while_old_code_is_in_use_and_goes_with_it() {
        let mut hl = HotLoad::default();
        let now = Instant::now();
        let reload = |hl: &mut HotLoad, modules: &[ModuleReload], error| {
            hl.reload("/p".into(), "n".into(), 1, modules, error, now)
        };
        reload(&mut hl, &[waiter(true)], None);
        assert!(hl.prompt.is_some());

        reload(
            &mut hl,
            &[
                loaded("ToyMix.Counter"),
                still_blocked("ToyMix.Waiter", &["<0.230.0>"]),
            ],
            None,
        );
        assert_eq!(hl.prompt.as_ref().unwrap().module, "ToyMix.Waiter");
        assert_eq!(
            hl.toast(now),
            Some("Reloaded ToyMix.Counter · 1 process still on old code")
        );
        reload(&mut hl, &[], Some("The node did not load the code"));
        assert_eq!(hl.toast(now), Some("The node did not load the code"));
        assert!(hl.prompt.is_some());

        reload(&mut hl, &[loaded("ToyMix.Counter")], None);
        assert!(hl.prompt.is_none());
    }

    #[test]
    fn the_last_build_of_a_burst_keeps_the_reload_toast() {
        let mut hl = HotLoad::default();
        let t0 = Instant::now();
        hl.reload("/p".into(), "n".into(), 1, &[loaded("M")], None, t0);
        let t1 = t0 + Duration::from_millis(400);
        hl.reload("/p".into(), "n".into(), 1, &[], None, t1);
        assert_eq!(hl.toast(t1), Some("Reloaded M"));
        assert_eq!(hl.toasts, 2);

        let t2 = t1 + Duration::from_millis(400);
        hl.reload("/p".into(), "n".into(), 1, &[loaded("M")], None, t2);
        hl.reload(
            "/p".into(),
            "n".into(),
            1,
            &[still_blocked("W", &["<0.1.0>"])],
            None,
            t2,
        );
        assert_eq!(hl.toast(t2), Some("Reloaded M"));

        let later = t2 + TOAST_FOR;
        hl.reload("/p".into(), "n".into(), 1, &[], None, later);
        assert_eq!(hl.toast(later), Some("Saved. No loaded module changed"));
    }

    #[test]
    fn old_code_in_use_asks_and_names_the_process() {
        let mut hl = HotLoad::default();
        let now = Instant::now();
        hl.reload(
            "/w/toy_mix".into(),
            "n@localhost".into(),
            3,
            &[loaded("ToyMix.Counter"), waiter(true)],
            None,
            now,
        );
        assert_eq!(
            hl.toast(now),
            Some("Reloaded ToyMix.Counter, ToyMix.Waiter · 1 process still on old code")
        );
        let prompt = hl.prompt.clone().unwrap();
        assert_eq!(prompt.module, "ToyMix.Waiter");
        assert!(
            prompt
                .text()
                .starts_with("<0.230.0> (ToyMix.Waiter) still runs the old code")
        );

        hl.reload(
            "/w/toy_mix".into(),
            "n@localhost".into(),
            3,
            &[waiter(false)],
            None,
            now,
        );
        assert_eq!(hl.toast(now), Some("ToyMix.Waiter waits for 1 process"));
        assert!(!hl.prompt.as_ref().unwrap().loaded);

        assert_eq!(hl.kill().unwrap().procs.len(), 1);
        assert!(hl.prompt.is_none());
        hl.reload("/w/toy_mix".into(), "n@localhost".into(), 3, &[], None, now);
        assert_eq!(
            hl.toast(now),
            Some("Killed 1 process. ToyMix.Waiter runs the new code")
        );
    }

    #[test]
    fn a_toast_goes_after_its_time_and_a_sample_ends_at_its_paint() {
        let mut hl = HotLoad::default();
        let t0 = Instant::now();
        hl.perf.save_pressed = Some(t0);
        hl.reload("/p".into(), "n".into(), 1, &[loaded("M")], None, t0);
        hl.painted(t0 + Duration::from_millis(400));
        hl.painted(t0 + Duration::from_millis(900));
        assert_eq!(hl.perf.save_to_toast_ms, [400.0]);
        assert_eq!(hl.toast(t0 + TOAST_FOR), None);

        // A toast that never paints leaves no sample behind for the next one.
        let t1 = t0 + Duration::from_secs(10);
        hl.perf.save_pressed = Some(t1);
        hl.reload("/p".into(), "n".into(), 1, &[loaded("M")], None, t1);
        let t2 = t1 + Duration::from_secs(10);
        hl.perf.save_pressed = Some(t2);
        hl.reload("/p".into(), "n".into(), 1, &[loaded("M")], None, t2);
        hl.painted(t2 + Duration::from_millis(300));
        assert_eq!(hl.perf.save_to_toast_ms, [400.0, 300.0]);
    }

    #[test]
    fn the_status_bar_counts_errors_and_warnings() {
        let mut hl = HotLoad::default();
        hl.build(&BuildState::Failed {
            ms: 310,
            diagnostics: vec![],
        });
        assert_eq!(
            hl.last_build.as_ref().unwrap().text(),
            "Build failed · 1 error · 0.31 s"
        );
        hl.build(&BuildState::Ok {
            ms: 1250,
            diagnostics: vec![],
        });
        assert_eq!(hl.last_build.unwrap().text(), "Build ok · 1.25 s");
    }
}
