// Copyright 2024 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

// Derived from zbus.
// Copyright 2024 Zeeshan Ali Khan.
// Licensed under the MIT license (found in the LICENSE-MIT file).

use async_executor::Executor as AsyncExecutor;
use async_task::Task as AsyncTask;
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

/// A wrapper around the underlying executor.
#[derive(Debug, Clone)]
pub(crate) struct Executor<'a> {
    executor: Arc<AsyncExecutor<'a>>,
}

impl Executor<'_> {
    /// Spawns a task onto the executor.
    pub(crate) fn spawn<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
        _name: &str,
    ) -> Task<T> {
        Task(self.executor.spawn(future))
    }

    /// Create a new `Executor`.
    pub(crate) fn new() -> Self {
        Self {
            executor: Arc::new(AsyncExecutor::new()),
        }
    }

    /// Runs the executor until the given future completes.
    pub(crate) async fn run<T>(&self, future: impl Future<Output = T>) -> T {
        self.executor.run(future).await
    }
}

/// It ends when this is dropped.
#[derive(Debug)]
pub(crate) struct Task<T>(AsyncTask<T>);

impl<T> Future for Task<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx)
    }
}
