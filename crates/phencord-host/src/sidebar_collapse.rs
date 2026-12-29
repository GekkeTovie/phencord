//! Host-side outer channel sidebar collapse for Discord Phoenix.
//!
//! The workspace sidebar column is a `SidebarResize` pane rather than a GPUI
//! element with an id, so a WASM UI tap cannot hide it. This module lets a
//! plugin ask the host to collapse that column to the server rail. It keeps
//! the stored width intact and only reports the collapsed width to the layout
//! paths (column, publish, and the inlined publish call in
//! `Workspace::render`).
//!
//! Hook sites come from `phencord-sigscan`, which locates every address in the
//! live binary and fails when a signature is missing. Hooks attach lazily the
//! first time a plugin asks for a collapse, so disabled plugins attach nothing
//! at boot. The gate patch runs after the WASM bridge lock is released and is
//! retried while the target is busy.
//!
//! The layout offsets target Discord Phoenix on Windows x86_64. Other
//! platforms compile a safe stub so the host and plugin fallback keep
//! working there.

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
#[cfg_attr(test, allow(dead_code))]
mod imp {
   use std::{
      cell::Cell,
      ffi::c_void,
      sync::{
         Mutex,
         OnceLock,
         PoisonError,
         atomic::{
            AtomicBool,
            AtomicUsize,
            Ordering,
         },
      },
   };

   use phencord_common::health::{
      self,
      HookState,
   };
   use phencord_hook::{
      HookError,
      InlineHook,
      memory::TrampolinePage,
   };
   use phencord_sigscan::SidebarCollapseSigs;

   const RAIL_BORDER: f32 = 1.0;

   static BASE_LIVE: AtomicUsize = AtomicUsize::new(0);
   static SIGS: OnceLock<SidebarCollapseSigs> = OnceLock::new();
   static COLLAPSED: AtomicBool = AtomicBool::new(false);
   static PENDING: AtomicBool = AtomicBool::new(false);
   static FAILED: AtomicBool = AtomicBool::new(false);
   static HOLDERS: Mutex<Vec<String>> = Mutex::new(Vec::new());
   static INSTALL: Mutex<InstallState> = Mutex::new(InstallState {
      width_hook:   None,
      column_hook:  None,
      publish_hook: None,
      render_thunk: None,
      call_patched: false,
      gate:         0,
      applied:      0,
      failed:       None,
   });
   static WIDTH_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static COLUMN_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static PUBLISH_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static RAIL_FN: AtomicUsize = AtomicUsize::new(0);

   /// Hooks and patch state kept alive for the rest of the process. A lazy
   /// install can fail halfway on a live thread; hooks already attached stay
   /// here and their trampolines are never zeroed or freed while they are
   /// reachable, and a retry continues from the next step.
   struct InstallState {
      width_hook:   Option<InlineHook>,
      column_hook:  Option<InlineHook>,
      publish_hook: Option<InlineHook>,
      render_thunk: Option<TrampolinePage>,
      call_patched: bool,
      gate:         usize,
      applied:      u8,
      failed:       Option<String>,
   }

   enum InstallFailure {
      Busy(String),
      Permanent(String),
   }

   #[derive(Clone, Copy, Debug, PartialEq, Eq)]
   enum Layout {
      Column,
      Publish,
   }

   thread_local! {
      static LAYOUT: Cell<Option<Layout>> = const { Cell::new(None) };
   }

   struct LayoutGuard(Option<Layout>);

   impl LayoutGuard {
      fn enter(layout: Layout) -> Self {
         let previous = LAYOUT.with(|slot| slot.replace(Some(layout)));
         Self(previous)
      }
   }

   impl Drop for LayoutGuard {
      fn drop(&mut self) {
         let previous = self.0;
         LAYOUT.with(|slot| slot.set(previous));
      }
   }

   fn layout_active() -> bool {
      LAYOUT.with(Cell::get).is_some()
   }

   fn is_collapsed() -> bool {
      COLLAPSED.load(Ordering::Acquire)
   }

   fn is_configured() -> bool {
      BASE_LIVE.load(Ordering::Acquire) != 0
         && SIGS.get().is_some()
         && !FAILED.load(Ordering::Acquire)
   }

   type WidthFn = unsafe extern "C" fn(*const c_void, *const c_void) -> f32;
   type PublishFn = unsafe extern "C" fn(*const c_void, *const c_void, *const c_void);
   type RailFn = unsafe extern "C" fn() -> f32;

   unsafe extern "C" fn width_detour(ctx: *const c_void, cx: *const c_void) -> f32 {
      if layout_active() && is_collapsed() {
         let rail = RAIL_FN.load(Ordering::Acquire);
         if rail != 0 {
            // SAFETY: `RAIL_FN` is published once during `install` and points
            // to Discord's validated rail-width function with this signature.
            let rail_width = unsafe { std::mem::transmute::<usize, RailFn>(rail)() };
            return rail_width + RAIL_BORDER;
         }
      }
      let trampoline = WIDTH_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline == 0 {
         return 0.0;
      }
      // SAFETY: `WIDTH_TRAMPOLINE` is published by `InlineHook::attach_into`
      // before the hook is active and points to the original function.
      unsafe { std::mem::transmute::<usize, WidthFn>(trampoline)(ctx, cx) }
   }

   unsafe extern "C" fn column_detour(ctx: *const c_void, cx: *const c_void) -> f32 {
      let _guard = LayoutGuard::enter(Layout::Column);
      let trampoline = COLUMN_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline == 0 {
         return 0.0;
      }
      // SAFETY: `COLUMN_TRAMPOLINE` is published by `InlineHook::attach_into`
      // before the hook is active and points to the original function.
      unsafe { std::mem::transmute::<usize, WidthFn>(trampoline)(ctx, cx) }
   }

   unsafe extern "C" fn publish_detour(ctx: *const c_void, a: *const c_void, b: *const c_void) {
      let _guard = LayoutGuard::enter(Layout::Publish);
      let trampoline = PUBLISH_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline != 0 {
         // SAFETY: `PUBLISH_TRAMPOLINE` is published by
         // `InlineHook::attach_into` before the hook is active and points to
         // the original function.
         unsafe { std::mem::transmute::<usize, PublishFn>(trampoline)(ctx, a, b) };
      }
   }

   /// Replacement for the inlined `SidebarResize::width` call in
   /// `Workspace::render` that publishes the sidebar geometry.
   unsafe extern "C" fn publish_width_detour(ctx: *const c_void, cx: *const c_void) -> f32 {
      let _guard = LayoutGuard::enter(Layout::Publish);
      // SAFETY: called with the same two pointer arguments as the original
      // `SidebarResize::width`; the layout guard only sets thread-local state.
      unsafe { width_detour(ctx, cx) }
   }

   /// Stores the verified scanner result and image base for the lazy install.
   pub(crate) fn init(base_live: usize, sigs: &SidebarCollapseSigs) {
      let _ = SIGS.set(sigs.clone());
      BASE_LIVE.store(base_live, Ordering::Release);
   }

   fn hook_failure(what: &str, err: HookError) -> InstallFailure {
      let msg = format!("sidebar_collapse: {what} failed: {err}");
      if matches!(err, HookError::Busy { .. }) {
         InstallFailure::Busy(msg)
      } else {
         InstallFailure::Permanent(msg)
      }
   }

   /// Installs the sidebar layout hooks on first use. Steps that already
   /// succeeded stay in `state` across retries; a live hook is never dropped
   /// or have its trampoline slot zeroed from a later error.
   fn install_locked(state: &mut InstallState) -> Result<(), InstallFailure> {
      if state.call_patched {
         return Ok(());
      }
      let sigs = SIGS.get().ok_or_else(|| {
         InstallFailure::Permanent("sidebar_collapse: not initialized".to_owned())
      })?;
      let base_live = BASE_LIVE.load(Ordering::Acquire);
      if base_live == 0 {
         return Err(InstallFailure::Permanent(
            "sidebar_collapse: missing image base".to_owned(),
         ));
      }
      let width = base_live.wrapping_add(sigs.width_rva as usize);
      let column = base_live.wrapping_add(sigs.column_rva as usize);
      let publish = base_live.wrapping_add(sigs.publish_rva as usize);
      let rail = base_live.wrapping_add(sigs.rail_rva as usize);
      let call_site = base_live.wrapping_add(sigs.render_call_rva as usize);
      let gate = base_live.wrapping_add(sigs.gate_rva as usize);
      state.gate = gate;

      // The host DLL can sit more than 2 GiB from Discord's text, so a direct
      // rel32 call patch cannot reach the detour. Place a tiny absolute jump
      // thunk within 2 GiB of the call site and point the call at it.
      if state.render_thunk.is_none() {
         let mut thunk_code = vec![0xFF, 0x25, 0x00, 0x00, 0x00, 0x00];
         thunk_code
            .extend_from_slice(&(publish_width_detour as *const () as usize as u64).to_le_bytes());
         let thunk =
            TrampolinePage::from_builder_near(call_site, 64, |_| Ok(thunk_code)).map_err(|e| {
               InstallFailure::Permanent(format!("sidebar_collapse: render thunk failed: {e}"))
            })?;
         state.render_thunk = Some(thunk);
      }
      let thunk_va = state
         .render_thunk
         .as_ref()
         .expect("render thunk was just prepared")
         .as_ptr() as usize;
      let call_disp = i32::try_from(thunk_va as i64 - (call_site as i64 + 5)).map_err(|_| {
         InstallFailure::Permanent("sidebar_collapse: render thunk out of range".to_owned())
      })?;

      if state.width_hook.is_none() {
         // SAFETY: `width` is the validated `SidebarResize::width` prologue
         // found by `phencord-sigscan`, and `width_detour` matches its ABI.
         let hook = unsafe {
            InlineHook::attach_into(width, width_detour as *const () as usize, &WIDTH_TRAMPOLINE)
         }
         .map_err(|e| hook_failure("width hook", e))?;
         state.width_hook = Some(hook);
      }
      if state.column_hook.is_none() {
         // SAFETY: `column` is the validated sidebar column prologue found by
         // `phencord-sigscan`, and `column_detour` matches its ABI.
         let hook = unsafe {
            InlineHook::attach_into(
               column,
               column_detour as *const () as usize,
               &COLUMN_TRAMPOLINE,
            )
         }
         .map_err(|e| hook_failure("column hook", e))?;
         state.column_hook = Some(hook);
      }
      if state.publish_hook.is_none() {
         // SAFETY: `publish` is the validated sidebar publish prologue found
         // by `phencord-sigscan`, and `publish_detour` matches its ABI.
         let hook = unsafe {
            InlineHook::attach_into(
               publish,
               publish_detour as *const () as usize,
               &PUBLISH_TRAMPOLINE,
            )
         }
         .map_err(|e| hook_failure("publish hook", e))?;
         state.publish_hook = Some(hook);
      }
      if !state.call_patched {
         // SAFETY: `call_site` is the validated `call rel32` in
         // `Workspace::render` located by `phencord-sigscan`, and the thunk
         // lies within rel32 reach.
         if let Err(err) =
            unsafe { phencord_hook::patch_bytes(call_site + 1, &call_disp.to_le_bytes()) }
         {
            return Err(hook_failure("render call patch", err));
         }
         state.call_patched = true;
      }
      RAIL_FN.store(rail, Ordering::Release);
      log::info!("sidebar_collapse: hooks active");
      health::set_subsystem(
         "sidebar_collapse",
         HookState::Active,
         "sidebar layout hooks active",
      );
      Ok(())
   }

   /// Holds or releases the outer sidebar collapse for `plugin_id`. Records
   /// only the desired state; the gate patch runs in [`flush_pending`] after
   /// the WASM bridge lock is released.
   pub(crate) fn set_collapsed(plugin_id: &str, collapsed: bool) -> bool {
      if !is_configured() {
         return false;
      }
      let changed = {
         let mut holders = HOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
         if collapsed {
            if !holders.iter().any(|id| id == plugin_id) {
               holders.push(plugin_id.to_owned());
            }
         } else {
            holders.retain(|id| id != plugin_id);
         }
         let next = !holders.is_empty();
         let previous = COLLAPSED.swap(next, Ordering::AcqRel);
         next != previous
      };
      if changed {
         PENDING.store(true, Ordering::Release);
         crate::wasm_v2_io::mark_sidebar_collapse_dirty();
      }
      true
   }

   /// Applies the pending gate byte outside the WASM bridge lock. Returns
   /// `true` when the layout changed and the UI should refresh.
   pub(crate) fn flush_pending() -> bool {
      if !PENDING.load(Ordering::Acquire) {
         return false;
      }
      // Take `INSTALL` before clearing `PENDING` and reading `COLLAPSED`, so a
      // concurrent flush cannot read an older desired state and overwrite the
      // live gate byte after this one.
      let mut state = INSTALL.lock().unwrap_or_else(PoisonError::into_inner);
      if !PENDING.swap(false, Ordering::AcqRel) {
         return false;
      }
      let desired = if COLLAPSED.load(Ordering::Acquire) {
         2u8
      } else {
         0u8
      };
      if state.failed.is_some() {
         return false;
      }
      if !state.call_patched {
         if desired == 0 {
            return false;
         }
         if let Err(err) = install_locked(&mut state) {
            match err {
               InstallFailure::Busy(msg) => {
                  log::debug!("sidebar_collapse: install busy, retry later: {msg}");
                  PENDING.store(true, Ordering::Release);
               },
               InstallFailure::Permanent(msg) => {
                  log::warn!("{msg}");
                  state.failed = Some(msg.clone());
                  FAILED.store(true, Ordering::Release);
                  health::set_subsystem("sidebar_collapse", HookState::Failed, msg);
                  drop(state);
                  let mut holders = HOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
                  holders.clear();
                  COLLAPSED.store(false, Ordering::Release);
                  return true;
               },
            }
            return false;
         }
      }
      if state.gate == 0 || state.applied == desired {
         return false;
      }
      // SAFETY: `state.gate` is the immediate byte of the sidebar handle gate
      // located by `phencord-sigscan` in the live image.
      match unsafe { phencord_hook::patch_bytes(state.gate, &[desired]) } {
         Ok(_) => {
            state.applied = desired;
            true
         },
         Err(e) => {
            log::debug!("sidebar_collapse: gate patch failed, retry later: {e}");
            PENDING.store(true, Ordering::Release);
            false
         },
      }
   }

   /// Whether a pending gate patch still waits for another try.
   pub(crate) fn has_pending() -> bool {
      PENDING.load(Ordering::Acquire)
   }

   /// Releases any sidebar collapse held by `plugin_id`.
   pub(crate) fn clear_plugin(plugin_id: &str) {
      let _ = set_collapsed(plugin_id, false);
   }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[cfg_attr(test, allow(dead_code))]
mod imp {
   use phencord_sigscan::SidebarCollapseSigs;

   pub(crate) fn init(_base_live: usize, _sigs: &SidebarCollapseSigs) {}

   pub(crate) fn set_collapsed(_plugin_id: &str, _collapsed: bool) -> bool {
      false
   }

   pub(crate) fn flush_pending() -> bool {
      false
   }

   pub(crate) fn has_pending() -> bool {
      false
   }

   pub(crate) fn clear_plugin(_plugin_id: &str) {}
}

#[cfg_attr(test, allow(unused_imports))]
pub(crate) use imp::{
   clear_plugin,
   flush_pending,
   has_pending,
   init,
   set_collapsed,
};
