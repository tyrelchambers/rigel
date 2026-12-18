//! The in-memory cluster cache. Plain ordered maps: everything the UI shows is
//! derived from these on the main thread, and only when something changed.

use std::collections::{BTreeMap, HashMap};

use crate::model::{Deployment, Event, Health, Key, Node, Pod};
use serde_json::Value;

use crate::source::{Kind, Obj, Update};

const CPU_HISTORY: usize = 32;

#[derive(Default)]
pub struct Store {
    pub pods: BTreeMap<Key, Pod>,
    pub deployments: BTreeMap<Key, Deployment>,
    pub nodes: BTreeMap<Key, Node>,
    pub events: BTreeMap<Key, Event>,
    /// Every other kind, as JSON, by kind name.
    pub raw: HashMap<Kind, BTreeMap<Key, Value>>,
    /// node name -> (cpu millicores, memory MiB)
    pub node_usage: HashMap<String, (f32, f32)>,
    pub status: HashMap<Kind, String>,
    pub context: String,
    /// Bumped on every change; views cache derived lists against it.
    pub generation: u64,
    pub has_metrics: bool,
    /// The API server's gitVersion, once the connection has read it.
    pub server_version: Option<String>,
}

impl Store {
    pub fn apply(&mut self, u: Update) {
        self.generation += 1;
        match u {
            Update::Snapshot(kind, items) => {
                // Keep CPU history across resyncs so sparklines don't blank.
                let old_cpu: HashMap<Key, (Vec<f32>, f32, Vec<f32>)> = if kind == "pods" {
                    std::mem::take(&mut self.pods)
                        .into_iter()
                        .map(|(k, p)| (k, (p.cpu, p.mem_mi, p.mem)))
                        .collect()
                } else {
                    HashMap::new()
                };
                match kind {
                    "deployments" => self.deployments.clear(),
                    "nodes" => self.nodes.clear(),
                    "events" => self.events.clear(),
                    "pods" => {}
                    other => {
                        self.raw.insert(other, BTreeMap::new());
                    }
                }
                for o in items {
                    self.upsert(kind, o);
                }
                for (k, (cpu, mem, mem_hist)) in old_cpu {
                    if let Some(p) = self.pods.get_mut(&k) {
                        p.cpu = cpu;
                        p.mem_mi = mem;
                        p.mem = mem_hist;
                    }
                }
            }
            Update::Upsert(kind, o) => self.upsert(kind, o),
            Update::Delete(kind, k) => {
                match kind {
                    "pods" => self.pods.remove(&k).map(|_| ()),
                    "deployments" => self.deployments.remove(&k).map(|_| ()),
                    "nodes" => self.nodes.remove(&("".into(), k.1)).map(|_| ()),
                    "events" => self.events.remove(&k).map(|_| ()),
                    other => self.raw.get_mut(other).and_then(|m| m.remove(&k)).map(|_| ()),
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
                        if p.mem.len() >= CPU_HISTORY {
                            p.mem.remove(0);
                        }
                        p.mem.push(mem);
                    }
                }
            }
            Update::NodeMetrics(rows) => {
                self.node_usage = rows.into_iter().map(|(n, c, m)| (n, (c, m))).collect();
            }
            Update::Status(kind, s) => {
                self.status.insert(kind, s);
            }
            // A (re)connect: what the old context's watches left is gone.
            Update::Context(c) => {
                let generation = self.generation;
                *self = Store { context: c, generation, ..Store::default() };
            }
            Update::ServerVersion(v) => self.server_version = Some(v),
            Update::LogLines(..) => {}
        }
    }

    fn upsert(&mut self, kind: Kind, o: Obj) {
        match o {
            Obj::Pod(mut p) => {
                let k = (p.namespace.clone(), p.name.clone());
                if let Some(old) = self.pods.get_mut(&k) {
                    p.cpu = std::mem::take(&mut old.cpu);
                    p.mem_mi = old.mem_mi;
                    p.mem = std::mem::take(&mut old.mem);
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
            Obj::Raw(k, v) => {
                self.raw.entry(kind).or_default().insert(k, v);
            }
        }
    }

    /// Objects of a raw kind, or an empty map if it hasn't loaded.
    pub fn of(&self, kind: Kind) -> &BTreeMap<Key, Value> {
        static EMPTY: BTreeMap<Key, Value> = BTreeMap::new();
        self.raw.get(kind).unwrap_or(&EMPTY)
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
