//! Host-side outer channel sidebar collapse for Discord Phoenix.
//!
//! Discord stores the total sidebar column width (server rail + channel list +
//! border) in `SidebarResize` and reads it through `width(workspace, app) ->
//! f32`. Its callers are `Workspace::render`, `column` (`width - rail() -
//! border`), `publish`, and `end_drag` (which saves the width to settings when
//! a drag finishes).
//!
//! Two inline hooks (`end_drag` first, then `width`) handle every caller on
//! both macOS and Windows (ARM64 and x86_64) with zero byte patches and zero
//! thunks:
//! - `end_drag_detour` sets a thread-local saving flag while `end_drag` runs so
//!   saving always reads the real width,
//! - `width_detour` returns `rail() + border` while collapsed and not saving,
//!   shrinking the column to zero width for `Workspace::render`, `column`, and
//!   `publish`.
//!
//! Hooks attach lazily on the first flush after an enabled plugin calls
//! `set_sidebar_collapsed`, never at Discord boot. Once attached, a hook is
//! leaked for the lifetime of the process (never dropped or rolled back) so no
//! live thread can ever return into a freed trampoline.

#[cfg(any(target_os = "macos", target_os = "windows", test))]
use std::cell::Cell;
use std::sync::atomic::{
   AtomicBool,
   Ordering,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::sync::{
   Mutex,
   PoisonError,
};

#[cfg(any(target_os = "macos", target_os = "windows", test))]
use phencord_common::health::HookState;
#[cfg(any(target_os = "macos", target_os = "windows", test))]
use phencord_hook::HookError;
use phencord_sigscan::SidebarCollapseSigs;

#[cfg(any(target_os = "macos", target_os = "windows", test))]
thread_local! {
   /// Nesting depth of active `end_drag` calls on the current thread.
   static SAVING_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// RAII guard marking the current thread as inside `end_drag` so
/// `width_detour` returns the real stored width instead of the collapsed one.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) struct SavingGuard;

#[cfg(any(target_os = "macos", target_os = "windows", test))]
impl SavingGuard {
   pub(crate) fn enter() -> Self {
      SAVING_DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
      Self
   }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
impl Drop for SavingGuard {
   fn drop(&mut self) {
      SAVING_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
   }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn is_saving() -> bool {
   SAVING_DEPTH.with(|depth| depth.get() > 0)
}

/// Pure width selection used by `width_detour`.
///
/// While `collapsed` and not inside `end_drag` (`saving`), returns
/// `rail_width + border` so `column` (`width - rail - border`) evaluates to
/// `0.0` and `Workspace::render` / `publish` shrink the outer column to the
/// server rail plus its border. Inside `end_drag`, always returns `real_width`
/// so dragging or toggling mid-drag never persists the collapsed width.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn effective_width(
   collapsed: bool,
   saving: bool,
   real_width: f32,
   rail_width: f32,
   border: f32,
) -> f32 {
   if collapsed && !saving {
      rail_width + border
   } else {
      real_width
   }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AttachStatus {
   /// Scanner did not find the sidebar width functions or `init` was not
   /// called.
   Unconfigured,
   /// Scanner results are ready; no enabled plugin has asked for hooks yet.
   Idle,
   /// An enabled plugin asked for hooks; waiting for `flush_pending` (or
   /// retrying after `HookError::Busy`).
   Pending,
   /// Both `end_drag` and `width` hooks are attached and active.
   Active,
   /// A non-`Busy` attach error occurred; stays permanently unavailable.
   Failed,
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HookSlot {
   EndDrag,
   Width,
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlushResult {
   pub(crate) need_redraw:   bool,
   pub(crate) still_pending: bool,
   pub(crate) health:        Option<(HookState, String)>,
}

/// Pure state machine driving lazy hook installation, multi-plugin holders,
/// `HookError::Busy` retries, and permanent failure fallback.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[derive(Debug)]
pub(crate) struct Controller {
   base_live:         usize,
   sigs:              Option<SidebarCollapseSigs>,
   status:            AttachStatus,
   end_drag_attached: bool,
   width_attached:    bool,
   holders:           Vec<String>,
   collapsed:         bool,
   redraw_needed:     bool,
   attach_pending:    bool,
   logged_busy:       bool,
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
impl Controller {
   pub(crate) const fn new() -> Self {
      Self {
         base_live:         0,
         sigs:              None,
         status:            AttachStatus::Unconfigured,
         end_drag_attached: false,
         width_attached:    false,
         holders:           Vec::new(),
         collapsed:         false,
         redraw_needed:     false,
         attach_pending:    false,
         logged_busy:       false,
      }
   }

   #[cfg(test)]
   pub(crate) fn status(&self) -> AttachStatus {
      self.status
   }

   pub(crate) fn collapsed(&self) -> bool {
      self.collapsed
   }

   #[cfg(test)]
   pub(crate) fn end_drag_attached(&self) -> bool {
      self.end_drag_attached
   }

   #[cfg(test)]
   pub(crate) fn width_attached(&self) -> bool {
      self.width_attached
   }

   /// Stores the scanner result and live image base without attaching any
   /// hooks.
   pub(crate) fn init(&mut self, base_live: usize, sigs: SidebarCollapseSigs) {
      if base_live == 0
         || sigs.width_rva == 0
         || sigs.end_drag_rva == 0
         || sigs.rail_rva == 0
         || !sigs.border.is_finite()
         || sigs.border <= 0.0
      {
         return;
      }
      self.base_live = base_live;
      self.sigs = Some(sigs);
      if self.status == AttachStatus::Unconfigured {
         self.status = AttachStatus::Idle;
      }
   }

   /// Updates desired collapse state for an enabled `plugin_id` and requests
   /// lazy hook attachment on first use. Returns `(accepted, mark_dirty)`.
   pub(crate) fn set_collapsed(&mut self, plugin_id: &str, collapsed: bool) -> (bool, bool) {
      if matches!(
         self.status,
         AttachStatus::Unconfigured | AttachStatus::Failed
      ) {
         return (false, false);
      }
      if collapsed {
         if !self.holders.iter().any(|id| id == plugin_id) {
            self.holders.push(plugin_id.to_owned());
         }
      } else {
         self.holders.retain(|id| id != plugin_id);
      }
      let next = !self.holders.is_empty();
      if next != self.collapsed {
         self.collapsed = next;
         self.redraw_needed = true;
      }
      if self.status == AttachStatus::Idle {
         self.status = AttachStatus::Pending;
         self.attach_pending = true;
      }
      let mark_dirty = self.attach_pending || self.redraw_needed;
      (true, mark_dirty)
   }

   /// Releases any collapse held by `plugin_id` on disable/revoke without
   /// triggering lazy hook attachment. Returns `true` when a redraw is needed.
   pub(crate) fn clear_plugin(&mut self, plugin_id: &str) -> bool {
      let before = self.holders.len();
      self.holders.retain(|id| id != plugin_id);
      if self.holders.len() == before {
         return false;
      }
      let next = !self.holders.is_empty();
      if next != self.collapsed {
         self.collapsed = next;
         self.redraw_needed = true;
         return true;
      }
      false
   }

   /// Attaches pending hooks (`end_drag` first, then `width`) outside `BRIDGE`
   /// and consumes any pending redraw flag.
   pub(crate) fn flush_with<F>(&mut self, mut attach: F) -> FlushResult
   where
      F: FnMut(HookSlot, usize, usize, f32) -> Result<(), HookError>,
   {
      let mut need_redraw = std::mem::take(&mut self.redraw_needed);
      let mut health = None;

      if self.attach_pending && self.status == AttachStatus::Pending {
         let Some(sigs) = self.sigs.clone() else {
            return self.fail_permanently("sidebar_collapse: missing scanner results", need_redraw);
         };
         let end_drag_addr = self.base_live.wrapping_add(sigs.end_drag_rva as usize);
         let width_addr = self.base_live.wrapping_add(sigs.width_rva as usize);
         let rail_addr = self.base_live.wrapping_add(sigs.rail_rva as usize);
         let border = sigs.border;

         if !self.end_drag_attached {
            match attach(HookSlot::EndDrag, end_drag_addr, rail_addr, border) {
               Ok(()) => self.end_drag_attached = true,
               Err(err @ HookError::Busy { .. }) => {
                  if !self.logged_busy {
                     self.logged_busy = true;
                     log::warn!("sidebar_collapse: end_drag hook busy, will retry: {err}");
                  }
                  return FlushResult {
                     need_redraw,
                     still_pending: true,
                     health: None,
                  };
               },
               Err(err) => {
                  let msg = format!("end_drag hook failed: {err}");
                  return self.fail_permanently(&msg, need_redraw);
               },
            }
         }

         if !self.width_attached {
            match attach(HookSlot::Width, width_addr, rail_addr, border) {
               Ok(()) => self.width_attached = true,
               Err(err @ HookError::Busy { .. }) => {
                  if !self.logged_busy {
                     self.logged_busy = true;
                     log::warn!("sidebar_collapse: width hook busy, will retry: {err}");
                  }
                  return FlushResult {
                     need_redraw,
                     still_pending: true,
                     health: None,
                  };
               },
               Err(err) => {
                  // `end_drag` stays attached as a harmless pass-through until
                  // Discord exits: never drop an `InlineHook` or clear a live
                  // trampoline slot while sibling threads may run inside it.
                  let msg = format!("width hook failed: {err}");
                  return self.fail_permanently(&msg, need_redraw);
               },
            }
         }

         self.status = AttachStatus::Active;
         self.attach_pending = false;
         self.logged_busy = false;
         log::info!("sidebar_collapse: hooks active");
         health = Some((HookState::Active, "hooks active".to_owned()));
         if self.collapsed {
            need_redraw = true;
         }
      }

      FlushResult {
         need_redraw,
         still_pending: self.attach_pending || self.redraw_needed,
         health,
      }
   }

   fn fail_permanently(&mut self, msg: &str, need_redraw: bool) -> FlushResult {
      log::warn!("sidebar_collapse: {msg}");
      self.status = AttachStatus::Failed;
      self.attach_pending = false;
      let was_collapsed = self.collapsed;
      self.holders.clear();
      self.collapsed = false;
      FlushResult {
         need_redraw:   need_redraw || was_collapsed,
         still_pending: false,
         health:        Some((HookState::Failed, msg.to_owned())),
      }
   }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
static COLLAPSED: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicBool = AtomicBool::new(false);

#[cfg(any(target_os = "macos", target_os = "windows"))]
static STATE: Mutex<Controller> = Mutex::new(Controller::new());

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod hooks {
   use std::{
      ffi::c_void,
      sync::atomic::{
         AtomicU32,
         AtomicUsize,
         Ordering,
      },
   };

   use phencord_hook::{
      HookError,
      InlineHook,
   };

   use super::{
      COLLAPSED,
      HookSlot,
      SavingGuard,
      effective_width,
      is_saving,
   };

   static END_DRAG_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static WIDTH_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static RAIL_FN: AtomicUsize = AtomicUsize::new(0);
   static BORDER_BITS: AtomicU32 = AtomicU32::new(0);

   type EndDragFn = unsafe extern "C" fn(*mut c_void, *mut c_void);
   type WidthFn = unsafe extern "C" fn(*const c_void, *const c_void) -> f32;
   type RailFn = unsafe extern "C" fn() -> f32;

   unsafe extern "C" fn end_drag_detour(workspace: *mut c_void, cx: *mut c_void) {
      let _guard = SavingGuard::enter();
      let trampoline = END_DRAG_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline != 0 {
         // SAFETY: `END_DRAG_TRAMPOLINE` is published by
         // `InlineHook::attach_into` before the prologue is patched and
         // points to Discord's original `end_drag` function with matching ABI.
         unsafe { std::mem::transmute::<usize, EndDragFn>(trampoline)(workspace, cx) };
      }
   }

   unsafe extern "C" fn width_detour(workspace: *const c_void, app: *const c_void) -> f32 {
      let collapsed = COLLAPSED.load(Ordering::Acquire);
      let saving = is_saving();
      if collapsed && !saving {
         let rail = RAIL_FN.load(Ordering::Acquire);
         if rail != 0 {
            // SAFETY: `RAIL_FN` is published before `width` is hooked and
            // points to Discord's validated `rail() -> f32` getter.
            let rail_width = unsafe { std::mem::transmute::<usize, RailFn>(rail)() };
            let border = f32::from_bits(BORDER_BITS.load(Ordering::Acquire));
            return effective_width(true, false, 0.0, rail_width, border);
         }
      }
      let trampoline = WIDTH_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline == 0 {
         return 0.0;
      }
      // SAFETY: `WIDTH_TRAMPOLINE` is published by `InlineHook::attach_into`
      // before the prologue is patched and points to Discord's original
      // `SidebarResize::width` function with matching ABI.
      let real_width = unsafe { std::mem::transmute::<usize, WidthFn>(trampoline)(workspace, app) };
      effective_width(false, saving, real_width, 0.0, 0.0)
   }

   pub(super) fn attach_live(
      slot: HookSlot,
      addr: usize,
      rail_addr: usize,
      border: f32,
   ) -> Result<(), HookError> {
      match slot {
         HookSlot::EndDrag => {
            // SAFETY: `addr` is the scanner-verified `end_drag` entry in the
            // live Discord image and `end_drag_detour` matches its ABI.
            let hook = unsafe {
               InlineHook::attach_into(
                  addr,
                  end_drag_detour as *const () as usize,
                  &END_DRAG_TRAMPOLINE,
               )?
            };
            let _ = hook.leak();
            Ok(())
         },
         HookSlot::Width => {
            RAIL_FN.store(rail_addr, Ordering::Release);
            BORDER_BITS.store(border.to_bits(), Ordering::Release);
            // SAFETY: `addr` is the scanner-verified `SidebarResize::width`
            // entry in the live Discord image, `width_detour` matches its ABI,
            // and `RAIL_FN` / `BORDER_BITS` were published above.
            let hook = unsafe {
               InlineHook::attach_into(addr, width_detour as *const () as usize, &WIDTH_TRAMPOLINE)?
            };
            let _ = hook.leak();
            Ok(())
         },
      }
   }
}

/// Stores the verified scanner result and image base for lazy hook attach.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn init(base_live: usize, sigs: &SidebarCollapseSigs) {
   let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
   state.init(base_live, sigs.clone());
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn init(_base_live: usize, _sigs: &SidebarCollapseSigs) {}

/// Holds or releases the outer sidebar collapse for an enabled `plugin_id`.
/// Records only desired state under `BRIDGE`; hook attachment runs in
/// [`flush_pending`] after `BRIDGE` drops.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn set_collapsed(plugin_id: &str, collapsed: bool) -> bool {
   let (accepted, mark_dirty) = {
      let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
      let res = state.set_collapsed(plugin_id, collapsed);
      COLLAPSED.store(state.collapsed(), Ordering::Release);
      if res.1 {
         PENDING.store(true, Ordering::Release);
      }
      res
   };
   if mark_dirty {
      crate::wasm_v2_io::mark_sidebar_collapse_dirty();
   }
   accepted
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn set_collapsed(_plugin_id: &str, _collapsed: bool) -> bool {
   false
}

/// Applies pending hook attachment outside `BRIDGE`. Returns `true` when the
/// layout changed and the UI should refresh.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn flush_pending() -> bool {
   if !PENDING.load(Ordering::Acquire) {
      return false;
   }
   let res = {
      let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
      if !PENDING.swap(false, Ordering::AcqRel) {
         return false;
      }
      let res = state.flush_with(hooks::attach_live);
      COLLAPSED.store(state.collapsed(), Ordering::Release);
      if res.still_pending {
         PENDING.store(true, Ordering::Release);
      }
      res
   };
   if let Some((hs, detail)) = res.health {
      phencord_common::health::set_subsystem("sidebar_collapse", hs, detail);
   }
   res.need_redraw
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn flush_pending() -> bool {
   false
}

/// Whether pending work (such as a `HookError::Busy` retry) awaits another
/// flush.
pub(crate) fn has_pending() -> bool {
   PENDING.load(Ordering::Acquire)
}

/// Releases any sidebar collapse held by `plugin_id` on disable or revoke
/// without attaching hooks if none were requested.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn clear_plugin(plugin_id: &str) {
   let mark_dirty = {
      let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
      let dirty = state.clear_plugin(plugin_id);
      COLLAPSED.store(state.collapsed(), Ordering::Release);
      if dirty {
         PENDING.store(true, Ordering::Release);
      }
      dirty
   };
   if mark_dirty {
      crate::wasm_v2_io::mark_sidebar_collapse_dirty();
   }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn clear_plugin(_plugin_id: &str) {}

#[cfg(test)]
#[path = "sidebar_collapse_tests.rs"]
mod tests;
