use std::sync::mpsc::{self, Receiver, Sender};

pub struct Job;

pub struct ClientHandle {
    tx: Sender<Job>,
}

impl ClientHandle {
    pub fn submit(&self) {
        let _ = self.tx.send(Job);
    }
}

pub struct SyncDriver {
    tx: Sender<Job>,
    rx: Receiver<Job>,
}

impl SyncDriver {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        Self { tx, rx }
    }

    pub fn step(&mut self) {
        forward_job(&self.tx);
        self.drain();
    }

    pub fn drain(&mut self) {
        while let Ok(_msg) = self.rx.try_recv() {}
    }
}

fn forward_job(tx: &Sender<Job>) {
    let _ = tx.send(Job);
}

fn run_service() -> ClientHandle {
    let (tx, rx) = mpsc::channel::<Job>();
    let tx_clone = tx.clone();
    forward_job(&tx_clone);
    while let Ok(_msg) = rx.recv() {}
    ClientHandle { tx }
}

pub fn external_send(tx: &Sender<Job>) {
    let _ = tx.send(Job);
}

fn main() {
    let handle = run_service();
    handle.submit();
}

#[test]
fn driver_test() {
    let mut drv = SyncDriver::new();
    drv.step();
}
