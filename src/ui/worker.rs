//! Background worker wrapper holding the lazily initialized PDF/Excel engine.

use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui_kit::{App, Task};

use crate::engine::{Engine, Opened};

#[derive(Default)]
pub(super) struct Worker {
    engine: Option<Engine>,
}

impl Worker {
    pub fn run<T>(&mut self, f: impl FnOnce(&mut Engine) -> Result<T, String>) -> Result<T, String> {
        if self.engine.as_ref().is_none_or(Engine::is_faulted) {
            self.engine = Some(Engine::start()?);
        }
        let engine = self.engine.as_mut().unwrap();
        f(engine)
    }

    pub fn open_path(&mut self, path: &Path) -> Result<(Opened, Arc<[u8]>), String> {
        let bytes: Arc<[u8]> = std::fs::read(path)
            .map_err(|e| format!("无法读取 PDF 文件 {}：{e}", path.display()))?
            .into();
        let opened = self.run(|engine| engine.open_arc(Arc::clone(&bytes), Some(path.to_path_buf())))?;
        Ok((opened, bytes))
    }

    pub fn open_bytes(&mut self, bytes: Vec<u8>) -> Result<Opened, String> {
        self.run(|engine| engine.open_bytes(bytes, None))
    }

    pub fn open_arc(&mut self, bytes: Arc<[u8]>) -> Result<Opened, String> {
        self.run(|engine| engine.open_arc(bytes, None))
    }

    pub fn clear(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            engine.clear();
        }
    }

    pub fn snapshot_bytes(&self) -> Option<Vec<u8>> {
        self.engine.as_ref().and_then(Engine::snapshot_arc).map(|b| b.to_vec())
    }
}

pub(super) type SharedWorker = Arc<Mutex<Worker>>;

pub(super) fn work<T: Send + 'static>(
    worker: SharedWorker,
    cx: &App,
    f: impl FnOnce(&mut Worker) -> Result<T, String> + Send + 'static,
) -> Task<Result<T, String>> {
    cx.background_executor().spawn(async move {
        let mut guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
        f(&mut guard)
    })
}
