// SPDX-License-Identifier: Apache-2.0
//! (TP10) The notification history in the shell: the `HistoryModel` global (ui/components/history.slint) the shade's
//! History sheet draws, and its taps (a row: (app key, card id, when it went); Clear all).

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use neoui_proto::history::History;
use slint::ComponentHandle;

use crate::{HistoryModel, HistoryRow, Renderer, Shell};

/// What the sheet's taps left for the shell.
#[derive(Default)]
pub(crate) struct Wire {
    /// The rows shown, by entry: (app key, card id, gone at).
    rows: Rc<RefCell<Vec<(String, u32, u64)>>>,
    opened: Rc<RefCell<Vec<(String, u32, u64)>>>,
    cleared: Rc<Cell<bool>>,
}

pub(crate) fn wire(ui: &Shell) -> Wire {
    let w = Wire::default();
    let g = ui.global::<HistoryModel>();
    let (rows, sink) = (w.rows.clone(), w.opened.clone());
    g.on_opened(move |i| {
        if let Some(e) = usize::try_from(i)
            .ok()
            .and_then(|i| rows.borrow().get(i).cloned())
        {
            sink.borrow_mut().push(e);
        }
    });
    let sink = w.cleared.clone();
    g.on_cleared(move || sink.set(true));
    w
}

impl Renderer {
    /// The history the sheet lists; `now_ms` (unix), the zone's `offset_s` and `h24` write the times and split Today
    /// from Earlier. Call again when it changes and as the minutes pass.
    pub fn set_history(&mut self, h: &History, now_ms: u64, offset_s: i32, h24: bool) {
        let rows = h.rows(self.lang, now_ms, offset_s, h24);
        let model: Vec<HistoryRow> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| HistoryRow {
                title: r.title.as_str().into(),
                subtitle: r.subtitle.as_str().into(),
                time: r.time.as_str().into(),
                head: i == 0 || rows[i - 1].today != r.today,
                today: r.today,
            })
            .collect();
        *self.history.rows.borrow_mut() = h
            .entries
            .iter()
            .map(|e| (e.app.clone(), e.card.id, e.gone_at))
            .collect();
        self.ui
            .global::<HistoryModel>()
            .set_rows(slint::ModelRc::from(Rc::new(slint::VecModel::from(model))));
    }

    /// Opens the shade on its History sheet (Settings' `ACTION_OPEN_HISTORY`).
    pub fn open_history(&mut self) {
        self.ui.set_shade_open(true);
        self.ui.global::<HistoryModel>().set_open(true);
    }

    /// The History sheet is up.
    #[must_use]
    pub fn history_open(&self) -> bool {
        self.ui.get_shade_open() && self.ui.global::<HistoryModel>().get_open()
    }

    /// The rows tapped since the last call: (app key, card id, when it went).
    pub fn take_history_opened(&mut self) -> Vec<(String, u32, u64)> {
        core::mem::take(&mut *self.history.opened.borrow_mut())
    }

    /// The sheet's Clear all was tapped since the last call.
    pub fn take_history_cleared(&mut self) -> bool {
        self.history.cleared.take()
    }
}
