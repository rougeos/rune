//! Passive `El::on_pressing_change` observer lifecycle and scroll-driven press cancellation.

use super::*;

impl RuntimeCore {
    /// Draws node `i` pressed until its `El::press_hold` has passed since `from`, however soon
    /// its press ends. False when it asks for none, or that time is over.
    #[doc(hidden)] pub fn linger_press(&mut self, i: usize, from: f64) -> bool {
        let Some(seconds) = self.tree.node(i).press_hold() else { return false };
        let until = from + f64::from(seconds);
        if until <= self.now_clock() || !self.allowed(i) || self.node_disabled(i) {
            return false;
        }
        let node = self.tree.node(i).id;
        match self.pointer.press_lingers.iter_mut().find(|l| l.node == node) {
            Some(linger) => linger.until = until,
            None => self.pointer.press_lingers.push(capture::PressLinger { node, until, observer: None }),
        }
        self.pointer.hover_dirty = true;
        true
    }

    /// A press made by a key, over as soon as it is made.
    #[doc(hidden)] pub fn linger_key_press(&mut self, i: usize) {
        if self.linger_press(i, self.now_clock()) {
            self.begin_key_pressing(i);
            self.end_key_pressing();
        }
    }

    /// Puts to rest the elements whose time is over, telling their observers.
    #[doc(hidden)] pub fn fire_press_lingers(&mut self) {
        let clock = self.clock;
        while let Some(k) = self.pointer.press_lingers.iter().position(|l| l.until <= clock) {
            let linger = self.pointer.press_lingers.remove(k);
            if let Some((path, id)) = linger.observer {
                self.queue_pressing_end(path, id);
            }
            self.pointer.hover_dirty = true;
        }
    }

    fn queue_pressing_end(&mut self, path: types::NodePath, id: u64) {
        self.pointer.note_pressing_queued(id);
        self.frame.queue.push_press(Action::PressingChange(path, false, id), None);
    }

    fn press_linger_at(&mut self, path: &str) -> Option<&mut capture::PressLinger> {
        let node = self.tree.node(self.node_index(path)?).id;
        self.pointer.press_lingers.iter_mut().find(|l| l.node == node)
    }

    /// Before a new press on `path`: the `false` an earlier one still waits with goes first.
    fn flush_press_linger(&mut self, path: &str) {
        if let Some((path, id)) = self.press_linger_at(path).and_then(|l| l.observer.take()) {
            self.queue_pressing_end(path, id);
        }
    }

    /// Whether observer `id`'s `false` now waits for its element to stop looking pressed.
    fn defer_pressing_end(&mut self, path: &types::NodePath, id: u64) -> bool {
        match self.press_linger_at(path.as_str()) {
            Some(linger) if linger.observer.is_none() => {
                linger.observer = Some((path.clone(), id));
                true
            }
            _ => false,
        }
    }

    /// The same for the observer of a Space that presses on its release, which holds no id.
    #[doc(hidden)] pub fn defer_space_end(&mut self, i: usize, handler: crate::el::WindowFocusFn) {
        let path = self.tree.node(i).path.clone();
        let id = self.pointer.next_pressing_id();
        if self.defer_pressing_end(&path, id) {
            self.pointer.push_pressing_gone(capture::PressingGone { id, path, handler, delivered: true });
        }
    }

    #[inline]
    fn share_pressing_path(&self, path: &str) -> types::NodePath {
        self.tree
            .path_ids
            .get_key_value(path)
            .map_or_else(|| types::NodePath::from(path), |(k, _)| k.clone())
    }

    /// Starts passive `El::on_pressing_change` observation for the newly held press, ending any
    /// previously observed press first (for example on ancestor drag claim) and either adopting or
    /// disarming any overlapping Space-release hold.
    #[doc(hidden)] pub fn begin_pressing_observer(&mut self) {
        self.end_pressing_observer(false);
        let target = self
            .pointer
            .press
            .held()
            .filter(|h| h.hit != capture::Hit::Cancelled)
            .and_then(|h| {
                let i = self.node_index(&h.path)?;
                if !self.allowed(i) || self.node_disabled(i) {
                    return None;
                }
                let hd = self.tree.node(i).handlers.get()?;
                let handler = hd.on_pressing_change.clone()?;
                Some((
                    self.tree.node(i).id,
                    h.link,
                    self.tree.node(i).path.clone(),
                    h.activation,
                    handler,
                    self.tree.node(i).pressing_tracks_bounds(),
                ))
            });
        let Some((node_id, link, node_path, activation, handler, tracks_bounds)) = target else {
            let _ = self.disarm_space_for_pointer(None);
            return;
        };
        let adopted = self.disarm_space_for_pointer(Some((node_id, link)));
        self.flush_press_linger(node_path.as_str());
        let id = self.pointer.next_pressing_id();
        self.pointer.pressing_observer = Some(Box::new(capture::PressingObserver {
            id,
            path: node_path.clone(),
            handler,
            activation,
            delivered: adopted,
        }));
        if tracks_bounds {
            self.pointer.set_pressing_bounds(id, true);
        }
        if !adopted {
            self.pointer.note_pressing_queued(id);
            self.frame
                .queue
                .push_press(Action::PressingChange(node_path, true, id), activation);
        }
    }

    /// Ends any active `El::on_pressing_change` observation, queuing a single `false` transition.
    fn end_pressing_observer(&mut self, observed: bool) {
        let Some(old) = self.pointer.pressing_observer.take() else { return };
        let capture::PressingObserver { id, path, handler, activation, delivered } = *old;
        self.pointer.clear_pressing_bounds(id);
        self.pointer.push_pressing_gone(capture::PressingGone {
            id,
            path: path.clone(),
            handler,
            delivered,
        });
        if self.defer_pressing_end(&path, id) {
            return;
        }
        let queued = self.frame.queue.len();
        let activation = (!observed).then_some(activation).flatten();
        self.pointer.note_pressing_queued(id);
        self.frame.queue.push_press(Action::PressingChange(path, false, id), activation);
        if observed {
            self.frame.queue.observe_since(queued);
        }
    }

    /// Emits paired `Action::PressingChange` transitions when a held press whose element opted
    /// into [`crate::El::pressing_tracks_bounds`] crosses in or out of its bounds.
    #[doc(hidden)] pub fn sync_pressing_observer_bounds(&mut self, inside: bool) {
        let Some((id, path)) = self.pointer.update_pressing_bounds(inside) else { return };
        self.pointer.note_pressing_queued(id);
        self.frame.queue.push_press(Action::PressingChange(path, inside, id), None);
    }

    /// Space held on focused control `i`: its `El::on_pressing_change` sees `true` now and `false`
    /// when the key comes up (`end_key_pressing`), as for a pointer press, so a control shows a
    /// press from the keyboard as it shows one from the pointer (a switch's thumb, a checkbox's
    /// box). Activation is unchanged: Space still presses on key down.
    #[doc(hidden)] pub fn begin_key_pressing(&mut self, i: usize) {
        self.end_key_pressing();
        if !self.allowed(i) || self.node_disabled(i) {
            return;
        }
        let Some(handler) = self.tree.node(i).handlers.get().and_then(|h| h.on_pressing_change.clone()) else {
            return;
        };
        let path = self.tree.node(i).path.clone();
        self.flush_press_linger(path.as_str());
        let id = self.pointer.next_pressing_id();
        self.pointer.key_pressing = Some(Box::new(capture::PressingObserver {
            id,
            path: path.clone(),
            handler,
            activation: None,
            delivered: false,
        }));
        self.pointer.note_pressing_queued(id);
        self.frame.queue.push_press(Action::PressingChange(path, true, id), None);
    }

    /// Ends the press Space holds (its key came up, or the window lost the keyboard), queuing
    /// its single `false` transition.
    #[doc(hidden)] pub fn end_key_pressing(&mut self) {
        let Some(old) = self.pointer.key_pressing.take() else { return };
        let capture::PressingObserver { id, path, handler, delivered, .. } = *old;
        self.pointer.push_pressing_gone(capture::PressingGone { id, path: path.clone(), handler, delivered });
        if !self.defer_pressing_end(&path, id) {
            self.queue_pressing_end(path, id);
        }
    }

    /// Follows a held press whose path shifted across an unkeyed ancestor's sibling change,
    /// rebinding any pending `Action::PressingChange` queued for that press as well.
    #[doc(hidden)] pub fn rebind_press_path(&mut self, next: &str) {
        if let Some(id) = self.pointer.rebind_press_path(next) {
            let shared = self.share_pressing_path(next);
            if let Some(obs) = self.pointer.pressing_observer.as_deref_mut()
                && obs.id == id
            {
                obs.path = shared.clone();
            }
            self.frame.queue.rebind_pressing_change(id, &shared);
        }
    }

    /// Delivers `false` to any already-notified `El::on_pressing_change` observer while the leaving
    /// playground stage's state is still alive, and discards any un-notified observer so queued
    /// `PressingChange` actions from the leaving stage cannot fire on the next stage.
    #[cfg(any(feature = "devtools", all(debug_assertions, feature = "json"), any(test, feature = "test-helpers")))]
    #[doc(hidden)] pub fn finish_pressing_for_stage(&mut self, app: &mut dyn AppDriver) {
        let mut calls: Vec<(crate::el::WindowFocusFn, bool)> = Vec::new();
        let gone_list = self.pointer.take_all_pressing_gone();
        for gone in gone_list {
            if gone.delivered {
                let local = self.path_local_only(&gone.path);
                let f = self.node(&gone.path)
                    .and_then(|n| n.handlers.on_pressing_change.clone())
                    .unwrap_or(gone.handler);
                calls.push((f, local));
            }
        }
        if let Some(obs) = self.pointer.pressing_observer.take() {
            self.pointer.clear_pressing_bounds(obs.id);
            if obs.delivered {
                let local = self.path_local_only(&obs.path);
            let f = self.node(&obs.path)
                .and_then(|n| n.handlers.on_pressing_change.clone())
                .unwrap_or(obs.handler);
                calls.push((f, local));
            }
        }
        if calls.is_empty() {
            return;
        }
        let mut out = Tx::default();
        let mut dirty = false;
        let mut shared_dirty = false;
        for (f, node_local) in calls {
            let mut one = self.transaction(app);
            f(app.states(), false, &mut one);
            if node_local { one.local_only = true; }
            if std::mem::take(&mut one.live_only) {
                one.strip_live_only_motion();
            } else {
                dirty = true;
                if !one.local_only { shared_dirty = true; }
            }
            action::merge(&mut out, one);
        }
        if dirty { self.commit.dirty = true; self.commit.note_state_mutated(); }
        if shared_dirty { app.notify_state_changed(); }
        self.latch_requests(app, &mut out);
        self.schedule_tx_wakes(&mut out);
        action::merge(&mut self.frame.pending, out);
    }

    /// Clears transient pointer state when leaving a stage or recovering from a panic, queuing
    /// `false` for any `El::on_pressing_change` observer that already delivered `true`.
    #[doc(hidden)] pub fn clear_pointer_for_stage(&mut self) {
        for linger in std::mem::take(&mut self.pointer.press_lingers) {
            if let Some((path, id)) = linger.observer {
                self.queue_pressing_end(path, id);
            }
        }
        let mut pending_false: Vec<capture::PressingGone> = self.pointer
            .take_all_pressing_gone()
            .into_iter()
            .filter(|g| g.delivered)
            .collect();
        if let Some(obs) = self.pointer.pressing_observer.take() && obs.delivered {
            let capture::PressingObserver { id, path, handler, delivered, activation: _ } = *obs;
            let gone = capture::PressingGone { id, path: path.clone(), handler, delivered };
            let queued = self.frame.queue.len();
            self.frame.queue.push_press(Action::PressingChange(path, false, id), None);
            self.frame.queue.observe_since(queued);
            pending_false.push(gone);
        }
        self.pointer.clear_for_stage();
        for gone in pending_false {
            let gid = gone.id;
            self.pointer.push_pressing_gone(gone);
            let count = self
                .frame
                .queue
                .iter()
                .filter(|a| matches!(a, Action::PressingChange(_, _, qid) if *qid == gid))
                .count();
            for _ in 0..count {
                self.pointer.note_pressing_queued(gid);
            }
        }
    }

    /// Verifies that any active `El::on_pressing_change` observer still owns a live, enabled,
    /// non-cancelled press; refreshes its fallback closure or queues its single `false` transition.
    #[doc(hidden)] pub fn sync_pressing_observer(&mut self, observed: bool) {
        let Some(obs_path) = self.pointer.pressing_observer.as_deref().map(|o| o.path.as_str()) else {
            return;
        };
        let still_owns = self.pointer.press.held().is_some_and(|h| {
            h.hit != capture::Hit::Cancelled && h.path == obs_path
        });
        if still_owns
            && let Some(i) = self.node_index(obs_path)
            && self.allowed(i)
            && !self.node_disabled(i)
        {
            if let Some(fresh) = self.tree.node(i).handlers.get().and_then(|h| h.on_pressing_change.clone())
                && let Some(obs) = self.pointer.pressing_observer.as_deref_mut()
            {
                obs.handler = fresh;
            }
            return;
        }
        self.end_pressing_observer(observed);
    }

    /// Cancels any non-drag held press inside scrolling viewport `id` and notifies its
    /// `El::on_pressing_change` observer if ownership ended. Touch presses snap back to rest
    /// immediately so even a same-frame pan-and-lift never plays a release spring while scrolling.
    #[doc(hidden)] pub fn scroll_cancels_press(&mut self, id: rune_motion::NodeId) {
        if let Some(node_id) = self.pointer.scroll_cancels_press(&self.tree, id) {
            self.snap_touch_press_tracks_to_rest(node_id);
        }
        self.sync_pressing_observer(false);
    }
}
