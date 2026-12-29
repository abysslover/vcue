//! Non-blocking background worker for Lico target session verification (`session list` +
//! `session show` per session) so saving a Lico session name never freezes the GUI thread.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use vcue_core::{verify_lico_session, LicoSessionCheck};

struct LicoVerifyRequest {
    req_id: u64,
    session: String,
}

enum LicoVerifyCmd {
    Verify(LicoVerifyRequest),
    Shutdown,
}

pub(crate) struct LicoVerifyDone {
    pub req_id: u64,
    pub session: String,
    pub check: LicoSessionCheck,
}

/// Coalescing background worker for `verify_lico_session` with monotonic `req_id` staleness drop.
pub(crate) struct LicoVerifyWorker {
    tx: Option<Sender<LicoVerifyCmd>>,
    rx: Receiver<LicoVerifyDone>,
    handle: Option<JoinHandle<()>>,
    req_id: u64,
    in_flight: Option<u64>,
}

impl LicoVerifyWorker {
    pub fn new() -> Self {
        let (tx, rx_cmd) = mpsc::channel::<LicoVerifyCmd>();
        let (tx_done, rx) = mpsc::channel::<LicoVerifyDone>();
        let handle = thread::Builder::new()
            .name("vcue-lico-verify".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx_cmd.recv() {
                    let LicoVerifyCmd::Verify(mut req) = cmd else {
                        break;
                    };
                    let mut shutdown = false;
                    while let Ok(next) = rx_cmd.try_recv() {
                        match next {
                            LicoVerifyCmd::Verify(newer) => req = newer,
                            LicoVerifyCmd::Shutdown => {
                                shutdown = true;
                                break;
                            }
                        }
                    }
                    if shutdown {
                        break;
                    }
                    let check = verify_lico_session(&req.session);
                    let _ = tx_done.send(LicoVerifyDone {
                        req_id: req.req_id,
                        session: req.session,
                        check,
                    });
                }
            })
            .ok();
        Self {
            tx: Some(tx),
            rx,
            handle,
            req_id: 0,
            in_flight: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn cancel(&mut self) {
        self.req_id = self.req_id.saturating_add(1);
        self.in_flight = None;
        while self.rx.try_recv().is_ok() {}
    }

    pub fn request(&mut self, session: String) -> u64 {
        self.req_id = self.req_id.saturating_add(1);
        let id = self.req_id;
        if let Some(ref tx) = self.tx {
            self.in_flight = Some(id);
            let _ = tx.send(LicoVerifyCmd::Verify(LicoVerifyRequest {
                req_id: id,
                session,
            }));
        }
        id
    }

    pub fn try_recv(&mut self) -> Option<LicoVerifyDone> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            if done.req_id == self.req_id {
                if self.in_flight == Some(done.req_id) {
                    self.in_flight = None;
                }
                latest = Some(done);
            }
        }
        latest
    }
}

impl Drop for LicoVerifyWorker {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(LicoVerifyCmd::Shutdown);
        }
        // Detach without blocking Drop so closing the window is instant even during a slow check.
        let _ = self.handle.take();
    }
}
