use argus_core::{
    ProcessBirthMs,
    hardware::CpuInfo,
    process::ProcessRow,
    rules::{ProcessRule, RuleEngine, RuleStats},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    thread,
};

type Batch = Vec<(u32, ProcessBirthMs, Arc<str>)>;

/// Applies a rule locally first, and only on `AccessDenied` (while unprivileged)
/// attempts the Linux D-Bus helper with `interactive = false` so background
/// rule matching never spawns an authentication dialog.
fn apply_rule_or_helper(
    rule: &argus_core::rules::RuleActions,
    pid: u32,
    expected: ProcessBirthMs,
) -> Result<argus_core::rules::RuleOutcome, argus_core::actions::ActionError> {
    use argus_core::actions::ActionError;
    use argus_core::rules::RuleOutcome;
    match argus_core::linux::actions::apply_rule(rule, pid, expected) {
        Err(ActionError::AccessDenied) if !argus_core::privilege::is_elevated() => {
            let op = crate::wire::Operation::ApplyRule {
                pid,
                create_time: expected,
                priority: rule.priority,
                efficiency: rule.efficiency,
                io_priority: rule.io_priority,
                memory_priority: rule.memory_priority,
                cores: rule.cores.clone(),
            };
            match crate::linux_helper::route_with_interaction(op, false) {
                Ok(crate::wire::Routed::Replied(reply)) => match *reply {
                    crate::wire::Reply::Done => Ok(RuleOutcome::Applied),
                    crate::wire::Reply::Cores(limits) => {
                        if rule.kept(Some(&limits)) {
                            Ok(RuleOutcome::Applied)
                        } else {
                            Ok(RuleOutcome::Limited)
                        }
                    }
                    crate::wire::Reply::Error(err) => Err(err),
                    _ => Err(ActionError::AccessDenied),
                },
                _ => Err(ActionError::AccessDenied),
            }
        }
        other => other,
    }
}

#[derive(Default)]
struct State {
    engine: RuleEngine,
    rules: Vec<ProcessRule>,
    dirty: bool,
}

#[derive(Default)]
pub struct RuleRunner {
    state: Arc<Mutex<State>>,
    worker: Mutex<Option<(mpsc::SyncSender<Batch>, thread::JoinHandle<()>)>>,
}

impl RuleRunner {
    pub fn spawn(_: bool) -> Self {
        let runner = Self::default();
        let state = runner.state.clone();
        let (tx, rx) = mpsc::sync_channel::<Batch>(1);
        let thread = thread::Builder::new()
            .name("argus-rules".into())
            .spawn(move || {
                while let Ok(batch) = rx.recv() {
                    let mut state = state.lock().unwrap();
                    if state.dirty || state.rules.is_empty() {
                        continue;
                    }
                    state.engine.apply_with(
                        batch
                            .iter()
                            .map(|(pid, time, name)| (*pid, *time, name.as_ref())),
                        apply_rule_or_helper,
                    );
                }
            })
            .expect("spawn rules");
        *runner.worker.lock().unwrap() = Some((tx, thread));
        runner
    }

    pub fn inactive() -> Self {
        Self::default()
    }
    pub fn set_rules(&self, rules: Vec<ProcessRule>) {
        let mut state = self.state.lock().unwrap();
        state.rules = rules;
        state.dirty = true;
        if state.rules.is_empty() {
            state.engine = RuleEngine::default();
        }
    }
    pub fn observe(&self, rows: &[ProcessRow], cpu: &CpuInfo) {
        let Ok(mut state) = self.state.try_lock() else {
            return;
        };
        if state.rules.is_empty() {
            return;
        }
        if state.dirty {
            let rules = state.rules.clone();
            state.engine.set_rules(rules, Some(cpu));
            state.dirty = false;
        }
        if let Some((tx, _)) = self.worker.lock().unwrap().as_ref() {
            let _ = tx.try_send(
                rows.iter()
                    .map(|r| (r.pid, r.create_time, r.name.clone()))
                    .collect(),
            );
        }
    }
    pub fn stats(&self) -> HashMap<String, RuleStats> {
        self.state.lock().unwrap().engine.stats().clone()
    }
    pub fn shutdown(&self) {
        let worker = self.worker.lock().unwrap().take();
        if let Some((tx, thread)) = worker {
            drop(tx);
            let _ = thread.join();
        }
    }
}
#[test]
fn applies_once_to_a_live_child() {
    use argus_core::{actions::Priority, linux::actions::descendants_post_order};
    let mut child = std::process::Command::new("/usr/bin/sleep")
        .arg("5")
        .spawn()
        .unwrap();
    let pid = child.id();
    let (_, create_time) = descendants_post_order(pid).pop().unwrap();
    let row = ProcessRow {
        pid,
        create_time,
        name: "sleep".into(),
        ..Default::default()
    };
    let runner = RuleRunner::spawn(false);
    runner.set_rules(vec![ProcessRule {
        id: "child".into(),
        name: "sleep".into(),
        enabled: true,
        priority: Some(Priority::Idle),
        ..Default::default()
    }]);
    for _ in 0..2 {
        runner.observe(std::slice::from_ref(&row), &CpuInfo::default());
    }
    runner.shutdown();
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(runner.stats()["child"].applied, 1);
    assert_eq!(text.split_whitespace().nth(18), Some("19"));
}

impl Drop for RuleRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}
