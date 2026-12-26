//! Depth-first exploration of VM task dispatches. A choice is an offset
//! into the remaining siblings, in the order maintained by run_vm_task_items.
//! A child can itself enter a scope, so choices are consumed at dispatch,
//! never precomputed for a whole scope.
use crate::VmError;

#[derive(Clone, Debug, Default)]
pub struct TaskSchedule {
    choices: Vec<(usize, usize)>,
    cursor: usize,
}

impl TaskSchedule {
    pub(crate) fn select(&mut self, ready: usize) -> Result<usize, VmError> {
        debug_assert!(ready > 1);
        if self.cursor == self.choices.len() {
            self.choices.push((ready, 0));
        }
        let (expected, offset) = self.choices[self.cursor];
        if ready != expected {
            return Err(VmError::Runtime("task replay changed its ready set".into()));
        }
        self.cursor += 1;
        Ok(offset)
    }

    /// Executed (number ready, selected offset) pairs in chronological order.
    pub fn history(&self) -> &[(usize, usize)] {
        &self.choices[..self.cursor]
    }

    /// Advance the last unexhausted decision. Discard the old suffix because
    /// a different dispatch may change every subsequent choice.
    pub fn advance(&mut self) -> bool {
        let Some(i) = self.history().iter().rposition(|&(n, k)| k + 1 < n) else {
            return false;
        };
        self.choices.truncate(i + 1);
        self.choices[i].1 += 1;
        self.cursor = 0;
        true
    }

    pub(crate) fn complete(&self) -> bool {
        self.cursor == self.choices.len()
    }

    pub(crate) fn rewind(&mut self) {
        self.cursor = 0;
    }
}
