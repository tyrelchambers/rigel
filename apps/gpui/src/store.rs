//! The in-memory cluster cache. Plain ordered maps: everything the UI shows is
//! derived from these on the main thread, and only when something changed.

use std::collections::{BTreeMap, HashMap};

use crate::model::{Deployment, Event, Health, Key, Node, Pod};
use crate::source::{Kind, Obj, Update};

const CPU_HISTORY: usize = 32;

#[derive(Default)]
pub struct Store {
    pub pods: BTreeMap<Key, Pod>,
    pub deployments: BTreeMap<Key, Deployment>,
    pub nodes: BTreeMap<Key, Node>,
    pub events: BTreeMap<Key, Event>,
    pub status: HashMap<Kind, String>,
    /// Bumped on every change; views cache derived lists against it.
    pub generation: u64,
    pub has_metrics: bool,
}

impl Store {
    pub fn apply(&mut self, u: Update) {
        self.generation += 1;
        match u {
            Update::Snapshot(kind, items) => {
                // Keep CPU history across resyncs so sparklines don't blank.
                let old_cpu: HashMap<Key, Vec<f32>> = if kind == Kind::Pods {
                    std::mem::take(&mut self.pods)
                        .into_iter()
                        .map(|(k, p)| (k, p.cpu))
                        .collect()
                } else {
                    HashMap::new()
                };
                match kind {
                    Kind::Deployments => self.deployments.clear(),
                    Kind::Nodes => self.nodes.clear(),
                    Kind::Events => self.events.clear(),
                    Kind::Pods => {}
                }
                for o in items {
                    self.upsert(o);
                }
                for (k, cpu) in old_cpu {
                    if let Some(p) = self.pods.get_mut(&k) {
                        p.cpu = cpu;
                    }
                }
            }
            Update::Upsert(o) => self.upsert(o),
            Update::Delete(kind, k) => {
                match kind {
                    Kind::Pods => self.pods.remove(&k).map(|_| ()),
                    Kind::Deployments => self.deployments.remove(&k).map(|_| ()),
                    Kind::Nodes => self.nodes.remove(&("".into(), k.1)).map(|_| ()),
                    Kind::Events => self.events.remove(&k).map(|_| ()),
                };
            }
            Update::Metrics(rows) => {
                self.has_metrics = true;
                for (k, cpu, mem) in rows {
                    if let Some(p) = self.pods.get_mut(&k) {
                        if p.cpu.len() >= CPU_HISTORY {
                            p.cpu.remove(0);
                        }
                        p.cpu.push(cpu);
                        p.mem_mi = mem;
                    }
                }
            }
            Update::Status(kind, s) => {
                self.status.insert(kind, s);
            }
            Update::LogLines(..) => {}
        }
    }

    fn upsert(&mut self, o: Obj) {
        match o {
            Obj::Pod(mut p) => {
                let k = (p.namespace.clone(), p.name.clone());
                if let Some(old) = self.pods.get_mut(&k) {
                    p.cpu = std::mem::take(&mut old.cpu);
                    p.mem_mi = old.mem_mi;
                }
                self.pods.insert(k, p);
            }
            Obj::Deployment(d) => {
                self.deployments
                    .insert((d.namespace.clone(), d.name.clone()), d);
            }
            Obj::Node(n) => {
                self.nodes.insert(("".into(), n.name.clone()), n);
            }
            Obj::Event(e) => {
                self.events.insert((e.namespace.clone(), e.name.clone()), e);
            }
        }
    }

    pub fn namespaces(&self) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for (ns, _) in self.pods.keys() {
            *counts.entry(ns.clone()).or_default() += 1;
        }
        for (ns, _) in self.deployments.keys() {
            counts.entry(ns.clone()).or_default();
        }
        counts.into_iter().collect()
    }

    /// Classify a deployment, with a one-line reason.
    pub fn health(&self, d: &Deployment) -> (Health, String) {
        if d.paused {
            return (
                Health::Held,
                "Rollout paused, new changes won't apply".into(),
            );
        }
        if d.desired == 0 {
            return (Health::Held, "Scaled to 0 on purpose".into());
        }
        let broken: Vec<&Pod> = self
            .pods
            .range((d.namespace.clone(), d.name.clone())..)
            .take_while(|((ns, n), _)| ns == &d.namespace && n.starts_with(&d.name))
            .map(|(_, p)| p)
            .filter(|p| p.deployment_name() == Some(d.name.as_str()) && p.is_broken())
            .collect();
        if let Some(p) = broken.first() {
            let last = p.containers.iter().find_map(|c| c.last_exit.clone());
            let mut why = format!(
                "{} pod{} in {}",
                broken.len(),
                if broken.len() == 1 { "" } else { "s" },
                p.status
            );
            if let Some(l) = last {
                why.push_str(&format!(" · last exit {l}"));
            }
            return (Health::Attention, why);
        }
        if let Some(msg) = &d.progress_failed {
            return (Health::Attention, msg.clone());
        }
        if d.updated < d.desired || d.observed_generation < d.generation {
            return (
                Health::Rolling,
                format!("{} of {} pods on the new version", d.updated, d.desired),
            );
        }
        if d.ready < d.desired {
            return (
                Health::Attention,
                format!("{} of {} replicas ready", d.ready, d.desired),
            );
        }
        (Health::Healthy, String::new())
    }
}
