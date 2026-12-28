//! Host-side outer channel sidebar collapse for Discord Phoenix.
//!
//! The workspace sidebar column is a `SidebarResize` pane rather than a GPUI
//! element with an id, so a WASM UI tap cannot hide it. This module lets a
//! plugin ask the host to collapse that column to the server rail. It keeps
//! the stored width intact and only reports the collapsed width to the layout
//! paths (column, publish, and the inlined publish call in
//! `Workspace::render`).
//!
//! Addresses are for the Phoenix build this host pins. Every byte sequence is
//! validated before any hook or patch is installed; on any mismatch the host
//! leaves the binary untouched and collapse stays unavailable. The plugin's
//! own hide fallback keeps working.
//!
//! The layout offsets target Discord Phoenix on Windows x86_64. Other
//! platforms compile a safe stub so the host and plugin fallback keep
//! working there.

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod imp {

   use std::{
      cell::Cell,
      ffi::c_void,
      sync::{
         Mutex,
         PoisonError,
         atomic::{
            AtomicBool,
            AtomicUsize,
            Ordering,
         },
      },
   };

   const WIDTH_RVA: usize = 0x8A7_6AC3;
   const COLUMN_RVA: usize = 0x8A7_6A94;
   const PUBLISH_RVA: usize = 0x8A7_6C29;
   const RAIL_RVA: usize = 0xDB0_1D3D;
   const RENDER_WIDTH_CALL_RVA: usize = 0x89C_584D;
   const GATE_CMP_IMM_RVA: usize = 0x89C_58D2;
   const RAIL_BORDER: f32 = 1.0;

   static COLLAPSED: AtomicBool = AtomicBool::new(false);
   static READY: AtomicBool = AtomicBool::new(false);
   static HOLDERS: Mutex<Vec<String>> = Mutex::new(Vec::new());
   static WIDTH_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static COLUMN_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static PUBLISH_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
   static RAIL_FN: AtomicUsize = AtomicUsize::new(0);
   static GATE_ADDR: AtomicUsize = AtomicUsize::new(0);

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

   unsafe fn read_bytes(addr: usize, len: usize) -> &'static [u8] {
      unsafe { std::slice::from_raw_parts(addr as *const u8, len) }
   }

   fn expected_mismatch(addr: usize, expected: &[u8]) -> bool {
      let actual = unsafe { read_bytes(addr, expected.len()) };
      actual != expected
   }

   type WidthFn = unsafe extern "C" fn(*const c_void, *const c_void) -> f32;
   type PublishFn = unsafe extern "C" fn(*const c_void, *const c_void, *const c_void);
   type RailFn = unsafe extern "C" fn() -> f32;

   unsafe extern "C" fn width_detour(ctx: *const c_void, cx: *const c_void) -> f32 {
      if layout_active() && is_collapsed() {
         let rail = RAIL_FN.load(Ordering::Acquire);
         if rail != 0 {
            let rail_width = unsafe { std::mem::transmute::<usize, RailFn>(rail)() };
            return rail_width + RAIL_BORDER;
         }
      }
      let trampoline = WIDTH_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline == 0 {
         return 0.0;
      }
      unsafe { std::mem::transmute::<usize, WidthFn>(trampoline)(ctx, cx) }
   }

   unsafe extern "C" fn column_detour(ctx: *const c_void, cx: *const c_void) -> f32 {
      let _guard = LayoutGuard::enter(Layout::Column);
      let trampoline = COLUMN_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline == 0 {
         return 0.0;
      }
      unsafe { std::mem::transmute::<usize, WidthFn>(trampoline)(ctx, cx) }
   }

   unsafe extern "C" fn publish_detour(ctx: *const c_void, a: *const c_void, b: *const c_void) {
      let _guard = LayoutGuard::enter(Layout::Publish);
      let trampoline = PUBLISH_TRAMPOLINE.load(Ordering::Acquire);
      if trampoline != 0 {
         unsafe { std::mem::transmute::<usize, PublishFn>(trampoline)(ctx, a, b) };
      }
   }

   /// Replacement for the inlined `SidebarResize::width` call in
   /// `Workspace::render` that publishes the sidebar geometry.
   unsafe extern "C" fn publish_width_detour(ctx: *const c_void, cx: *const c_void) -> f32 {
      let _guard = LayoutGuard::enter(Layout::Publish);
      width_detour(ctx, cx)
   }

   /// Installs the sidebar layout hooks at process start, before Discord
   /// creates UI threads. Returns a short health summary.
   pub(crate) fn install(base_live: usize) -> Result<&'static str, String> {
      if READY.load(Ordering::Acquire) {
         return Ok("already installed");
      }
      let width = base_live.wrapping_add(WIDTH_RVA);
      let column = base_live.wrapping_add(COLUMN_RVA);
      let publish = base_live.wrapping_add(PUBLISH_RVA);
      let rail = base_live.wrapping_add(RAIL_RVA);
      let call_site = base_live.wrapping_add(RENDER_WIDTH_CALL_RVA);
      let gate_imm = base_live.wrapping_add(GATE_CMP_IMM_RVA);

      let checks: [(&str, usize, &[u8]); 6] = [
         ("width", width, &[
            0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x48, 0x8D, 0x42, 0x28,
         ]),
         ("column", column, &[
            0x48, 0x83, 0xEC, 0x38, 0x0F, 0x29, 0x74, 0x24, 0x20, 0xE8,
         ]),
         ("publish", publish, &[
            0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x4C, 0x89, 0xC6,
         ]),
         ("rail", rail, &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x0D]),
         ("render_call", call_site, &[
            0xE8, 0x71, 0x12, 0x0B, 0x00, 0x90, 0x66, 0x0F, 0x7E, 0x85, 0x10, 0x1C, 0x00, 0x00,
         ]),
         ("gate", gate_imm - 6, &[
            0x80, 0xBD, 0xCA, 0x22, 0x00, 0x00, 0x00, 0x74, 0x10,
         ]),
      ];
      for (name, addr, expected) in checks {
         if expected_mismatch(addr, expected) {
            return Err(format!(
               "sidebar_collapse: {name} signature mismatch at {addr:#x}; collapse disabled"
            ));
         }
      }

      // The host DLL can sit more than 2 GiB from Discord's text, so a direct
      // rel32 call patch cannot reach the detour. Place a tiny absolute jump
      // thunk within 2 GiB of the call site and point the call at it.
      let mut thunk_code = vec![0xFF, 0x25, 0x00, 0x00, 0x00, 0x00];
      thunk_code
         .extend_from_slice(&(publish_width_detour as *const () as usize as u64).to_le_bytes());
      let thunk = phencord_hook::memory::TrampolinePage::from_builder_near(call_site, 64, |_| {
         Ok(thunk_code)
      })
      .map_err(|e| format!("sidebar_collapse: render thunk failed: {e}"))?;
      let thunk_va = thunk.as_ptr() as usize;
      let call_disp = i32::try_from(thunk_va as i64 - (call_site as i64 + 5))
         .map_err(|_| "sidebar_collapse: render thunk out of range".to_owned())?;

      RAIL_FN.store(rail, Ordering::Release);
      GATE_ADDR.store(gate_imm, Ordering::Release);

      // SAFETY: each target was validated against the pinned Phoenix build
      // above.
      unsafe {
         let width_hook = phencord_hook::InlineHook::attach_into(
            width,
            width_detour as *const () as usize,
            &WIDTH_TRAMPOLINE,
         )
         .map_err(|e| format!("sidebar_collapse: width hook failed: {e}"))?;
         std::mem::forget(width_hook);

         let column_hook = phencord_hook::InlineHook::attach_into(
            column,
            column_detour as *const () as usize,
            &COLUMN_TRAMPOLINE,
         )
         .map_err(|e| format!("sidebar_collapse: column hook failed: {e}"))?;
         std::mem::forget(column_hook);

         let publish_hook = phencord_hook::InlineHook::attach_into(
            publish,
            publish_detour as *const () as usize,
            &PUBLISH_TRAMPOLINE,
         )
         .map_err(|e| format!("sidebar_collapse: publish hook failed: {e}"))?;
         std::mem::forget(publish_hook);

         phencord_hook::patch_bytes(call_site + 1, &call_disp.to_le_bytes())
            .map_err(|e| format!("sidebar_collapse: render call patch failed: {e}"))?;
      }
      std::mem::forget(thunk);

      READY.store(true, Ordering::Release);
      Ok("sidebar collapse hooks active")
   }

   /// Holds or releases the outer sidebar collapse for `plugin_id`.
   pub(crate) fn set_collapsed(plugin_id: &str, collapsed: bool) -> bool {
      if !READY.load(Ordering::Acquire) {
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
         let gate = GATE_ADDR.load(Ordering::Acquire);
         let current = COLLAPSED.load(Ordering::Acquire);
         let target = if current { 2u8 } else { 0u8 };
         if gate != 0 {
            // SAFETY: `gate` is the validated immediate byte of the handle
            // gate.
            if let Err(e) = unsafe { phencord_hook::patch_bytes(gate, &[target]) } {
               log::warn!("sidebar_collapse: gate patch failed: {e}");
            }
         }
         crate::ui_tap::request_refresh();
      }
      true
   }

   /// Releases any sidebar collapse held by `plugin_id`.
   pub(crate) fn clear_plugin(plugin_id: &str) {
      let _ = set_collapsed(plugin_id, false);
   }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod imp {
   pub(crate) fn install(_base_live: usize) -> Result<&'static str, String> {
      Err("sidebar_collapse: only available on Windows x86_64".to_owned())
   }

   pub(crate) fn set_collapsed(_plugin_id: &str, _collapsed: bool) -> bool {
      false
   }

   pub(crate) fn clear_plugin(_plugin_id: &str) {}
}

pub(crate) use imp::{
   clear_plugin,
   install,
   set_collapsed,
};
