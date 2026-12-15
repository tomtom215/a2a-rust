// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Which run of a task a record belongs to: [`AuditLog`] remembers, per task,
//! the `seq` of the `run.started` record of the run under way, so the task's
//! events can name it (`runSeq`).

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::AuditLog;

/// How many in-flight task runs [`AuditLog`] remembers the caller of.
///
/// A run is forgotten when its task reaches a terminal state. One that never
/// does — its process died — would otherwise be remembered for ever, so the
/// registry is bounded and forgets the oldest first. A task event whose run
/// was forgotten is still recorded, with no `runSeq`.
const MAX_TRACKED_RUNS: usize = 65_536;

/// Composite `(chain, task_id)` key shared between the lookup map and the
/// intrusive FIFO eviction slab with zero duplicate string allocations.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RunKey(Arc<(String, String)>);

impl RunKey {
    fn new(chain: &str, task_id: &str) -> Self {
        Self(Arc::new((chain.to_owned(), task_id.to_owned())))
    }
}

impl Hash for RunKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.0.as_str().hash(state);
        self.0.1.as_str().hash(state);
    }
}

/// Borrowed composite lookup trait enabling allocation-free `(&str, &str)`
/// lookups and removals on `HashMap<RunKey, usize>`.
trait RunKeyLookup {
    fn chain(&self) -> &str;
    fn task_id(&self) -> &str;
}

impl RunKeyLookup for RunKey {
    fn chain(&self) -> &str {
        self.0.0.as_str()
    }

    fn task_id(&self) -> &str {
        self.0.1.as_str()
    }
}

struct BorrowedRunKey<'a>(&'a str, &'a str);

impl RunKeyLookup for BorrowedRunKey<'_> {
    fn chain(&self) -> &str {
        self.0
    }

    fn task_id(&self) -> &str {
        self.1
    }
}

impl<'a> Borrow<dyn RunKeyLookup + 'a> for RunKey {
    fn borrow(&self) -> &(dyn RunKeyLookup + 'a) {
        self
    }
}

impl PartialEq for dyn RunKeyLookup + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.chain() == other.chain() && self.task_id() == other.task_id()
    }
}

impl Eq for dyn RunKeyLookup + '_ {}

impl Hash for dyn RunKeyLookup + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.chain().hash(state);
        self.task_id().hash(state);
    }
}

struct RunNode {
    key: RunKey,
    run_seq: u64,
    prev: Option<usize>,
    next: Option<usize>,
}

/// O(1) bounded FIFO registry of in-flight runs using an index-based intrusive
/// doubly-linked list so insertion, lookup, removal (`end_run`), and oldest
/// eviction all run in O(1) time without linear scans.
#[derive(Default)]
pub(super) struct Runs {
    by_task: HashMap<RunKey, usize>,
    nodes: Vec<Option<RunNode>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl Runs {
    fn insert(&mut self, chain: &str, task_id: &str, run_seq: u64) {
        let lookup = BorrowedRunKey(chain, task_id);
        if let Some(&idx) = self.by_task.get(&lookup as &dyn RunKeyLookup) {
            if let Some(node) = self.nodes[idx].as_mut() {
                node.run_seq = run_seq;
            }
            return;
        }
        while self.by_task.len() >= MAX_TRACKED_RUNS {
            let Some(oldest_idx) = self.head else {
                break;
            };
            if let Some(removed) = self.unlink(oldest_idx) {
                self.by_task.remove(&removed.key);
            }
        }
        let key = RunKey::new(chain, task_id);
        let prev = self.tail;
        let node = RunNode {
            key: key.clone(),
            run_seq,
            prev,
            next: None,
        };
        let idx = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = Some(node);
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(Some(node));
            slot
        };
        if let Some(prev_idx) = prev {
            if let Some(prev_node) = self.nodes[prev_idx].as_mut() {
                prev_node.next = Some(idx);
            }
        } else {
            self.head = Some(idx);
        }
        self.tail = Some(idx);
        self.by_task.insert(key, idx);
    }

    fn get(&self, chain: &str, task_id: &str) -> Option<u64> {
        let lookup = BorrowedRunKey(chain, task_id);
        let &idx = self.by_task.get(&lookup as &dyn RunKeyLookup)?;
        self.nodes[idx].as_ref().map(|n| n.run_seq)
    }

    fn remove(&mut self, chain: &str, task_id: &str) {
        let lookup = BorrowedRunKey(chain, task_id);
        if let Some(idx) = self.by_task.remove(&lookup as &dyn RunKeyLookup) {
            self.unlink(idx);
        }
    }

    fn unlink(&mut self, idx: usize) -> Option<RunNode> {
        let node = self.nodes[idx].take()?;
        match node.prev {
            Some(prev_idx) => {
                if let Some(prev_node) = self.nodes[prev_idx].as_mut() {
                    prev_node.next = node.next;
                }
            }
            None => {
                self.head = node.next;
            }
        }
        match node.next {
            Some(next_idx) => {
                if let Some(next_node) = self.nodes[next_idx].as_mut() {
                    next_node.prev = node.prev;
                }
            }
            None => {
                self.tail = node.prev;
            }
        }
        self.free.push(idx);
        Some(node)
    }
}

impl AuditLog {
    pub(crate) fn begin_run(&self, chain: &str, task_id: &str, run_seq: u64) {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        runs.insert(chain, task_id, run_seq);
    }

    pub(crate) fn run_of(&self, chain: &str, task_id: &str) -> Option<u64> {
        let runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        runs.get(chain, task_id)
    }

    pub(crate) fn end_run(&self, chain: &str, task_id: &str) {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        runs.remove(chain, task_id);
    }

    #[cfg(test)]
    pub(crate) fn tracked_runs(&self) -> usize {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_task
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intrusive_fifo_preserves_order_across_head_middle_tail_removals_and_reuses_slots() {
        let mut runs = Runs::default();
        for i in 0..10u64 {
            runs.insert("c", &format!("t{i}"), i + 1);
        }
        // Remove head, middle, tail, and non-existent.
        runs.remove("c", "t0");
        runs.remove("c", "t5");
        runs.remove("c", "t9");
        runs.remove("c", "missing");
        assert_eq!(runs.by_task.len(), 7);
        assert_eq!(runs.get("c", "t0"), None);
        assert_eq!(runs.get("c", "t5"), None);
        assert_eq!(runs.get("c", "t9"), None);
        assert_eq!(runs.get("c", "t1"), Some(2));
        assert_eq!(runs.get("c", "t8"), Some(9));

        // Update existing key in place without duplicating.
        runs.insert("c", "t1", 99);
        assert_eq!(runs.by_task.len(), 7);
        assert_eq!(runs.get("c", "t1"), Some(99));

        // Re-inserting 3 new keys reuses the 3 freed slab slots without growing `nodes`.
        let slab_before = runs.nodes.len();
        runs.insert("c", "n1", 101);
        runs.insert("c", "n2", 102);
        runs.insert("c", "n3", 103);
        assert_eq!(runs.nodes.len(), slab_before);
        assert_eq!(runs.by_task.len(), 10);

        // Drain everything and ensure head/tail return to None.
        for key in ["t1", "t2", "t3", "t4", "t6", "t7", "t8", "n1", "n2", "n3"] {
            runs.remove("c", key);
        }
        assert_eq!(runs.by_task.len(), 0);
        assert_eq!(runs.head, None);
        assert_eq!(runs.tail, None);
    }

    #[test]
    fn end_run_at_full_65k_capacity_evicts_and_removes_in_o1() {
        let mut runs = Runs::default();
        for i in 0..MAX_TRACKED_RUNS as u64 {
            runs.insert("c", &format!("t{i}"), i + 1);
        }
        assert_eq!(runs.by_task.len(), MAX_TRACKED_RUNS);
        // Remove 4,096 entries from the middle/tail — O(N) VecDeque::retain
        // scanned 268M entries here; intrusive unlink does 4,096 O(1) ops.
        for i in 32_768..36_864u64 {
            runs.remove("c", &format!("t{i}"));
        }
        assert_eq!(runs.by_task.len(), MAX_TRACKED_RUNS - 4_096);
        assert_eq!(runs.get("c", "t32768"), None);
        assert_eq!(runs.get("c", "t0"), Some(1));
        assert_eq!(runs.get("c", "t65535"), Some(65_536));
    }
}
