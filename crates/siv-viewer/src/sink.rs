// SPDX-License-Identifier: GPL-3.0-only
//! Engine → render-thread push sink. The real implementation is [`siv_render::CanvasBridge`];
//! tests use [`RecordingSink`] to assert the exact `RenderCmd` sequence.

use parking_lot::Mutex;
use siv_render::{CanvasBridge, RenderCmd};
use std::sync::Arc;

/// Where the controller pushes [`RenderCmd`]s. Implementations must be cheap and thread-safe:
/// `push` only queues (and wakes the renderer), it never uploads on the caller thread.
pub trait RenderSink: Send + Sync {
    fn push(&self, cmd: RenderCmd);
}

impl RenderSink for CanvasBridge {
    fn push(&self, cmd: RenderCmd) {
        CanvasBridge::push(self, cmd);
    }
}

/// Test sink: records every pushed command in order.
#[derive(Default)]
pub struct RecordingSink {
    cmds: Mutex<Vec<RenderCmd>>,
}

impl RecordingSink {
    pub fn new() -> Self {
        Self::default()
    }

    /// `Arc<RecordingSink>` for use in `ViewerConfig::new`.
    pub fn new_arc() -> Arc<Self> {
        Arc::new(Self::new())
    }

    /// Copy of all recorded commands (in order).
    pub fn snapshot(&self) -> Vec<RenderCmd> {
        self.cmds.lock().clone()
    }

    /// Take all recorded commands, leaving the sink empty.
    pub fn take(&self) -> Vec<RenderCmd> {
        std::mem::take(&mut *self.cmds.lock())
    }

    pub fn len(&self) -> usize {
        self.cmds.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl RenderSink for RecordingSink {
    fn push(&self, cmd: RenderCmd) {
        self.cmds.lock().push(cmd);
    }
}

/// Convenience: wrap a `CanvasBridge` as the configured sink.
pub fn bridge_sink(bridge: CanvasBridge) -> Arc<dyn RenderSink> {
    Arc::new(bridge)
}
