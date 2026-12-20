//! Saved task state and cancellation with a parked main task.

use super::*;
use crate::bytecode::vm::{
    exceptions::CaughtException,
    scheduler::{CleanupLifetime, Task},
};

/// Omitted fields recover their defaults without losing outstanding work on other tasks.
#[test]
fn task_snapshots_omit_only_inactive_delivery_and_cleanup_state() {
    let task = Task::new(TaskId::default(), None, None);
    let saved = serde_json::to_value(&task).unwrap();
    for field in ["awaiter", "pending_gather_error", "cleanup_transferred"] {
        assert!(saved.get(field).is_none(), "{field}");
    }
    let mut restored: Task = serde_json::from_value(saved).unwrap();
    assert_eq!(restored.pending_gather_error, GatherErrorDelivery::None);
    assert_eq!(restored.cleanup_transferred, CleanupLifetime::Admitted);

    restored.cleanup_transferred = CleanupLifetime::Transferred;
    for delivery in [GatherErrorDelivery::Pending, GatherErrorDelivery::Draining] {
        restored.pending_gather_error = delivery;
        let saved = serde_json::to_value(&restored).unwrap();
        let active: Task = serde_json::from_value(saved).unwrap();
        assert_eq!(active.pending_gather_error, restored.pending_gather_error);
        assert_eq!(active.cleanup_transferred, CleanupLifetime::Transferred);
    }
}

impl VM<'_> {
    /// Use the scheduler's real save path, without introducing another task.
    pub(crate) fn park_main_task(&mut self) {
        self.save_task_context(TaskId::default());
        self.current_frame.park(self.module_code);
        self.scheduler.set_current_task(None);
    }

    /// Put a different exception on the parked VM stack during cancellation.
    /// Release its temporary owners before the next task activation.
    pub(crate) fn cancel_with_unrelated_parked_stack(&mut self) -> RunResult<()> {
        assert!(self.current_frame.is_parked);
        assert!(self.exception_stack.is_empty());
        let task = self.scheduler.main_task().unwrap();
        assert!(task.frames.len() > 1);
        assert!(task.exception_stack.len() >= 2);
        let count = task.exception_stack.len();
        for _ in 0..count {
            self.exception_stack.push(CaughtException::Value(
                task.exception_stack[0].value().clone_with_heap(self.heap),
            ));
        }
        let parked = self.native_caught_diagnostic(&self.exception_stack[0]).unwrap();
        assert_eq!(parked.message.as_deref(), Some("PARKED"));
        let result = self.cancel_native("FIRST");
        while let Some(value) = self.exception_stack.pop() {
            value.drop_with(self);
        }
        result
    }
}
