//! Non-blocking background worker for `.lico/vcue_sessions.json` config + live `lico session list`
//! discovery, plus session selector popup action handlers on `WorkbenchState`.

use crate::state::WorkbenchState;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use vcue_core::{
    list_configured_lico_sessions, normalize_lico_session_name, set_remarks_lico_session_no_fsync,
    LicoSessionCatalog, LICO_LIST_DEFAULT_TIMEOUT,
};
use vcue_gui_primitives::controls::{Action, TextInputTarget};

struct LicoSessionsRequest {
    req_id: u64,
    workspace_dir: PathBuf,
}

enum LicoSessionsCmd {
    List(LicoSessionsRequest),
    Shutdown,
}

pub(crate) struct LicoSessionsDone {
    pub req_id: u64,
    pub workspace_dir: PathBuf,
    pub catalog: LicoSessionCatalog,
}

/// Coalescing background worker for `list_configured_lico_sessions` with monotonic `req_id`
/// cancellation so the GUI thread NEVER blocks on `lico` CLI or config disk I/O.
pub(crate) struct LicoSessionsWorker {
    tx: Option<Sender<LicoSessionsCmd>>,
    rx: Receiver<LicoSessionsDone>,
    handle: Option<JoinHandle<()>>,
    req_id: u64,
    in_flight: Option<u64>,
}

impl LicoSessionsWorker {
    pub fn new() -> Self {
        let (tx, rx_cmd) = mpsc::channel::<LicoSessionsCmd>();
        let (tx_done, rx) = mpsc::channel::<LicoSessionsDone>();
        let handle = thread::Builder::new()
            .name("vcue-lico-sessions".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx_cmd.recv() {
                    let LicoSessionsCmd::List(mut req) = cmd else {
                        break;
                    };
                    let mut shutdown = false;
                    while let Ok(next) = rx_cmd.try_recv() {
                        match next {
                            LicoSessionsCmd::List(newer) => req = newer,
                            LicoSessionsCmd::Shutdown => {
                                shutdown = true;
                                break;
                            }
                        }
                    }
                    if shutdown {
                        break;
                    }
                    let catalog = list_configured_lico_sessions(
                        &req.workspace_dir,
                        LICO_LIST_DEFAULT_TIMEOUT,
                    );
                    let _ = tx_done.send(LicoSessionsDone {
                        req_id: req.req_id,
                        workspace_dir: req.workspace_dir,
                        catalog,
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

    pub fn request(&mut self, workspace_dir: PathBuf) -> u64 {
        self.req_id = self.req_id.saturating_add(1);
        let id = self.req_id;
        if let Some(ref tx) = self.tx {
            self.in_flight = Some(id);
            let _ = tx.send(LicoSessionsCmd::List(LicoSessionsRequest {
                req_id: id,
                workspace_dir,
            }));
        }
        id
    }

    pub fn try_recv(&mut self) -> Option<LicoSessionsDone> {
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

impl Drop for LicoSessionsWorker {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(LicoSessionsCmd::Shutdown);
        }
        // Detach without blocking Drop so closing the window is instant even during a slow query.
        let _ = self.handle.take();
    }
}

impl WorkbenchState {
    pub(crate) fn lico_manual_input_allowed(&self) -> bool {
        self.remarks
            .lico_sessions_catalog
            .as_ref()
            .map(|c| c.allow_manual_input)
            .unwrap_or(true)
    }

    pub(crate) fn request_lico_sessions_refresh(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        self.remarks.lico_sessions_loading = true;
        self.async_ui
            .lico_sessions_worker
            .request(self.workspace_dir.clone());
    }

    pub(crate) fn handle_lico_sessions_done(&mut self, done: LicoSessionsDone) {
        if self.is_demo || !self.project_loaded || done.workspace_dir != self.workspace_dir {
            return;
        }
        let max_sc = done.catalog.entries.len().saturating_sub(1);
        self.remarks.lico_picker_scroll = self.remarks.lico_picker_scroll.min(max_sc);
        self.remarks.lico_sessions_catalog = Some(done.catalog);
        self.remarks.lico_sessions_loading = false;
    }

    pub(crate) fn apply_lico_picker_action(&mut self, action: &Action) -> bool {
        match action {
            Action::ToggleLicoSessionPicker => {
                if self.is_demo {
                    self.remarks.show_lico_picker = false;
                    self.status_line = self.i18n.t("remarks.demo_blocked").to_string();
                    return true;
                }
                if !self.project_loaded {
                    self.remarks.show_lico_picker = false;
                    self.status_line = self.i18n.t("status.save_blocked").to_string();
                    return true;
                }
                self.remarks.show_lico_picker = !self.remarks.show_lico_picker;
                if self.remarks.show_lico_picker {
                    self.remarks.show_drawer = false;
                    if self.focused_text_input == Some(TextInputTarget::LicoSessionInput) {
                        self.focused_text_input = None;
                        self.ime_preedit = None;
                        self.text_cursor.reset_active();
                    }
                    self.remarks.lico_picker_scroll = 0;
                    self.request_lico_sessions_refresh();
                }
                true
            }
            Action::CloseLicoSessionPicker => {
                self.remarks.show_lico_picker = false;
                true
            }
            Action::RefreshLicoSessions => {
                self.request_lico_sessions_refresh();
                true
            }
            Action::ScrollLicoSessions(delta) => {
                let total = self
                    .remarks
                    .lico_sessions_catalog
                    .as_ref()
                    .map(|c| c.entries.len())
                    .unwrap_or(0);
                let max_sc = total.saturating_sub(1);
                let next = (self.remarks.lico_picker_scroll as isize + *delta as isize)
                    .clamp(0, max_sc as isize) as usize;
                self.remarks.lico_picker_scroll = next;
                true
            }
            Action::FocusLicoManualInput => {
                if !self.lico_manual_input_allowed() {
                    return true;
                }
                self.remarks.show_lico_picker = false;
                self.action_focus_text_input(TextInputTarget::LicoSessionInput);
                true
            }
            Action::SelectLicoSessionOption(raw_target) => {
                self.action_select_lico_session_option(raw_target);
                true
            }
            _ => false,
        }
    }

    fn action_select_lico_session_option(&mut self, raw_target: &str) {
        self.remarks.show_lico_picker = false;
        if self.is_demo {
            self.status_line = self.i18n.t("remarks.demo_blocked").to_string();
            return;
        }
        if !self.project_loaded {
            self.status_line = self.i18n.t("status.save_blocked").to_string();
            return;
        }
        let Some(session) = normalize_lico_session_name(raw_target) else {
            return;
        };
        if self.focused_text_input == Some(TextInputTarget::LicoSessionInput) {
            self.focused_text_input = None;
            self.ime_preedit = None;
            self.text_cursor.reset_active();
        }
        match set_remarks_lico_session_no_fsync(&self.workspace_dir, Some(&session)) {
            Ok((saved, sync_paths)) => {
                self.enqueue_remarks_fsync(sync_paths);
                let effective = saved.clone().unwrap_or_else(|| session.clone());
                self.remarks.lico_session = Some(effective.clone());
                self.remarks.lico_session_input = effective.clone();
                self.remarks.lico_session_error = false;
                self.remarks.lico_session_notice = None;
                self.record_remarks_disk_stamp();
                self.status_line = self
                    .i18n
                    .tf("remarks.lico_session_saved", &[("session", &effective)]);
                self.async_ui
                    .lico_verify_worker
                    .request(self.workspace_dir.clone(), effective);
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
