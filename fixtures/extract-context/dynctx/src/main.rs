use std::sync::{Arc, Mutex};

pub trait Executor {
    fn run(&self);
    fn run_io(&self) {
        self.run();
    }
}

pub struct BgExecutor;
impl BgExecutor {
    pub fn new() -> Self {
        Self
    }
}
impl Executor for BgExecutor {
    fn run(&self) {}
    fn run_io(&self) {}
}

pub struct InlineExecutor;
impl Executor for InlineExecutor {
    fn run(&self) {}
}

pub struct ManualExecutor;
impl Executor for ManualExecutor {
    fn run(&self) {}
    fn run_io(&self) {}
}

pub struct Driver<E: Executor> {
    exec: Arc<E>,
}

impl<E: Executor> Driver<E> {
    pub fn new(exec: Arc<E>) -> Self {
        Self { exec }
    }

    pub fn step(&mut self) {
        dispatch(self.exec.as_ref());
    }
}

fn dispatch(exec: &dyn Executor) {
    exec.run();
    exec.run_io();
    dispatch_nested(exec, 1);
}

fn dispatch_nested(exec: &dyn Executor, depth: u32) {
    exec.run();
    if depth > 0 {
        dispatch_nested(exec, depth - 1);
    }
}

pub fn open_caller(exec: &dyn Executor) {
    dispatch(exec);
}

fn main() {
    let exec: Arc<dyn Executor> = Arc::new(BgExecutor::new()) as Arc<dyn Executor>;
    dispatch(exec.as_ref());
}

#[test]
fn test_inline() {
    let mut d = Driver::new(Arc::new(InlineExecutor));
    d.step();
}

#[test]
fn test_manual() {
    let d = Arc::new(Mutex::new(Driver::new(Arc::new(ManualExecutor))));
    d.lock().unwrap().step();
}
