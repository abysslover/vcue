//! Non-blocking background worker for Lico target session verification (`session list` +
//! `session show` per session) so saving a Lico session name never freezes the GUI thread.

use crate::state::WorkbenchState;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use vcue_core::{set_remarks_lico_session_no_fsync, verify_lico_session, LicoSessionCheck};
use vcue_gui_primitives::controls::TextInputTarget;

struct LicoVerifyRequest {
    req_id: u64,
    workspace_dir: PathBuf,
    session: String,
}

enum LicoVerifyCmd {
    Verify(LicoVerifyRequest),
    Shutdown,
}

pub(crate) struct LicoVerifyDone {
    pub req_id: u64,
    pub workspace_dir: PathBuf,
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
                        workspace_dir: req.workspace_dir,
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

    pub fn request(&mut self, workspace_dir: PathBuf, session: String) -> u64 {
        self.req_id = self.req_id.saturating_add(1);
        let id = self.req_id;
        if let Some(ref tx) = self.tx {
            self.in_flight = Some(id);
            let _ = tx.send(LicoVerifyCmd::Verify(LicoVerifyRequest {
                req_id: id,
                workspace_dir,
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

impl WorkbenchState {
    fn localize_lico_state<'a>(&'a self, state: Option<&'a str>) -> &'a str {
        let Some(raw) = state.map(str::trim).filter(|s| !s.is_empty()) else {
            return "";
        };
        match raw.to_ascii_lowercase().as_str() {
            "disconnected" | "stopped" | "closed" | "dead" => {
                self.i18n.t("remarks.lico_state_disconnected")
            }
            "running" | "idle" | "busy" | "active" => self.i18n.t("remarks.lico_state_running"),
            _ => raw,
        }
    }

    pub(crate) fn handle_lico_verify_done(&mut self, done: LicoVerifyDone) {
        if self.is_demo || !self.project_loaded || done.workspace_dir != self.workspace_dir {
            return;
        }
        let editing_lico = self.focused_text_input == Some(TextInputTarget::LicoSessionInput);
        match done.check {
            LicoSessionCheck::NotFound(_) => {
                let msg = match self.remarks.lico_session.as_deref() {
                    Some(active) => self.i18n.tf(
                        "remarks.lico_session_not_found_kept",
                        &[("session", &done.session), ("active", active)],
                    ),
                    None => self
                        .i18n
                        .tf("remarks.lico_session_not_found_plain", &[("session", &done.session)]),
                };
                if !editing_lico {
                    self.remarks.lico_session_input =
                        self.remarks.lico_session.clone().unwrap_or_default();
                }
                self.status_line = msg.clone();
                self.remarks.lico_session_notice = Some(msg);
                self.remarks.lico_session_error = true;
            }
            LicoSessionCheck::Ambiguous {
                count, sessions, ..
            } => {
                let cnt_s = count.to_string();
                let ids_s = sessions
                    .iter()
                    .map(|(id, st)| {
                        let short = &id[..id.len().min(7)];
                        let st_lbl = self.localize_lico_state(st.as_deref());
                        if st_lbl.is_empty() {
                            short.to_string()
                        } else {
                            format!("{short}({st_lbl})")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let base = self.i18n.tf(
                    "remarks.lico_session_ambiguous",
                    &[
                        ("session", &done.session),
                        ("count", &cnt_s),
                        ("ids", &ids_s),
                    ],
                );
                let msg = match self.remarks.lico_session.as_deref() {
                    Some(active) => format!(
                        "{base} ({})",
                        self.i18n
                            .tf("remarks.lico_session_kept_tag", &[("active", active)])
                    ),
                    None => base,
                };
                if !editing_lico {
                    self.remarks.lico_session_input =
                        self.remarks.lico_session.clone().unwrap_or_default();
                }
                self.status_line = msg.clone();
                self.remarks.lico_session_notice = Some(msg);
                self.remarks.lico_session_error = true;
            }
            LicoSessionCheck::Found { state, .. } => {
                match set_remarks_lico_session_no_fsync(&self.workspace_dir, Some(&done.session)) {
                    Ok((saved, sync_paths)) => {
                        self.enqueue_remarks_fsync(sync_paths);
                        self.remarks.lico_session = saved.clone();
                        if !editing_lico {
                            self.remarks.lico_session_input = saved.clone().unwrap_or_default();
                        }
                        self.record_remarks_disk_stamp();
                        let display = saved.as_deref().unwrap_or(&done.session);
                        self.remarks.lico_session_error = false;
                        if LicoSessionCheck::is_disconnected_state(state.as_deref()) {
                            let st = self.localize_lico_state(state.as_deref());
                            let msg = self.i18n.tf(
                                "remarks.lico_session_saved_state",
                                &[("session", display), ("state", st)],
                            );
                            self.status_line = msg.clone();
                            self.remarks.lico_session_notice = Some(msg);
                        } else {
                            self.status_line = self
                                .i18n
                                .tf("remarks.lico_session_saved", &[("session", display)]);
                            self.remarks.lico_session_notice = None;
                        }
                    }
                    Err(e) => {
                        let msg = format!("Failed to save Lico session: {e}");
                        self.status_line = msg.clone();
                        self.remarks.lico_session_notice = Some(msg);
                        self.remarks.lico_session_error = true;
                    }
                }
            }
            LicoSessionCheck::Unverified(reason) => {
                match set_remarks_lico_session_no_fsync(&self.workspace_dir, Some(&done.session)) {
                    Ok((saved, sync_paths)) => {
                        self.enqueue_remarks_fsync(sync_paths);
                        self.remarks.lico_session = saved.clone();
                        if !editing_lico {
                            self.remarks.lico_session_input = saved.clone().unwrap_or_default();
                        }
                        self.record_remarks_disk_stamp();
                        let display = saved.as_deref().unwrap_or(&done.session);
                        let msg = self.i18n.tf(
                            "remarks.lico_session_saved_unverified",
                            &[("session", display), ("reason", &reason)],
                        );
                        self.status_line = msg.clone();
                        self.remarks.lico_session_notice = Some(msg);
                        self.remarks.lico_session_error = false;
                    }
                    Err(e) => {
                        let msg = format!("Failed to save Lico session: {e}");
                        self.status_line = msg.clone();
                        self.remarks.lico_session_notice = Some(msg);
                        self.remarks.lico_session_error = true;
                    }
                }
            }
        }
    }
}
